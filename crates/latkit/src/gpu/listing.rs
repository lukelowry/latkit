//! Segment lists, drawn-row expansion, and height ordering, in borrowed scratch (see
//! [`Scratch`]), and a height order sorted a few passes a frame, which holds its scratch until it
//! lands.
use super::{
    order::{Order, Sorting},
    pipelines::{Projection, Variant},
    raster::{At, Lengths, Raster, Render, Scan, Shared},
    retired::Retired,
    scratch::Scratch,
    words::Words,
};
use crate::shader::{Shader, WordStep};

pub(crate) struct Inputs<'a> {
    pub(crate) pages: &'a Words,
    pub(crate) lists: &'a Words,
    pub(crate) view: &'a wgpu::BindGroup,
    pub(crate) mark: &'a wgpu::BindGroup,
    pub(crate) offset: u32,
    pub(crate) path: u32,
    pub(crate) projection: Projection,
    pub(crate) measured: bool,
}

/// A segment list's input size and reserved output regions.
#[derive(Clone, Copy)]
pub(crate) struct Segments {
    pub(crate) items: u32,
    pub(crate) kept: u32,
    pub(crate) counts: u32,
    pub(crate) destination: u32,
    pub(crate) areas: bool,
}

pub(crate) struct Listing {
    /// Bound where a pass reads no source.
    unused: Words,
    scan: Scan,
    lengths: Lengths,
    order: Order,
}

impl Listing {
    pub(crate) fn new(device: &wgpu::Device, retired: &Retired) -> Listing {
        Self {
            unused: Words::new(device, retired, "latkit no list source"),
            scan: Scan::default(),
            lengths: Lengths::default(),
            order: Order::default(),
        }
    }

    pub(crate) fn expand(
        &mut self,
        raster: &mut Raster<'_>,
        scratch: &mut Scratch,
        input: &Inputs<'_>,
        count: u32,
        destination: u32,
    ) {
        let words = count.next_multiple_of(4);
        let work = scratch.take(raster.device, u64::from(words));
        render(raster, input, "expand_runs", &self.unused, &work, count, words);
        work.copy_to(raster.encoder, 0, input.lists, destination, words);
        scratch.give(work);
    }

    pub(crate) fn segments(
        &mut self,
        raster: &mut Raster<'_>,
        scratch: &mut Scratch,
        input: &Inputs<'_>,
        plan: Segments,
    ) {
        let Segments { items, kept, counts, destination, areas } = plan;
        let measured = if input.measured { kept * 4 } else { 0 };
        let words = (kept * 2).next_multiple_of(4);
        let mut take = |words: u32| scratch.take(raster.device, u64::from(words));
        let work = take(measured.max(items * 4));
        let scanned = take(measured.max((items + 1).next_multiple_of(4)));
        let packed = take(words.max(items.next_multiple_of(4)));
        render(raster, input, "count_segments", &scanned, &work, items, items * 4);
        render(raster, input, "pack_counts", &work, &packed, items, items.next_multiple_of(4));
        self.scan.record(raster, At::new(&packed, 0), At::new(&scanned, 0), items);
        scanned.copy_to(raster.encoder, 0, input.lists, counts, (items + 1).next_multiple_of(4));
        if input.measured {
            self.lengths_along(raster, input, [&work, &scanned, &packed], kept);
        } else {
            let entry = if areas { "area_segments" } else { "segments_unmeasured" };
            render(raster, input, entry, &scanned, &packed, kept, words);
        }
        packed.copy_to(raster.encoder, 0, input.lists, destination, words);
        for store in [work, scanned, packed] {
            scratch.give(store);
        }
    }

    /// Measures again the distance along of each of a built segment list's `kept` entries, and
    /// writes the entries at `destination`, without counting the list again.
    pub(crate) fn measure(
        &mut self,
        raster: &mut Raster<'_>,
        scratch: &mut Scratch,
        input: &Inputs<'_>,
        kept: u32,
        destination: u32,
    ) {
        let words = (kept * 2).next_multiple_of(4);
        let [work, scanned] = [0; 2].map(|_| scratch.take(raster.device, u64::from(kept) * 4));
        let packed = scratch.take(raster.device, u64::from(words));
        self.lengths_along(raster, input, [&work, &scanned, &packed], kept);
        packed.copy_to(raster.encoder, 0, input.lists, destination, words);
        for store in [work, scanned, packed] {
            scratch.give(store);
        }
    }

    /// Writes `kept` entries into `packed`: each segment's row and the distance along its row's path
    /// where it ends, the sum of its length and those of the segments before it.
    fn lengths_along(
        &mut self,
        raster: &mut Raster<'_>,
        input: &Inputs<'_>,
        [work, scanned, packed]: [&Words; 3],
        kept: u32,
    ) {
        render(raster, input, "segments", scanned, work, kept, kept * 4);
        self.lengths.record(raster, At::new(work, 0), At::new(scanned, 0), kept);
        render(raster, input, "pack_segments", scanned, packed, kept, (kept * 2).next_multiple_of(4));
    }

    /// Counts the comet slots of the `items` segments whose records start at record `first` in
    /// `screen`, scans the counts into where each segment's slots start, at `counts`, and writes
    /// the `kept` slots at `destination` (see `raster/comets.wesl`). `input` binds the copy of the
    /// mark's uniform that says where its slots lie.
    pub(crate) fn comet_slots(
        &mut self,
        raster: &mut Raster<'_>,
        scratch: &mut Scratch,
        input: &Inputs<'_>,
        (screen, first): (&super::screen::Screen, u32),
        [items, kept]: [u32; 2],
        [counts, destination]: [u32; 2],
    ) {
        let words = (kept * 2).next_multiple_of(4);
        let packed = scratch.take(raster.device, u64::from(words.max(items.next_multiple_of(4))));
        let scanned = scratch.take(raster.device, u64::from((items + 1).next_multiple_of(4)));
        let render = |raster: &mut Raster<'_>, entry: &'static str, output: &Words, count: u32, words: u32| {
            raster.render(Render {
                variant: Variant::raster(Shader::Comets, entry),
                shared: Some(Shared { view: input.view, mark: input.mark, offset: input.offset }),
                bindings: &[
                    wgpu::BindGroupEntry { binding: 0, resource: input.pages.binding() },
                    wgpu::BindGroupEntry { binding: 9, resource: input.lists.binding() },
                    wgpu::BindGroupEntry { binding: 11, resource: screen.binding() },
                ],
                uniform: 19,
                step: WordStep { source: first, ..WordStep::of(count) },
                output,
                words,
            });
        };
        render(raster, "count_slots", &packed, items, items.next_multiple_of(4));
        self.scan.record(raster, At::new(&packed, 0), At::new(&scanned, 0), items);
        scanned.copy_to(raster.encoder, 0, input.lists, counts, (items + 1).next_multiple_of(4));
        render(raster, "slots", &packed, kept, words);
        packed.copy_to(raster.encoder, 0, input.lists, destination, words);
        for store in [packed, scanned] {
            scratch.give(store);
        }
    }

    /// Writes the order the mark's first `count` instances draw in, lowest first, at `destination`
    /// in the lists buffer. It borrows scratch with room for the list's `kept` instances, so a
    /// count that changes between sorts borrows the same stores.
    pub(crate) fn order(
        &mut self,
        raster: &mut Raster<'_>,
        scratch: &mut Scratch,
        input: &Inputs<'_>,
        (count, kept): (u32, u32),
        destination: u32,
    ) {
        let [keys, sorted] = [0; 2].map(|_| scratch.take(raster.device, u64::from(kept) * 4));
        let packed = scratch.take(raster.device, u64::from(kept.next_multiple_of(4)));
        render(raster, input, "height_keys", &sorted, &keys, count, count * 4);
        let sides = (At::new(&keys, 0), At::new(&sorted, 0));
        self.order.record(raster, scratch, sides, (count, kept), crate::shader::HEIGHT_BITS);
        render(raster, input, "pack_order", &sorted, &packed, count, count.next_multiple_of(4));
        packed.copy_to(raster.encoder, 0, input.lists, destination, count.next_multiple_of(4));
        for store in [keys, sorted, packed] {
            scratch.give(store);
        }
    }
}

/// A height order sorted a few passes a frame, one mark's at a time, in scratch it holds from
/// when it begins until it lands or ends, so the passes other lists run between its frames leave
/// it be: each instance keyed by its height when the sort began, the order they land in, and the
/// sort's own scratch.
pub(crate) struct Background {
    keys: Words,
    sorted: Words,
    sorting: Sorting,
}

impl Background {
    /// Keys the first `count` instances of the mark `input` draws by their heights now, and starts
    /// sorting them, in scratch with room for `kept` instances.
    pub(crate) fn begin(
        raster: &mut Raster<'_>,
        scratch: &mut Scratch,
        listing: &mut Listing,
        input: &Inputs<'_>,
        (count, kept): (u32, u32),
    ) -> Background {
        let [keys, sorted] = [0; 2].map(|_| scratch.take(raster.device, u64::from(kept) * 4));
        render(raster, input, "height_keys", &sorted, &keys, count, count * 4);
        let sorting = listing.order.begin(raster, scratch, (count, kept), crate::shader::HEIGHT_BITS);
        Background { keys, sorted, sorting }
    }

    /// Runs at most `passes` of the sort's passes, at least one.
    pub(crate) fn advance(&mut self, raster: &mut Raster<'_>, listing: &mut Listing, passes: u32) {
        let sides = (At::new(&self.keys, 0), At::new(&self.sorted, 0));
        listing.order.advance(raster, sides, &mut self.sorting, passes);
    }

    /// Writes the sorted order of `count` instances at `destination` in the lists of the mark
    /// `input` draws, and gives the sort's scratch back.
    pub(crate) fn land(
        self,
        raster: &mut Raster<'_>,
        scratch: &mut Scratch,
        input: &Inputs<'_>,
        count: u32,
        destination: u32,
    ) {
        let words = count.next_multiple_of(4);
        let packed = scratch.take(raster.device, u64::from(words));
        render(raster, input, "pack_order", &self.sorted, &packed, count, words);
        packed.copy_to(raster.encoder, 0, input.lists, destination, words);
        scratch.give(packed);
        self.end(scratch);
    }

    /// Gives the scratch of a sort that will not land back.
    pub(crate) fn end(self, scratch: &mut Scratch) {
        self.sorting.end(scratch);
        for store in [self.keys, self.sorted] {
            scratch.give(store);
        }
    }
}

fn render(
    raster: &mut Raster<'_>,
    input: &Inputs<'_>,
    entry: &'static str,
    source: &Words,
    output: &Words,
    count: u32,
    words: u32,
) {
    let geometry = matches!(entry, "count_segments" | "segments" | "height_keys");
    raster.render(Render {
        variant: Variant::raster(Shader::Lists, entry)
            .path(if geometry { input.path } else { crate::shader::PATH_ENDS })
            .projection(if geometry { input.projection } else { Projection::Dynamic }),
        shared: Some(Shared { view: input.view, mark: input.mark, offset: input.offset }),
        bindings: &[
            wgpu::BindGroupEntry { binding: 0, resource: input.pages.binding() },
            wgpu::BindGroupEntry { binding: 9, resource: input.lists.binding() },
            wgpu::BindGroupEntry { binding: 18, resource: source.binding() },
        ],
        uniform: 19,
        step: WordStep {
            other: match entry {
                "segments" => 4,
                "pack_segments" | "segments_unmeasured" | "area_segments" => 2,
                _ => 0,
            },
            value: u32::from(input.measured),
            ..WordStep::of(count)
        },
        output,
        words,
    });
}
