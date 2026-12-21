//! GPU memory for pages: one pool of 128 Ki-word chunks in an integer texture array. The texture
//! doubles as it fills, up to the budget. It holds uploaded data pages, and the per-row word pages
//! that each view's marks keep and the GPU writes.
//!
//! Each chunk is carved into blocks of one power-of-two size. No page is larger than a chunk, and a
//! geometry's points are split into pieces of one row group each. So space that any page frees can
//! serve any other: once all of a chunk's blocks are free, it can be carved again for another size.
//! With few sizes in few chunks, partly used chunks waste little space, which matters with a small
//! budget.
//!
//! A data page is keyed by its id and the words a program reads from it. Geometry pieces are keyed
//! by content, so a rewritten page finds the pieces of its unchanged rows already resident. A view
//! reserves all the pages its next draw reads at once, or none. Resident pages are pinned, and
//! missing ones get blocks, evicting the least recently used unpinned pages. So nothing is partly
//! pinned and no page waits for space. Page tables pin the pages they reference, so a page in use
//! is never evicted, and unpinned pages stay cached, except a page of frames that no version of
//! its dataset holds, such as frames forgotten: nothing draws it again, so it is freed before the
//! pool grows. So a recording that forgets its oldest frames keeps the pool at the frames it holds.
//! Uploads stream into the reserved blocks within a per-frame byte budget. Views plan their drawing
//! to fit the pool, so a reservation rarely finds no space. When it does, it waits for the next
//! frame, which grows the pool by the shortfall.
//!
//! A page written over a resident page takes that page's block when the tables reading it are
//! replaced, and uploads only the rows written (see [`Arena::rewrite`]). Nothing is allocated and
//! the block keeps its offset, so the page tables naming it stay as they are. A replaced page that
//! nothing reads again is freed at once instead of cached (see [`Arena::discard`]). So a column
//! written every frame uploads the rows it writes and leaves the pool's size as it was.
//!
//! A per-row word page is a block of its own. It is cleared when handed out if it is read before
//! anything writes it, and freed only once the frame that released it is done. The pool grows only
//! before a frame records writes to the pages, since growing copies the texture. A block that finds
//! no space after that waits for the next frame. A reservation grows the pool once for all its
//! missing pages, and the texture it replaces is retired, so its memory is freed once the GPU is
//! done with it.
//!
//! A device without the memory refuses a larger texture. Natively it says so at once, and the pool
//! keeps its texture and grows no further. In a browser it says so a frame or so later, once the
//! pool has moved into the refused texture and lost its pages, and the `Gpu` gives up the device.
//! Either way the budget is lowered to the pool's size, so a new device stays within it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::pin::Pin;
use std::sync::{Arc, Weak};
use std::task::{Context, Poll, Waker};

use rustc_hash::{FxBuildHasher, FxHasher};

use crate::data::{FRAME_PAGE_WORDS, FramePage, PageId, Values};
use crate::expr::compile::Words;
use crate::gpu::work::{Count, Counters, Queue};
use crate::shader::{MISSING, NONE, POINT_BITS};

/// A pending answer from an error scope, resolving to its error if any. It is `Send` natively, and
/// stays on the page's single thread in browsers.
#[cfg(not(target_arch = "wasm32"))]
type Check = Pin<Box<dyn Future<Output = Option<wgpu::Error>> + Send>>;
#[cfg(target_arch = "wasm32")]
type Check = Pin<Box<dyn Future<Output = Option<wgpu::Error>>>>;

/// Words in a chunk, as a power of two. A chunk is also the largest block and the largest page.
const CHUNK_BITS: u32 = 17;
pub(crate) const CHUNK_WORDS: u32 = 1 << CHUNK_BITS;
/// Bytes in a chunk.
pub(crate) const CHUNK_BYTES: u64 = CHUNK_WORDS as u64 * 4;
const MIN_CLASS_BITS: u32 = 6;
const CLASSES: usize = (CHUNK_BITS - MIN_CLASS_BITS + 1) as usize;
/// 64-bit words in a chunk's free bitmap, one bit per block of the smallest class.
const FREE_WORDS: usize = 1 << (CHUNK_BITS - MIN_CLASS_BITS - 6);
const INITIAL_CHUNKS: u32 = 8;
/// Most cached pages a frame, or an allocation, checks for pages no dataset holds.
const SWEPT: usize = 64;

/// A handle that tells whether any version of a dataset still holds a page.
type Held = Weak<dyn Send + Sync>;
/// Most points a geometry piece holds, each stored as an x and a y word.
pub(crate) const PIECE_POINTS: usize = 1 << POINT_BITS;
const _: () = assert!(2 * PIECE_POINTS <= CHUNK_WORDS as usize, "a piece of points fits a chunk");
/// Rows per group. A geometry piece holds the points of one group of this many rows, or fewer when
/// it fills, so rewriting a row changes only its group's piece.
const GROUP_ROWS: usize = 64;

/// Key of a resident page: the page and how a program reads it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct PageKey {
    pub(crate) page: PageId,
    pub(crate) words: Words,
    /// Whether the page holds the low part of `f64` values (what `f32` drops) instead of the
    /// values.
    pub(crate) low: bool,
}

impl PageKey {
    pub(crate) fn of(page: PageId, words: Words, low: bool) -> PageKey {
        PageKey { page, words, low }
    }

    /// The key of geometry piece `words`, from a hash of its content.
    pub(crate) fn piece(words: &[u32]) -> PageKey {
        let mut hasher = FxHasher::default();
        words.hash(&mut hasher);
        PageKey { page: PageId::of_content(hasher.finish()), words: Words::Path, low: false }
    }
}

/// Piece keys of recently drawn geometry pages, by page id: the key of the page's row table, then
/// the content keys of its point pieces, with its point count. A page drawn again reuses them
/// without rebuilding or recounting. A rewritten page rebuilds them and uploads the pieces the GPU
/// lacks.
#[derive(Default)]
pub(crate) struct Pieces {
    keys: HashMap<PageId, (Arc<[PageKey]>, usize), FxBuildHasher>,
    order: VecDeque<PageId>,
}

/// Most geometry pages whose piece keys are kept. A page forgotten past this rebuilds its pieces
/// when drawn.
const PIECED_PAGES: usize = 1 << 14;

impl Pieces {
    /// The piece keys and point count of page `page`, if kept.
    pub(crate) fn of(&self, page: PageId) -> Option<(Arc<[PageKey]>, usize)> {
        self.keys.get(&page).cloned()
    }

    /// Keeps `keys` as page `page`'s piece keys, with `points` points. Beyond [`PIECED_PAGES`]
    /// pages, forgets the oldest.
    pub(crate) fn keep(&mut self, page: PageId, keys: Arc<[PageKey]>, points: usize) {
        if self.keys.insert(page, (keys, points)).is_none() {
            self.order.push_back(page);
        }
        while self.order.len() > PIECED_PAGES {
            let Some(old) = self.order.pop_front() else { break };
            self.keys.remove(&old);
        }
    }
}

/// A page in a reservation: its key, the words it must hold, and the content to upload if the pool
/// lacks them.
pub(crate) struct Ask {
    pub(crate) key: PageKey,
    pub(crate) need: u32,
    pub(crate) content: Option<Content>,
}

/// The content uploaded for a page.
pub(crate) enum Content {
    /// Static values, converted to words as `words` reads them.
    Values { values: Values, words: Words, low: bool },
    /// A page of samples. A page that an append opened grows, and only its new tail uploads.
    Frames(FramePage),
    /// Words computed ahead of the upload: a geometry's pieces, a join's rows.
    Computed(Vec<u32>),
    /// `len` words that `pack` computes as they upload, a range at a time: a column's rows in a
    /// drawing's order, text codes, reference targets, join rows. A frame packs the pages it
    /// uploads, so its upload budget bounds what it packs: each byte takes `cost` bytes of it.
    Packed { len: u32, cost: u64, pack: Pack },
}

/// Appends a range of a page's words, computed as they upload.
pub(crate) type Pack = Box<dyn Fn(Range<usize>, &mut Vec<u32>) + Send + Sync>;

/// What a byte of a page of values read by row takes from a frame's upload budget, in bytes copied
/// to the GPU. A mebibyte copies in about 1.2 ms. A value read out of the order the data stores it
/// in takes about 63 ns, most of it waiting on memory.
pub(crate) const GATHERED: u64 = 14;

/// What a byte of a page of text codes takes from a frame's upload budget. A text takes about
/// 410 ns to code where each one is new.
pub(crate) const CODED: u64 = 90;

impl Content {
    /// Words in the page.
    fn len(&self) -> u32 {
        let len = match self {
            Content::Values { values, .. } => values.len(),
            Content::Frames(page) => page.read(<[f32]>::len),
            Content::Computed(words) => words.len(),
            Content::Packed { len, .. } => *len as usize,
        };
        debug_assert!(len <= CHUNK_WORDS as usize, "no page is larger than a chunk");
        len as u32
    }

    /// Appends words `range` of the page to `out`. A growing page uploads only its new tail this
    /// way, and a rewritten page only the rows written. Nothing outside the range is converted.
    fn append(&self, range: Range<usize>, out: &mut Vec<u32>) {
        match self {
            Content::Values { values, words, low } => append_words(&values.slice(range), *words, *low, out),
            Content::Frames(page) => page.read(|values| out.extend_from_slice(bytemuck::cast_slice(&values[range]))),
            Content::Computed(words) => out.extend_from_slice(&words[range]),
            Content::Packed { pack, .. } => pack(range, out),
        }
    }

    /// The same page, counting each of its first `rows` rows as packed when it is: as it uploads
    /// for a page packed then, and now for any other.
    pub(crate) fn counted(self, rows: usize, counters: Arc<Counters>) -> Content {
        match self {
            Content::Packed { len, cost, pack } => {
                let pack = move |range: Range<usize>, out: &mut Vec<u32>| {
                    counters.add(Count::Packed, (range.end.min(rows) - range.start.min(rows)) as u64);
                    pack(range, out);
                };
                Content::Packed { len, cost, pack: Box::new(pack) }
            }
            content => {
                counters.add(Count::Packed, rows as u64);
                content
            }
        }
    }

    /// What each byte of the page takes from a frame's upload budget.
    fn cost(&self) -> u64 {
        match self {
            Content::Packed { cost, .. } => *cost,
            _ => 1,
        }
    }

    /// Every word of the page.
    #[cfg(test)]
    pub(crate) fn words(&self) -> Vec<u32> {
        let mut out = Vec::new();
        self.append(0..self.len() as usize, &mut out);
        out
    }

    /// For a page of a dataset's frames, a handle that tells whether any version still holds it.
    fn kept(&self) -> Option<Held> {
        match self {
            Content::Frames(page) => Some(page.kept()),
            Content::Values { .. } | Content::Computed(_) | Content::Packed { .. } => None,
        }
    }

    /// The block class the page takes. A growing page takes a block of its kind's largest page
    /// size, to grow into.
    fn class(&self, words: u32) -> usize {
        match self {
            Content::Frames(page) if page.grows() => class_of(FRAME_PAGE_WORDS as u32),
            _ => class_of(words),
        }
    }
}

/// Words in the block that holds `words`.
pub(crate) fn rounded(words: u32) -> u32 {
    class_words(class_of(words))
}

/// The class of a block holding `words`: the smallest power of two at least that large, and at
/// least 64.
fn class_of(words: u32) -> usize {
    let bits = words.max(1).next_power_of_two().trailing_zeros().max(MIN_CLASS_BITS);
    (bits - MIN_CLASS_BITS) as usize
}

fn class_words(class: usize) -> u32 {
    1 << (class as u32 + MIN_CLASS_BITS)
}

/// Blocks of `class` in a chunk.
fn slots(class: usize) -> u32 {
    CHUNK_WORDS / class_words(class)
}

/// Appends the words a page uploads for `values`, read as `words`: numbers as `f32` (with `low`,
/// the low part of each `f64`), point components, or reference rows as `u32`. Missing values become
/// `MISSING`, or `NONE` for rows. `f32` numbers with none missing are their own words, copied as
/// stored.
pub(crate) fn append_words(values: &Values, words: Words, low: bool, out: &mut Vec<u32>) {
    let word = |x: f64| {
        let hi = x as f32;
        if low { (x - f64::from(hi)) as f32 } else { hi }.to_bits()
    };
    match words {
        Words::Values => match values.floats().filter(|_| !low) {
            Some(floats) => out.extend_from_slice(bytemuck::cast_slice(floats)),
            None => values.extend_numbers(out, |x| x.map_or(MISSING, word)),
        },
        Words::Bits | Words::Rows => values.extend_numbers(out, |x| x.map_or(NONE, |x| x as u32)),
        Words::X | Words::Y => {
            let component = usize::from(words == Words::Y);
            let coords = values.geometry().map(crate::data::Geometry::coords);
            out.extend((0..values.len()).map(|i| match coords {
                Some(coords) if values.is_valid(i) && coords[i][component].is_finite() => word(coords[i][component]),
                _ => MISSING,
            }));
        }
        Words::Path => unreachable!("a geometry uploads in pieces"),
        Words::Codes => unreachable!("text codes upload as words"),
    }
}

/// The word [`append_words`] writes for value `i` of `values`. A page packed from rows of many
/// pages reads each one this way, with no copy of the values between.
pub(crate) fn word_of(values: &Values, i: usize, words: Words, low: bool) -> u32 {
    let word = |x: f64| {
        let hi = x as f32;
        if low { (x - f64::from(hi)) as f32 } else { hi }.to_bits()
    };
    match words {
        Words::Values => match values.floats().filter(|_| !low) {
            Some(floats) => floats[i].to_bits(),
            None if values.is_valid(i) => word(values.number(i)),
            None => MISSING,
        },
        Words::Bits | Words::Rows if values.is_valid(i) => values.number(i) as u32,
        Words::Bits | Words::Rows => NONE,
        Words::X | Words::Y => {
            let component = usize::from(words == Words::Y);
            match values.geometry().map(crate::data::Geometry::coords) {
                Some(coords) if values.is_valid(i) && coords[i][component].is_finite() => word(coords[i][component]),
                _ => MISSING,
            }
        }
        Words::Path => unreachable!("a geometry uploads in pieces"),
        Words::Codes => unreachable!("text codes upload as words"),
    }
}

/// The words a page uploads for `values`, as [`append_words`] writes them.
#[cfg(test)]
pub(crate) fn page_words(values: &Values, words: Words, low: bool) -> Vec<u32> {
    let mut out = Vec::with_capacity(values.len());
    append_words(values, words, low, &mut out);
    out
}

/// A geometry page as `lib/read.wesl` reads it. The row table has two words per row. The first is
/// the index of the piece where the row's points begin, shifted left by `POINT_BITS`, bitwise-or
/// the index of its first point in that piece. The second is its point count. Then come the pieces,
/// with each point stored as an x and a y word.
pub(crate) struct PathPage {
    pub(crate) rows: Vec<u32>,
    pub(crate) pieces: Vec<Vec<u32>>,
}

/// Builds a geometry page's row table and pieces. Each group of rows starts a new piece, as does a
/// row that does not fit in the current one, so rewriting a row changes only its group's piece. A
/// row larger than a piece starts one and fills as many as it needs. A missing point separates a
/// row's parts, or its polygons' rings.
pub(crate) fn path_pieces(values: &Values) -> PathPage {
    let geometry = values.geometry();
    // A row's parts, read where its geometry stores them. A missing row has none.
    let parts = |row: usize| geometry.filter(|_| values.is_valid(row)).into_iter().flat_map(move |g| g.row_parts(row));
    // Where each row starts and the points each piece holds, so that each piece is made once at
    // its size.
    let mut rows = Vec::with_capacity(2 * values.len());
    let mut sizes: Vec<usize> = Vec::new();
    for row in 0..values.len() {
        let (points, breaks) = parts(row).fold((0, 0_usize), |(points, parts), part| (points + part.len(), parts + 1));
        let count = points + breaks.saturating_sub(1);
        let begins = sizes.last().is_none_or(|&held| {
            held == PIECE_POINTS || (held > 0 && (row % GROUP_ROWS == 0 || count > PIECE_POINTS - held))
        });
        if begins {
            sizes.push(0);
        }
        rows.extend([((sizes.len() - 1) as u32) << POINT_BITS | sizes[sizes.len() - 1] as u32, count as u32]);
        let mut left = count;
        while left > 0 {
            if sizes[sizes.len() - 1] == PIECE_POINTS {
                sizes.push(0);
            }
            let held = sizes.last_mut().expect("a piece");
            let fits = left.min(PIECE_POINTS - *held);
            *held += fits;
            left -= fits;
        }
    }
    if sizes.last() == Some(&0) {
        sizes.pop();
    }
    let mut pieces: Vec<Vec<u32>> = sizes.iter().map(|&points| vec![0; 2 * points]).collect();
    // The points go in order, each piece filled before the next, so every row lands where its
    // entry says. `at` counts the words written to piece `slot`.
    let (mut slot, mut at) = (0, 0);
    for row in 0..values.len() {
        for (k, mut part) in parts(row).enumerate() {
            if k > 0 {
                while at == pieces[slot].len() {
                    (slot, at) = (slot + 1, 0);
                }
                pieces[slot][at..at + 2].fill(MISSING);
                at += 2;
            }
            while !part.is_empty() {
                while at == pieces[slot].len() {
                    (slot, at) = (slot + 1, 0);
                }
                let piece = &mut pieces[slot][at..];
                let (fits, rest) = part.split_at(part.len().min(piece.len() / 2));
                for (i, point) in fits.iter().enumerate() {
                    piece[2 * i] = (point[0] as f32).to_bits();
                    piece[2 * i + 1] = (point[1] as f32).to_bits();
                }
                at += 2 * fits.len();
                part = rest;
            }
        }
    }
    PathPage { rows, pieces }
}

/// Approximate arena bytes for a geometry page of `rows` rows and `points` points: its row table,
/// plus its points in one piece per row group, or in full pieces when groups hold more.
pub(crate) fn path_page_bytes(rows: usize, points: usize) -> u64 {
    let groups = rows.div_ceil(GROUP_ROWS).max(1);
    let per_group = points.div_ceil(groups);
    let pieces = if per_group <= PIECE_POINTS {
        groups as u64 * u64::from(rounded(2 * per_group as u32))
    } else {
        points.div_ceil(PIECE_POINTS) as u64 * u64::from(rounded(2 * PIECE_POINTS as u32))
    };
    (u64::from(rounded(2 * rows as u32)) + if points > 0 { pieces } else { 0 }) * 4
}

struct Block {
    /// Offset in words.
    offset: u32,
    class: usize,
    /// Words uploaded so far.
    written: u32,
    pins: u32,
    /// When it was last unpinned: its position in the LRU order.
    tick: u64,
    /// For a page of a dataset's frames, whether any version still holds it (see [`Block::gone`]).
    kept: Option<Held>,
}

impl Block {
    /// Whether no version of its dataset holds its page any more, so nothing can draw it again.
    fn gone(&self) -> bool {
        self.kept.as_ref().is_some_and(|kept| kept.strong_count() == 0)
    }
}

/// A chunk of the pool: free, or carved into blocks of one class with a bit per free block. The
/// chunk does not store its class. `Arena::partial` lists it under its class while it has a free
/// block.
#[derive(Clone, Copy)]
struct Chunk {
    live: u32,
    free: [u64; FREE_WORDS],
    /// Words below this high-water mark may have been written, even after recarving.
    used: u32,
}

impl Chunk {
    const FREE: Chunk = Chunk { live: 0, free: [0; FREE_WORDS], used: 0 };

    /// Takes a free block, returning its slot.
    fn take(&mut self) -> u32 {
        let word = self.free.iter().position(|&w| w != 0).expect("a chunk listed with room has a free block");
        let bit = self.free[word].trailing_zeros();
        self.free[word] &= !(1 << bit);
        self.live += 1;
        word as u32 * 64 + bit
    }
}

pub(crate) struct Arena {
    words: super::words::Words,
    zero: super::words::Words,
    chunks: Vec<Chunk>,
    /// Most chunks the pool may grow to.
    limit: u32,
    /// Most chunks the pool grows to while it has cached pages to evict instead: what the budget
    /// leaves beside everything else held on the GPU (see [`leave`](Arena::leave)).
    soft: u32,
    /// Changes whenever the buffer is replaced, so views rebind it.
    pub(crate) generation: u64,
    /// Free chunks, and each class's chunks with a free block. The lowest is used first, so blocks
    /// gather at low offsets.
    free: BTreeSet<u32>,
    partial: [BTreeSet<u32>; CLASSES],
    blocks: HashMap<PageKey, Block, FxBuildHasher>,
    /// Unpinned, allocated blocks by when they were unpinned, and where the next sweep for pages no
    /// dataset holds starts (see [`sweep`](Arena::sweep)).
    unpinned: BTreeMap<u64, PageKey>,
    swept: u64,
    tick: u64,
    uploads: VecDeque<PageKey>,
    contents: HashMap<PageKey, Content, FxBuildHasher>,
    /// Bytes of the blocks in use: those allocated and not freed since.
    resident: u64,
    /// Per-row blocks handed out and not yet cleared. `freed` holds released ones, freed when the
    /// next frame begins.
    cleared: Vec<(u32, usize)>,
    freed: Vec<(u32, usize)>,
    /// Whether this frame recorded writes to the pages, after which the pool keeps its buffer.
    /// `short` counts the words of blocks that found no space. The next frame grows the pool by it.
    writing: bool,
    short: u64,
    /// The device's answer, still to come, to each larger buffer the pool moved into, with the
    /// pool's bytes before it.
    asked: Vec<(u64, Check)>,
    /// The pool's bytes when the device last refused it a larger buffer, until the limit is set
    /// again. `broken` is set when the pool had already moved into the refused buffer, so it holds
    /// none of its pages.
    refused: Option<u64>,
    broken: bool,
}

impl Arena {
    /// A pool that grows to at most `bytes`, within what the device can bind.
    pub(crate) fn new(device: &wgpu::Device, retired: &super::retired::Retired, bytes: u64) -> Arena {
        let limit = limit_of(device, bytes);
        let chunks = INITIAL_CHUNKS.min(limit);
        Arena {
            words: create(device, retired, chunks),
            zero: super::words::Words::allocated(device, retired, "latkit clear page", u64::from(CHUNK_WORDS)),
            chunks: vec![Chunk::FREE; chunks as usize],
            limit,
            soft: limit,
            generation: 0,
            free: (0..chunks).collect(),
            partial: Default::default(),
            blocks: HashMap::default(),
            unpinned: BTreeMap::new(),
            swept: 0,
            tick: 0,
            uploads: VecDeque::new(),
            contents: HashMap::default(),
            resident: 0,
            cleared: Vec::new(),
            freed: Vec::new(),
            writing: false,
            short: 0,
            asked: Vec::new(),
            refused: None,
            broken: false,
        }
    }

    /// Begins a frame for all views drawing from the pool. Frees the blocks the last frame released
    /// and grows the pool to cover its shortfall, at least doubling it, before anything this frame
    /// writes the pages.
    pub(crate) fn begin_frame(&mut self, device: &wgpu::Device, queue: &Queue) {
        for (offset, class) in std::mem::take(&mut self.freed) {
            self.vacate(offset, class);
        }
        self.sweep();
        self.writing = false;
        let short = std::mem::take(&mut self.short).div_ceil(u64::from(CHUNK_WORDS));
        if short > 0 {
            let chunks = self.chunks.len() as u64;
            self.grow(device, queue, (chunks + short).max(2 * chunks).min(u64::from(u32::MAX)) as u32);
        }
    }

    /// Reserves every page in `asks`, or none. Pins the resident ones and gives the missing ones
    /// blocks, evicting least recently used unpinned pages but never these. Queues uploads for new
    /// pages and for resident pages holding fewer words than asked. Returns `false`, pinning
    /// nothing, if a missing page has no content to upload or finds no space. When it finds no
    /// space, the next frame grows the pool by the shortfall.
    pub(crate) fn reserve(&mut self, device: &wgpu::Device, queue: &Queue, asks: &mut [Ask]) -> bool {
        // Pin resident pages first, so placing the rest evicts none of them.
        let held: Vec<bool> = asks.iter().map(|ask| self.blocks.contains_key(&ask.key)).collect();
        for ask in asks.iter().zip(&held).filter(|&(_, &held)| held).map(|(ask, _)| ask) {
            self.pin(ask.key);
        }
        // Grow once for every missing page, instead of doubling chunk by chunk as each is placed,
        // so a large load copies the pool once.
        if self.grows() {
            let mut counted: HashSet<PageKey, FxBuildHasher> = HashSet::default();
            let missing: u64 = asks
                .iter()
                .zip(&held)
                .filter(|&(ask, &held)| !held && counted.insert(ask.key))
                .filter_map(|(ask, _)| {
                    ask.content.as_ref().map(|c| u64::from(class_words(c.class(c.len().max(ask.need)))))
                })
                .sum();
            let room = self.free.len() as u64 * u64::from(CHUNK_WORDS);
            if missing > room {
                let chunks = self.chunks.len() as u64;
                let short = (missing - room).div_ceil(u64::from(CHUNK_WORDS));
                self.grow(device, queue, (chunks + short).max(2 * chunks).min(u64::from(u32::MAX)) as u32);
            }
        }
        let mut placed: HashMap<PageKey, (u32, usize, Option<Held>), FxBuildHasher> = HashMap::default();
        let mut room = true;
        for (ask, _) in asks.iter().zip(&held).filter(|&(_, &held)| !held) {
            if placed.contains_key(&ask.key) {
                continue;
            }
            let class = ask.content.as_ref().map(|content| content.class(content.len().max(ask.need)));
            let Some((offset, _)) = class.and_then(|class| self.allocate(device, queue, class)) else {
                room = false;
                break;
            };
            placed.insert(ask.key, (offset, class.expect("placed"), ask.content.as_ref().and_then(Content::kept)));
        }
        if !room {
            for (offset, class, _) in placed.into_values() {
                self.release(offset, class);
            }
            for ask in asks.iter().zip(&held).filter(|&(_, &held)| held).map(|(ask, _)| ask) {
                self.unpin(ask.key);
            }
            return false;
        }
        for (key, (offset, class, kept)) in placed {
            self.blocks.insert(key, Block { offset, class, written: 0, pins: 0, tick: 0, kept });
        }
        for (ask, held) in asks.iter_mut().zip(held) {
            if !held {
                self.pin(ask.key);
            }
            if self.blocks[&ask.key].written < ask.need
                && !self.contents.contains_key(&ask.key)
                && let Some(content) = ask.content.take()
            {
                self.contents.insert(ask.key, content);
                self.uploads.push_back(ask.key);
            }
        }
        true
    }

    /// Where the block of page `key` lies and how many tables pin it, when a page of `need` words
    /// written over `key` could take the block: it has room for them, and nothing is uploading
    /// into it.
    pub(crate) fn block_of(&self, key: PageKey, need: u32) -> Option<(u32, u32)> {
        let block = self.blocks.get(&key).filter(|block| class_words(block.class) >= need)?;
        (!self.contents.contains_key(&key)).then_some((block.offset, block.pins))
    }

    /// For each of `pages`: gives the block of page `from` to the page `ask` names, which was
    /// written over it, and uploads the `rows` written since, as ascending runs of offsets into
    /// the page.
    /// The block keeps its offset and its pins, which pass to the tables that list the new page.
    /// So nothing is allocated, and no page table changes. Pages written whole that lie side by
    /// side, such as a column's, upload in one write.
    ///
    /// Only tables replaced along with this call may pin `from` (see [`block_of`](Arena::block_of)),
    /// and the new page must not be resident. When several of those tables rewrite a page, the
    /// first to name it moves the block and the others do nothing.
    pub(crate) fn rewrite<'a>(
        &mut self,
        queue: &Queue,
        pages: impl IntoIterator<Item = (PageKey, &'a [Range<u32>], &'a Ask)>,
    ) {
        let mut tails = Vec::new();
        for (from, rows, ask) in pages {
            let Some(content) = &ask.content else { continue };
            let Some(mut block) = self.blocks.remove(&from) else { continue };
            debug_assert!(block.pins > 0 && class_words(block.class) >= ask.need, "a block its tables pin, with room");
            debug_assert!(!self.blocks.contains_key(&ask.key), "the new page is not resident");
            let len = content.len();
            // Whole texels cover each run, and runs whose texels meet upload as one piece.
            let mut pieces: Vec<Range<u32>> = Vec::with_capacity(rows.len());
            for run in rows {
                let texels = run.start / 4 * 4..(run.end.div_ceil(4) * 4).min(len);
                match pieces.last_mut() {
                    Some(last) if texels.start <= last.end => last.end = last.end.max(texels.end),
                    _ => pieces.push(texels),
                }
            }
            for (i, piece) in pieces.into_iter().enumerate() {
                let words = piece.start as usize..piece.end as usize;
                tails.push((block.offset + piece.start, content, words, u64::from(i == 0)));
            }
            block.written = block.written.max(ask.need);
            block.kept = content.kept();
            self.blocks.insert(ask.key, block);
        }
        self.upload(queue, tails);
    }

    /// Uploads `tails`: for each, words `range` of a page's content, to word `at` of the pool,
    /// counted as `pages` pages. Tails that lie side by side, such as the pages of a column, upload
    /// in one write, and each page's words are converted straight into it.
    fn upload(&self, queue: &Queue, mut tails: Vec<(u32, &Content, Range<usize>, u64)>) {
        crate::order::by_key(&mut tails, |&(at, ..)| u64::from(at));
        for group in tails.chunk_by(|a, b| a.0 + a.2.len() as u32 == b.0) {
            let (start, content, range, count) = &group[0];
            if group.len() == 1 {
                match content {
                    Content::Frames(page) => {
                        page.read(|items| {
                            self.words.upload(queue, *start, bytemuck::cast_slice(&items[range.clone()]), *count);
                        });
                        continue;
                    }
                    Content::Computed(words) => {
                        self.words.upload(queue, *start, &words[range.clone()], *count);
                        continue;
                    }
                    Content::Values { .. } | Content::Packed { .. } => {}
                }
            }
            let mut words = Vec::with_capacity(group.iter().map(|(_, _, range, _)| range.len()).sum());
            let mut pages = 0;
            for (_, content, range, count) in group {
                content.append(range.clone(), &mut words);
                pages += count;
            }
            self.words.upload(queue, *start, &words, pages);
        }
    }

    /// Allocates a separate block of `words` for a per-row word page. With `cleared`, the next
    /// [`clear`](Arena::clear) zeroes reused storage. New texture storage already contains zero
    /// on every backend. Returns `None` if the pool has no space now. The next
    /// frame then grows it.
    pub(crate) fn block(&mut self, device: &wgpu::Device, queue: &Queue, words: u32, cleared: bool) -> Option<u32> {
        let class = class_of(words);
        let (offset, used) = self.allocate(device, queue, class)?;
        if cleared && used {
            self.cleared.push((offset, class));
        }
        Some(offset)
    }

    /// Releases block `offset` of `words` from [`block`](Arena::block). It is resident no longer,
    /// and its space is free when the next frame begins, once this frame is done with it.
    pub(crate) fn free(&mut self, offset: u32, words: u32) {
        let class = class_of(words);
        self.resident -= u64::from(class_words(class)) * 4;
        self.freed.push((offset, class));
    }

    /// Clears the blocks handed out since the last clear, immediately, before anything this frame
    /// records or writes into them.
    pub(crate) fn clear(&mut self, device: &wgpu::Device, queue: &Queue) {
        if self.cleared.is_empty() {
            return;
        }
        let mut encoder =
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("latkit clear") });
        for (offset, class) in self.cleared.drain(..) {
            self.zero.copy_to(&mut encoder, 0, &self.words, offset, class_words(class));
            queue.cleared(u64::from(class_words(class)) * 4);
        }
        queue.submit([encoder.finish()]);
    }

    /// Notes that this frame records writes to the pages. From now on the pool keeps its buffer,
    /// since growing would copy it before those writes run.
    pub(crate) fn written(&mut self) {
        self.writing = true;
    }

    pub(crate) fn words(&self) -> &super::words::Words {
        &self.words
    }

    pub(crate) fn clear_words(&self, queue: &Queue, encoder: &mut wgpu::CommandEncoder, at: u32, words: u32) {
        for from in (0..words).step_by(CHUNK_WORDS as usize) {
            self.zero.copy_to(encoder, 0, &self.words, at + from, (words - from).min(CHUNK_WORDS));
        }
        queue.cleared(u64::from(words) * 4);
    }

    /// Whether the pool has grown as far as the budget lets it.
    pub(crate) fn full(&self) -> bool {
        self.chunks.len() as u32 >= self.limit
    }

    /// Lets the pool grow to at most `bytes` from now on. It never shrinks.
    pub(crate) fn set_limit(&mut self, device: &wgpu::Device, bytes: u64) {
        self.limit = limit_of(device, bytes).max(self.chunks.len() as u32);
        self.soft = self.limit;
        self.refused = None;
    }

    /// Leaves the pool `bytes`: what the budget has left beside everything else held on the GPU.
    /// Past that the pool evicts cached pages before it grows, so tables, screen records, scratch,
    /// and render targets take from the room for cached pages. Pages the views draw still grow
    /// the pool up to its limit, so a view draws what its share covers whatever else is held.
    pub(crate) fn leave(&mut self, device: &wgpu::Device, bytes: u64) {
        self.soft = limit_of(device, bytes).min(self.limit);
    }

    /// Whether the pool grows for a page it lacks: not once this frame wrote the pages, and not
    /// past what the budget leaves it while a cached page can make room instead.
    fn grows(&self) -> bool {
        !self.writing && (self.unpinned.is_empty() || (self.chunks.len() as u32) < self.soft)
    }

    /// Bytes of the pool's texture, resident or free.
    pub(crate) fn allocated(&self) -> u64 {
        self.words.capacity() * 4
    }

    /// Hears the device's answers to the buffers the pool moved into. Returns the pool's bytes when
    /// the device last refused it a larger buffer, until the limit is set again.
    pub(crate) fn refused(&mut self) -> Option<u64> {
        let mut context = Context::from_waker(Waker::noop());
        let mut refused: Option<u64> = None;
        self.asked.retain_mut(|(bytes, answer)| match answer.as_mut().poll(&mut context) {
            Poll::Pending => true,
            Poll::Ready(error) => {
                if error.is_some() {
                    refused = Some(refused.map_or(*bytes, |r| r.min(*bytes)));
                }
                false
            }
        });
        if let Some(bytes) = refused {
            self.refused = Some(self.refused.map_or(bytes, |r| r.min(bytes)));
            self.broken = true;
        }
        self.refused
    }

    /// Records that the device refused the pool more than `granted` bytes after it moved into the
    /// buffer, as a browser answers late.
    #[cfg(test)]
    pub(crate) fn refuse(&mut self, granted: u64) {
        self.refused = Some(granted);
        self.broken = true;
    }

    /// Once the pool has moved into a buffer the device refused, the pool's bytes before it. It
    /// is returned once.
    pub(crate) fn broken(&mut self) -> Option<u64> {
        let refused = self.refused();
        if std::mem::take(&mut self.broken) { refused } else { None }
    }

    /// The offset of the block holding at least `need` words of `key`, if any.
    pub(crate) fn offset(&self, key: PageKey, need: u32) -> Option<u32> {
        self.blocks.get(&key).filter(|b| b.written >= need).map(|b| b.offset)
    }

    /// Bytes of the block `key` occupies, or 0.
    pub(crate) fn bytes_of(&self, key: PageKey) -> u64 {
        self.blocks.get(&key).map_or(0, |b| u64::from(class_words(b.class)) * 4)
    }

    /// Whether the pool holds, or is uploading, at least `need` words of `key`. A reservation
    /// supplies content to upload only when it does not.
    pub(crate) fn holds(&self, key: PageKey, need: u32) -> bool {
        self.offset(key, need).is_some() || (self.blocks.contains_key(&key) && self.contents.contains_key(&key))
    }

    /// Pins resident page `key` so it is not evicted. Pins nest.
    pub(crate) fn pin(&mut self, key: PageKey) {
        let block = self.blocks.get_mut(&key).expect("a resident page");
        if block.pins == 0 {
            self.unpinned.remove(&block.tick);
        }
        block.pins += 1;
    }

    /// Releases a pin a table took. A page no longer pinned stays cached, unless it is still
    /// uploading (nothing waits for it now, so it is freed and its upload dropped) or no version of
    /// its dataset holds it, as frames forgotten, which nothing draws again.
    pub(crate) fn unpin(&mut self, key: PageKey) {
        self.release_pin(key, true);
    }

    /// Releases a pin on a page that nothing asks for again, such as a version of rows written
    /// since. Its block is freed once nothing pins it, where [`unpin`](Arena::unpin) keeps it
    /// cached. A view still drawing that version pins the page, so it stays for that view.
    pub(crate) fn discard(&mut self, key: PageKey) {
        self.release_pin(key, false);
    }

    /// Releases one pin on `key`, if the pool holds it. Its block is then kept only while another
    /// pin holds it, or with `cache`, once every word it was asked for has uploaded.
    fn release_pin(&mut self, key: PageKey, cache: bool) {
        let Some(block) = self.blocks.get_mut(&key) else { return };
        block.pins -= 1;
        if block.pins > 0 {
            return;
        }
        let gone = block.gone();
        if self.contents.remove(&key).is_some() || !cache || gone {
            let block = self.blocks.remove(&key).expect("a resident page");
            self.release(block.offset, block.class);
            return;
        }
        self.tick += 1;
        block.tick = self.tick;
        self.unpinned.insert(self.tick, key);
    }

    /// Whether uploads are waiting.
    pub(crate) fn uploading(&self) -> bool {
        !self.uploads.is_empty()
    }

    /// Bytes waiting to upload.
    pub(crate) fn pending(&self) -> u64 {
        self.contents.values().map(|c| u64::from(c.len()) * 4).sum()
    }

    /// Bytes of resident blocks.
    pub(crate) fn resident(&self) -> u64 {
        self.resident
    }

    /// Uploads queued pages into their reserved blocks until `budget` bytes are spent, always at
    /// least one page unless `budget` is 0. Returns the bytes spent: those uploaded, with the bytes
    /// of a page packed as it uploads counted as many times as its cost.
    pub(crate) fn pump(&mut self, queue: &Queue, budget: u64) -> u64 {
        // Views drawn earlier in the frame spent the budget.
        if budget == 0 {
            return 0;
        }
        // Where each page's words still to upload go, and which words they are.
        let mut bytes = 0;
        let mut tails: Vec<(u32, Content, Range<usize>)> = Vec::new();
        while (bytes == 0 || bytes < budget)
            && let Some(key) = self.uploads.pop_front()
        {
            let Some(content) = self.contents.remove(&key) else { continue };
            let Some(block) = self.blocks.get_mut(&key) else { continue };
            let (from, len) = (block.written / 4 * 4, content.len());
            block.written = len.max(from);
            if len > from {
                bytes += u64::from(len - from) * 4 * content.cost();
                tails.push((block.offset + from, content, from as usize..len as usize));
            }
        }
        self.upload(queue, tails.iter().map(|(at, content, words)| (*at, content, words.clone(), 1)).collect());
        bytes
    }

    /// Frees cached pages that no version of their dataset holds, such as frames forgotten as a
    /// recording moves on, so the pool keeps its room for pages that can still be drawn instead of
    /// filling its budget with them. Each frame checks at most [`SWEPT`] cached pages, from where
    /// the last sweep stopped, so a frame's work does not grow with the pool.
    fn sweep(&mut self) {
        let from = self.swept;
        let checked: Vec<(u64, PageKey)> =
            self.unpinned.range(from..).chain(self.unpinned.range(..from)).take(SWEPT).map(|(&t, &k)| (t, k)).collect();
        self.swept = checked.last().map_or(0, |&(tick, _)| tick + 1);
        for (tick, key) in checked {
            if self.blocks.get(&key).is_some_and(Block::gone) {
                self.drop_cached(tick, key);
            }
        }
    }

    /// Frees the first page no dataset holds among the [`SWEPT`] least recently used cached pages,
    /// where forgotten frames gather. Returns whether it freed one.
    fn free_gone(&mut self) -> bool {
        let gone = self.unpinned.iter().take(SWEPT).find(|(_, key)| self.blocks[*key].gone()).map(|(&t, &k)| (t, k));
        gone.inspect(|&(tick, key)| self.drop_cached(tick, key)).is_some()
    }

    /// Frees cached page `key`, unpinned at `tick`.
    fn drop_cached(&mut self, tick: u64, key: PageKey) {
        self.unpinned.remove(&tick);
        let block = self.blocks.remove(&key).expect("an unpinned page is resident");
        self.release(block.offset, block.class);
    }

    /// Frees a resident block's space.
    fn release(&mut self, offset: u32, class: usize) {
        self.resident -= u64::from(class_words(class)) * 4;
        self.vacate(offset, class);
    }

    /// Frees the space of a block that is resident no longer.
    fn vacate(&mut self, offset: u32, class: usize) {
        let k = offset / CHUNK_WORDS;
        let slot = (offset % CHUNK_WORDS) / class_words(class);
        let chunk = &mut self.chunks[k as usize];
        chunk.free[slot as usize / 64] |= 1 << (slot % 64);
        chunk.live -= 1;
        if chunk.live == 0 {
            *chunk = Chunk { used: chunk.used, ..Chunk::FREE };
            self.partial[class].remove(&k);
            self.free.insert(k);
        } else {
            self.partial[class].insert(k);
        }
    }

    /// Allocates a block of `class`. Tries, in order: a free block of that class, a newly carved
    /// free chunk, freeing a cached page no dataset holds, growing the pool (only before this frame
    /// writes the pages), then evicting least recently used unpinned blocks of any size. Returns
    /// `None` when every remaining block is pinned or a per-row block. The next frame then grows
    /// the pool by the shortfall.
    fn allocate(&mut self, device: &wgpu::Device, queue: &Queue, class: usize) -> Option<(u32, bool)> {
        loop {
            if let Some(&k) = self.partial[class].first() {
                let chunk = &mut self.chunks[k as usize];
                let slot = chunk.take();
                let start = slot * class_words(class);
                let used = start < chunk.used;
                chunk.used = chunk.used.max(start + class_words(class));
                if chunk.live == slots(class) {
                    self.partial[class].remove(&k);
                }
                self.resident += u64::from(class_words(class)) * 4;
                return Some((k * CHUNK_WORDS + start, used));
            }
            if let Some(k) = self.free.pop_first() {
                let slots = slots(class);
                let mut free = [0_u64; FREE_WORDS];
                for (w, word) in free.iter_mut().enumerate() {
                    let bits = slots.saturating_sub(w as u32 * 64).min(64);
                    *word = if bits == 64 { u64::MAX } else { (1 << bits) - 1 };
                }
                self.chunks[k as usize] = Chunk { live: 0, free, used: self.chunks[k as usize].used };
                self.partial[class].insert(k);
                continue;
            }
            if self.free_gone() || (self.grows() && self.grow(device, queue, 2 * self.chunks.len() as u32)) {
                continue;
            }
            let Some((&tick, &key)) = self.unpinned.iter().next() else {
                self.short += u64::from(class_words(class));
                return None;
            };
            self.drop_cached(tick, key);
        }
    }

    /// Grows the buffer to `chunks`, capped at the limit, copying its contents and retiring the old
    /// buffer. Returns whether it grew. The new buffer is asked for in an out-of-memory scope, so a
    /// device that refuses it at once leaves the pool as it was.
    fn grow(&mut self, device: &wgpu::Device, queue: &Queue, chunks: u32) -> bool {
        let before = self.chunks.len() as u32;
        let chunks = chunks.min(self.limit);
        if chunks <= before {
            return false;
        }
        let scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let words = create(device, queue.retired(), chunks);
        let mut answer: Check = Box::pin(scope.pop());
        let bytes = u64::from(before) * CHUNK_BYTES;
        match answer.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(Some(_)) => {
                drop(words);
                self.limit = before;
                self.refused = Some(bytes);
                return false;
            }
            Poll::Ready(None) => {}
            Poll::Pending => self.asked.push((bytes, answer)),
        }
        let mut encoder =
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("latkit arena") });
        self.words.copy_to(&mut encoder, 0, &words, 0, before * CHUNK_WORDS);
        queue.submit([encoder.finish()]);
        self.words = words;
        self.chunks.resize(chunks as usize, Chunk::FREE);
        self.free.extend(before..chunks);
        self.generation += 1;
        true
    }
}

/// Chunks in a pool of at most `bytes`, within what the device can bind, and at least
/// `INITIAL_CHUNKS`.
fn limit_of(device: &wgpu::Device, bytes: u64) -> u32 {
    let bytes = bytes.min(super::bindable(device));
    ((bytes / CHUNK_BYTES).min(u64::from(u32::MAX / CHUNK_WORDS)) as u32).max(INITIAL_CHUNKS)
}

fn create(device: &wgpu::Device, retired: &super::retired::Retired, chunks: u32) -> super::words::Words {
    super::words::Words::allocated(device, retired, "latkit pages", u64::from(chunks) * u64::from(CHUNK_WORDS))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::Gpu;
    use crate::gpu::testing::gpu;

    /// A pool of its own on `gpu`'s device, apart from the pool its views draw from.
    fn pool(gpu: &Gpu) -> Arena {
        Arena::new(&gpu.0.device, gpu.0.queue.retired(), 64 << 20)
    }

    /// Reads `count` words of `arena` from word `at`. They lie in one row of its texture.
    fn read(gpu: &Gpu, arena: &Arena, at: u32, count: u32) -> Vec<u32> {
        let (device, queue) = (&gpu.0.device, &gpu.0.queue);
        let output = queue.retired().buffer(
            device,
            &wgpu::BufferDescriptor {
                label: None,
                size: u64::from(count) * 4,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            },
        );
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        let texture = arena.words.texture().as_image_copy();
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { origin: crate::gpu::words::origin(at), ..texture },
            wgpu::TexelCopyBufferInfo {
                buffer: &output,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: None, rows_per_image: None },
            },
            wgpu::Extent3d { width: count / 4, height: 1, depth_or_array_layers: 1 },
        );
        queue.submit([encoder.finish()]);
        let (sent, received) = std::sync::mpsc::channel();
        let slice = output.slice(..);
        slice.map_async(wgpu::MapMode::Read, move |result| sent.send(result).unwrap());
        device.poll(wgpu::PollType::Wait { submission_index: None, timeout: Some(Duration::from_secs(10)) }).unwrap();
        received.recv().unwrap().unwrap();
        let bytes = slice.get_mapped_range().unwrap().to_vec();
        bytemuck::pod_collect_to_vec(&bytes)
    }

    /// A page of `f32` values with an id of its own, asked for whole.
    fn page(values: Vec<f32>) -> Ask {
        let need = values.len() as u32;
        let content = Content::Values { values: values.into(), words: Words::Values, low: false };
        Ask { key: PageKey::of(PageId::next(), Words::Values, false), need, content: Some(content) }
    }

    #[test]
    fn classes_round_up_to_powers_of_two() {
        assert_eq!(class_of(1), 0);
        assert_eq!(class_words(class_of(64)), 64);
        assert_eq!(class_words(class_of(65)), 128);
        assert_eq!(class_words(class_of(65536)), 65536);
        assert_eq!(class_words(class_of(CHUNK_WORDS)), CHUNK_WORDS);
        assert_eq!(CLASSES, 12);
        assert_eq!(slots(0), 2048);
        assert_eq!(slots(CLASSES - 1), 1);
    }

    #[test]
    fn untouched_blocks_are_zero_and_recarved_blocks_are_cleared() {
        let gpu = gpu();
        let (device, queue) = (&gpu.0.device, &gpu.0.queue);
        let mut arena = pool(&gpu);
        let zero = |arena: &Arena| read(&gpu, arena, 0, 256).iter().all(|&word| word == 0);
        let before = gpu.work().cleared;
        let first = arena.block(device, queue, 128, true).unwrap();
        assert_eq!(first, 0);
        arena.clear(device, queue);
        assert_eq!(gpu.work().cleared, before, "untouched storage requires no explicit copy of zeros");
        assert!(zero(&arena));
        arena.words.write(queue, first, &[u32::MAX; 128]);
        arena.free(first, 128);
        assert_eq!(arena.resident(), 0, "a freed block is resident no longer, before its space is free");
        arena.begin_frame(device, queue);
        // Recarving must retain the dirty extent, including when the new class is smaller.
        let blocks: Vec<u32> = (0..3).map(|_| arena.block(device, queue, 64, true).unwrap()).collect();
        assert_eq!(blocks, [0, 64, 128]);
        arena.clear(device, queue);
        assert_eq!(gpu.work().cleared - before, 128 * 4, "only the two reused blocks need clears");
        assert!(zero(&arena));
        arena.words.write(queue, blocks[2], &[u32::MAX; 64]);
        for block in blocks {
            arena.free(block, 64);
        }
        arena.begin_frame(device, queue);
        assert_eq!(arena.block(device, queue, 256, true), Some(0));
        arena.clear(device, queue);
        assert_eq!(gpu.work().cleared - before, (128 + 256) * 4);
        assert!(zero(&arena), "a larger recarved block cannot expose old data");
    }

    #[test]
    fn a_reservation_grows_the_pool_once_and_retires_the_buffer_it_replaces() {
        let gpu = gpu();
        let (device, queue) = (&gpu.0.device, &gpu.0.queue);
        let mut arena = pool(&gpu);
        // Twenty pages of a whole chunk each, for a pool of eight chunks.
        let mut asks: Vec<Ask> = (0..20)
            .map(|_| Ask {
                key: PageKey::of(PageId::next(), Words::Values, false),
                need: CHUNK_WORDS,
                content: Some(Content::Computed(vec![0; CHUNK_WORDS as usize])),
            })
            .collect();
        let texture = arena.words.texture();
        let allocated =
            u64::from(texture.width()) * u64::from(texture.height()) * u64::from(texture.depth_or_array_layers()) * 16;
        let destroyed = gpu.work().destroyed;
        assert!(arena.reserve(device, queue, &mut asks));
        assert_eq!((arena.generation, arena.chunks.len()), (1, 20), "the pool grew once, to fit them all");
        let freed = gpu.work().destroyed - destroyed;
        assert_eq!(freed, allocated, "the entire replaced texture allocation is destroyed");
    }

    #[test]
    fn a_rewritten_page_keeps_its_block_and_uploads_only_the_rows_written() {
        let gpu = gpu();
        let (device, queue) = (&gpu.0.device, &gpu.0.queue);
        let mut arena = pool(&gpu);
        let rows = 4096_u32;
        let mut values: Vec<f32> = (0..rows).map(|row| row as f32).collect();
        let mut asks = [page(values.clone())];
        let old = asks[0].key;
        assert!(arena.reserve(device, queue, &mut asks));
        assert_eq!(arena.block_of(old, rows), None, "nothing takes a block that is still uploading");
        arena.pump(queue, u64::MAX);
        let (offset, resident) = (arena.offset(old, rows).expect("uploaded"), arena.resident());
        assert_eq!(arena.block_of(old, rows), Some((offset, 1)), "one table pins it");
        assert_eq!(arena.block_of(old, rows + 1), None, "a page larger than the block takes another");
        // Rows 5, 6, and 700 change: two texels of four rows each.
        for row in [5, 6, 700] {
            values[row] = -1.0;
        }
        let new = page(values);
        let before = gpu.work();
        arena.rewrite(queue, [(old, &[5..7, 700..701][..], &new)]);
        let work = gpu.work() - before;
        assert_eq!((work.uploaded, work.uploads), (2 * 16, 1), "two texels, counted as one page");
        let blocks = (arena.offset(new.key, rows), arena.offset(old, rows));
        assert_eq!(blocks, (Some(offset), None), "the block moved pages");
        assert_eq!((arena.resident(), arena.generation), (resident, 0), "and nothing was allocated");
        let words = |values: [f32; 4]| values.map(f32::to_bits);
        assert_eq!(read(&gpu, &arena, offset + 4, 4), words([4.0, -1.0, -1.0, 7.0]));
        assert_eq!(read(&gpu, &arena, offset + 700, 4), words([-1.0, 701.0, 702.0, 703.0]));
        assert_eq!(read(&gpu, &arena, offset + 696, 4), words([696.0, 697.0, 698.0, 699.0]), "its neighbors stay");
        // The pin passed to the new page, so the table replaced releases nothing.
        arena.discard(old);
        assert_eq!(arena.resident(), resident);
        arena.discard(new.key);
        assert_eq!(arena.resident(), 0, "the table that took the pin frees the block");
    }

    #[test]
    fn a_rewrite_grows_a_page_within_its_block_and_a_second_one_does_nothing() {
        let gpu = gpu();
        let (device, queue) = (&gpu.0.device, &gpu.0.queue);
        let mut arena = pool(&gpu);
        // 100 rows take a 128-word block, which holds 20 more.
        let mut asks = [page(vec![1.0; 100])];
        let old = asks[0].key;
        assert!(arena.reserve(device, queue, &mut asks));
        arena.pump(queue, u64::MAX);
        let offset = arena.offset(old, 100).expect("uploaded");
        let mut values = vec![1.0; 120];
        values[100..].fill(2.0);
        let new = page(values);
        let appended = 100..120;
        arena.rewrite(queue, [(old, std::slice::from_ref(&appended), &new)]);
        assert_eq!(arena.offset(new.key, 120), Some(offset), "the page grew where it was");
        assert_eq!(read(&gpu, &arena, offset + 96, 8), [1.0_f32, 1.0, 1.0, 1.0, 2.0, 2.0, 2.0, 2.0].map(f32::to_bits));
        // Another table replaced in the same swap rewrites the same page: the block already moved.
        let before = gpu.work();
        arena.rewrite(queue, [(old, std::slice::from_ref(&appended), &new)]);
        assert_eq!((gpu.work() - before).uploaded, 0);
        assert_eq!(arena.block_of(new.key, 120), Some((offset, 1)), "and its pins are unchanged");
    }

    #[test]
    fn pages_side_by_side_rewrite_in_one_write() {
        let gpu = gpu();
        let (device, queue) = (&gpu.0.device, &gpu.0.queue);
        let mut arena = pool(&gpu);
        // Two pages that fill their blocks, as a column's pages do.
        let mut asks = [page(vec![1.0; 64]), page(vec![2.0; 64])];
        let olds = [asks[0].key, asks[1].key];
        assert!(arena.reserve(device, queue, &mut asks));
        arena.pump(queue, u64::MAX);
        let offsets = olds.map(|key| arena.offset(key, 64).expect("uploaded"));
        assert_eq!(offsets[1], offsets[0] + 64, "the pages lie side by side");
        let news = [page(vec![3.0; 64]), page(vec![4.0; 64])];
        let every = std::slice::from_ref(&(0..64));
        let before = gpu.work();
        arena.rewrite(queue, [(olds[1], every, &news[1]), (olds[0], every, &news[0])]);
        let work = gpu.work() - before;
        assert_eq!((work.uploaded, work.uploads), (2 * 64 * 4, 2), "both pages, in whatever order they came");
        let across = [3.0_f32, 3.0, 3.0, 3.0, 4.0, 4.0, 4.0, 4.0].map(f32::to_bits);
        assert_eq!(read(&gpu, &arena, offsets[0] + 60, 8), across);
    }

    #[test]
    fn an_unpinned_page_stays_cached_and_a_discarded_one_frees_its_block() {
        let gpu = gpu();
        let (device, queue) = (&gpu.0.device, &gpu.0.queue);
        let mut arena = pool(&gpu);
        let mut asks = [page(vec![1.0; 64]), page(vec![2.0; 64])];
        let (cached, dropped) = (asks[0].key, asks[1].key);
        assert!(arena.reserve(device, queue, &mut asks));
        arena.pump(queue, u64::MAX);
        let resident = arena.resident();
        arena.unpin(cached);
        assert!(arena.holds(cached, 64), "an unpinned page stays for whoever asks next");
        assert_eq!(arena.resident(), resident);
        arena.discard(dropped);
        assert!(!arena.holds(dropped, 64), "a discarded page is gone");
        assert_eq!(arena.resident(), resident / 2);
        // A page two tables pin outlives the first to let go.
        for _ in 0..2 {
            assert!(arena.reserve(device, queue, &mut [Ask { key: cached, need: 64, content: None }]));
        }
        arena.discard(cached);
        assert!(arena.holds(cached, 64), "the other table still reads it");
        arena.discard(cached);
        assert!(!arena.holds(cached, 64));
        assert_eq!(arena.resident(), 0);
        // A page of frames no version of its dataset holds, as frames forgotten, is freed instead
        // of cached: when the last table lets go, or once a frame begins if it was cached first.
        for cached_first in [false, true] {
            let mut samples = crate::data::Samples::default();
            samples.append(&[0.0], &Values::from(vec![1.0_f32; 64]), 64).expect("a frame");
            let (frames, _) = samples.cursor(0, 0).expect("its page");
            let key = PageKey::of(frames.id, Words::Values, false);
            assert!(arena.reserve(device, queue, &mut [Ask { key, need: 64, content: Some(Content::Frames(frames)) }]));
            arena.pump(queue, u64::MAX);
            if cached_first {
                arena.unpin(key);
                assert!(arena.holds(key, 64), "frames a dataset still holds stay cached");
                drop(samples);
                arena.begin_frame(device, queue);
            } else {
                drop(samples);
                arena.unpin(key);
            }
            assert!(!arena.holds(key, 64), "frames no version holds are freed (cached first: {cached_first})");
            assert_eq!(arena.resident(), 0);
        }
    }

    #[test]
    fn page_words_split_doubles_and_copy_floats_as_stored() {
        let values = Values::from(vec![Some(1.0_f64 + 1e-9), None]);
        let hi = page_words(&values, Words::Values, false);
        let lo = page_words(&values, Words::Values, true);
        assert_eq!(hi[1], MISSING);
        let back = f64::from(f32::from_bits(hi[0])) + f64::from(f32::from_bits(lo[0]));
        assert!((back - (1.0 + 1e-9)).abs() < 1e-15);
        // An `f32` column's words are its values. Part of a page converts alone.
        let floats: Vec<f32> = vec![0.5, -2.0, f32::MAX, 0.0, 7.25];
        let content = Content::Values { values: floats.clone().into(), words: Words::Values, low: false };
        let mut part = vec![9];
        content.append(1..4, &mut part);
        assert_eq!(part, [9, (-2.0_f32).to_bits(), f32::MAX.to_bits(), 0]);
        assert_eq!(page_words(&Values::from(floats), Words::Values, true), [0; 5], "which have no low part");
    }

    /// Row `row`'s piece index, first point, and point count, from a page's row table.
    fn entry(page: &PathPage, row: usize) -> (u32, u32, u32) {
        let [entry, count] = [page.rows[2 * row], page.rows[2 * row + 1]];
        (entry >> POINT_BITS, entry & ((1 << POINT_BITS) - 1), count)
    }

    #[test]
    fn a_row_larger_than_a_piece_fills_as_many_as_it_takes() {
        let long: Vec<[f64; 2]> = (0..PIECE_POINTS + 10).map(|i| [i as f64, 0.0]).collect();
        let parts = vec![vec![[0.0, 0.0], [1.0, 1.0]], vec![[2.0, 2.0]]];
        let values = Values::from(vec![vec![long], Vec::new(), parts]);
        let page = path_pieces(&values);
        assert_eq!(entry(&page, 0), (0, 0, (PIECE_POINTS + 10) as u32), "the long row begins the first piece");
        assert_eq!(page.pieces[0].len(), 2 * PIECE_POINTS, "and fills it");
        assert_eq!(entry(&page, 1), (1, 10, 0), "an empty row has no points and starts where the next begins");
        // A missing point separates the last row's two parts.
        assert_eq!(entry(&page, 2), (1, 10, 4));
        assert_eq!(page.pieces[1].len(), 2 * (10 + 4));
        assert_eq!(values.points(), PIECE_POINTS + 10 + 4);
    }

    #[test]
    fn rewriting_a_row_changes_only_the_piece_of_its_group() {
        let rows = |nudge: f64| {
            let path =
                |r: usize| (0..5).map(|k| [r as f64, f64::from(k) + if r == 70 { nudge } else { 0.0 }]).collect();
            Values::from((0..200).map(|r| vec![path(r)]).collect::<Vec<Vec<Vec<[f64; 2]>>>>())
        };
        let (before, after) = (path_pieces(&rows(0.0)), path_pieces(&rows(0.5)));
        assert_eq!(before.pieces.len(), 4, "one piece per group of 64 rows");
        assert_eq!(entry(&before, 64), (1, 0, 5), "each group starts a new piece");
        let keys = |page: &PathPage| page.pieces.iter().map(|p| PageKey::piece(p)).collect::<Vec<_>>();
        let changed: Vec<bool> = keys(&before).iter().zip(keys(&after)).map(|(a, b)| *a != b).collect();
        assert_eq!(changed, [false, true, false, false], "row 70 lies in the second group");
        assert_eq!(before.rows, after.rows, "the row table stores where points are, not their values");
        assert!(path_page_bytes(200, 1000) < 16 * 1024, "the estimate counts one piece per row group");
    }
}
