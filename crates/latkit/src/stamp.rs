//! Stamps: hashes of what a value was made from, so work runs again only when they change.

use std::hash::{Hash, Hasher};

use rustc_hash::FxHasher;

/// Hashes `inputs` into a stamp. Never 0, which means no value has been made yet.
pub(crate) fn stamp_of(inputs: impl Hash) -> u64 {
    stamp_with(|hasher| inputs.hash(hasher))
}

/// A stamp of what `hash` writes, for inputs that hash themselves into a hasher.
pub(crate) fn stamp_with(hash: impl FnOnce(&mut FxHasher)) -> u64 {
    let mut hasher = FxHasher::default();
    hash(&mut hasher);
    hasher.finish().max(1)
}
