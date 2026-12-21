//! GPU picking and queries share one geometry program. Hover reduces priority records; queries
//! scan occupancy flags and materialize only the retained hits. The same program locates a row
//! or tests box membership. A small scatter pass combines box hits into row flags and bitsets.
use super::{
    listing::Inputs,
    pipelines::Variant,
    raster::{At, Draw, Raster, Render, Scan, Shared},
    reduce::Maximum,
    retired::Retired,
    scratch::Scratch,
    words::{LAYER_WORDS, Words},
};
use crate::shader::{HIT_WORDS, PROBE_LOCATE_X, PROBE_WORDS, Shader, WordStep};

pub(crate) struct ProbeInputs<'a> {
    pub(crate) geometry: Inputs<'a>,
    pub(crate) screen: &'a super::screen::Screen,
    pub(crate) strokes: super::screen::StrokeRead,
    pub(crate) depth: &'a wgpu::TextureView,
    pub(crate) output: &'a Words,
    pub(crate) variant: Variant,
}

/// What a frame's probes keep between passes: each mark's winner and its details. Every
/// per-instance record is in borrowed scratch (see [`Scratch`]).
pub(crate) struct Probing {
    winners: Words,
    winner: Words,
    details: Words,
    maximum: Maximum,
    scan: Scan,
}

impl Probing {
    pub(crate) fn new(device: &wgpu::Device, retired: &Retired) -> Self {
        let words = |name| Words::new(device, retired, name);
        Self {
            winners: words("latkit probe winners"),
            winner: words("latkit probe winner"),
            details: words("latkit probe details"),
            maximum: Maximum::new(device, retired),
            scan: Scan::default(),
        }
    }

    pub(crate) fn begin(&mut self, raster: &mut Raster<'_>, marks: u32) {
        let marks = marks.max(1);
        self.winners.ensure(raster.device, u64::from(marks) * 4);
        self.details.ensure(raster.device, u64::from(marks * HIT_WORDS));
        raster.fill(&self.winner, At::new(&self.winners, 0), marks * 4, 0);
        raster.fill(&self.winner, At::new(&self.details, 0), marks * HIT_WORDS, 0);
    }

    /// Finds the instance of mark `mark` nearest the probe among its first `count`, or with a
    /// `reach` of `[first, span]`, among each row's segments from `first`, `span` of them.
    pub(crate) fn nearest(
        &mut self,
        raster: &mut Raster<'_>,
        scratch: &mut Scratch,
        input: &ProbeInputs<'_>,
        count: u32,
        mark: u32,
        reach: [u32; 2],
    ) {
        let first = scratch.take(raster.device, u64::from(count.max(1)) * 4);
        let packed = scratch.take(raster.device, u64::from(HIT_WORDS));
        geometry(
            raster,
            input,
            input.variant.entry("probe"),
            [&self.winner, &self.details],
            &first,
            WordStep { value: mark, reach, ..WordStep::of(count) },
            count * 4,
        );
        self.maximum.greatest(raster, At::new(&first, 0), At::new(&self.winners, mark * 4), count);
        geometry(
            raster,
            input,
            input.variant.entry("probe"),
            [&self.winners, &self.details],
            &packed,
            WordStep { source: mark * 4, other: 1, reach, ..WordStep::of(count) },
            HIT_WORDS,
        );
        packed.copy_to(raster.encoder, 0, &self.details, mark * HIT_WORDS, HIT_WORDS);
        for store in [first, packed] {
            scratch.give(store);
        }
    }

    pub(crate) fn finish(&mut self, raster: &mut Raster<'_>, input: &ProbeInputs<'_>, marks: u32) {
        self.maximum.greatest(raster, At::new(&self.winners, 0), At::new(&self.winner, 0), marks.max(1));
        geometry(
            raster,
            input,
            input.variant.entry("finish"),
            [&self.winner, &self.details],
            input.output,
            WordStep::of(marks),
            PROBE_WORDS,
        );
    }

    pub(crate) fn locate(&mut self, raster: &mut Raster<'_>, input: &ProbeInputs<'_>) {
        geometry(
            raster,
            input,
            input.variant.entry("probe"),
            [&self.winner, &self.details],
            input.output,
            WordStep { destination: PROBE_LOCATE_X, other: 4, ..WordStep::of(1) },
            4,
        );
    }

    /// Keeps up to `room` of the instances within the query's radius, at `destination`, among the
    /// first `count`, or with a `reach` (see [`nearest`](Probing::nearest)), among those it reaches.
    pub(crate) fn hits(
        &mut self,
        raster: &mut Raster<'_>,
        scratch: &mut Scratch,
        input: &ProbeInputs<'_>,
        [count, room, destination]: [u32; 3],
        reach: [u32; 2],
    ) {
        let mut take = |words: u32| scratch.take(raster.device, u64::from(words));
        let first = take(count.max(1) * 4);
        let counts = take(count.next_multiple_of(4).max(4));
        let prefix = take((count + 1).next_multiple_of(4));
        let packed = take(4 + room * HIT_WORDS);
        geometry(
            raster,
            input,
            input.variant.entry("probe"),
            [&self.winner, &self.details],
            &first,
            WordStep { other: 2, reach, ..WordStep::of(count) },
            count * 4,
        );
        pack(raster, "counts", &first, &counts, WordStep::of(count), count.next_multiple_of(4));
        self.scan.record(raster, At::new(&counts, 0), At::new(&prefix, 0), count);
        geometry(
            raster,
            input,
            input.variant.entry("probe"),
            [&prefix, &self.details],
            &packed,
            WordStep { other: 3, value: room, reach, ..WordStep::of(count) },
            4 + room * HIT_WORDS,
        );
        packed.copy_to(raster.encoder, 0, input.output, destination, 4 + room * HIT_WORDS);
        for store in [first, counts, prefix, packed] {
            scratch.give(store);
        }
    }

    pub(crate) fn boxed(
        &mut self,
        raster: &mut Raster<'_>,
        scratch: &mut Scratch,
        input: &ProbeInputs<'_>,
        count: u32,
        rows: u32,
        destination: u32,
    ) {
        let first = scratch.take(raster.device, u64::from(count.max(1)) * 4);
        let counts = scratch.take(raster.device, u64::from(rows.max(1)) * 4);
        geometry(
            raster,
            input,
            input.variant.entry("probe"),
            [&self.winner, &self.details],
            &first,
            WordStep { other: 5, ..WordStep::of(count) },
            count * 4,
        );
        let variant = Variant::raster(Shader::Boxed, "boxed_row");
        for layer in 0..(rows.max(1) * 4).div_ceil(LAYER_WORDS) {
            raster.draw(Draw {
                variant,
                shared: None,
                uniform: 19,
                step: WordStep {
                    layer,
                    size: [counts.texture().width(), counts.texture().height()],
                    ..WordStep::of(count)
                },
                bindings: &[wgpu::BindGroupEntry { binding: 18, resource: first.binding() }],
                target: &counts.attachment(layer),
                vertices: 1,
                instances: count,
                clear: true,
            });
        }
        let words = rows.div_ceil(32).next_multiple_of(4);
        let packed = scratch.take(raster.device, u64::from(words.max(4)));
        pack(raster, "boxed", &counts, &packed, WordStep::of(rows), words);
        packed.copy_to(raster.encoder, 0, input.output, destination, words);
        for store in [first, counts, packed] {
            scratch.give(store);
        }
    }
}

fn shared<'a>(input: &'a ProbeInputs<'a>) -> Shared<'a> {
    Shared { view: input.geometry.view, mark: input.geometry.mark, offset: input.geometry.offset }
}
fn bindings<'a>(input: &'a ProbeInputs<'a>, source: &'a Words, details: &'a Words) -> [wgpu::BindGroupEntry<'a>; 6] {
    [
        wgpu::BindGroupEntry { binding: 0, resource: input.geometry.pages.binding() },
        wgpu::BindGroupEntry { binding: 9, resource: input.geometry.lists.binding() },
        wgpu::BindGroupEntry { binding: 11, resource: input.screen.binding() },
        wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(input.depth) },
        wgpu::BindGroupEntry { binding: 18, resource: source.binding() },
        wgpu::BindGroupEntry { binding: 20, resource: details.binding() },
    ]
}
fn geometry(
    raster: &mut Raster<'_>,
    input: &ProbeInputs<'_>,
    variant: Variant,
    [source, details]: [&Words; 2],
    output: &Words,
    mut step: WordStep,
    words: u32,
) {
    (step.record_first, step.record_kind) = input.strokes.address();
    raster.render(Render {
        variant,
        shared: Some(shared(input)),
        bindings: &bindings(input, source, details),
        uniform: 19,
        step,
        output,
        words,
    });
}
fn pack(raster: &mut Raster<'_>, entry: &'static str, first: &Words, output: &Words, step: WordStep, words: u32) {
    raster.render(Render {
        variant: Variant::raster(Shader::QueryPack, entry),
        shared: None,
        uniform: 19,
        step,
        bindings: &[wgpu::BindGroupEntry { binding: 18, resource: first.binding() }],
        output,
        words,
    });
}
