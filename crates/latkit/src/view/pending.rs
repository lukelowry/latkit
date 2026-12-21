//! What a mark owes its next frame: the channels to evaluate, the row blocks to evaluate them
//! over, and the endpoints to resolve. A cause adds to it, and the step that does the work takes
//! what it did.

use crate::shader as wgsl;

/// What a mark owes its next frame.
#[derive(Default)]
pub(crate) struct Pending {
    /// The channels to evaluate, as a bit mask. `blocks` holds the row blocks to evaluate them
    /// over. Set only through `Shown::dirty_rows` and `Shown::all_dirty`, so every dirty channel
    /// has row blocks.
    pub(crate) dirty: u32,
    pub(crate) blocks: Blocks,
    /// Whether fitted domains reduce.
    pub(crate) reduce: bool,
    /// Row blocks whose state words start over in newly allocated pages. Evaluation writes every
    /// word of their rows before any channel runs.
    pub(crate) fresh: Vec<u32>,
    /// The row blocks whose endpoints the end step resolves: blocks whose rows or endpoint
    /// references changed, and blocks whose rows end at vertices that moved.
    pub(crate) unresolved: Blocks,
}

impl Pending {
    /// Whether channels evaluate or fitted domains reduce.
    pub(crate) fn evaluates(&self) -> bool {
        self.dirty != 0 || self.reduce
    }

    /// The evaluation step ran. Only endpoints are still owed.
    pub(crate) fn evaluated(&mut self) {
        *self = Pending { unresolved: std::mem::take(&mut self.unresolved), ..Pending::default() };
    }

    /// The end step ran.
    pub(crate) fn resolved(&mut self) {
        self.unresolved = Blocks::default();
    }

    /// The mark took the words of rows another mark evaluated and resolved. It still reduces its
    /// own fitted domains.
    pub(crate) fn shared(&mut self) {
        *self = Pending { reduce: self.reduce, ..Pending::default() };
    }
}

/// The row blocks (pages of held rows) to process next: all of them, or a list of those that
/// changed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Blocks {
    All,
    Listed(Vec<u32>),
}

impl Default for Blocks {
    fn default() -> Blocks {
        Blocks::Listed(Vec::new())
    }
}

impl Blocks {
    /// Adds the blocks `blocks` names, or every block for `None`.
    pub(crate) fn add(&mut self, blocks: Option<&[u32]>) {
        match (&mut *self, blocks) {
            (Blocks::All, _) => {}
            (Blocks::Listed(listed), Some(more)) => listed.extend_from_slice(more),
            (Blocks::Listed(_), None) => *self = Blocks::All,
        }
    }

    /// Adds every block of `other`, keeping each listed block once.
    pub(crate) fn merge(&mut self, other: &Blocks) {
        match other {
            Blocks::All => *self = Blocks::All,
            Blocks::Listed(more) => self.add(Some(more)),
        }
        if let Blocks::Listed(listed) = self {
            listed.sort_unstable();
            listed.dedup();
        }
    }

    /// The listed blocks, or `None` for every block.
    pub(crate) fn listed(&self) -> Option<&[u32]> {
        match self {
            Blocks::All => None,
            Blocks::Listed(listed) => Some(listed),
        }
    }

    /// The blocks within a mark's `rows` held rows, ascending and without repeats.
    pub(crate) fn of(&self, rows: u32) -> Vec<u32> {
        let count = rows.div_ceil(wgsl::PAGE_ROWS);
        match self {
            Blocks::All => (0..count).collect(),
            Blocks::Listed(listed) => {
                let mut blocks: Vec<u32> = listed.iter().copied().filter(|&b| b < count).collect();
                blocks.sort_unstable();
                blocks.dedup();
                blocks
            }
        }
    }
}
