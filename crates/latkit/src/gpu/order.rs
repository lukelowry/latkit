//! Stable unsigned-key radix order on integer render targets. Histograms cover fixed-size blocks;
//! scanned counts give each block a disjoint destination, so scatter needs neither atomics nor a
//! depth tie-breaker. The last digit finishes in the caller's destination.
//!
//! A sort runs a pass at a time, so a large one can spread over frames: each digit takes
//! [`PASSES`] passes over its records, and the sort holds its scratch between them, from when it
//! begins until it ends.

use super::raster::{At, Raster, Scan};
use super::scratch::Scratch;
use super::words::Words;
use crate::shader::{RADIX_BITS, RADIX_BLOCK, Shader, WordStep};

/// Passes each digit takes: block histograms, counts by digit, their scan, ranks, and the scatter.
pub(crate) const PASSES: u32 = 5;

#[derive(Default)]
pub(crate) struct Order {
    scan: Scan,
}

/// A sort under way: how many records, by how many bits, how many passes it has run, and the
/// scratch it borrowed, which [`end`](Sorting::end) gives back.
pub(crate) struct Sorting {
    count: u32,
    bits: u32,
    done: u32,
    work: Words,
    counts: Words,
    offsets: Words,
    ranks: Words,
}

impl Sorting {
    /// Passes the sort takes in all.
    fn passes(&self) -> u32 {
        self.bits.div_ceil(RADIX_BITS) * PASSES
    }

    /// Passes it has left.
    pub(crate) fn left(&self) -> u32 {
        self.passes() - self.done
    }

    /// Gives its scratch back.
    pub(crate) fn end(self, scratch: &mut Scratch) {
        for store in [self.work, self.counts, self.offsets, self.ranks] {
            scratch.give(store);
        }
    }
}

impl Order {
    /// Sorts `count` four-word records by the low `bits` bits of their first word, preserving
    /// input order for equal keys. Input and output may name the same range: the first digit
    /// always writes scratch. It borrows scratch with room for `room` records, at least `count`,
    /// so a count that varies between sorts below it borrows the same stores.
    pub(crate) fn record(
        &mut self,
        raster: &mut Raster<'_>,
        scratch: &mut Scratch,
        sides: (At<'_>, At<'_>),
        (count, room): (u32, u32),
        bits: u32,
    ) {
        let mut sorting = self.begin(raster, scratch, (count, room), bits);
        self.advance(raster, sides, &mut sorting, u32::MAX);
        sorting.end(scratch);
    }

    /// Starts a sort as [`record`](Order::record) does, borrowing its scratch, to run with
    /// [`advance`](Order::advance) and finish with [`Sorting::end`].
    pub(crate) fn begin(
        &mut self,
        raster: &mut Raster<'_>,
        scratch: &mut Scratch,
        (count, room): (u32, u32),
        bits: u32,
    ) -> Sorting {
        let histograms = |n: u32| n.div_ceil(RADIX_BLOCK) * (1 << RADIX_BITS);
        let room = room.max(count);
        let mut take = |words: u64| scratch.take(raster.device, words);
        let work = take(u64::from(room) * 4);
        let counts = take(u64::from(histograms(room)));
        let offsets = take(u64::from((histograms(room) + 1).next_multiple_of(4)));
        let ranks = take(u64::from(room.next_multiple_of(4)));
        self.scan.reserve(raster, histograms(room));
        Sorting { count, bits: if count == 0 { 0 } else { bits }, done: 0, work, counts, offsets, ranks }
    }

    /// Runs at most `passes` more of `sorting`'s passes, at least one, over the records of `input`,
    /// ordering them into `output`. The records must stay as they were since the sort began.
    /// Returns whether the order has landed in `output`.
    pub(crate) fn advance(
        &mut self,
        raster: &mut Raster<'_>,
        (input, output): (At<'_>, At<'_>),
        sorting: &mut Sorting,
        passes: u32,
    ) -> bool {
        let count = sorting.count;
        let (histograms, ranked) = (count.div_ceil(RADIX_BLOCK) * (1 << RADIX_BITS), count.next_multiple_of(4));
        for _ in 0..passes.max(1) {
            if sorting.left() == 0 {
                break;
            }
            let digit = sorting.done / PASSES;
            // Digits alternate between scratch and the output, from the input.
            let source = match digit {
                0 => input,
                d if !d.is_multiple_of(2) => At::new(&sorting.work, 0),
                _ => output,
            };
            let destination = if digit.is_multiple_of(2) { At::new(&sorting.work, 0) } else { output };
            let step = WordStep { source: source.at, value: digit * RADIX_BITS, ..WordStep::of(count) };
            match sorting.done % PASSES {
                // Each block's counts, block by block into `offsets` as scratch, then digit by digit
                // into `counts` for the scan.
                0 => raster.run(
                    (Shader::Order, "histogram"),
                    source.words,
                    source.words,
                    &sorting.offsets,
                    step,
                    histograms,
                ),
                1 => {
                    let blocks = WordStep { source: 0, ..step };
                    raster.run(
                        (Shader::Order, "by_digit"),
                        &sorting.offsets,
                        &sorting.offsets,
                        &sorting.counts,
                        blocks,
                        histograms,
                    );
                }
                2 => {
                    self.scan.record(raster, At::new(&sorting.counts, 0), At::new(&sorting.offsets, 0), histograms);
                }
                3 => raster.run((Shader::Order, "rank"), source.words, &sorting.offsets, &sorting.ranks, step, ranked),
                _ => raster.run(
                    (Shader::OrderScatter, "scatter"),
                    source.words,
                    &sorting.ranks,
                    destination.words,
                    WordStep { destination: destination.at, ..step },
                    count * 4,
                ),
            }
            sorting.done += 1;
            // An odd number of digits ends in scratch.
            if sorting.left() == 0 && (sorting.passes() / PASSES) % 2 == 1 {
                sorting.work.copy_to(raster.encoder, 0, output.words, output.at, count * 4);
            }
        }
        sorting.left() == 0
    }
}
