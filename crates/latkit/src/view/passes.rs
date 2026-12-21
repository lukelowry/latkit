//! A frame's GPU passes.
//!
//! Raster passes expand paged rows, evaluate dirty channels, resolve endpoints, and advance
//! transitions and comets. They also number segments, sort rows by height, and measure extents.
//!
//! The render pass draws the backdrop and a plot's grid lines, then every mark's primitive in scene
//! order with depth, then the labels and the rest of the overlay. A pending probe then
//! reads what the frame drew, through the same geometry.

use std::ops::Range;

use super::pending::{Blocks, Pending};
use super::resources::MARK_STRIDE;
use super::still::Cut;
use super::sync::Source;
use super::variants::{Draw, MarkVariants, Samples, Stage};
use super::{Frame, View};
use crate::expr::compile::{Deps, Reads};
use crate::expr::cpu::Rows;
use crate::gpu::Inner;
use crate::gpu::pipelines::{Projection, Variant};
use crate::gpu::readback::Readback;
use crate::gpu::screen::StrokeRead;
use crate::gpu::state::Step;
use crate::scene::mark::{MarkKind, Primitive};
use crate::shader::{self as wgsl, Shader};
use crate::stamp::stamp_of;

#[derive(Clone, Copy)]
pub(super) enum StrokeDemand {
    None,
    One(u32),
    Anchors,
    Segments,
}

#[derive(Hash)]
struct Placement {
    mark: usize,
    // Source instance, instance count, and first output record.
    range: [u32; 3],
    mode: u32,
    variant: Variant,
}

/// Targets and stroke records for one submission. Later views can reuse the GPU stores once
/// this frame's draws, labels, and input passes have been encoded.
pub(super) struct PreparedFrame {
    color: Option<wgpu::TextureView>,
    ground_depth: Option<wgpu::TextureView>,
    plan: Samples,
    depth: wgpu::TextureView,
    still: Option<(wgpu::TextureView, bool)>,
    from: Option<Cut>,
    made: Option<Cut>,
    keep_depth: bool,
    pick_targets: Option<((wgpu::TextureView, wgpu::TextureView), [u32; 4])>,
    firsts: [Vec<Option<u32>>; 2],
    pub(super) reads: Vec<StrokeRead>,
}

impl PreparedFrame {
    /// Begins a pass that ends in `target`: drawn into it, or where the frame multisamples, into
    /// the frame's color and resolved into it.
    fn pass<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        background: Option<[f64; 4]>,
        depth: wgpu::Operations<f32>,
    ) -> wgpu::RenderPass<'e> {
        let (view, resolve) =
            self.color.as_ref().filter(|_| self.plan.marks > 1).map_or((target, None), |ms| (ms, Some(target)));
        main_pass(encoder, view, resolve, &self.depth, background, depth)
    }

    pub(super) fn locate_uniforms(&self, uniforms: &mut [u8]) {
        // Every copy of a mark's uniform uses the same base, including along-marker draws.
        let at = std::mem::offset_of!(wgsl::Mark, screen_first);
        for block in uniforms.as_chunks_mut::<{ MARK_STRIDE as usize }>().0 {
            let index = u32::from_ne_bytes(block[..4].try_into().unwrap()) as usize;
            let first = self.firsts[0][index].unwrap_or(wgsl::NONE);
            block[at..at + 4].copy_from_slice(&first.to_ne_bytes());
        }
    }
}

/// The scissor rectangle `[x, y, width, height]`, in target pixels, covering `area`.
pub(super) fn scissor(area: super::camera::Area, frame: &Frame<'_>) -> [u32; 4] {
    let [w, h] = frame.size.map(f64::from);
    let r = f64::from(frame.pixel_ratio);
    let x0 = (area[0] * r).floor().clamp(0.0, w);
    let y0 = (area[1] * r).floor().clamp(0.0, h);
    let x1 = (area[2] * r).ceil().clamp(x0, w);
    let y1 = (area[3] * r).ceil().clamp(y0, h);
    [x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32]
}

/// The rectangle that scissor rectangles `a` and `b` share, empty when they share none.
fn overlap(a: [u32; 4], b: [u32; 4]) -> [u32; 4] {
    let (x, y) = (a[0].max(b[0]), a[1].max(b[1]));
    let (right, bottom) = ((a[0] + a[2]).min(b[0] + b[2]), (a[1] + a[3]).min(b[1] + b[3]));
    [x, y, right.saturating_sub(x), bottom.saturating_sub(y)]
}

/// Loads the resolved ground or clears to `background`, drawing into `view` and resolving into `resolve`
/// when multisampling, with depth as `depth_ops` say.
fn main_pass<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    resolve: Option<&wgpu::TextureView>,
    depth: &wgpu::TextureView,
    background: Option<[f64; 4]>,
    depth_ops: wgpu::Operations<f32>,
) -> wgpu::RenderPass<'e> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("latkit"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: resolve,
            ops: wgpu::Operations {
                load: background
                    .map_or(wgpu::LoadOp::Load, |[r, g, b, a]| wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a })),
                store: if resolve.is_some() { wgpu::StoreOp::Discard } else { wgpu::StoreOp::Store },
            },
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: depth,
            depth_ops: Some(depth_ops),
            stencil_ops: None,
        }),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

/// Depth that starts cleared, or as the pass before left it when `kept`, and is stored for what
/// reads it later when `stored`.
fn depth_ops(kept: bool, stored: bool) -> wgpu::Operations<f32> {
    wgpu::Operations {
        load: if kept { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(0.0) },
        store: if stored { wgpu::StoreOp::Store } else { wgpu::StoreOp::Discard },
    }
}

/// The draws a frame recorded and the instances they draw. For a draw whose segment list counts its
/// instances on the GPU, the count is an upper bound.
#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Drawn {
    pub(super) draws: u64,
    pub(super) instances: u64,
}

impl Drawn {
    /// Draws and counts `instances` instances of `corners` vertices each.
    pub(super) fn draw(&mut self, pass: &mut wgpu::RenderPass<'_>, corners: u32, instances: u32) {
        self.draw_range(pass, corners, 0..instances);
    }

    /// Draws and counts instances `instances` of `corners` vertices each.
    pub(super) fn draw_range(&mut self, pass: &mut wgpu::RenderPass<'_>, corners: u32, instances: Range<u32>) {
        self.count(instances.len() as u32);
        pass.draw(0..corners, instances);
    }

    fn count(&mut self, instances: u32) {
        self.draws += 1;
        self.instances += u64::from(instances);
    }
}

/// State that every mark's draw in the main pass shares: the device and target, the bind groups,
/// the lists buffer, and the plot area that lines clip to.
#[derive(Clone, Copy)]
struct Marks<'a> {
    scene: &'a crate::Scene,
    device: &'a wgpu::Device,
    format: wgpu::TextureFormat,
    samples: u32,
    /// Leading areas already resolved into this pass's target.
    areas: usize,
    groups: &'a super::resources::Groups,
    passes: &'a [(Shader, wgpu::BindGroup)],
    /// The number of marks, after whose uniforms come their copies for opaque draws, then for
    /// comets draws.
    count: usize,
    /// Whether depth varies, so opaque pixels draw first.
    layered: bool,
    /// How many of the overlay's sprites draw under the marks.
    under: u32,
    /// The scissor rectangle marks and their labels draw within, if guides take room on a side.
    clip: Option<[u32; 4]>,
    /// The scissor rectangle a plot that draws nothing ahead draws them within instead: its `clip`
    /// up to the shown coordinate (see [`View::drawn_until`]).
    until: Option<[u32; 4]>,
    /// Where each mark's records start in the screen store, for a recorded stroke mark this frame
    /// draws, for its draws and for its lit draw (see [`View::place`]).
    firsts: &'a [Vec<Option<u32>>; 2],
    /// For each mark, the uniform its first stroke marker's draw binds (see
    /// [`View::marker_uniforms`]).
    markers: &'a [usize],
    /// For each mark that draws on a slate with something to show, the uniform, the shader, and
    /// the group that show it (see `view/slate.rs`).
    slates: &'a [Option<(usize, Shader, wgpu::BindGroup)>],
}

impl Marks<'_> {
    /// The bind group of pass shader `shader`, which the frame listed.
    fn group(&self, shader: Shader) -> &wgpu::BindGroup {
        &self.passes.iter().find(|(s, _)| *s == shader).expect("listed").1
    }

    /// Draws the overlay's sprites `sprites`.
    fn overlay(&self, pass: &mut wgpu::RenderPass<'_>, drawn: &mut Drawn, inner: &mut Inner, sprites: Range<u32>) {
        let variant = Variant::draw(Shader::Overlay, self.format, self.samples);
        pass.set_pipeline(&inner.pipelines.render(self.device, variant));
        pass.set_bind_group(2, self.group(Shader::Overlay), &[]);
        drawn.draw_range(pass, 4, sprites);
    }

    // Fully covered samples establish the background, then solid centers contribute their
    // color and depth together. Fringes and genuinely translucent rows blend last.
    fn start(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        drawn: &mut Drawn,
        inner: &mut Inner,
        marks: &[super::marks::Shown],
        [opaque, rows]: [usize; 2],
        comets: bool,
    ) {
        if self.areas == 0 {
            self.ground(pass, drawn, inner);
        } else if self.scene.space.globe() {
            self.backdrop(pass, drawn, inner, true);
        } else {
            pass.set_bind_group(0, &self.groups.view, &[]);
            pass.set_bind_group(1, &self.groups.mark, &[0]);
        }
        self.scissor(pass);
        if self.layered {
            self.opaque(pass, drawn, inner, marks, self.areas..opaque);
        }
        self.rows(pass, drawn, inner, marks, self.areas..rows, comets);
    }

    /// Draws what lies under the marks: the backdrop, and the overlay's sprites under them.
    fn ground(&self, pass: &mut wgpu::RenderPass<'_>, drawn: &mut Drawn, inner: &mut Inner) {
        self.backdrop(pass, drawn, inner, false);
        if self.under > 0 {
            self.overlay(pass, drawn, inner, 0..self.under);
        }
    }

    /// Sets the scissor rectangle marks draw within: up to the shown coordinate on a plot that
    /// draws nothing ahead, else where no guide takes room.
    fn scissor(&self, pass: &mut wgpu::RenderPass<'_>) {
        if let Some([x, y, w, h]) = self.until.or(self.clip) {
            pass.set_scissor_rect(x, y, w, h);
        }
    }

    /// Draws the backdrop: whole, or with `depth`, only its depth, under a still that holds its
    /// color.
    fn backdrop(&self, pass: &mut wgpu::RenderPass<'_>, drawn: &mut Drawn, inner: &mut Inner, depth: bool) {
        let draw = if depth { Draw::Depth } else { Draw::Rows };
        let variant = Variant::draw(Shader::Backdrop, self.format, self.samples)
            .mode(draw)
            .projection(Projection::of(&self.scene.space));
        let group = self.group(Shader::Backdrop);
        pass.set_bind_group(0, &self.groups.view, &[]);
        pass.set_bind_group(1, &self.groups.mark, &[0]);
        pass.set_bind_group(2, group, &[]);
        pass.set_pipeline(&inner.pipelines.render(self.device, variant));
        drawn.draw(pass, 3, 1);
    }

    /// Draws the still over the whole target. It reads neither shared group, so the empty group
    /// stands in for both, and the shared groups are set again after it.
    fn still(&self, pass: &mut wgpu::RenderPass<'_>, drawn: &mut Drawn, inner: &mut Inner) {
        let group = self.group(Shader::Still);
        pass.set_bind_group(0, &inner.pipelines.empty, &[]);
        pass.set_bind_group(1, &inner.pipelines.empty, &[]);
        pass.set_bind_group(2, group, &[]);
        pass.set_pipeline(
            &inner.pipelines.render(self.device, Variant::draw(Shader::Still, self.format, self.samples)),
        );
        drawn.draw(pass, 3, 1);
        pass.set_bind_group(0, &self.groups.view, &[]);
        pass.set_bind_group(1, &self.groups.mark, &[0]);
    }

    /// Draws the solid samples of marks `range`.
    fn opaque(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        drawn: &mut Drawn,
        inner: &mut Inner,
        marks: &[super::marks::Shown],
        range: Range<usize>,
    ) {
        for draw in [Draw::Opaque, Draw::Coverage] {
            for i in range.clone() {
                let shown = &marks[i];
                if draw == Draw::Coverage && !shown.mark.draws_coverage() {
                    continue;
                }
                if shown.drawable() && shown.instances() > 0 {
                    self.draw(pass, drawn, inner, i, shown, draw);
                }
            }
        }
    }

    /// Draws the rows of marks `range` in order, each followed by its comets while `comets` says
    /// they show. Where depth varies, areas drew whole with the opaque pixels.
    fn rows(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        drawn: &mut Drawn,
        inner: &mut Inner,
        marks: &[super::marks::Shown],
        range: Range<usize>,
        comets: bool,
    ) {
        for i in range {
            let shown = &marks[i];
            // A mark that draws on a slate shows it in place of its rows, whether or not they can
            // draw yet. Its lit rows and comets draw over it.
            if let Some((at, shader, group)) = &self.slates[i] {
                let variant = Variant::draw(*shader, self.format, self.samples);
                pass.set_bind_group(1, &self.groups.mark, &[offset(*at)]);
                pass.set_pipeline(&inner.pipelines.render(self.device, variant));
                pass.set_bind_group(2, group, &[]);
                drawn.draw(pass, 3, 1);
            }
            if !shown.drawable() || shown.instances() == 0 {
                continue;
            }
            if !(self.layered && shown.kind().opaque_whole()) {
                self.draw(pass, drawn, inner, i, shown, Draw::Rows);
            }
            if comets && shown.mark.flows() && !shown.comets_rest {
                self.draw(pass, drawn, inner, i, shown, Draw::Comets);
            }
            self.stroke_markers(pass, drawn, inner, i, shown, Draw::Rows);
        }
    }

    /// Draws the lit rows of `marks` again, glowing: each mark's rows, then the markers along them.
    fn lit(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        drawn: &mut Drawn,
        inner: &mut Inner,
        marks: &[super::marks::Shown],
    ) {
        for (i, shown) in marks.iter().enumerate().filter(|(_, shown)| shown.drawable() && shown.lit.rows > 0) {
            self.draw(pass, drawn, inner, i, shown, Draw::Lit);
            self.stroke_markers(pass, drawn, inner, i, shown, Draw::Lit);
        }
    }

    /// Draws the markers along the strokes of mark `i`, each an instance a segment record: over its
    /// rows, or with [`Draw::Lit`], over its lit rows, glowing.
    fn stroke_markers(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        drawn: &mut Drawn,
        inner: &mut Inner,
        i: usize,
        shown: &super::marks::Shown,
        draw: Draw,
    ) {
        let lit = draw == Draw::Lit;
        let count = shown.compiled.as_ref().map_or(0, |compiled| compiled.drawing.stroke_markers.len());
        let Some(first) = self.firsts[usize::from(lit)][i].filter(|_| count > 0) else { return };
        let variants = MarkVariants::shown(shown, self.scene);
        let shader = if lit { Shader::PointsFocus } else { Shader::Points };
        for k in 0..count {
            let Some(variant) = variants.marker(k, draw, self.format, self.samples) else { continue };
            self.bind(pass, &inner.pipelines.render(self.device, variant), shader, self.markers[i] + k);
            shown.record(pass, drawn, Primitive::Points.corners(), first, lit);
        }
    }

    /// Binds the marks' uniform `at` and `pipeline`, with `shader`'s pass group.
    fn bind(&self, pass: &mut wgpu::RenderPass<'_>, pipeline: &wgpu::RenderPipeline, shader: Shader, at: usize) {
        let group = &self.passes.iter().find(|(s, _)| *s == shader).expect("listed").1;
        pass.set_bind_group(1, &self.groups.mark, &[offset(at)]);
        pass.set_pipeline(pipeline);
        pass.set_bind_group(2, group, &[]);
    }

    /// Draws a frame that starts from the still at `cut`: the still, then within the marks' scissor
    /// the comets of the mark whose rows it holds, then the marks after the cut, each with its
    /// comets. A still holding every opaque pixel keeps its depth. Otherwise depth starts over: on
    /// the globe, the backdrop draws its depth again under it, which elsewhere is the cleared depth,
    /// and the marks after the cut draw their opaque pixels. While comets rest from a camera that
    /// just moved (`comets` false, see `View::comets_travel`), they draw none. The still holds its
    /// marks whole, so a plot that draws nothing ahead draws the ground first, then the still up
    /// to the shown coordinate.
    fn over_still(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        drawn: &mut Drawn,
        inner: &mut Inner,
        marks: &[super::marks::Shown],
        cut: Cut,
        comets: bool,
    ) {
        if !cut.opaque && self.scene.space.globe() {
            self.backdrop(pass, drawn, inner, true);
        }
        if self.until.is_some() {
            self.ground(pass, drawn, inner);
            self.scissor(pass);
        }
        self.still(pass, drawn, inner);
        self.scissor(pass);
        if self.layered && !cut.opaque {
            self.opaque(pass, drawn, inner, marks, cut.rows..marks.len());
        }
        if let Some(first) = cut.comets.filter(|_| comets) {
            self.draw(pass, drawn, inner, first, &marks[first], Draw::Comets);
        }
        self.rows(pass, drawn, inner, marks, cut.rows..marks.len(), comets);
    }

    /// Draws depth again at one sample a pixel into `targets`, over the scissor rectangle `read` a
    /// probe reads, where a frame multisamples: the backdrop's, and where depth varies, that of the
    /// opaque pixels of `marks` within `clip`.
    #[expect(clippy::too_many_arguments, reason = "a pass over the frame's shared state")]
    fn replay(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        (color, depth): &(wgpu::TextureView, wgpu::TextureView),
        read: [u32; 4],
        clip: Option<[u32; 4]>,
        drawn: &mut Drawn,
        inner: &mut Inner,
        marks: &[super::marks::Shown],
    ) {
        let mut pass = main_pass(encoder, color, None, depth, Some([0.0; 4]), depth_ops(false, true));
        let replayed = Marks { samples: 1, ..*self };
        let shows = |[_, _, w, h]: [u32; 4]| w > 0 && h > 0;
        if shows(read) {
            let [x, y, w, h] = read;
            pass.set_scissor_rect(x, y, w, h);
            replayed.backdrop(&mut pass, drawn, inner, false);
            let [x, y, w, h] = clip.map_or(read, |clip| overlap(clip, read));
            if self.layered && shows([x, y, w, h]) {
                pass.set_scissor_rect(x, y, w, h);
                replayed.opaque(&mut pass, drawn, inner, marks, 0..marks.len());
            }
        }
    }

    /// Draws mark `i`: every instance, only the rows its focus lights, glowing, every instance's
    /// opaque pixels, or every instance's comets.
    fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        drawn: &mut Drawn,
        inner: &mut Inner,
        i: usize,
        shown: &super::marks::Shown,
        draw: Draw,
    ) {
        if shown.compiled.is_none() || !shown.mark.draws_rows() {
            return;
        }
        // The rows of a mark that draws on a slate never draw into the frame (see `rows`).
        if shown.slate.is_some() && !matches!(draw, Draw::Lit | Draw::Comets) {
            return;
        }
        let variants = MarkVariants::shown(shown, self.scene);
        let shader = variants.shader(draw);
        let pipeline = inner.pipelines.render(self.device, variants.draw(draw, self.format, self.samples));
        let corners = variants.corners(draw);
        // The draw code selects both its uniform block and the shader's coverage test.
        let block = match draw {
            Draw::Opaque => wgsl::DRAW_OPAQUE,
            Draw::Coverage => wgsl::DRAW_COVERAGE,
            Draw::Comets => wgsl::DRAW_COMETS,
            _ => wgsl::DRAW_ROWS,
        };
        let at = block as usize * self.count + i;
        self.bind(pass, &pipeline, shader, at);
        // A recorded mark's instances are numbered from its first record for the draw, which they
        // read. Other marks place their own instances, from 0.
        let first = match variants.screen() {
            Some(_) => self.firsts[usize::from(draw == Draw::Lit)][i].expect("a recorded mark draws only once placed"),
            None => 0,
        };
        // A comets draw with comet slots draws a slot an instance, each naming its record.
        if draw == Draw::Comets && shown.comets.list.is_some() {
            drawn.draw(pass, corners, shown.comets.drawn());
        } else {
            shown.record(pass, drawn, corners, first, draw == Draw::Lit);
        }
    }
}

/// The marks each step of a frame's raster preparation covers.
pub(super) struct Work {
    /// Marks whose transitions start this frame, freezing their rows' current state.
    frozen: Vec<usize>,
    evaluated: Vec<usize>,
    /// Marks whose rows resolve changed endpoints.
    resolved: Vec<usize>,
    /// Marks whose ease pass writes their shown state from their frozen and settled words.
    eased: Vec<usize>,
    /// Marks whose segment lists build, and those whose lists only measure their distances along
    /// again on screen.
    segments: Vec<usize>,
    lengths: Vec<usize>,
    measured: Vec<usize>,
    /// Marks whose comets carry their travel over to rows a transition moved. `travelled` lists
    /// marks whose rows' travel catches up this frame.
    carried: Vec<usize>,
    pub(super) travelled: Vec<usize>,
    /// Marks whose drawn rows' words are rebuilt from their runs.
    expanded: Vec<usize>,
    /// Marks whose height orders sort at once, and this frame's part of the background sort.
    ordered: Vec<usize>,
    sorting: Option<super::lists::SortStep>,
}

impl Work {
    /// Whether the work rewrites what mark `i` draws its rows from: its words, endpoints, or lists.
    /// Measuring draws nothing, travel moves only comets, and a background sort changes what a mark
    /// draws only when its order lands.
    pub(super) fn redraws(&self, i: usize) -> bool {
        self.evaluated.contains(&i) || self.rewrites(i)
    }

    /// Whether the work changes where `shown`, mark `i`, draws its rows or how they are stroked:
    /// as [`redraws`](Work::redraws), but for an evaluation of channels that only color rows it
    /// already holds.
    pub(super) fn reshapes(&self, i: usize, shown: &super::marks::Shown) -> bool {
        let shapes = shown.pending.dirty & shown.shaping_channels() != 0 || !shown.pending.fresh.is_empty();
        (self.evaluated.contains(&i) && shapes) || self.rewrites(i)
    }

    /// Whether the work rewrites what mark `i` draws from other than by evaluating its channels.
    fn rewrites(&self, i: usize) -> bool {
        self.sorting.is_some_and(|step| step.mark == i && step.lands)
            || [&self.frozen, &self.resolved, &self.eased, &self.segments, &self.lengths, &self.expanded, &self.ordered]
                .iter()
                .any(|marks| marks.contains(&i))
    }
}

/// The row blocks `shown` evaluates: those its dirty channels cover, and those whose state words
/// start over, flagged with `FRESH`.
fn listed(shown: &super::marks::Shown) -> Vec<u32> {
    let count = shown.live().div_ceil(wgsl::PAGE_ROWS);
    let mut fresh: Vec<u32> = shown.pending.fresh.iter().copied().filter(|&b| b < count).collect();
    fresh.sort_unstable();
    fresh.dedup();
    let mut blocks = if shown.pending.evaluates() { shown.pending.blocks.of(shown.live()) } else { Vec::new() };
    blocks.extend(&fresh);
    blocks.sort_unstable();
    blocks.dedup();
    for block in &mut blocks {
        if fresh.binary_search(block).is_ok() {
            *block |= wgsl::FRESH;
        }
    }
    blocks
}

/// The shaders whose pass groups a frame binds, each group built once per resource generation: the
/// backdrop, text, and overlay, the still when the view keeps one, and each mark's.
fn pass_shaders(marks: &[super::marks::Shown], scene: &crate::Scene, still: bool) -> Vec<Shader> {
    let mut shaders = vec![Shader::Backdrop, Shader::Glyphs, Shader::Overlay];
    if still {
        shaders.push(Shader::Still);
    }
    for shown in marks {
        let variants = MarkVariants::shown(shown, scene);
        // The markers along a mark's strokes draw with the points' shaders.
        let markers = if shown.mark.marked() { &[Shader::Points, Shader::PointsFocus][..] } else { &[] };
        for shader in
            [Draw::Rows, Draw::Lit].map(|draw| variants.shader(draw)).into_iter().chain(markers.iter().copied())
        {
            if !shaders.contains(&shader) {
                shaders.push(shader);
            }
        }
    }
    shaders
}

/// Uniform `index`'s dynamic offset in the marks' uniforms: mark `index`'s, or past the last mark,
/// the copies for its opaque draw, then for its comets.
pub(super) fn offset(index: usize) -> u32 {
    (index as u64 * MARK_STRIDE) as u32
}

/// The minimum and maximum finite value of `input` over `rows`, encoded as `lib/reduce.wesl` keeps
/// them: the complement of the minimum's key, then the maximum's key. `[0, 0]` when no row has a
/// finite value.
fn fit(rows: &Rows<'_>, input: &crate::Expr) -> [u32; 2] {
    use crate::order::number32;
    let (mut least, mut most) = (f32::INFINITY, f32::NEG_INFINITY);
    for x in rows.numbers(input, |v| v as f32) {
        if x.is_finite() {
            (least, most) = (least.min(x), most.max(x));
        }
    }
    if least > most { [0, 0] } else { [!number32(least), number32(most)] }
}

impl super::marks::Shown {
    /// Whether its fitted domains are computed on the CPU over every row of its paged table: it has
    /// a drawing, and the domains read only its own data, nothing the view shows or derives.
    pub(crate) fn fits_data(&self) -> bool {
        let Some(compiled) = &self.compiled else { return false };
        let count = compiled.program.domains.len();
        self.drawing().is_some() && count > 0 && (0..count).all(|d| self.reads_only_data(d))
    }

    /// Whether fitted domain `d` reads only the mark's data, nothing the view shows or derives, so
    /// the CPU can fit it over every row.
    pub(crate) fn reads_only_data(&self, d: usize) -> bool {
        let Some(compiled) = &self.compiled else { return false };
        let program = &compiled.program;
        let Some(reads) = program.domains.get(d) else { return false };
        let viewed = Deps::TIME | Deps::POINTER | Deps::FOCUS | Deps::CAMERA | Deps::DOMAIN | Deps::COORDINATE;
        let derived = program
            .columns
            .iter()
            .enumerate()
            .any(|(c, column)| column.derived && reads.columns & Reads::column(c) != 0);
        !reads.deps.intersects(viewed) && !derived
    }

    /// Segments per row, for strokes whose rows all have the same count.
    pub(crate) fn segments_per_row(&self) -> u32 {
        if self.compiled.is_none() {
            return 0;
        }
        match self.kind() {
            // A trace's point count includes the corners its steps make.
            MarkKind::Lines => self.tables.traced().saturating_sub(1),
            _ => 1,
        }
    }

    /// Instances its primitive draws: rows and exits, or every segment of their paths. With a
    /// segment list, the entries the list keeps, an upper bound.
    pub(crate) fn instances(&self) -> u32 {
        if let Some(list) = &self.segments.list {
            return list.kept;
        }
        let rows = self.rows + self.exits;
        match self.compiled.as_ref().map(|_| self.kind().primitive()) {
            Some(Primitive::Strokes) => rows * self.segments_per_row(),
            Some(_) => rows,
            None => 0,
        }
    }

    /// Instances that probes and measures cover: live rows, not exits.
    pub(crate) fn live_instances(&self) -> u32 {
        if let Some(list) = &self.segments.list {
            return list.kept;
        }
        match self.compiled.as_ref().map(|_| self.kind().primitive()) {
            Some(Primitive::Strokes) => self.rows * self.segments_per_row(),
            Some(_) => self.rows,
            None => 0,
        }
    }

    /// A current count trims draws and queries recorded after list preparation. Earlier
    /// reservations keep their capacity because preparation can invalidate the previous count.
    pub(super) fn counted_instances(&self, capacity: u32) -> u32 {
        let segments = &self.segments;
        if segments.list.is_some() && segments.built != 0 && segments.found.stamp() == segments.built {
            capacity.min(segments.found.value)
        } else if segments.list.is_some() && !self.curved() {
            capacity.min(self.segment_capacity())
        } else {
            capacity
        }
    }

    /// Records a bounded instance draw, numbering its instances from `first`: those of the rows its
    /// focus lights with `lit`, else every one. Listed shaders reject the unused tail before
    /// geometry reads.
    pub(super) fn record(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        drawn: &mut Drawn,
        corners: u32,
        first: u32,
        lit: bool,
    ) {
        let count = if lit { self.lit.rows * self.lit.pieces } else { self.counted_instances(self.instances()) };
        drawn.draw_range(pass, corners, first..first + count);
    }
}

impl View {
    /// Records row preparation, the frame's `work`: transition snapshots, changed channels,
    /// endpoint resolution, segment lists, and height order. Extents and their readback are
    /// included when the work measures.
    pub(super) fn prepare_rows(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        inner: &mut Inner,
        work: Work,
    ) -> Option<Readback> {
        let gpu = self.gpu.clone();
        let device = &gpu.0.device;
        let Work {
            frozen,
            evaluated: work,
            resolved,
            eased,
            segments,
            lengths,
            measured,
            carried,
            travelled,
            expanded,
            ordered,
            sorting,
        } = work;
        let all = [
            &frozen, &work, &resolved, &eased, &segments, &lengths, &measured, &carried, &travelled, &expanded,
            &ordered,
        ];
        if all.iter().all(|marks| marks.is_empty()) && sorting.is_none() {
            return None;
        }
        // Dense marks awaiting their pipelines will use the same scratch. Size it once, even if
        // the narrower mark's pipeline finishes first. Sparse updates grow it to the batch used.
        if !work.is_empty() {
            let largest = self
                .marks
                .iter()
                .filter(|m| m.compiled.is_some() && m.drawing().is_none() && m.pending.blocks.listed().is_none())
                .map(|m| m.live().min(crate::gpu::state::BATCH) * m.width())
                .max();
            if let Some(words) = largest {
                inner.state.reserve(&self.gpu.0.device, words);
            }
        }
        self.start_domains(&work);
        inner.arena.written();
        for (step, marks) in Step::FRAME.into_iter().zip([&travelled, &frozen, &carried, &work, &resolved, &eased]) {
            self.state_rows(encoder, inner, step, marks);
        }
        self.record_lists(encoder, inner, &expanded, [&segments, &lengths], (&ordered, sorting));
        let resources = self.resources.as_mut().expect("frame resources");
        let extent_words = self.marks.len() as u32 * wgsl::EXTENT_WORDS;
        let groups = resources.groups(&gpu.0, inner);
        if !measured.is_empty() {
            use crate::gpu::raster::{At, Raster};
            let mut raster = Raster { device, queue: &gpu.0.queue, pipelines: &mut inner.pipelines, encoder };
            raster.fill(inner.arena.words(), At::new(resources.extents(), 0), extent_words, 0);
            for &i in &measured {
                let shown = &self.marks[i];
                let Some(variant) = MarkVariants::shown(shown, &self.scene).bounds() else { continue };
                let input = crate::gpu::listing::Inputs {
                    pages: inner.arena.words(),
                    lists: resources.lists(),
                    view: &groups.view,
                    mark: &groups.mark,
                    offset: offset(i),
                    path: shown.path(),
                    projection: Projection::of(&self.scene.space),
                    measured: shown.measures_paths(),
                };
                inner.bounds.record(
                    &mut raster,
                    &input,
                    variant,
                    shown.live_instances(),
                    At::new(resources.extents(), i as u32 * wgsl::EXTENT_WORDS),
                );
            }
        }
        let resources = self.resources.as_ref().expect("frame resources");
        (!measured.is_empty()).then(|| {
            Readback::words(&inner.readbacks, device, encoder, resources.extents(), 0, extent_words, &self.waker)
        })
    }

    /// Prepares the fitted domains that marks `work` reduce. Domains computed on the CPU over a
    /// paged table's rows are written. The rest are cleared for the GPU to fit.
    fn start_domains(&mut self, work: &[usize]) {
        let mut fitted: Vec<(usize, Vec<u32>)> = Vec::new();
        for &i in work {
            if self.marks[i].pending.reduce && self.marks[i].fits_data() {
                fitted.push((i, self.data_domains(i)));
            }
        }
        let resources = self.resources.as_mut().expect("created before passes");
        for &i in work {
            let shown = &self.marks[i];
            if !shown.pending.reduce {
                continue;
            }
            if let Some((_, words)) = fitted.iter().find(|(m, _)| *m == i) {
                resources.domains().write_padded(&self.gpu.0.queue, shown.domains * 2, words);
            }
        }
    }

    /// Chooses the marks each raster step covers this frame: freezing, evaluation, endpoint
    /// resolution, easing, segment counting and lengths, measuring with `measure`, comet carry, run
    /// expansion, height order sorting, and writing the elapsed travel of marks whose comets are due.
    /// Only a frame taking `input` sorts heights in the background (see `View::height_orders_due`).
    pub(super) fn work(&mut self, measure: bool, input: bool) -> Work {
        let frozen = (0..self.marks.len()).filter(|&i| self.marks[i].freeze.remap != wgsl::NONE).collect();
        for shown in &mut self.marks {
            // A mark without rows has nothing to evaluate and no endpoints to resolve.
            if shown.held() == 0 && shown.tables.synced() {
                shown.pending = Pending::default();
            }
        }
        let work: Vec<usize> = (0..self.marks.len()).filter(|&i| self.marks[i].block_count > 0).collect();
        let resolved: Vec<usize> = (0..self.marks.len()).filter(|&i| self.marks[i].end_block_count > 0).collect();
        for &i in &work {
            let shown = &mut self.marks[i];
            shown.version += 1;
            if shown.pending.dirty & shown.placing_channels() != 0 {
                shown.place_version += 1;
            }
        }
        // A mark in transition rewrites its shown state when the clock moves and when it evaluates.
        let eased: Vec<usize> = (0..self.marks.len())
            .filter(|&i| {
                let shown = &self.marks[i];
                shown.drawable() && shown.transition.is_some() && (shown.easing || work.contains(&i))
            })
            .collect();
        for shown in &mut self.marks {
            if shown.easing {
                shown.version += 1;
                shown.easing = false;
            }
        }
        let segments = self.segments_due();
        let lengths = self.lengths_due(&segments);
        let measured = (0..self.marks.len())
            .filter(|&i| measure && self.marks[i].drawable() && self.marks[i].measured())
            .collect();
        let flowing = |i: &usize| self.marks[*i].drawable() && self.marks[*i].mark.flows();
        let carried = (0..self.marks.len()).filter(|i| self.marks[*i].freeze.carry && flowing(i)).collect();
        let travelled = (0..self.marks.len()).filter(|&i| self.marks[i].flow_step > 0.0).collect();
        let expanded = self.drawn_rows_due();
        // After the versions above move and the segment lists are stamped.
        let (ordered, sorting) = self.height_orders_due(input);
        Work {
            frozen,
            evaluated: work,
            resolved,
            eased,
            segments,
            lengths,
            measured,
            carried,
            travelled,
            expanded,
            ordered,
            sorting,
        }
    }

    /// Writes the blocks buffer, which each mark's uniform points into. For each mark, it lists the
    /// row blocks it evaluates this frame (every block when a channel changed for every row,
    /// otherwise the changed pages), then the row blocks whose endpoints it resolves. A mark in a
    /// transition that eases only some blocks lists those, and the blocks it freezes, after them.
    pub(super) fn lay_out_blocks(&mut self) {
        let mut words = Vec::new();
        for shown in &mut self.marks {
            let evaluates = shown.drawable() && (shown.pending.evaluates() || !shown.pending.fresh.is_empty());
            let blocks = if evaluates { listed(shown) } else { Vec::new() };
            shown.block = words.len() as u32;
            shown.block_count = blocks.len() as u32;
            // Rows that evaluate while a transition runs write its settled words, so it eases them.
            let every = shown.pending.evaluates() && shown.pending.blocks == Blocks::All;
            if let Some(transition) = shown.transition.as_mut().filter(|_| !blocks.is_empty()) {
                let evaluated: Vec<u32> = blocks.iter().map(|block| block & !wgsl::FRESH).collect();
                let evaluated = if every { Blocks::All } else { Blocks::Listed(evaluated) };
                transition.blocks.merge(&evaluated);
            }
            words.extend(blocks);
            let ends = if shown.drawable() { shown.pending.unresolved.of(shown.live()) } else { Vec::new() };
            shown.end_block = words.len() as u32;
            shown.end_block_count = ends.len() as u32;
            words.extend(ends);
            let held = shown.held();
            let mut list = |blocks: Option<&Blocks>| match blocks.and_then(|b| b.listed().map(|_| b)) {
                Some(blocks) => {
                    let at = words.len() as u32;
                    words.extend(blocks.of(held));
                    at
                }
                None => wgsl::NONE,
            };
            shown.ease_block = list(shown.transition.as_ref().map(|transition| &transition.blocks));
            shown.freeze_block = list(Some(&shown.freeze.blocks));
        }
        let gpu = self.gpu.clone();
        let resources = self.resources.as_mut().expect("created before passes");
        resources.write_blocks(&gpu.0.device, &gpu.0.queue, &words);
    }

    /// The words of mark `i`'s fitted domains, as `lib/reduce.wesl` keeps them, each computed on
    /// the CPU over every row of its paged table. So a domain stays fixed however little of the
    /// table the camera shows. Each is cached by the stamp of its inputs, so a camera move refits
    /// none.
    fn data_domains(&mut self, i: usize) -> Vec<u32> {
        (0..self.marks[i].fitted.len()).flat_map(|d| self.fit_domain(i, d).unwrap_or_default()).collect()
    }

    /// The words of fitted domain `d` of mark `i`, fitted on the CPU and kept until its inputs
    /// change.
    pub(super) fn fit_domain(&mut self, i: usize, d: usize) -> Option<[u32; 2]> {
        let fit = self.domain_on_cpu(i, d, self.marks[i].fitted[d]);
        self.marks[i].fitted[d] = fit;
        fit.map(|(_, words)| words)
    }

    /// Fitted domain `d` of mark `i`, computed on the CPU over every row of its table, as
    /// `lib/reduce.wesl` keeps it, with the stamp of its inputs. `kept` is the last such fit, which
    /// is reused while the stamp holds. `None` while the mark's table is missing.
    fn domain_on_cpu(&self, i: usize, d: usize, kept: Option<(u64, [u32; 2])>) -> Option<(u64, [u32; 2])> {
        let shown = &self.marks[i];
        let program = &shown.compiled.as_ref()?.program;
        let (reads, input) = (program.domains.get(d)?, program.fitted.get(d)?);
        let source = Source::of(shown.mark.style(), &self.snapshots, &self.derived)?;
        let table = source.table;
        let shown_at = |data: &crate::Name| self.derived.tiles.shown(data, self.at);
        let versions: Vec<_> = (0..program.columns.len())
            .filter(|&c| reads.columns & Reads::column(c) != 0)
            .map(|c| {
                let column = &program.columns[c];
                let (data, table) = source.table_of(column, &self.snapshots)?;
                let version = table.field_named(&column.name)?.version();
                Some((table.structure, version, column.sampled.then(|| shown_at(data).to_bits())))
            })
            .collect();
        let stamp = stamp_of((versions, table.structure));
        match kept {
            Some((kept, words)) if kept == stamp => Some((stamp, words)),
            _ => {
                let rows =
                    Rows::new(table, &self.snapshots).at(Some(shown_at(&shown.mark.style().data))).joined_at(&shown_at);
                Some((stamp, fit(&rows, input)))
            }
        }
    }

    /// Which marks this frame's passes draw: every mark when it starts from no still, or where depth
    /// varies, replays depth for a probe (`replays`). Else those after the cut it starts from, the
    /// mark whose comets it draws over the still, and when it draws the still (`made`), the marks
    /// before the cut. While the camera is unplaced, it draws none.
    fn drawn_marks(&self, from: Option<Cut>, made: Option<Cut>, replays: bool) -> Vec<bool> {
        let count = self.marks.len();
        let mut drawn = vec![!self.unplaced() && (from.is_none() || replays); count];
        if let Some(cut) = from {
            drawn[cut.rows.min(count)..].fill(true);
            if let Some(comets) = cut.comets {
                drawn[comets] = true;
            }
        }
        if let Some(cut) = made {
            let opaque = if cut.opaque && self.layered() { count } else { cut.rows };
            drawn[..opaque.max(cut.rows).min(count)].fill(true);
        }
        drawn
    }

    /// Writes where each segment the frame's draws draw lies on screen (see `lib/screen.wesl`):
    /// those of every recorded stroke mark in `drawn`, then those of the rows each one's focus
    /// lights, where the lit draw draws them, each mark's records after the last's. Then counts the
    /// comet slots due from the records (see [`View::count_comets`]). Returns where each mark's
    /// records start, for its draws and for its lit draw, which number their instances from there.
    fn place(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        inner: &mut Inner,
        drawn: &[bool],
        demand: &[StrokeDemand],
    ) -> ([Vec<Option<u32>>; 2], Vec<StrokeRead>) {
        let gpu = self.gpu.clone();
        let device = &gpu.0.device;
        let lights = !self.unplaced() && self.can_use(Stage::Lit);
        let mut records = 0;
        let placed: [Vec<Option<(u32, u32, Variant)>>; 2] = [false, true].map(|lit| {
            (self.marks.iter().zip(drawn))
                .map(|(shown, &drawn)| {
                    let variant = MarkVariants::shown(shown, &self.scene).screen()?;
                    let (count, drawn) = if lit {
                        (shown.lit.rows * shown.lit.pieces, lights && shown.drawable() && shown.lit.rows > 0)
                    } else {
                        (shown.counted_instances(shown.instances()), drawn && shown.compiled.is_some())
                    };
                    drawn.then(|| {
                        records += count;
                        (records - count, count, variant)
                    })
                })
                .collect()
        });
        let mut extra = Vec::new();
        let (reads, spans) = self.query_spans(demand, &placed[0], records * 2, &mut extra);
        let page_bytes = (inner.budget.bytes / 16).clamp(1, 1 << 20) as u32;
        let page_bytes = 1 << page_bytes.ilog2();
        inner.screen.fit(device, records, spans);
        // Focus changes which rows are addressed, so their records are always written again.
        #[cfg(target_arch = "wasm32")]
        let key = placed[1].iter().all(Option::is_none).then(|| {
            stamp_of((
                self.id,
                self.still.placement_version,
                self.still.view(),
                self.comets_shown > 0.0,
                inner.screen.generation,
                &placed,
                &extra,
            ))
        });
        #[cfg(target_arch = "wasm32")]
        let before = crate::gpu::gl::PlacementCache::begin(encoder);
        let resources = self.resources.as_mut().expect("created before passes");
        let groups = resources.groups(&gpu.0, inner);
        let Inner { screen, pipelines, arena, scratch, .. } = inner;
        let mut raster = crate::gpu::raster::Raster { device, queue: &gpu.0.queue, pipelines, encoder };
        // Projected points, a page of them at a time.
        let mut projected = scratch.take(device, u64::from(page_bytes / 4).max(512));
        let paint = [wgsl::PLACE_ROWS, wgsl::PLACE_LIT].into_iter().zip(&placed).flat_map(|(mode, list)| {
            list.iter().enumerate().filter_map(move |(i, p)| {
                p.map(|(first, count, variant)| Placement { mark: i, range: [0, count, first], mode, variant })
            })
        });
        for Placement { mark: i, range, mode, variant } in paint.chain(extra) {
            if range[1] == 0 || !self.marks[i].drawable() {
                continue;
            }
            let input = crate::gpu::listing::Inputs {
                pages: arena.words(),
                lists: resources.lists(),
                view: &groups.view,
                mark: &groups.mark,
                offset: offset(i),
                path: self.marks[i].path(),
                projection: Projection::of(&self.scene.space),
                measured: self.marks[i].measures_paths(),
            };
            screen.place(&mut raster, &input, variant, range, mode, (&mut projected, page_bytes));
        }
        scratch.give(projected);
        #[cfg(target_arch = "wasm32")]
        screen.cache.end(encoder, before, key);
        let firsts = placed.map(|list| list.iter().map(|p| p.map(|(first, ..)| first)).collect::<Vec<_>>());
        self.count_comets(encoder, inner, drawn, &firsts[0]);
        (firsts, reads)
    }

    /// Resolve each query against paint records or reserve its exact centerline after them.
    fn query_spans(
        &self,
        demand: &[StrokeDemand],
        painted: &[Option<(u32, u32, Variant)>],
        base: u32,
        extra: &mut Vec<Placement>,
    ) -> (Vec<StrokeRead>, u32) {
        let mut spans = 0;
        let reads = self
            .marks
            .iter()
            .zip(demand)
            .enumerate()
            .map(|(i, (m, need))| {
                if matches!(need, StrokeDemand::None)
                    || m.kind().primitive() != Primitive::Strokes
                    || m.path() == wgsl::PATH_TRACE
                    || !m.drawable()
                {
                    return StrokeRead::Empty;
                }
                // Only displaced bends and geodesics need a different centerline for picking.
                if let Some((first, _, _)) = painted[i]
                    && !(m.laned() && (m.path() == wgsl::PATH_BENDS || m.geodesic))
                {
                    return StrokeRead::Paint(first);
                }
                let first = base + spans;
                let (start, count, mode, read) = match *need {
                    StrokeDemand::Segments => {
                        (0, m.counted_instances(m.instances()), wgsl::PLACE_SPANS, StrokeRead::Segments(first))
                    }
                    StrokeDemand::Anchors => (0, m.rows, wgsl::PLACE_ANCHORS, StrokeRead::Anchors(first)),
                    StrokeDemand::One(row) => (row, 1, wgsl::PLACE_ANCHORS, StrokeRead::One(first)),
                    StrokeDemand::None => unreachable!(),
                };
                spans += count;
                extra.push(Placement {
                    mark: i,
                    range: [start, count, first],
                    mode,
                    variant: MarkVariants::shown(m, &self.scene).screen().expect("recorded stroke"),
                });
                read
            })
            .collect();
        (reads, spans)
    }

    /// Counts again, from the records [`View::place`] just wrote, the comet slots due (see
    /// `View::comet_slots_due`) of the marks `drawn`, whose records start at `firsts`, and reads back
    /// how many each counted where more than the marks' drawing changed.
    fn count_comets(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        inner: &mut Inner,
        drawn: &[bool],
        firsts: &[Option<u32>],
    ) {
        let due = self.comet_slots_due(drawn, firsts, self.still.view());
        if due.is_empty() {
            return;
        }
        let gpu = self.gpu.clone();
        let device = &gpu.0.device;
        let count = self.marks.len();
        let resources = self.resources.as_mut().expect("created before passes");
        for &(i, ..) in &due {
            let list = self.marks[i].comets.list.expect("comet slots");
            resources.lists().write(&gpu.0.queue, list.header, &list.header_words());
        }
        let groups = resources.groups(&gpu.0, inner);
        let Inner { screen, pipelines, arena, listing, scratch, .. } = &mut *inner;
        let mut raster = crate::gpu::raster::Raster { device, queue: &gpu.0.queue, pipelines, encoder };
        for &(i, first, _) in &due {
            let shown = &self.marks[i];
            let list = shown.comets.list.expect("comet slots");
            // The copy of the mark's uniform for its comets draw says where its slots lie.
            let input = crate::gpu::listing::Inputs {
                pages: arena.words(),
                lists: resources.lists(),
                view: &groups.view,
                mark: &groups.mark,
                offset: offset(wgsl::DRAW_COMETS as usize * count + i),
                path: shown.path(),
                projection: Projection::of(&self.scene.space),
                measured: shown.measures_paths(),
            };
            let regions = [list.counts, list.entries];
            listing.comet_slots(&mut raster, scratch, &input, (screen, first), [list.items, list.kept], regions);
        }
        let read: Vec<usize> = due.iter().filter(|&&(.., read)| read).map(|&(i, ..)| i).collect();
        self.comet_slots_found(encoder, inner, &read);
    }

    pub(super) fn prepare_frame(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        inner: &mut Inner,
        frame: &Frame<'_>,
        depth: Option<super::camera::Area>,
        demand: &[StrokeDemand],
    ) -> PreparedFrame {
        let gpu = self.gpu.clone();
        let device = &gpu.0.device;
        let plan = Samples::new(&self.scene, self.samples(frame.pixel_ratio));
        let (unplaced, layered) = (self.unplaced(), self.layered());
        // A still can only keep the entire resolved background. Record the cut actually used
        // so a full redraw also invalidates any depth held by the previous still.
        self.still.from = self.still.from.filter(|cut| !unplaced && cut.rows >= plan.areas);
        let from = self.still.from;
        let held = self.still.held();
        let resources = self.resources.as_mut().expect("created before passes");
        let read = depth.map(|area| scissor(area, frame));
        let (color, ground_depth, depth) = resources.targets(device, frame.size, frame.format, plan);
        let still = resources.still(device, from.is_some() || held.is_some());
        let pick_targets = read.filter(|_| resources.samples() > 1).map(|read| (resources.pick_targets(device), read));
        // The still is drawn first when it does not hold the cut yet.
        let made = from.filter(|&cut| still.as_ref().is_some_and(|(_, fresh)| *fresh || held != Some(cut)));
        let (firsts, reads) =
            self.place(encoder, inner, &self.drawn_marks(from, made, pick_targets.is_some() && layered), demand);
        PreparedFrame {
            color,
            ground_depth,
            plan,
            depth,
            still,
            from,
            made,
            keep_depth: read.is_some(),
            pick_targets,
            firsts,
            reads,
        }
    }

    /// The scissor rectangle a plot that draws nothing ahead draws its marks within: where marks
    /// draw, up to the shown coordinate. Empty while the coordinate lies before the range. `None`
    /// on any other plot, or while the view shows no coordinate.
    fn drawn_until(&self, frame: &Frame<'_>) -> Option<[u32; 4]> {
        let across = self.drawn_to()?;
        let [w, h] = self.size;
        let area = self.drawn_area().unwrap_or([0.0, 0.0, w, h]);
        Some(scissor([area[0], area[1], across.clamp(area[0], area[2]), area[3]], frame))
    }

    /// Records the main render pass, counting draws in `drawn`: the backdrop, every drawable mark
    /// in scene order with its comets, and the lit rows. Once the text pipelines are ready, it also
    /// builds the distance fields of text set this frame, and draws the labels and the overlay's
    /// `[under, sprites]` sprites, the first `under` before the marks. `depth` is the area where
    /// a probe or query of this frame reads depth, if any does: depth is then stored, and where the
    /// frame multisamples, drawn again over that area at one sample a pixel, which WebGL2 can
    /// read. A frame that starts from the still draws it, then the marks after its cut, each with
    /// its comets. When the still does not hold that cut yet, the frame draws it first, in a pass
    /// of its own (see `View::choose_still`). Before any pass, it places the stroke and point marks
    /// they draw on screen (see [`View::place`]). While the camera is unplaced, it only clears.
    pub(super) fn draw(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        inner: &mut Inner,
        drawn: &mut Drawn,
        frame: &Frame<'_>,
        [under, sprites]: [u32; 2],
        prepared: &PreparedFrame,
    ) {
        let gpu = self.gpu.clone();
        let device = &gpu.0.device;
        let texts = self.can_use(Stage::Text);
        if texts {
            let Inner { atlas, pipelines, .. } = &mut *inner;
            atlas.lay(device, &gpu.0.queue, encoder, pipelines);
        }
        let background =
            if self.signal.transparent() { [0.0; 4] } else { self.scene.theme.background.to_array().map(f64::from) };
        let clip = self.drawn_area().map(|area| scissor(area, frame)).filter(|s| s[2] > 0 && s[3] > 0);
        // A plot whose marks all lie ahead draws its ground alone.
        let until = self.drawn_until(frame);
        let hidden = until.is_some_and(|[_, _, w, h]| w == 0 || h == 0);
        let Samples { ground: ground_samples, marks: samples, areas } = prepared.plan;
        let (unplaced, layered) = (self.unplaced(), self.layered());
        let PreparedFrame { still, pick_targets, firsts, from, made, keep_depth, .. } = prepared;
        let (from, made) = (*from, *made);
        let marker_uniforms = self.marker_uniforms();
        let slates = self.slate_shows(inner);
        let lit = self.can_use(Stage::Lit);
        let resources = self.resources.as_mut().expect("created before passes");
        let groups = resources.groups(&gpu.0, inner);
        let passes: Vec<(Shader, wgpu::BindGroup)> = pass_shaders(&self.marks, &self.scene, still.is_some())
            .into_iter()
            .map(|shader| (shader, resources.pass(device, inner, shader)))
            .collect();
        let marks = Marks {
            scene: &self.scene,
            device,
            format: frame.format,
            samples,
            areas,
            groups: &groups,
            passes: &passes,
            count: self.marks.len(),
            layered,
            firsts,
            markers: &marker_uniforms,
            slates: &slates,
            under,
            clip,
            until,
        };
        // Until a fit places the camera, the replayed depth only clears.
        if let Some((targets, read)) = pick_targets {
            let read = if unplaced { [0; 4] } else { *read };
            marks.replay(encoder, targets, read, clip, drawn, inner, &self.marks);
        }
        let count = self.marks.len();
        let comets = self.comets_shown > 0.0;
        // The still holds what its cut's frames draw first, with its depth: the first frame from a cut
        // draws it in a pass of its own. Until a fit places the camera, frames show only the
        // background.
        // Resolve directly into the destination. A cached still already contains the ground.
        let mut clear = Some(background);
        if let Some(depth) = &prepared.ground_depth
            && !unplaced
            && (from.is_none() || made.is_some())
        {
            let target = if made.is_some() { &still.as_ref().expect("making a still").0 } else { frame.target };
            let color = prepared.color.as_ref().expect("multisampled ground");
            let mut pass = main_pass(encoder, color, Some(target), depth, clear.take(), depth_ops(false, false));
            let ground = Marks { samples: ground_samples, areas: 0, ..marks };
            ground.start(&mut pass, drawn, inner, &self.marks, [areas, areas], false);
        }
        if let (Some(cut), Some((still, _))) = (made, still) {
            let mut pass = prepared.pass(encoder, still, clear, depth_ops(false, true));
            clear = Some(background);
            // The still holds no comets: frames draw those over it.
            let rows = [if cut.opaque { count } else { cut.rows }, cut.rows];
            // The still holds its marks whole, however far the frames after it draw them.
            Marks { until: None, ..marks }.start(&mut pass, drawn, inner, &self.marks, rows, false);
        }
        self.still.drew(made);
        // A still holding every opaque pixel keeps its depth for the frames after it, as it does for
        // probes.
        let keeps = from.is_some_and(|cut| cut.opaque);
        let mut pass = prepared.pass(encoder, frame.target, clear, depth_ops(keeps, keeps || *keep_depth));
        if unplaced {
            return;
        }
        match from {
            _ if hidden => marks.ground(&mut pass, drawn, inner),
            Some(cut) => marks.over_still(&mut pass, drawn, inner, &self.marks, cut, comets),
            None => marks.start(&mut pass, drawn, inner, &self.marks, [count, count], comets),
        }
        // Lit rows draw again, glowing, over every mark but labels, and where depth varies, over all
        // but the opaque rows nearer than them. They draw once their pipelines have compiled.
        if lit && !hidden {
            marks.lit(&mut pass, drawn, inner, &self.marks);
        }
        if texts && !hidden {
            self.draw_labels(&mut pass, drawn, inner, frame.format, samples, &groups, marks.group(Shader::Glyphs));
        }
        if clip.is_some() || until.is_some() {
            pass.set_scissor_rect(0, 0, frame.size[0], frame.size[1]);
        }
        if sprites > under {
            marks.overlay(&mut pass, drawn, inner, under..sprites);
        }
    }

    /// Reduce candidate priorities on the GPU, then describe the selected row and depth.
    pub(super) fn probe(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        inner: &mut Inner,
        probe: &super::probe::Probe,
        reads: &[StrokeRead],
    ) -> Readback {
        let around = match probe {
            super::probe::Probe::Hover(point) => Some((*point, self.probe_radius())),
            super::probe::Probe::Step(_) => None,
        };
        let reached: Vec<_> = (0..self.marks.len()).map(|i| self.reached(i, around)).collect();
        let gpu = self.gpu.clone();
        let device = &gpu.0.device;
        let resources = self.resources.as_mut().expect("created before probes");
        let groups = resources.groups(&gpu.0, inner);
        let input = |i: usize| crate::gpu::probing::ProbeInputs {
            geometry: crate::gpu::listing::Inputs {
                pages: inner.arena.words(),
                lists: resources.lists(),
                view: &groups.view,
                mark: &groups.mark,
                offset: offset(i),
                path: self.marks[i].path(),
                projection: Projection::of(&self.scene.space),
                measured: self.marks[i].measures_paths(),
            },
            screen: &inner.screen,
            strokes: reads[i],
            depth: resources.pick_depth(),
            output: resources.probe(),
            variant: MarkVariants::shown(&self.marks[i], &self.scene).probe(Shader::Probe),
        };
        let mut raster =
            crate::gpu::raster::Raster { device, queue: &gpu.0.queue, pipelines: &mut inner.pipelines, encoder };
        inner.probing.begin(&mut raster, self.marks.len() as u32);
        for (i, _) in self.marks.iter().enumerate().filter(|(_, m)| m.probed()) {
            let (reach, count) = reached[i];
            inner.probing.nearest(&mut raster, &mut inner.scratch, &input(i), count, i as u32, reach);
        }
        if let Some(i) = self.marks.iter().position(super::marks::Shown::drawable) {
            inner.probing.finish(&mut raster, &input(i), self.marks.len() as u32);
        } else {
            let mut reset = [0_u32; wgsl::PROBE_WORDS as usize];
            reset[wgsl::PROBE_MARK as usize] = wgsl::NONE;
            resources.probe().write(&gpu.0.queue, 0, &reset);
        }
        Readback::words(&inner.readbacks, device, encoder, resources.probe(), 0, wgsl::PROBE_WORDS, &self.waker)
    }

    /// Records a query of `kind` over `marks`, each with its room and where its results go. A
    /// query `around` a point within a radius covers only the instances that can reach it.
    pub(super) fn probe_pass(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        inner: &mut Inner,
        kind: super::query::Kind,
        marks: &[(usize, u32, u32)],
        around: Option<([f32; 2], f32)>,
        reads: &[StrokeRead],
    ) {
        let reached: Vec<_> = marks.iter().map(|&(i, ..)| self.reached(i, around)).collect();
        let gpu = self.gpu.clone();
        let device = &gpu.0.device;
        let resources = self.resources.as_mut().expect("created before queries");
        if resources.samples() > 1 {
            resources.pick_targets(device);
        }
        let groups = resources.groups(&gpu.0, inner);
        let mut raster =
            crate::gpu::raster::Raster { device, queue: &gpu.0.queue, pipelines: &mut inner.pipelines, encoder };
        for (&(i, room, at), &(reach, reached)) in marks.iter().zip(&reached) {
            let shown = &self.marks[i];
            let input = crate::gpu::probing::ProbeInputs {
                geometry: crate::gpu::listing::Inputs {
                    pages: inner.arena.words(),
                    lists: resources.lists(),
                    view: &groups.view,
                    mark: &groups.mark,
                    offset: offset(i),
                    path: shown.path(),
                    projection: Projection::of(&self.scene.space),
                    measured: shown.measures_paths(),
                },
                screen: &inner.screen,
                strokes: reads[i],
                depth: resources.pick_depth(),
                output: resources.probe(),
                variant: MarkVariants::shown(shown, &self.scene).probe(Shader::Probe),
            };
            let instances = shown.counted_instances(shown.live_instances());
            match kind {
                super::query::Kind::Hits => {
                    inner.probing.hits(&mut raster, &mut inner.scratch, &input, [reached, room, at], reach);
                }
                super::query::Kind::Boxed => {
                    inner.probing.boxed(&mut raster, &mut inner.scratch, &input, instances, shown.live(), at);
                }
                super::query::Kind::Locate => inner.probing.locate(&mut raster, &input),
            }
        }
    }
}
