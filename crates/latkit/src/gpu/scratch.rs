//! Scratch: word stores a pass borrows and gives back. One pool serves the whole GPU, so passes
//! that run one after another share stores. A store nothing took for [`IDLE`] frames is freed, and
//! sooner when a pass needs a larger one.
//!
//! Only passes write scratch. A queue write lands before the frame's passes, so it would reach a
//! store an earlier pass of the same frame still reads.

use super::retired::Retired;
use super::words::{ROW_WORDS, Words};

/// Frames a free store waits before it is freed: two seconds at 60 a second, as a still waits.
pub(crate) const IDLE: u32 = 120;

pub(crate) struct Scratch {
    /// The stores no pass holds, each with the frames it has waited.
    free: Vec<(Words, u32)>,
    retired: Retired,
}

impl Scratch {
    pub(crate) fn new(retired: &Retired) -> Scratch {
        Scratch { free: Vec::new(), retired: retired.clone() }
    }

    /// A store with room for `words`, holding whatever its last pass left: the smallest free one
    /// of at most four times the need, or a new one. A small need never takes a large store, which
    /// then waits out its frames and is freed. A new store replaces the largest free one that holds
    /// at least half the need, as a store that grows would, so a need that grows leaves no store
    /// waiting behind it.
    pub(crate) fn take(&mut self, device: &wgpu::Device, words: u64) -> Words {
        let most = words.max(u64::from(ROW_WORDS)) * 4;
        let free = &self.free;
        let found = (0..free.len())
            .filter(|&i| (words..=most).contains(&free[i].0.capacity()))
            .min_by_key(|&i| free[i].0.capacity());
        if let Some(i) = found {
            return self.free.swap_remove(i).0;
        }
        let outgrown = (0..free.len())
            .filter(|&i| (words.div_ceil(2)..words).contains(&free[i].0.capacity()))
            .max_by_key(|&i| free[i].0.capacity());
        if let Some(i) = outgrown {
            self.free.swap_remove(i);
        }
        Words::allocated(device, &self.retired, "latkit scratch", words)
    }

    pub(crate) fn give(&mut self, store: Words) {
        self.free.push((store, 0));
    }

    /// Begins a frame: frees the stores nothing took for [`IDLE`] frames.
    pub(crate) fn begin_frame(&mut self) {
        self.free.retain_mut(|(_, waited)| {
            *waited += 1;
            *waited <= IDLE
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::words::LAYER_WORDS;

    #[test]
    fn a_store_given_back_serves_the_next_pass_of_its_size_and_is_freed_once_none_takes_it() {
        let gpu = crate::gpu::testing::gpu();
        let (device, retired) = (&gpu.0.device, gpu.0.queue.retired());
        let mut scratch = Scratch::new(retired);
        let before = retired.held();
        let first = scratch.take(device, u64::from(LAYER_WORDS));
        let (one, capacity) = (retired.held() - before, first.capacity());
        assert!(one > 0);
        scratch.give(first);
        let again = scratch.take(device, u64::from(LAYER_WORDS) / 2);
        assert_eq!(retired.held() - before, one, "a pass of about its size takes the store given back");
        scratch.give(again);
        // A pass that needs somewhat more than the store holds replaces it.
        let larger = scratch.take(device, capacity + u64::from(LAYER_WORDS));
        assert_eq!(retired.held() - before, one * larger.capacity() / capacity, "the store it outgrew is freed");
        scratch.give(larger);
        let made = retired.held();
        // A small pass leaves the large store, which then waits out its frames.
        for _ in 0..=IDLE {
            scratch.begin_frame();
            let small = scratch.take(device, 4);
            scratch.give(small);
        }
        assert!(retired.held() < made, "a store nothing took is freed");
        assert!(retired.held() > before, "the store a pass takes every frame stays");
    }
}
