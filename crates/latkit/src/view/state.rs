//! Records changed row pages through the shared raster evaluator. Arena addresses and retained
//! endpoint state stay stable. One pass evaluates a batch of pages into scratch, and one more
//! copies the pages written by this step home.

use super::{View, passes::offset, pending::Blocks, words::Kept};
use crate::gpu::work::Count;
use crate::gpu::{
    Inner,
    raster::Raster,
    state::{BATCH, Step},
};
use crate::shader as w;

impl View {
    pub(super) fn state_rows(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        inner: &mut Inner,
        step: Step,
        marks: &[usize],
    ) {
        if marks.is_empty() {
            return;
        }
        let gpu = self.gpu.clone();
        let (device, queue) = (&gpu.0.device, &gpu.0.queue);
        let resources = self.resources.as_mut().expect("frame resources");
        let groups = resources.groups(&gpu.0, inner);
        for &index in marks {
            let shown = &mut self.marks[index];
            let Some(compiled) = &shown.compiled else { continue };
            let (kernel, texels) = (compiled.kernel.clone(), compiled.texels.clone());
            let rows = if matches!(step, Step::Evaluate | Step::Ends) { shown.live() } else { shown.held() };
            let every = Blocks::All;
            let (blocks, first) = match step {
                Step::Evaluate => (shown.pending.blocks.of(rows), shown.block),
                Step::Ends => (shown.pending.unresolved.of(rows), shown.end_block),
                // Only the blocks a transition eases are frozen when it starts again, and eased.
                Step::Freeze => (shown.freeze.blocks.of(rows), shown.freeze_block),
                Step::Ease => {
                    let eased = shown.transition.as_ref().map_or(&every, |transition| &transition.blocks);
                    (eased.of(rows), shown.ease_block)
                }
                Step::Travel | Step::Carry | Step::Reduce => (every.of(rows), w::NONE),
            };
            let kept = match step {
                Step::Freeze => Kept::Frozen,
                Step::Evaluate if shown.transition.is_some() => Kept::Settled,
                _ => Kept::State,
            };
            let width = shown.width();
            let input = resources.state_inputs(inner.arena.words(), &groups, offset(index), shown.reads());
            if step == Step::Evaluate && shown.pending.reduce && !shown.fits_data() {
                let mut raster = Raster { device, queue, pipelines: &mut inner.pipelines, encoder };
                inner.state.domains(&mut raster, &input, &kernel, rows, shown.reductions(), shown.domains * 2);
            }
            let filled: Vec<_> =
                blocks.iter().map(|&page| shown.filled(page).min(rows - page * w::PAGE_ROWS)).collect();
            for (batch, count) in batches(&filled) {
                let pages = &blocks[batch.clone()];
                if step == Step::Evaluate && shown.transition.is_some() {
                    for &page in pages.iter().filter(|page| shown.pending.fresh.contains(page)) {
                        let at = shown.words.pages(Kept::State).blocks[page as usize];
                        inner.arena.clear_words(
                            queue,
                            encoder,
                            at,
                            shown.filled(page).min(rows - page * w::PAGE_ROWS) * width,
                        );
                    }
                }
                let mut raster = Raster { device, queue, pipelines: &mut inner.pipelines, encoder };
                let evaluated = inner.state.record(
                    &mut raster,
                    &input,
                    step,
                    (step == Step::Evaluate).then_some((&kernel, &*texels)),
                    w::StateStep {
                        first: batch.start as u32 * w::PAGE_ROWS,
                        rows: count,
                        block: first,
                        ..bytemuck::Zeroable::zeroed()
                    },
                    width,
                );
                let copies = |kept: Kept| -> Vec<[u32; 3]> {
                    let to = &shown.words.pages(kept).blocks;
                    let copy = |(local, &page): (usize, &u32)| {
                        let count = filled[batch.start + local];
                        [local as u32 * w::PAGE_ROWS * width, to[page as usize], count * width]
                    };
                    pages.iter().enumerate().map(copy).collect()
                };
                raster.gather(evaluated, inner.arena.words(), &copies(kept));
                // A transition that begins with none running writes each row's state to its settled
                // words too, so its channels evaluate only what changed.
                if step == Step::Freeze && shown.freeze.settles {
                    raster.gather(evaluated, inner.arena.words(), &copies(Kept::Settled));
                }
            }
            let changed: u64 = filled.iter().map(|&count| u64::from(count)).sum();
            match step {
                Step::Evaluate => {
                    gpu.0.counters.add(Count::Evaluated, changed);
                    shown.pending.evaluated();
                }
                Step::Ends => {
                    gpu.0.counters.add(Count::Resolved, changed);
                    shown.pending.resolved();
                    shown.version += 1;
                    shown.place_version += 1;
                }
                _ => {}
            }
        }
    }
}

/// A short page ends a batch so no fragment evaluates its padding. Empty slots are skipped;
/// the range still indexes the original block table, including its freshness flags.
fn batches(filled: &[u32]) -> impl Iterator<Item = (std::ops::Range<usize>, u32)> + '_ {
    let mut next = 0;
    std::iter::from_fn(move || {
        while filled.get(next) == Some(&0) {
            next += 1;
        }
        let first = next;
        let mut count = 0;
        while let Some(&rows) = filled.get(next).filter(|&&rows| rows > 0) {
            count += rows;
            next += 1;
            if rows < w::PAGE_ROWS || next - first == (BATCH / w::PAGE_ROWS) as usize {
                break;
            }
        }
        (next > first).then_some((first..next, count))
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn sparse_batches_keep_block_offsets_and_omit_padding() {
        let page = super::w::PAGE_ROWS;
        let mut rows = vec![0, 5, page, page, 17, 0, 3];
        rows.extend([page; 17]);
        assert_eq!(
            super::batches(&rows).collect::<Vec<_>>(),
            vec![(1..2, 5), (2..5, 2 * page + 17), (6..7, 3), (7..23, 16 * page), (23..24, page)]
        );
        assert_eq!(super::batches(&[0, 0]).next(), None);
        assert_eq!(super::batches(&[]).next(), None);
    }
}
