//! A view's buffers, textures, and bind groups. A buffer that runs out of room grows
//! ([`Grown`]). Replacing a buffer increments the generation, and bind groups are rebuilt when a
//! generation they were built from changes. Every buffer and texture replaced, and all of them
//! when the view goes, are retired, so their memory is freed once the GPU is done with them.
//!
//! Every shader's pass group (group 2) uses the same bindings: 0 the arena pages (the data, and the
//! marks' per-row words), 2 extents, 4 domains, 5 probe words and query results, 6 depth, 7
//! sprites, 8 the text atlas, 9 lists, 10 the still, 11 the screen records, 12 remap words, 13
//! labels, 15 icons, 16 the row blocks each mark evaluates. Raster operations bind their own small
//! immutable uniform.

use std::collections::HashMap;
use std::num::NonZeroU64;

use super::variants::Samples;
use crate::gpu::grown::{self, Grown};
use crate::gpu::retired::Retired;
use crate::gpu::words::Words;
use crate::gpu::work::Queue;
use crate::gpu::{Inner, Shared};
use crate::shader::{self as wgsl, Shader};

/// One uniform per mark, shared by every pass at the supported dynamic-offset alignment.
pub(crate) const MARK_STRIDE: u64 = 768;
const _: () = assert!(size_of::<wgsl::Mark>() as u64 <= MARK_STRIDE, "a mark's uniform fits its stride");
/// The depth format. Depth is reversed: nearer is greater.
pub(crate) const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// The bind groups every pipeline shares.
#[derive(Clone)]
pub(crate) struct Groups {
    pub(crate) view: wgpu::BindGroup,
    pub(crate) mark: wgpu::BindGroup,
}

/// Frames in a row that may draw without the still before its texture goes. A frame that draws
/// whole between frames that start from the still, as one lighting a hovered row does, so keeps
/// the texture for the frames after it, rather than making a canvas-sized texture again.
const STILL_UNUSED: u32 = 120;

/// The textures a frame draws into, with their views: multisampled color (resolved into the
/// target) when it multisamples, and depth. While frames start from it, the still: what they draw
/// up to a cut in the marks, at one sample a pixel (see `View::choose_still`), and the frames in a
/// row since one did (`unused`).
struct Targets {
    color: Option<(wgpu::Texture, wgpu::TextureView)>,
    ground_depth: Option<(wgpu::Texture, wgpu::TextureView)>,
    depth: (wgpu::Texture, wgpu::TextureView),
    still: Option<(wgpu::Texture, wgpu::TextureView)>,
    unused: u32,
    size: [u32; 2],
    format: wgpu::TextureFormat,
    samples: u32,
}

impl Targets {
    fn retire(self, retired: &Retired) {
        for (texture, _) in [self.color, self.ground_depth, self.still].into_iter().flatten() {
            retired.retire(texture);
        }
        retired.retire(self.depth.0);
    }
}

pub(crate) struct Resources {
    pub(crate) frame: wgpu::Buffer,
    eye: wgpu::Buffer,
    marks: Grown,
    /// The bytes last written to `marks`, so a frame writes only what changed.
    marks_written: Vec<u8>,
    program: Words,
    /// The rows each mark's focus draw lights.
    lit: Words,
    /// The row blocks each mark evaluates, and whose endpoints it resolves, this frame.
    blocks: Words,
    remap: Words,
    domains: Words,
    extents: Words,
    /// The probe's words, then the running query's results.
    probe: Words,
    sprites: Words,
    lists: Words,
    labels: Words,
    /// The labels' claim grid: a word per screen cell.
    cells: crate::gpu::texture::Texture,
    /// Incremented whenever a buffer or texture above is replaced. `lists_generation` is also
    /// incremented when the lists buffer is replaced, which empties it.
    generation: u64,
    lists_generation: u64,
    /// The shared bind groups, with the (arena, colormaps, icons, own) generations they were built
    /// from.
    groups: Option<((u64, u64, u64, u64), Groups)>,
    /// Pass groups by shader, built at `passes_generation`: the arena, icons, screen, and own
    /// generations.
    passes: HashMap<Shader, wgpu::BindGroup>,
    passes_generation: (u64, u64, u64, u64),
    targets: Option<Targets>,
    pick_targets: Option<Targets>,
    /// The depth the passes that draw slates test against, at the size it was made for.
    slate_depth: Option<([u32; 2], wgpu::Texture, wgpu::TextureView)>,
    /// The cameras the pages of slates draw through: each a frame and an eye uniform, with the
    /// view group that binds them, built for the generations in `pages_generation`.
    pages: Vec<(wgpu::Buffer, wgpu::Buffer, Option<wgpu::BindGroup>)>,
    pages_generation: (u64, u64, u64, u64),
    retired: Retired,
}

impl Resources {
    pub(crate) fn new(device: &wgpu::Device, retired: &Retired) -> Resources {
        let uniform = wgpu::BufferUsages::UNIFORM;
        let grown = |label, usage| Grown::new(device, retired, label, usage);
        Resources {
            frame: grown::buffer(device, retired, "latkit frame", uniform, size_of::<wgsl::Frame>() as u64),
            eye: grown::buffer(device, retired, "latkit eye", uniform, size_of::<wgsl::Eye>() as u64),
            marks: grown("latkit marks", uniform),
            marks_written: Vec::new(),
            program: Words::new(device, retired, "latkit program"),
            lit: Words::new(device, retired, "latkit lit"),
            blocks: Words::new(device, retired, "latkit blocks"),
            remap: Words::new(device, retired, "latkit remap"),
            domains: Words::new(device, retired, "latkit domains"),
            extents: Words::new(device, retired, "latkit extents"),
            probe: Words::allocated(device, retired, "latkit probe", u64::from(wgsl::PROBE_WORDS)),
            sprites: Words::new(device, retired, "latkit sprites"),
            lists: Words::new(device, retired, "latkit lists"),
            labels: Words::new(device, retired, "latkit labels"),
            cells: crate::gpu::texture::Texture::new(
                device,
                retired,
                "latkit label cells",
                wgpu::TextureFormat::Rgba32Uint,
            ),
            generation: 0,
            lists_generation: 0,
            groups: None,
            passes: HashMap::new(),
            passes_generation: (u64::MAX, 0, 0, 0),
            targets: None,
            pick_targets: None,
            slate_depth: None,
            pages: Vec::new(),
            pages_generation: (u64::MAX, 0, 0, 0),
            retired: retired.clone(),
        }
    }

    /// Writes this frame's row-block lists for every mark.
    pub(crate) fn write_blocks(&mut self, device: &wgpu::Device, queue: &Queue, blocks: &[u32]) {
        if self.blocks.ensure(device, (blocks.len() as u64).next_multiple_of(4)) {
            self.generation += 1;
        }
        if !blocks.is_empty() {
            self.blocks.write_padded(queue, 0, blocks);
        }
    }

    /// Writes the rows every mark's focus draw lights.
    pub(crate) fn write_lit(&mut self, device: &wgpu::Device, queue: &Queue, rows: &[u32]) {
        if self.lit.ensure(device, (rows.len() as u64).next_multiple_of(4)) {
            self.generation += 1;
        }
        if !rows.is_empty() {
            self.lit.write_padded(queue, 0, rows);
        }
    }

    pub(crate) fn write_remap(&mut self, device: &wgpu::Device, queue: &Queue, words: &[u32]) {
        if self.remap.ensure(device, (words.len() as u64).next_multiple_of(4)) {
            self.generation += 1;
        }
        self.remap.write_padded(queue, 0, words);
    }

    /// Makes room for the frame's mark uniforms, domains, and extents.
    pub(crate) fn fit(&mut self, device: &wgpu::Device, marks: u64, uniforms: u64, domains: u64) {
        let count = marks + 1;
        let mut replaced = self.domains.ensure(device, (domains * 2).max(4));
        replaced |= self.extents.ensure(device, u64::from(wgsl::EXTENT_WORDS) * count);
        if replaced {
            self.generation += 1;
        }
        self.fit_marks(device, uniforms);
    }

    /// Makes room for `count` mark uniforms: the marks' own, and after them the slates'.
    pub(crate) fn fit_marks(&mut self, device: &wgpu::Device, count: u64) {
        if self.marks.ensure(device, MARK_STRIDE * count) {
            self.marks_written.clear();
            self.generation += 1;
        }
    }

    /// Writes the marks' uniforms: of each, only the words that differ from those last written.
    /// A frame that changes no uniform, such as one that only moves the camera, writes none.
    pub(crate) fn write_marks(&mut self, queue: &Queue, marks: &[u8]) {
        let stride = MARK_STRIDE as usize;
        for (k, block) in marks.chunks(stride).enumerate() {
            let at = k * stride;
            let Some(range) = changed(self.marks_written.get(at..at + block.len()), block) else { continue };
            queue.write_buffer(&self.marks.buffer, (at + range.start) as u64, &block[range]);
        }
        self.marks_written.clear();
        self.marks_written.extend_from_slice(marks);
    }

    /// The depth a pass drawing a slate of `size` pixels tests against. It keeps nothing between
    /// passes.
    pub(crate) fn slate_depth(&mut self, device: &wgpu::Device, size: [u32; 2]) -> wgpu::TextureView {
        if self.slate_depth.as_ref().is_none_or(|(made, ..)| *made != size) {
            let texture = self.retired.texture(
                device,
                &wgpu::TextureDescriptor {
                    label: Some("latkit slate depth"),
                    size: wgpu::Extent3d { width: size[0].max(1), height: size[1].max(1), depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: DEPTH,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                },
            );
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            if let Some((_, old, _)) = self.slate_depth.replace((size, texture, view)) {
                self.retired.retire(old);
            }
        }
        self.slate_depth.as_ref().expect("made").2.clone()
    }

    /// The view group of page camera `slot`, after writing `frame` and `eye` to it: the view's own
    /// group, but for those two uniforms.
    pub(crate) fn page(
        &mut self,
        gpu: &Shared,
        inner: &mut Inner,
        slot: usize,
        frame: &wgsl::Frame,
        eye: &wgsl::Eye,
    ) -> wgpu::BindGroup {
        let device = &gpu.device;
        let key = (inner.arena.generation, inner.colormaps.generation, inner.icons.generation, self.generation);
        if self.pages_generation != key {
            self.pages_generation = key;
            for (_, _, group) in &mut self.pages {
                *group = None;
            }
        }
        let uniform = wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST;
        while self.pages.len() <= slot {
            self.pages.push((
                grown::buffer(device, &self.retired, "latkit page frame", uniform, size_of::<wgsl::Frame>() as u64),
                grown::buffer(device, &self.retired, "latkit page eye", uniform, size_of::<wgsl::Eye>() as u64),
                None,
            ));
        }
        let (frames, eyes, group) = &mut self.pages[slot];
        gpu.queue.write_buffer(frames, 0, bytemuck::bytes_of(frame));
        gpu.queue.write_buffer(eyes, 0, bytemuck::bytes_of(eye));
        let entry = |binding: u32, resource| wgpu::BindGroupEntry { binding, resource };
        group
            .get_or_insert_with(|| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("latkit page"),
                    layout: &inner.pipelines.view_layout,
                    entries: &[
                        entry(0, frames.as_entire_binding()),
                        entry(1, self.program.binding()),
                        entry(2, wgpu::BindingResource::TextureView(&inner.colormaps.view)),
                        entry(3, wgpu::BindingResource::Sampler(&gpu.sampler)),
                        entry(4, eyes.as_entire_binding()),
                        entry(5, self.lit.binding()),
                    ],
                })
            })
            .clone()
    }

    /// Makes room for `words` of program. Returns true when the texture was replaced and must be
    /// rewritten.
    pub(crate) fn fit_program(&mut self, device: &wgpu::Device, words: u64) -> bool {
        let replaced = self.program.ensure(device, words + 1);
        if replaced {
            self.generation += 1;
        }
        replaced
    }

    /// Makes room for `words` of program, keeping its contents. A replaced texture has its words
    /// copied over in `encoder`, so this frame's writes must follow the copy. Returns whether
    /// it was replaced.
    pub(crate) fn grow_program(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        words: u64,
    ) -> bool {
        if !self.program.grow(device, encoder, words + 1) {
            return false;
        }
        self.generation += 1;
        true
    }

    /// Copies `words` program words from word `from` to word `to` in `encoder`, through retained scratch
    /// texture, so a texture is never copied into itself.
    pub(crate) fn move_program(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        from: u32,
        to: u32,
        words: u32,
    ) {
        self.program.move_words(device, encoder, from, to, words);
    }

    /// Makes room for `words` probe words, including the running query's results.
    pub(crate) fn fit_probe(&mut self, device: &wgpu::Device, words: u32) {
        if self.probe.ensure(device, u64::from(words.max(wgsl::PROBE_WORDS))) {
            self.generation += 1;
        }
    }

    /// Makes room for `count` sprites.
    pub(crate) fn fit_sprites(&mut self, device: &wgpu::Device, count: usize) {
        if self.sprites.ensure(device, (count as u64 + 1) * size_of::<wgsl::Sprite>() as u64 / 4) {
            self.generation += 1;
        }
    }

    /// Makes room for `words` in the lists buffer. Replacing it empties it and changes the lists
    /// generation, so every list is counted again.
    pub(crate) fn fit_lists(&mut self, device: &wgpu::Device, words: u64) {
        if self.lists.ensure(device, words + 4) {
            self.generation += 1;
            self.lists_generation += 1;
        }
    }

    /// Replaces the labels buffer with `words` of zeros.
    pub(crate) fn replace_labels(&mut self, device: &wgpu::Device, words: u64) {
        self.labels = Words::allocated(device, &self.retired, "latkit labels", words.max(4));
        self.generation += 1;
    }

    pub(crate) fn labels(&self) -> &Words {
        &self.labels
    }

    /// Makes room for `words` in the labels' claim grid, and returns it.
    pub(crate) fn label_cells(&mut self, device: &wgpu::Device, size: [u32; 2]) {
        if self.cells.ensure(device, size) {
            self.generation += 1;
        }
    }

    pub(crate) fn cells(&self) -> &crate::gpu::texture::Texture {
        &self.cells
    }

    pub(crate) fn eye(&self) -> &wgpu::Buffer {
        &self.eye
    }

    pub(crate) fn program(&self) -> &Words {
        &self.program
    }

    pub(crate) fn program_words(&self) -> u64 {
        self.program.capacity()
    }

    pub(crate) fn domains(&self) -> &Words {
        &self.domains
    }

    pub(crate) fn state_inputs<'a>(
        &'a self,
        pages: &'a Words,
        groups: &'a Groups,
        offset: u32,
        reads: crate::gpu::pipelines::Reads,
    ) -> crate::gpu::state::Inputs<'a> {
        crate::gpu::state::Inputs {
            pages,
            domains: &self.domains,
            remap: &self.remap,
            blocks: &self.blocks,
            view: &groups.view,
            mark: &groups.mark,
            offset,
            reads,
        }
    }

    pub(crate) fn extents(&self) -> &Words {
        &self.extents
    }

    pub(crate) fn probe(&self) -> &Words {
        &self.probe
    }

    pub(crate) fn sprites(&self) -> &Words {
        &self.sprites
    }

    /// Changes whenever the lists buffer is replaced (which empties it), so every list is counted
    /// again.
    pub(crate) fn lists_generation(&self) -> u64 {
        self.lists_generation
    }

    pub(crate) fn lists(&self) -> &Words {
        &self.lists
    }

    /// The view and mark bind groups, rebuilt when a buffer or texture they bind was replaced.
    pub(crate) fn groups(&mut self, gpu: &Shared, inner: &mut Inner) -> Groups {
        let key = (inner.arena.generation, inner.colormaps.generation, inner.icons.generation, self.generation);
        if let Some((built, groups)) = &self.groups
            && *built == key
        {
            return groups.clone();
        }
        let device = &gpu.device;
        let entry = |binding: u32, resource| wgpu::BindGroupEntry { binding, resource };
        let view = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("latkit view"),
            layout: &inner.pipelines.view_layout,
            entries: &[
                entry(0, self.frame.as_entire_binding()),
                entry(1, self.program.binding()),
                entry(2, wgpu::BindingResource::TextureView(&inner.colormaps.view)),
                entry(3, wgpu::BindingResource::Sampler(&gpu.sampler)),
                entry(4, self.eye.as_entire_binding()),
                entry(5, self.lit.binding()),
            ],
        });
        let binding = wgpu::BufferBinding {
            buffer: &self.marks.buffer,
            offset: 0,
            size: NonZeroU64::new(size_of::<wgsl::Mark>() as u64),
        };
        let mark = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("latkit marks"),
            layout: &inner.pipelines.mark_layout,
            entries: &[entry(0, wgpu::BindingResource::Buffer(binding))],
        });
        let groups = Groups { view, mark };
        self.groups = Some((key, groups.clone()));
        groups
    }

    /// `shader`'s pass group, cached until a generation it binds changes.
    pub(crate) fn pass(&mut self, device: &wgpu::Device, inner: &mut Inner, shader: Shader) -> wgpu::BindGroup {
        let generation = (inner.arena.generation, inner.icons.generation, inner.screen.generation, self.generation);
        if self.passes_generation != generation {
            self.passes.clear();
            self.passes_generation = generation;
        }
        if let Some(group) = self.passes.get(&shader) {
            return group.clone();
        }
        let group = self.bind(device, inner, shader, &[]);
        self.passes.insert(shader, group.clone());
        group
    }

    /// Builds `shader`'s pass group from the bindings its WGSL declares. `slates` gives the
    /// texture of each slate binding it declares, by slot.
    pub(crate) fn bind(
        &self,
        device: &wgpu::Device,
        inner: &mut Inner,
        shader: Shader,
        slates: &[(u32, &wgpu::TextureView)],
    ) -> wgpu::BindGroup {
        let layout = inner.pipelines.pass_layout(device, shader);
        let entries: Vec<wgpu::BindGroupEntry<'_>> = shader
            .source()
            .pass
            .iter()
            .map(|binding| {
                let resource = match binding.slot {
                    0 => inner.arena.words().binding(),
                    2 => self.extents.binding(),
                    4 => self.domains.binding(),
                    5 => self.probe.binding(),
                    6 => wgpu::BindingResource::TextureView(
                        &self.targets.as_ref().expect("a frame drew before probing").depth.1,
                    ),
                    7 => self.sprites.binding(),
                    10 => wgpu::BindingResource::TextureView(
                        &self.targets.as_ref().and_then(|t| t.still.as_ref()).expect("a still to draw").1,
                    ),
                    8 => wgpu::BindingResource::TextureView(&inner.atlas.view),
                    9 => self.lists.binding(),
                    11 => inner.screen.binding(),
                    12 => self.remap.binding(),
                    13 => self.labels.binding(),
                    14 => wgpu::BindingResource::TextureView(&self.cells.view),
                    15 => wgpu::BindingResource::TextureView(&inner.icons.view),
                    16 => self.blocks.binding(),
                    slot @ (17 | 18) => wgpu::BindingResource::TextureView(
                        slates.iter().find(|(s, _)| *s == slot).expect("a slate for the binding").1,
                    ),
                    other => unreachable!("no resource for pass binding {other}"),
                };
                wgpu::BindGroupEntry { binding: binding.slot, resource }
            })
            .collect();
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(shader.source().label),
            layout: &layout,
            entries: &entries,
        })
    }

    /// The frame's multisample color, optional separate ground depth, and main depth.
    pub(super) fn targets(
        &mut self,
        device: &wgpu::Device,
        size: [u32; 2],
        format: wgpu::TextureFormat,
        plan: Samples,
    ) -> (Option<wgpu::TextureView>, Option<wgpu::TextureView>, wgpu::TextureView) {
        let Samples { ground: samples, marks: main, areas } = plan;
        if self.targets.as_ref().is_none_or(|t| {
            t.size != size || t.format != format || t.samples != samples || t.depth.0.sample_count() != main
        }) {
            let retired = self.retired.clone();
            let texture = |label, format, sample_count, usage| {
                let texture = retired.texture(
                    device,
                    &wgpu::TextureDescriptor {
                        label: Some(label),
                        size: wgpu::Extent3d {
                            width: size[0].max(1),
                            height: size[1].max(1),
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        usage,
                        view_formats: &[],
                    },
                );
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                (texture, view)
            };
            let color = (samples > 1)
                .then(|| texture("latkit samples", format, samples, wgpu::TextureUsages::RENDER_ATTACHMENT));
            let ground_depth = (areas > 0)
                .then(|| texture("latkit ground depth", DEPTH, samples, wgpu::TextureUsages::RENDER_ATTACHMENT));
            let depth = texture(
                "latkit depth",
                DEPTH,
                main,
                wgpu::TextureUsages::RENDER_ATTACHMENT
                    | if main == 1 { wgpu::TextureUsages::TEXTURE_BINDING } else { wgpu::TextureUsages::empty() },
            );
            // A canvas being resized changes size every frame, so the old textures go at once.
            let targets = Targets { color, ground_depth, depth, still: None, unused: 0, size, format, samples };
            if let Some(old) = self.targets.replace(targets) {
                old.retire(&self.retired);
            }
            // Depth drawn at one sample is read where it was drawn, so the replayed copy goes.
            if main == 1
                && let Some(replayed) = self.pick_targets.take()
            {
                replayed.retire(&self.retired);
            }
            self.generation += 1;
        }
        let targets = self.targets.as_ref().expect("created");
        (
            targets.color.as_ref().map(|(_, view)| view.clone()),
            targets.ground_depth.as_ref().map(|(_, view)| view.clone()),
            targets.depth.1.clone(),
        )
    }

    /// WebGL2 cannot sample a multisampled depth attachment. On frames that need a probe,
    /// opaque depth is replayed once at pixel centers into this single-sample target.
    pub(crate) fn pick_targets(&mut self, device: &wgpu::Device) -> (wgpu::TextureView, wgpu::TextureView) {
        let current = self.targets.as_ref().expect("a draw target");
        let (size, format) = (current.size, current.format);
        if self.pick_targets.as_ref().is_none_or(|p| p.size != size || p.format != format) {
            let retired = self.retired.clone();
            let make = |label, format, usage| {
                let texture = retired.texture(
                    device,
                    &wgpu::TextureDescriptor {
                        label: Some(label),
                        size: wgpu::Extent3d {
                            width: size[0].max(1),
                            height: size[1].max(1),
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        usage,
                        view_formats: &[],
                    },
                );
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                (texture, view)
            };
            let depth = make(
                "latkit pick depth",
                DEPTH,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            );
            let color = Some(make("latkit pick target", format, wgpu::TextureUsages::RENDER_ATTACHMENT));
            let replayed =
                Targets { color, ground_depth: None, depth, still: None, unused: 0, size, format, samples: 1 };
            if let Some(old) = self.pick_targets.replace(replayed) {
                old.retire(&self.retired);
            }
        }
        let targets = self.pick_targets.as_ref().expect("created");
        (targets.color.as_ref().expect("a color attachment").1.clone(), targets.depth.1.clone())
    }

    pub(crate) fn pick_depth(&self) -> &wgpu::TextureView {
        if self.samples() > 1 {
            &self.pick_targets.as_ref().expect("depth replayed").depth.1
        } else {
            &self.targets.as_ref().expect("drawn").depth.1
        }
    }

    /// Samples per pixel of the main depth buffer, which determines whether probes need a replay.
    pub(crate) fn samples(&self) -> u32 {
        self.targets.as_ref().map_or(1, |t| t.depth.0.sample_count())
    }

    /// The still, at the size and format of the frame's targets, when `kept`, and whether it was
    /// just made, so holds nothing yet. Without `kept` for `STILL_UNUSED` frames in a row, its
    /// texture goes. A frame without `kept` holds no still, so one that keeps the texture draws
    /// into it again.
    pub(crate) fn still(&mut self, device: &wgpu::Device, kept: bool) -> Option<(wgpu::TextureView, bool)> {
        let targets = self.targets.as_mut().expect("a draw target");
        if !kept {
            targets.unused = targets.unused.saturating_add(1);
            if targets.unused > STILL_UNUSED
                && let Some((texture, _)) = targets.still.take()
            {
                self.retired.retire(texture);
                self.generation += 1;
            }
            return None;
        }
        targets.unused = 0;
        let fresh = targets.still.is_none();
        if fresh {
            let texture = self.retired.texture(
                device,
                &wgpu::TextureDescriptor {
                    label: Some("latkit still"),
                    size: wgpu::Extent3d {
                        width: targets.size[0].max(1),
                        height: targets.size[1].max(1),
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: targets.format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
            );
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            targets.still = Some((texture, view));
            self.generation += 1;
        }
        targets.still.as_ref().map(|(_, view)| (view.clone(), fresh))
    }
}

impl Drop for Resources {
    fn drop(&mut self) {
        let pages = self.pages.iter().flat_map(|(frame, eye, _)| [frame, eye]);
        for buffer in [&self.frame, &self.eye].into_iter().chain(pages) {
            self.retired.retire(buffer.clone());
        }
        if let Some((_, depth, _)) = self.slate_depth.take() {
            self.retired.retire(depth);
        }
        if let Some(targets) = self.pick_targets.take() {
            targets.retire(&self.retired);
        }
        if let Some(targets) = self.targets.take() {
            targets.retire(&self.retired);
        }
    }
}

/// The bytes of `now`, whole words, from the first that differs from `was` to the last. All of it
/// when nothing was written there, and `None` when nothing differs.
fn changed(was: Option<&[u8]>, now: &[u8]) -> Option<std::ops::Range<usize>> {
    let Some(was) = was else { return Some(0..now.len()) };
    let differs = |k: &usize| was[k * 4..k * 4 + 4] != now[k * 4..k * 4 + 4];
    let words = now.len() / 4;
    let first = (0..words).find(differs)?;
    let last = (first..words).rev().find(differs).unwrap_or(first);
    Some(first * 4..last * 4 + 4)
}
