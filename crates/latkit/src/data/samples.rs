//! Samples: a field's values over the dataset's axis, stored as levels of detail.
//!
//! Level 0 holds frames, each row's value at one axis coordinate. Each level `k` above holds
//! buckets of `8^k` frames, with each row's least and greatest value over the bucket. A long
//! history can then be drawn from about as many entries as there are pixels. Each level stores its
//! entries in pages together with their coordinates (a frame's own, or a bucket's first and last
//! frame's), so a level can be drawn without the levels below it. Frames are numbered from the
//! first ever written, and a version reads frames `start..end`.
//!
//! Any entry may be missing. Appended frames grow the newest pages in place and write each bucket
//! whose eight entries one level below are all present. Runs of entries decoded from bytes or
//! fetched as time tiles can fill any range, whatever surrounds it. An entry is present when its
//! level's coordinate pages contain it, because every write stores an entry's coordinates and every
//! row block's values together.

use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError, RwLock, Weak};

use super::column::{PAGE_BITS, PAGE_MASK, PAGE_ROWS};
use super::name::PageId;
use super::values::Values;
use crate::{Error, Result};

/// Words in a frame page, which holds entries of one row block, entry-major. An axis page takes at
/// most as many words on the GPU, two per entry.
pub(crate) const FRAME_PAGE_WORDS: usize = 1 << 16;
/// Entries a new page of frames has room for: as many as a page of a full row block holds. Pages
/// above frames fill eight times slower each level, and grow as they fill.
const OPENED: usize = FRAME_PAGE_WORDS / PAGE_ROWS;
/// Levels of detail that appends write above frames. Level `k` holds each row's least and greatest
/// value over buckets of `8^k` frames. Inserted runs can go higher, up to [`MAX_LEVEL`].
pub(crate) const LEVELS: u32 = 6;
/// The highest level the format allows: a bucket of `8^21 = 2^63` frames still fits a `u64`.
pub(crate) const MAX_LEVEL: u32 = 21;

/// Each prepared run starts with f64 coordinates, even after an odd number of f32 values.
fn coordinate_padding(offset: usize) -> usize {
    (8 - offset % 8) % 8
}

/// An extent holding no value: least above greatest, so widening it by any value gives that value.
pub(crate) const NO_EXTENT: [f32; 2] = [f32::INFINITY, f32::NEG_INFINITY];

/// `extent` widened to hold `other`.
pub(crate) fn widen(extent: [f32; 2], other: [f32; 2]) -> [f32; 2] {
    [extent[0].min(other[0]), extent[1].max(other[1])]
}

/// The number of frames an entry of `level` covers: `8^level`.
pub(crate) fn bucket_frames(level: u32) -> u64 {
    1 << (3 * level)
}

/// The level a trace of `frames` frames draws from across `columns` pixel columns: the coarsest
/// whose entries each span at most one column, so no column draws from an entry wider than itself.
/// Coarser while the trace would hold more than `most` entries, which is all its budget allows.
pub(crate) fn detail(frames: u64, columns: u32, most: u64) -> u32 {
    let per_column = frames / u64::from(columns.max(1));
    let exact = (1..=MAX_LEVEL).take_while(|&k| bucket_frames(k) <= per_column).last().unwrap_or(0);
    (exact..MAX_LEVEL).find(|&k| frames.div_ceil(bucket_frames(k)) <= most).unwrap_or(MAX_LEVEL)
}

/// Coordinates stored per entry of `level`: 1 for a frame, 2 for a bucket (its first and last
/// frame's).
pub(crate) fn coordinates(level: u32) -> usize {
    if level == 0 { 1 } else { 2 }
}

/// Values stored per row per entry of `level`: 1 for a frame, 2 for a bucket (least and greatest).
pub(crate) fn sides(level: u32) -> usize {
    if level == 0 { 1 } else { 2 }
}

/// The index, among a row block's logs, of the log holding `level`'s `side` values: 0 for frames,
/// then each level's least (`side` 0) and greatest (`side` 1).
fn slot(level: u32, side: usize) -> usize {
    if level == 0 { 0 } else { 2 * level as usize - 1 + side }
}

/// A range of entries of one level.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Run {
    pub(crate) level: u32,
    pub(crate) entries: Range<u64>,
}

impl Run {
    /// A nonempty range whose frames are representable in the wire format.
    pub(crate) fn checked(level: u32, entries: Range<u64>) -> Option<Self> {
        if level > MAX_LEVEL || entries.is_empty() {
            return None;
        }
        entries.end.checked_mul(bucket_frames(level))?;
        Some(Self { level, entries })
    }

    /// The number of entries. A run held in memory always fits in `usize`.
    pub(crate) fn len(&self) -> usize {
        usize::try_from(self.entries.end - self.entries.start).expect("run fits in memory")
    }

    /// The frames its entries cover.
    pub(crate) fn frames(&self) -> Range<u64> {
        let span = bucket_frames(self.level);
        self.entries.start.saturating_mul(span)..self.entries.end.saturating_mul(span)
    }

    /// Its coordinate count and its value count for `rows` rows, or `None` on overflow.
    pub(crate) fn sizes(&self, rows: usize) -> Option<(usize, usize)> {
        let n = usize::try_from(self.entries.end.checked_sub(self.entries.start)?).ok()?;
        Some((n.checked_mul(coordinates(self.level))?, n.checked_mul(rows)?.checked_mul(sides(self.level))?))
    }

    /// Compare the endpoints shared by two overlapping runs, without visiting every finer entry.
    fn ordered_with(&self, at: &[f64], other: &Run, times: &[f64]) -> bool {
        if self.level < other.level {
            return other.ordered_with(times, self, at);
        }
        debug_assert!(self.level > other.level);
        let width = bucket_frames(self.level - other.level);
        let per = coordinates(other.level);
        let first = self.entries.start.max(other.entries.start / width);
        let past = self.entries.end.min(other.entries.end.div_ceil(width));
        (first..past).all(|i| {
            let bucket = i * width..(i + 1) * width;
            let start = bucket.start.max(other.entries.start);
            let end = bucket.end.min(other.entries.end);
            let low = times[(start - other.entries.start) as usize * per];
            let high = times[(end - other.entries.start) as usize * per - 1];
            let offset = (i - self.entries.start) as usize * 2;
            let (a, b) = (at[offset], at[offset + 1]);
            a <= low && high <= b && (start != bucket.start || a == low) && (end != bucket.end || b == high)
        })
    }

    /// Checks the level payload before a span or a live batch changes any visible pages.
    pub(super) fn check_payload(
        &self,
        rows: usize,
        input: &mut crate::wire::In<'_>,
        last: &mut Option<f64>,
    ) -> Option<()> {
        let (coordinates, values) = self.sizes(rows)?;
        for _ in 0..coordinates {
            let t = input.f64()?;
            if !t.is_finite() || last.is_some_and(|prior| t < prior) {
                return None;
            }
            *last = Some(t);
        }
        let extents = coordinates.checked_mul(rows.div_ceil(PAGE_ROWS))?.checked_mul(8)?;
        input.bytes(values.checked_mul(4)?.checked_add(extents)?)?;
        if self.level > 0 {
            for _ in self.entries.clone() {
                BucketInfo::encoded(input, rows)?;
            }
        }
        Some(())
    }
}

/// Appends `run` to `runs`, merging it into the last run when it continues that run at the same
/// level.
pub(crate) fn join(runs: &mut Vec<Run>, run: Run) {
    match runs.last_mut() {
        Some(last) if last.level == run.level && last.entries.end == run.entries.start => {
            last.entries.end = run.entries.end;
        }
        _ => runs.push(run),
    }
}

/// The union of occupied frame ranges from different levels, in increasing order.
pub(super) fn merged_ranges(mut ranges: Vec<Range<u64>>) -> Vec<Range<u64>> {
    crate::order::by_key(&mut ranges, |r| r.start);
    merge_sorted(&mut ranges);
    ranges
}

fn merge_sorted(ranges: &mut Vec<Range<u64>>) {
    ranges.dedup_by(|next, prior| {
        if next.start > prior.end {
            return false;
        }
        prior.end = prior.end.max(next.end);
        true
    });
}

/// A list shared between versions. Indices are absolute: a version reads items `start..end`, so
/// forgetting the oldest items never renumbers the rest.
///
/// The newest version appends to the shared list in place. Any other change (an older version
/// appending, or an item inserted or removed) first copies the items the version reads.
#[derive(Debug)]
pub(crate) struct Log<T> {
    items: Arc<RwLock<Vec<T>>>,
    /// The absolute index of `items[0]`.
    base: usize,
    start: usize,
    end: usize,
}

impl<T> Clone for Log<T> {
    fn clone(&self) -> Log<T> {
        Log { items: self.items.clone(), base: self.base, start: self.start, end: self.end }
    }
}

impl<T> Default for Log<T> {
    fn default() -> Log<T> {
        Log { items: Arc::default(), base: 0, start: 0, end: 0 }
    }
}

impl<T: Clone + PartialEq> Log<T> {
    /// How many items both hold alike from their start: at once when they read one list.
    pub(crate) fn common(&self, other: &Self) -> usize {
        if Arc::ptr_eq(&self.items, &other.items) && self.start == other.start {
            return self.len().min(other.len());
        }
        let other = other.read(<[T]>::to_vec);
        self.read(|v| v.iter().zip(other.iter()).take_while(|(a, b)| a == b).count())
    }

    /// This log with its items from `at` on replaced by `items`. Those it holds alike stay, and the
    /// rest are written after them: in place when this is the list's newest version, else in a
    /// copy. Versions before keep their own items.
    pub(crate) fn with_suffix(&self, at: usize, items: &[T]) -> Self {
        let kept = self.read(|v| v[at..].iter().zip(items).take_while(|(a, b)| a == b).count());
        let mut next = self.clone();
        next.end = next.start + at + kept;
        let suffix = &items[kept..];
        if suffix.is_empty() {
            return next;
        }
        {
            let mut v = next.items.write().unwrap_or_else(PoisonError::into_inner);
            if next.end == next.base + v.len() {
                v.extend_from_slice(suffix);
                next.end += suffix.len();
                drop(v);
                return next;
            }
        }
        next.edit(|v| v.extend_from_slice(suffix));
        next
    }
}
impl<T: Clone + PartialEq> PartialEq for Log<T> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.common(other) == self.len()
    }
}
impl<T: Clone + Eq> Eq for Log<T> {}

impl<T: Clone> Log<T> {
    pub(crate) fn len(&self) -> usize {
        self.end - self.start
    }

    pub(crate) fn push(&mut self, item: T) {
        {
            let mut items = self.items.write().unwrap_or_else(PoisonError::into_inner);
            if self.base + items.len() == self.end {
                items.push(item);
                self.end += 1;
                return;
            }
        }
        self.edit(|items| items.push(item));
    }

    /// Applies `f` to a private copy of the items this version reads.
    fn edit(&mut self, f: impl FnOnce(&mut Vec<T>)) {
        let mut items = self.read(<[T]>::to_vec);
        f(&mut items);
        self.end = self.start + items.len();
        self.items = Arc::new(RwLock::new(items));
        self.base = self.start;
    }

    /// Calls `f` with items `start..end`.
    pub(crate) fn read<R>(&self, f: impl FnOnce(&[T]) -> R) -> R {
        let items = self.items.read().unwrap_or_else(PoisonError::into_inner);
        f(&items[self.start - self.base..self.end - self.base])
    }

    pub(crate) fn last(&self) -> Option<T> {
        self.read(|items| items.last().cloned())
    }

    /// Whether the shared list holds items past those this version reads, as a newer version
    /// appended.
    fn outgrown(&self) -> bool {
        self.base + self.items.read().unwrap_or_else(PoisonError::into_inner).len() > self.end
    }

    /// Stops reading items before absolute index `start`, and copies the items it keeps, so the
    /// items before it no longer stay alive through this version. Shared storage is left to the
    /// other versions.
    pub(crate) fn forget(&mut self, start: usize) {
        let start = start.clamp(self.start, self.end);
        if start > self.start {
            self.start = start;
            let kept = self.read(<[T]>::to_vec);
            self.items = Arc::new(RwLock::new(kept));
            self.base = start;
        }
    }
}

/// A page's storage, shared by every version that reads the page, and whether appends may grow it.
/// A page of values also keeps each entry's least and greatest across its rows, as reads ask for
/// them (see [`FramePage::extent`]).
struct Store<T> {
    grows: bool,
    items: RwLock<Vec<T>>,
    extents: Mutex<Vec<[f32; 2]>>,
    buckets: std::sync::OnceLock<Box<RwLock<Vec<BucketInfo>>>>,
}

/// The ordered time signature and interrupted rows of one complete eight-way pyramid bucket.
/// Interruption bits are in table row order, least significant bit first. Trailing zero words are omitted.
#[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BucketInfo {
    /// BLAKE3 of the canonical timestamps or eight ordered child signatures.
    pub signature: [u8; 32],
    /// Row interruption bitmap. JSON spells each word as an unsigned decimal string.
    #[serde(deserialize_with = "bitmap_words")]
    #[schemars(with = "Vec<String>")]
    pub mixed: Vec<u64>,
}

fn bitmap_words<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Vec<u64>, D::Error> {
    let words = <Vec<String> as serde::Deserialize>::deserialize(d)?;
    words
        .iter()
        .map(|word| {
            crate::wire::decimal(word)
                .ok_or_else(|| serde::de::Error::custom("expected an unsigned decimal bitmap word"))
        })
        .collect()
}

impl BucketInfo {
    pub(crate) fn valid(&self, rows: usize) -> bool {
        mask_fits(self.mixed.len(), self.mixed.last().copied(), rows)
    }

    pub(crate) fn write(&self, out: &mut crate::wire::Out) {
        out.bytes(&self.signature);
        out.len(self.mixed.len());
        out.pod(&self.mixed);
    }

    pub(super) fn encoded<'a>(input: &mut crate::wire::In<'a>, rows: usize) -> Option<([u8; 32], &'a [u8])> {
        let signature = input.take()?;
        let n = input.u32()? as usize;
        let words = input.bytes(n.checked_mul(8)?)?;
        let last = words.last_chunk::<8>().copied().map(u64::from_le_bytes);
        mask_fits(n, last, rows).then_some((signature, words))
    }

    pub(super) fn decode(signature: [u8; 32], words: &[u8]) -> Self {
        let mixed = words.as_chunks::<8>().0.iter().copied().map(u64::from_le_bytes).collect();
        Self { signature, mixed }
    }

    fn read(input: &mut crate::wire::In<'_>, rows: usize) -> Option<Self> {
        let (signature, words) = Self::encoded(input, rows)?;
        Some(Self::decode(signature, words))
    }

    fn gather(&self, rows: &[usize]) -> Self {
        let mut mixed = Vec::new();
        for (to, &from) in rows.iter().enumerate() {
            if self.mixed.get(from / 64).is_some_and(|bits| bits & (1 << (from % 64)) != 0) {
                mark_mixed(&mut mixed, to);
            }
        }
        Self { signature: self.signature, mixed }
    }
}

fn mask_fits(words: usize, last: Option<u64>, rows: usize) -> bool {
    last.is_none_or(|bits| words <= rows.div_ceil(64) && bits != 0 && (words <= rows / 64 || bits >> (rows % 64) == 0))
}

fn mark_mixed(bits: &mut Vec<u64>, row: usize) {
    if bits.len() <= row / 64 {
        bits.resize(row / 64 + 1, 0);
    }
    bits[row / 64] |= 1 << (row % 64);
}

#[cfg(feature = "gpu")]
impl FramePage {
    pub(crate) fn masked(first: u64, per: usize, values: Vec<f32>) -> Self {
        let id = PageId::of_content(crate::stamp::stamp_of(bytemuck::cast_slice::<f32, u8>(&values)));
        Self { id, ..Self::new(first, per, values, false) }
    }
}

impl AxisPage {
    fn push_bucket(&self, entry: u64, info: BucketInfo) {
        let mut buckets =
            self.store.buckets.get_or_init(Default::default).write().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(entry - self.first, buckets.len() as u64);
        buckets.push(info);
    }

    fn bucket<T>(&self, entry: u64, f: impl FnOnce(&BucketInfo) -> T) -> T {
        self.with_buckets(|buckets| f(&buckets[(entry - self.first) as usize]))
    }

    fn with_buckets<T>(&self, f: impl FnOnce(&[BucketInfo]) -> T) -> T {
        let buckets =
            self.store.buckets.get().expect("sealed axis page").read().unwrap_or_else(PoisonError::into_inner);
        f(&buckets)
    }
}

/// Consecutive entries of one level, `per` items each, entry-major. In a frame page the items are
/// a row block's frames or one side (least or greatest) of a level, and `per` is the block's row
/// count. In an axis page the items are a level's coordinates, and `per` is the coordinates per
/// entry. A page opened by an append grows in place while it is the newest version's last page. A
/// version reads at most `cap` entries, fewer than are stored when a newer version grew the page.
#[derive(Clone)]
pub(crate) struct Page<T> {
    pub(crate) id: PageId,
    pub(crate) first: u64,
    // Entries of the store before the first this page reads: part of a page a view borrows reads
    // the same store, so it lies at the same place on the GPU.
    skip: u32,
    pub(crate) per: u32,
    cap: u32,
    store: Arc<Store<T>>,
}

/// A page of a row block's frames, or of a level's least or greatest values, with `per` rows per
/// entry.
pub(crate) type FramePage = Page<f32>;
/// A page of a level's coordinates, `per` per entry. A frame has its own coordinate, and a bucket
/// has its first and last frame's.
pub(crate) type AxisPage = Page<f64>;

/// A published column's raw coordinates and complete bucket signatures. Keeping it does not pin value pages.
#[cfg(feature = "gpu")]
#[derive(Clone)]
pub(crate) struct TraceAxis {
    levels: Arc<[Log<AxisPage>]>,
    frames: Range<u64>,
    pub(crate) history: u64,
}

#[cfg(feature = "gpu")]
impl TraceAxis {
    /// Visits common raw frames, splitting at either field's page boundaries and skipping holes.
    fn overlaps(
        &self,
        other: &Self,
        frames: Range<u64>,
        mut visit: impl FnMut(&AxisPage, &AxisPage, Range<u64>) -> bool,
    ) {
        let pages = |axis: &Self| {
            axis.levels.first().map_or_else(Vec::new, |p| {
                held(p, frames.start.max(axis.frames.start)..frames.end.min(axis.frames.end))
            })
        };
        let (left, right) = (pages(self), pages(other));
        let (mut i, mut j) = (0, 0);
        while let (Some((a, x)), Some((b, y))) = (left.get(i), right.get(j)) {
            let range = x.start.max(y.start)..x.end.min(y.end);
            if !range.is_empty() && !visit(a, b, range) {
                break;
            }
            i += usize::from(x.end <= y.end);
            j += usize::from(y.end <= x.end);
        }
    }

    pub(crate) fn shared_frames(&self, other: &Self, frames: Range<u64>) -> Vec<Run> {
        let mut runs = Vec::new();
        self.overlaps(other, frames, |_, _, entries| {
            join(&mut runs, Run { level: 0, entries });
            true
        });
        runs
    }

    pub(crate) fn aligned(&self, other: &Self, run: &Run) -> bool {
        if run.level == 0 {
            return self.same_timestamps(other, run.entries.clone());
        }
        let level = run.level as usize;
        let (Some(a), Some(b)) = (self.levels.get(level), other.levels.get(level)) else {
            return false;
        };
        run.entries.clone().all(|entry| {
            let signature = |log| holding(log, entry).map(|p: AxisPage| p.bucket(entry, |b| b.signature));
            signature(a).zip(signature(b)).is_some_and(|(x, y)| x == y)
        })
    }

    pub(crate) fn same_timestamps(&self, other: &Self, frames: Range<u64>) -> bool {
        let mut next = frames.start;
        self.overlaps(other, frames.clone(), |a, b, range| {
            if range.start != next {
                return false;
            }
            let slice = |first| (range.start - first) as usize..(range.end - first) as usize;
            let equal = if a.id == b.id {
                a.first == b.first || a.read(|x| x[slice(a.first)] == x[slice(b.first)])
            } else {
                // Every comparison acquires the two page locks in the same order.
                let (a, b) = if a.id < b.id { (a, b) } else { (b, a) };
                a.read(|x| b.read(|y| x[slice(a.first)] == y[slice(b.first)]))
            };
            if equal {
                next = range.end;
            }
            equal
        });
        next == frames.end
    }
}

impl<T: Copy> Page<T> {
    fn new(first: u64, per: usize, items: Vec<T>, grows: bool) -> Page<T> {
        Page {
            id: PageId::next(),
            first,
            skip: 0,
            per: per as u32,
            cap: u32::MAX,
            store: Arc::new(Store {
                grows,
                items: RwLock::new(items),
                extents: Mutex::default(),
                buckets: std::sync::OnceLock::new(),
            }),
        }
    }

    /// Calls `f` with every stored item, which may include items past `cap`.
    pub(crate) fn read<R>(&self, f: impl FnOnce(&[T]) -> R) -> R {
        f(&self.store.items.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Whether appends may grow it. The GPU allocates such pages at full size so they can grow in
    /// place.
    pub(crate) fn grows(&self) -> bool {
        self.store.grows
    }

    /// The number of entries this version reads.
    pub(crate) fn len(&self) -> u32 {
        ((self.read(<[T]>::len) / self.per.max(1) as usize) as u32).min(self.cap)
    }

    pub(crate) fn end(&self) -> u64 {
        self.first + u64::from(self.len())
    }

    /// The first entry it reads.
    fn begin(&self) -> u64 {
        self.first + u64::from(self.skip)
    }

    /// The same page, reading only `entries`, at the same place in its store.
    fn slice(&self, entries: Range<u64>) -> Self {
        Self { skip: (entries.start - self.first) as u32, cap: (entries.end - self.first) as u32, ..self.clone() }
    }

    /// Whether `entry`'s `len` items would fit in place (see [`Page::extend`]).
    fn takes(&self, entry: u64, len: usize, limit: usize) -> bool {
        let at = entry.checked_sub(self.first).map_or(usize::MAX, |e| e as usize * self.per as usize);
        entry == self.end()
            && self.store.grows
            && self.cap == u32::MAX
            && len == self.per as usize
            && at.saturating_add(len) <= limit
            && self.read(<[T]>::len) == at
    }

    /// Appends `entry`'s `items` in place, returning whether it did. Succeeds only if the page
    /// grows, this version reads all of it and nothing newer is stored past it, `entry` directly
    /// follows the last entry, and the page stays within `limit` items.
    fn extend(&self, entry: u64, items: &[T], limit: usize) -> bool {
        if entry != self.end() {
            return false;
        }
        let mut stored = self.store.items.write().unwrap_or_else(PoisonError::into_inner);
        let at = (entry - self.first) as usize * self.per as usize;
        let fits = items.len() == self.per as usize && at + items.len() <= limit;
        if !self.store.grows || self.cap != u32::MAX || stored.len() != at || !fits {
            return false;
        }
        stored.extend_from_slice(items);
        true
    }

    /// A handle to the same page that reads only its first `len` entries.
    fn capped(&self, len: u32) -> Page<T> {
        Page { cap: len, ..self.clone() }
    }
}

impl<T: Send + Sync + 'static> Page<T> {
    /// A handle that tells whether any version still holds the page. Once none does, as after its
    /// frames were forgotten, nothing can read it again.
    pub(crate) fn kept(&self) -> Weak<dyn Send + Sync> {
        let kept: Weak<Store<T>> = Arc::downgrade(&self.store);
        kept
    }
}

pub(super) struct SpanFile<'a> {
    pub(super) table: &'a str,
    pub(super) field: &'a str,
    pub(super) rows: usize,
    level: u32,
    runs: Vec<(Run, &'a [u8])>,
}

impl<'a> SpanFile<'a> {
    pub(super) fn parse(bytes: &'a [u8]) -> Option<Self> {
        let mut input = crate::wire::In::new(bytes);
        if input.take::<4>()? != *b"LS01" {
            return None;
        }
        let (table, field) = (input.str()?, input.str()?);
        let (level, rows, count) = (input.u32()?, input.u32()? as usize, input.u32()?);
        if level > MAX_LEVEL {
            return None;
        }
        let mut runs = Vec::new();
        let mut next = 0;
        let mut prior = None;
        for _ in 0..count {
            let run = Run::checked(level, input.u64()?..input.u64()?)?;
            if run.entries.start < next || run.entries.is_empty() {
                return None;
            }
            next = run.entries.end;
            input.bytes(coordinate_padding(bytes.len() - input.rest().len()))?;
            let payload = input.rest();
            run.check_payload(rows, &mut input, &mut prior)?;
            runs.push((run, &payload[..payload.len() - input.rest().len()]));
        }
        input.is_empty().then_some(Self { table, field, rows, level, runs })
    }

    pub(super) fn install(&self) -> Option<Samples> {
        let mut samples = Samples::default();
        if let (Some((a, _)), Some((b, _))) = (self.runs.first(), self.runs.last()) {
            let mut logs = samples.logs_at(self.rows.div_ceil(PAGE_ROWS), self.level);
            for (run, bytes) in &self.runs {
                Samples::install_level(&mut logs, run, self.rows, &mut crate::wire::In::new(bytes), false)?;
            }
            samples.keep(logs);
            samples.reads(a.frames().start..b.frames().end);
        }
        samples.branch();
        Some(samples)
    }
}

impl FramePage {
    /// The least and greatest of entries `entries`' values across the page's rows, passing over
    /// missing values: [`NO_EXTENT`] where all are missing. Each entry's is kept once worked out:
    /// entries are only ever appended, so one never changes.
    pub(crate) fn extent(&self, entries: Range<u64>) -> [f32; 2] {
        let per = self.per.max(1) as usize;
        let (from, to) = ((entries.start - self.first) as usize, (entries.end - self.first) as usize);
        let mut kept = self.store.extents.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.len() < to {
            let known = kept.len();
            self.read(|items| {
                kept.extend(items[known * per..to * per].chunks(per).map(value_extent));
            });
        }
        kept[from..to].iter().fold(NO_EXTENT, |e, &entry| widen(e, entry))
    }
}

fn same_values(a: &[f32], b: &[f32]) -> bool {
    let n = a.len().min(b.len());
    a[..n].iter().zip(&b[..n]).all(|(a, b)| a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()))
        && a[n..].iter().chain(&b[n..]).all(|v| v.is_nan())
}

/// Independent lanes let the compiler reduce a block of rows with SIMD. Comparisons skip NaNs.
fn value_extent(values: &[f32]) -> [f32; 2] {
    let (groups, rest) = values.as_chunks::<4>();
    let mut low = [f32::INFINITY; 4];
    let mut high = [f32::NEG_INFINITY; 4];
    for group in groups {
        for i in 0..4 {
            let v = group[i];
            if v < low[i] {
                low[i] = v;
            }
            if v > high[i] {
                high[i] = v;
            }
        }
    }
    let covered = [low.into_iter().fold(f32::INFINITY, f32::min), high.into_iter().fold(f32::NEG_INFINITY, f32::max)];
    rest.iter().fold(covered, |e, &v| widen(e, [v, v]))
}

impl AxisPage {
    /// Coordinate `which` of entry `index`: a frame's own, or a bucket's first (0) or last (1)
    /// frame's.
    fn coordinate(&self, index: u64, which: u32) -> Option<f64> {
        if index < self.begin() || index >= self.end() {
            return None;
        }
        let i = (index - self.first) as usize * self.per as usize + which.min(self.per - 1) as usize;
        self.read(|c| c.get(i).copied())
    }

    /// The coordinate at which entry `index` is drawn: a frame's own, or a bucket's midpoint.
    fn drawn(&self, index: u64) -> Option<f64> {
        Some(f64::midpoint(self.coordinate(index, 0)?, self.coordinate(index, 1)?))
    }
}

/// The page of `log` containing entry `index`, if any.
fn holding<T: Copy>(log: &Log<Page<T>>, index: u64) -> Option<Page<T>> {
    log.read(|pages| {
        let i = pages.partition_point(|p| p.begin() <= index).checked_sub(1)?;
        (index < pages[i].end()).then(|| pages[i].clone())
    })
}

/// The pages of `log` containing any of `entries`, in order, each with the range of `entries` it
/// contains. A page that stores entries past the next page's first entry (left by a fork) is cut
/// off at that entry.
fn held<T: Copy>(log: &Log<Page<T>>, entries: Range<u64>) -> Vec<(Page<T>, Range<u64>)> {
    if entries.is_empty() {
        return Vec::new();
    }
    log.read(|pages| {
        let from = pages.partition_point(|p| p.begin() <= entries.start).saturating_sub(1);
        let mut out = Vec::new();
        for (i, page) in pages.iter().enumerate().skip(from) {
            if page.begin() >= entries.end {
                break;
            }
            let end = pages.get(i + 1).map_or(page.end(), |next| next.begin().min(page.end()));
            let range = page.begin().max(entries.start)..end.min(entries.end);
            if !range.is_empty() {
                out.push((page.clone(), range));
            }
        }
        out
    })
}

/// The first of `entries` that a page of `log` contains.
fn first_held<T: Copy>(log: &Log<Page<T>>, entries: Range<u64>) -> Option<u64> {
    first_range(log, entries).map(|range| range.start)
}

/// The entries of `entries` that the first page of `log` holding any of them holds.
fn first_range<T: Copy>(log: &Log<Page<T>>, entries: Range<u64>) -> Option<Range<u64>> {
    if entries.is_empty() {
        return None;
    }
    log.read(|pages| {
        let from = pages.partition_point(|p| p.begin() <= entries.start).saturating_sub(1);
        for (i, page) in pages.iter().enumerate().skip(from) {
            let start = page.begin().max(entries.start);
            if start >= entries.end {
                return None;
            }
            let end = pages.get(i + 1).map_or(page.end(), |next| next.begin().min(page.end()));
            if start < end {
                return Some(start..end.min(entries.end));
            }
        }
        None
    })
}

/// The last coordinate held in the range, including across gaps and clipped pages.
fn last_coordinate_in(log: &Log<AxisPage>, entries: Range<u64>) -> Option<f64> {
    if entries.is_empty() {
        return None;
    }
    log.read(|pages| {
        let stop = pages.partition_point(|p| p.begin() < entries.end);
        let mut end = entries.end;
        for page in pages[..stop].iter().rev() {
            let past = page.end().min(end);
            if page.begin().max(entries.start) < past {
                return page.coordinate(past - 1, 1);
            }
            end = page.begin();
            if end <= entries.start {
                break;
            }
        }
        None
    })
}

/// Inserts `page` into `log` in entry order. No page of `log` may contain its entries.
fn place<T: Copy>(log: &mut Log<Page<T>>, page: Page<T>) {
    let (at, tip) = log.read(|pages| {
        let at = pages.partition_point(|p| p.begin() < page.begin());
        (at, at == pages.len())
    });
    if tip { log.push(page) } else { log.edit(|pages| pages.insert(at, page)) }
}

/// Freeze the writable tail before a sparse write or fork exposes more of the shared log.
fn cap<T: Copy>(log: &mut Log<Page<T>>, end: u64) {
    if let Some(page) = log.last()
        && (page.cap == u32::MAX && page.store.grows || page.end() > end)
    {
        let past = page.end().min(end);
        log.edit(|pages| {
            *pages.last_mut().expect("tail page") = page.capped(past.saturating_sub(page.first) as u32);
        });
    }
}

/// Cuts sorted disjoint ranges in one copy of the log. Surviving page slices share their storage.
fn take_out<T: Copy>(log: &mut Log<Page<T>>, ranges: &[Range<u64>]) {
    if !ranges.iter().any(|r| first_held(log, r.clone()).is_some()) {
        return;
    }
    log.edit(|pages| {
        let from = pages.partition_point(|p| p.begin() < ranges[0].start).saturating_sub(1);
        let past = pages.partition_point(|p| p.begin() < ranges.last().expect("occupied range").end);
        let mut kept = Vec::new();
        let mut cuts = ranges;
        for i in from..past {
            let page = &pages[i];
            let mut at = page.begin();
            let end = pages.get(i + 1).map_or(page.end(), |next| next.begin().min(page.end()));
            cuts = &cuts[cuts.partition_point(|r| r.end <= at)..];
            if cuts.first().is_none_or(|r| r.start >= end) {
                if at < end {
                    kept.push(page.slice(at..end));
                }
                continue;
            }
            for cut in cuts.iter().take_while(|r| r.start < end) {
                if at < cut.start {
                    kept.push(page.slice(at..cut.start));
                }
                at = cut.end;
            }
            if at < end {
                kept.push(page.slice(at..end));
            }
        }
        pages.splice(from..past, kept);
    });
}

/// Forgets the pages of `log` whose entries all lie before entry `index`.
fn forget_before<T: Copy>(log: &mut Log<Page<T>>, index: u64) {
    let dropped = log.read(|pages| pages.partition_point(|p| p.end() <= index));
    let start = log.start;
    log.forget(start + dropped);
}

/// Drops the entries of `log` before entry `index`, and the pages that held only them. The last
/// page stays when it can still grow, `limit` items at most, so appends go on filling it.
fn release_before<T: Copy>(log: &mut Log<Page<T>>, index: u64, limit: usize) {
    let dropped = log.read(|pages| {
        let count = pages.partition_point(|p| p.end() <= index);
        let reusable = count == pages.len()
            && pages.last().is_some_and(|p| p.end() == index && p.takes(index, p.per as usize, limit));
        count - usize::from(reusable)
    });
    log.forget(log.start + dropped);
    if log.read(|pages| pages.first().is_some_and(|p| p.begin() < index)) {
        log.edit(|pages| {
            pages[0].skip = (index - pages[0].first) as u32;
        });
    }
}

/// Writes `entry`'s `items` after the last entry of `log`. They go into the last page if it can
/// grow and has room within `limit` items, else into a new growable page with room for `entries`
/// entries, which it fills without moving.
fn grow<T: Copy>(log: &mut Log<Page<T>>, entry: u64, items: &[T], limit: usize, entries: usize) {
    if !log.last().is_some_and(|page| page.extend(entry, items, limit)) {
        let mut stored = Vec::with_capacity((items.len() * entries).clamp(items.len(), limit));
        stored.extend_from_slice(items);
        log.push(Page::new(entry, items.len(), stored, true));
    }
}

/// Writes entries from `entry` on, `per` items each, after the last entry of `log`: into its last
/// page while that can grow and has room within `limit` items, then into new pages.
fn grow_many<T: Copy>(
    log: &mut Log<Page<T>>,
    mut entry: u64,
    per: usize,
    mut items: &[T],
    limit: usize,
    reserve: usize,
) {
    if items.is_empty() {
        return;
    }
    if let Some(page) =
        log.last().filter(|p| p.end() == entry && p.per as usize == per && p.store.grows && p.cap == u32::MAX)
    {
        let mut stored = page.store.items.write().unwrap_or_else(PoisonError::into_inner);
        if stored.len() as u64 == (entry - page.first) * per as u64 {
            let n = items.len().min((limit - stored.len()) / per * per);
            stored.extend_from_slice(&items[..n]);
            items = &items[n..];
            entry += (n / per) as u64;
        }
    }
    for part in items.chunks(limit / per * per) {
        let mut stored = Vec::with_capacity(part.len().max((per * reserve).min(limit)));
        stored.extend_from_slice(part);
        log.push(Page::new(entry, per, stored, true));
        entry += (part.len() / per) as u64;
    }
}

/// Writes `entries` of a level, `per` items each, as new fixed-size pages inserted in order, each
/// holding as many entries as fit in `limit` items.
fn put<T: Copy>(log: &mut Log<Page<T>>, entries: &Range<u64>, items: &[T], per: usize, limit: usize) {
    let step = (limit / per.max(1)).max(1);
    for (k, chunk) in items.chunks(step * per.max(1)).enumerate() {
        let first = entries.start + (k * step) as u64;
        place(log, Page::new(first, per, chunk.to_vec(), false));
    }
}

/// Writable copies of the logs: every level's coordinates, and each row block's value logs.
struct Logs {
    axes: Vec<Log<AxisPage>>,
    blocks: Vec<Vec<Log<FramePage>>>,
}

impl Logs {
    fn cap_at(&mut self, end: u64) {
        for (level, axis) in self.axes.iter_mut().enumerate() {
            cap(axis, end / bucket_frames(level as u32));
        }
        for block in &mut self.blocks {
            for (slot, log) in block.iter_mut().enumerate() {
                cap(log, end / bucket_frames(slot.div_ceil(2) as u32));
            }
        }
    }
}

/// A sampled field's values over the axis, as frames and the levels of detail above them. Any level
/// may have gaps. Values are stored per row block of [`PAGE_ROWS`] rows.
#[derive(Clone, Default)]
pub(crate) struct Samples {
    /// Bounds of the full field when this snapshot is a view of selected tiles.
    #[cfg(feature = "gpu")]
    pub(crate) recorded: Option<([f64; 2], Option<[f32; 2]>)>,
    /// The frames this version reads, `start..end`, numbered from the first ever written.
    start: u64,
    end: u64,
    /// Frames before this were forgotten. Shared pages may still store some, and this version must
    /// not read them again.
    forgotten: u64,
    /// Per level from 0, its entries' coordinates. Empty until something is written.
    axes: Arc<[Log<AxisPage>]>,
    /// Per row block, its frames, then each level's least and greatest values.
    blocks: Arc<[Vec<Log<FramePage>>]>,
    /// The buckets appends are filling, shared between versions.
    filling: Arc<Mutex<Filling>>,
    /// Names what entries hold: versions with the same lineage hold the same coordinates and
    /// values at every entry both hold, so a view drawing one version and then another draws again
    /// only where their entries differ. Appends, forgets, inserts of entries not present, and
    /// removals keep it. The first write takes a new one, and so does whatever may write other
    /// values where entries were: an append to a version a newer one appended past, cutting a
    /// level short, or [`branch`](Samples::branch).
    lineage: u64,
    /// Shared by versions whose pages hold every entry of the older one where it held them, so what
    /// was built from the older one takes the newer one by adding its new entries.
    layout: u64,
    /// Identifies the prefix preserved by raw appends. Filling holes in a tile changes it,
    /// even when earlier entries stay at the same page addresses.
    append_history: u64,
}

/// The lineage of samples nothing was written to yet.
const UNWRITTEN: u64 = 0;

/// A lineage no samples have had yet.
fn new_lineage() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// The buckets appends are filling, one a level above frames: per row block, each row's least and
/// greatest value over the entries one level below folded in so far. An append folds in each frame
/// it writes, and each bucket it seals into the level above, so a bucket seals without reading its
/// eight entries again, and no append pays for a whole bucket at once. An entry that does not
/// continue the bucket held, as an older version appends, starts it over, or past its first entry
/// leaves none held. A bucket not held whole seals by reading its entries.
#[derive(Default)]
struct Filling(Vec<Filled>);

/// A bucket being filled: its index at its level, how many of its entries were folded in from its
/// first, and per row block, each row's least and greatest value so far, NaN while all are missing.
struct Filled {
    index: u64,
    folded: u64,
    blocks: Vec<Summary>,
}

#[derive(Default)]
struct Summary {
    sides: [Vec<f32>; 2],
    /// Empty for uniform rows. A set bit marks a row with an interruption.
    mixed: Vec<u64>,
}

/// No bucket's index.
const NOT_FILLED: u64 = u64::MAX;

impl Filling {
    /// Folds `entry` of the level below `level` into `level`'s bucket. `sides(b)` gives the entry's
    /// least and greatest values in row block `b` of `blocks`: a frame's one value for both.
    fn fold<'a>(
        &mut self,
        level: u32,
        entry: u64,
        blocks: usize,
        source: impl Fn(usize) -> ([&'a [f32]; 2], &'a [u64]),
    ) {
        let k = level as usize - 1;
        if self.0.len() <= k {
            self.0.resize_with(k + 1, || Filled { index: NOT_FILLED, folded: 0, blocks: Vec::new() });
        }
        let filled = &mut self.0[k];
        let (index, child) = (entry / 8, entry % 8);
        if filled.index != index || filled.folded != child {
            if child != 0 {
                filled.index = NOT_FILLED;
                return;
            }
            (filled.index, filled.folded) = (index, 1);
            filled.blocks.resize_with(blocks, Default::default);
            for (b, block) in filled.blocks.iter_mut().enumerate() {
                let (sides, mixed) = source(b);
                block.mixed.clear();
                block.mixed.extend_from_slice(mixed);
                for (out, values) in block.sides.iter_mut().zip(sides) {
                    out.clear();
                    out.extend_from_slice(values);
                }
            }
            return;
        }
        if filled.blocks.len() != blocks {
            filled.index = NOT_FILLED;
            return;
        }
        for (b, block) in filled.blocks.iter_mut().enumerate() {
            let [least, greatest] = &mut block.sides;
            let ([low, high], mixed) = source(b);
            if low.len() != least.len() || high.len() != greatest.len() {
                filled.index = NOT_FILLED;
                return;
            }
            let bits = &mut block.mixed;
            bits.resize(bits.len().max(mixed.len()), 0);
            for (word, mask) in bits.iter_mut().zip(mixed) {
                *word |= mask;
            }
            for (row, (out, &v)) in least.iter_mut().zip(low).enumerate() {
                if out.is_nan() != v.is_nan() {
                    mark_mixed(bits, row);
                }
                *out = out.min(v);
            }
            for (out, &v) in greatest.iter_mut().zip(high) {
                *out = out.max(v);
            }
        }
        filled.folded += 1;
    }

    /// `level`'s bucket `index` of `blocks` row blocks, taken if all eight of its entries were
    /// folded in.
    fn take(&mut self, level: u32, index: u64, blocks: usize) -> Option<Vec<Summary>> {
        let filled = self.0.get_mut(level as usize - 1)?;
        let whole = filled.index == index && filled.folded == 8 && filled.blocks.len() == blocks;
        whole.then(|| {
            filled.index = NOT_FILLED;
            std::mem::take(&mut filled.blocks)
        })
    }
}

/// Where a sampled field is read at one coordinate: the frame shown there, if held, and how far
/// toward the next frame the coordinate lies, from 0 to 1.
#[derive(Clone, Copy, Default)]
pub(crate) struct SamplePoint {
    pub(crate) frame: Option<u64>,
    pub(crate) t: f32,
}

impl SamplePoint {
    /// The coordinate a read `lag` behind `at` samples. Without `at`, or at positive infinity,
    /// which a view shows for the latest, the lag counts from `last`, the coordinate of the
    /// field's last frame. `None` when that is not known.
    pub(crate) fn coordinate(at: Option<f64>, lag: f64, last: impl FnOnce() -> Option<f64>) -> Option<f64> {
        Some(at.filter(|&at| at != f64::INFINITY).or_else(last)? - lag)
    }

    /// The value of `row` here: its frame's, mixed toward the next frame's where both have one.
    pub(crate) fn value(self, samples: &Samples, row: usize) -> Option<f64> {
        let frame = self.frame?;
        let a = samples.value(row, frame)?;
        if self.t == 0.0 {
            return Some(a);
        }
        let t = f64::from(self.t);
        Some(samples.value(row, frame + 1).map_or(a, |b| a + (b - a) * t))
    }
}

impl Samples {
    /// Writes `run`'s coordinates, then each row block's values and extents, side by side, for
    /// [`install_level`](Samples::install_level) to read.
    fn write_level(&self, run: &Run, rows: usize, out: &mut crate::wire::Out) {
        fn write<T: bytemuck::Pod>(log: &Log<Page<T>>, entries: Range<u64>, out: &mut crate::wire::Out) {
            for (page, range) in held(log, entries) {
                let at = |e: u64| (e - page.first) as usize * page.per as usize;
                page.read(|items| out.pod(&items[at(range.start)..at(range.end)]));
            }
        }
        write(&self.axes[run.level as usize], run.entries.clone(), out);
        for block in 0..rows.div_ceil(PAGE_ROWS) {
            let width = (rows - block * PAGE_ROWS).min(PAGE_ROWS);
            for side in 0..sides(run.level) {
                let pages = self.pages(block, run.level, side, run.entries.clone());
                let mut next = run.entries.start;
                let missing = |out: &mut crate::wire::Out, entries: u64| {
                    for _ in 0..entries as usize * width {
                        out.u32(f32::NAN.to_bits());
                    }
                };
                for (page, part) in &pages {
                    missing(out, part.start - next);
                    let per = page.per as usize;
                    let start = (part.start - page.first) as usize * per;
                    let end = (part.end - page.first) as usize * per;
                    page.read(|v| {
                        if per == width {
                            out.pod(&v[start..end]);
                        } else {
                            for entry in v[start..end].chunks_exact(per) {
                                out.pod(&entry[..width.min(per)]);
                                for _ in per..width {
                                    out.u32(f32::NAN.to_bits());
                                }
                            }
                        }
                    });
                    next = part.end;
                }
                missing(out, run.entries.end - next);
                next = run.entries.start;
                for (page, part) in &pages {
                    for _ in next..part.start {
                        out.pod(&NO_EXTENT);
                    }
                    page.extent(part.clone());
                    let extents = page.store.extents.lock().unwrap_or_else(PoisonError::into_inner);
                    out.pod(&extents[(part.start - page.first) as usize..(part.end - page.first) as usize]);
                    next = part.end;
                }
                for _ in next..run.entries.end {
                    out.pod(&NO_EXTENT);
                }
            }
        }
        if run.level > 0 {
            for (page, held) in self.axis_pages(run.level, run.entries.clone()) {
                for entry in held {
                    page.bucket(entry, |b| b.write(out));
                }
            }
        }
    }

    /// Writes the entries of every level from entry `starts(level)` on.
    pub(super) fn write_from(&self, rows: usize, starts: impl Fn(u32) -> u64, out: &mut crate::wire::Out) {
        for level in 0..=LEVELS {
            let entries = starts(level)..self.end / bucket_frames(level);
            if !entries.is_empty() {
                self.write_level(&Run { level, entries }, rows, out);
            }
        }
    }

    /// Reads what [`write_level`](Samples::write_level) wrote of `run` for `rows` rows into `logs`:
    /// after the entries they hold when `growing`, else in place.
    fn install_level(
        logs: &mut Logs,
        run: &Run,
        rows: usize,
        input: &mut crate::wire::In<'_>,
        growing: bool,
    ) -> Option<()> {
        fn install<T: bytemuck::Pod>(
            input: &mut crate::wire::In<'_>,
            log: &mut Log<Page<T>>,
            entries: &Range<u64>,
            per: usize,
            limit: usize,
            growing: bool,
            reserve: usize,
        ) -> Option<()> {
            let n = usize::try_from(entries.end.checked_sub(entries.start)?).ok()?.checked_mul(per)?;
            let raw = input.bytes(n.checked_mul(size_of::<T>())?)?;
            let mut copy = Vec::new();
            let items = bytemuck::try_cast_slice(raw).unwrap_or_else(|_| {
                copy.resize(n, T::zeroed());
                bytemuck::cast_slice_mut(&mut copy).copy_from_slice(raw);
                &copy
            });
            if growing {
                grow_many(log, entries.start, per, items, limit, reserve);
            } else {
                put(log, entries, items, per, limit);
            }
            Some(())
        }
        let level = run.level;
        let reserve = if level == 0 { OPENED } else { 1 };
        install(
            input,
            &mut logs.axes[level as usize],
            &run.entries,
            coordinates(level),
            FRAME_PAGE_WORDS / 2,
            growing,
            reserve,
        )?;
        for (b, block) in logs.blocks.iter_mut().enumerate() {
            let width = (rows - b * PAGE_ROWS).min(PAGE_ROWS);
            for side in 0..sides(level) {
                let log = &mut block[slot(level, side)];
                install(input, log, &run.entries, width, FRAME_PAGE_WORDS, growing, reserve)?;
                for (page, r) in held(log, run.entries.clone()) {
                    let from = (r.start - page.first) as usize;
                    let n = (r.end - r.start) as usize;
                    let raw = input.bytes(n.checked_mul(8)?)?;
                    // A page opened from a checkpoint may hold entries before these whose extents
                    // were never worked out.
                    if from > 0 && page.store.extents.lock().unwrap_or_else(PoisonError::into_inner).len() < from {
                        page.extent(page.first..r.start);
                    }
                    let mut extents = page.store.extents.lock().unwrap_or_else(PoisonError::into_inner);
                    let skip = extents.len().saturating_sub(from).min(n);
                    extents.extend(
                        raw[skip * 8..]
                            .as_chunks::<8>()
                            .0
                            .iter()
                            .map(|bytes| bytemuck::pod_read_unaligned::<[f32; 2]>(bytes)),
                    );
                }
            }
        }
        if level > 0 {
            for (page, held) in held(&logs.axes[level as usize], run.entries.clone()) {
                for e in held {
                    page.push_bucket(e, BucketInfo::read(input, rows)?);
                }
            }
        }
        Some(())
    }

    /// Reads what [`write_from`](Samples::write_from) wrote from the same `starts`, up to frame
    /// `end`, after the entries these samples hold. `None` when the bytes do not hold it.
    pub(super) fn install_from(
        &mut self,
        starts: impl Fn(u32) -> u64,
        end: u64,
        rows: usize,
        input: &mut crate::wire::In<'_>,
    ) -> Option<()> {
        let mut logs = self.append_logs(rows.div_ceil(PAGE_ROWS));
        for level in 0..=LEVELS {
            let entries = starts(level)..end / bucket_frames(level);
            if !entries.is_empty() {
                Self::install_level(&mut logs, &Run { level, entries }, rows, input, true)?;
            }
        }
        self.end = end;
        self.replace_logs(logs);
        Some(())
    }

    /// The same field-span payload is persisted on disk and installed by the renderer.
    pub(crate) fn span_bytes(&self, table: &str, field: &str, rows: usize, runs: &[Run]) -> Vec<u8> {
        let mut out = crate::wire::Out::default();
        out.bytes(b"LS01");
        out.str(table);
        out.str(field);
        out.u32(runs[0].level);
        out.len(rows);
        out.len(runs.len());
        for run in runs {
            out.u64(run.entries.start);
            out.u64(run.entries.end);
            out.bytes(&[0; 7][..coordinate_padding(out.0.len())]);
            self.write_level(run, rows, &mut out);
        }
        out.0
    }

    pub(crate) fn check_span(
        table: &str,
        field: &str,
        level: u32,
        expected: impl Iterator<Item = Range<u64>>,
        rows: usize,
        bytes: &[u8],
    ) -> Result<()> {
        let parsed = SpanFile::parse(bytes).ok_or_else(|| Error::invalid("invalid field span"))?;
        if parsed.table != table || parsed.field != field || parsed.rows != rows || parsed.level != level {
            return Err(Error::invalid("field span does not match the requested field"));
        }
        // A file may split one occupied range into adjacent runs. Consume the advertised
        // entries in order so a missing entry or an entry inside a gap fails the whole tile.
        let mismatch = || Error::invalid("field span does not cover the advertised entries");
        if parsed.runs.is_empty() {
            return Err(mismatch());
        }
        let mut runs = parsed.runs.into_iter();
        for range in expected {
            let mut next = range.start;
            while next < range.end {
                let (run, _) = runs.next().ok_or_else(mismatch)?;
                if run.entries.start != next || run.entries.end > range.end {
                    return Err(mismatch());
                }
                next = run.entries.end;
            }
        }
        if runs.next().is_some() {
            return Err(mismatch());
        }
        Ok(())
    }

    pub(crate) fn prepared_span(bytes: &[u8]) -> Option<Self> {
        SpanFile::parse(bytes)?.install()
    }

    /// The coordinates and values of every row over `run`, as [`read`](Samples::read) gives them.
    pub(crate) fn read_all(&self, run: &Run, rows: usize) -> (Vec<f64>, Vec<f32>) {
        let (at, _) = self.read(run, &[]);
        let n = run.len();
        let mut values = vec![f32::NAN; n * rows * sides(run.level)];
        for b in 0..self.blocks.len().min(rows.div_ceil(PAGE_ROWS)) {
            for side in 0..sides(run.level) {
                for (page, range) in self.pages(b, run.level, side, run.entries.clone()) {
                    let width = (rows - b * PAGE_ROWS).min(page.per as usize);
                    page.read(|items| {
                        for entry in range {
                            let src = (entry - page.first) as usize * page.per as usize;
                            let dst = (side * n + (entry - run.entries.start) as usize) * rows + b * PAGE_ROWS;
                            values[dst..dst + width].copy_from_slice(&items[src..src + width]);
                        }
                    });
                }
            }
        }
        (at, values)
    }

    /// Adds the entries of `run` from `source`, sharing its pages, and takes its lineage.
    pub(crate) fn borrow_run(&mut self, source: &Self, run: &Run) {
        fn borrow<T: Copy>(to: &mut Log<Page<T>>, from: &Log<Page<T>>, entries: Range<u64>) {
            for (page, part) in held(from, entries) {
                if to.last().is_some_and(|last| last.id == page.id && last.end() == part.start) {
                    to.edit(|pages| pages.last_mut().expect("adjoining page").cap = (part.end - page.first) as u32);
                } else {
                    place(to, page.slice(part));
                }
            }
        }
        let visible = source.visible(run.level);
        let run =
            Run { level: run.level, entries: run.entries.start.max(visible.start)..run.entries.end.min(visible.end) };
        let Some(axis) = source.axes.get(run.level as usize) else { return };
        let mut logs = self.logs_at(source.blocks.len(), run.level);
        borrow(&mut logs.axes[run.level as usize], axis, run.entries.clone());
        for (block, from) in logs.blocks.iter_mut().zip(source.blocks.iter()) {
            for side in 0..sides(run.level) {
                let i = slot(run.level, side);
                borrow(&mut block[i], &from[i], run.entries.clone());
            }
        }
        self.keep(logs);
        self.lineage = source.lineage;
    }

    /// Whether it holds every entry of `run`, and `run` has any.
    pub(crate) fn contains_run(&self, run: &Run) -> bool {
        !run.entries.is_empty() && self.missing(run.level, run.entries.clone()).is_empty()
    }

    /// Takes the lineage of `source`, whose values these share.
    pub(crate) fn same_lineage(&mut self, source: &Self) {
        self.lineage = source.lineage;
    }

    /// What names how its entries lie in pages (see the field).
    pub(crate) fn layout(&self) -> u64 {
        self.layout
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn append_history(&self) -> u64 {
        self.append_history
    }

    /// The live reader proved that all new entries follow the entries visible in `before`,
    /// including newly completed buckets at the end of its history.
    pub(crate) fn appended_to(&mut self, before: &Self) {
        self.layout = before.layout;
        self.append_history = before.append_history;
    }

    /// Drops the entries of `level` before entry `end`, as once they are archived. Frames keep their
    /// numbers, so those entries can be fetched again.
    pub(crate) fn release_level(&mut self, level: u32, end: u64) {
        if end == 0 || self.axes.len() <= level as usize {
            return;
        }
        let mut logs = self.logs_at(0, level);
        release_before(&mut logs.axes[level as usize], end, FRAME_PAGE_WORDS / 2);
        for block in &mut logs.blocks {
            for side in 0..sides(level) {
                release_before(&mut block[slot(level, side)], end, FRAME_PAGE_WORDS);
            }
        }
        self.keep(logs);
    }

    /// Drops every entry of the levels whose bits `levels` sets. The other levels keep their pages.
    pub(crate) fn clear_levels(&mut self, levels: u32) {
        let mut logs = self.logs_at(0, 0);
        for (level, axis) in logs.axes.iter_mut().enumerate() {
            if levels & (1 << level) == 0 {
                continue;
            }
            *axis = Log::default();
            for block in &mut logs.blocks {
                for side in 0..sides(level as u32) {
                    block[slot(level as u32, side)] = Log::default();
                }
            }
        }
        self.keep(logs);
    }

    /// Empty samples whose first frame will be numbered `first`. Samples decoded from bytes or
    /// gathered from others start here, so their frames keep their numbers.
    pub(crate) fn from_frame(first: u64) -> Samples {
        Samples { start: first, end: first, ..Samples::default() }
    }

    /// The first frame this version reads.
    pub(crate) fn start(&self) -> u64 {
        self.start
    }

    /// One past the last frame.
    pub(crate) fn end(&self) -> u64 {
        self.end
    }

    /// What names the values its entries hold (see the field).
    pub(crate) fn lineage(&self) -> u64 {
        self.lineage
    }

    /// Takes a new lineage, before inserting entries it removed again with values that may differ
    /// from those they held.
    pub(crate) fn branch(&mut self) {
        self.lineage = new_lineage();
        self.layout = self.lineage;
        self.append_history = self.lineage;
    }

    /// Sets the frames this version reads to `frames`. Decoding calls it after inserting the runs,
    /// to restore the encoded frame range.
    pub(crate) fn reads(&mut self, frames: Range<u64>) {
        #[cfg(feature = "gpu")]
        {
            self.recorded = None;
        }
        (self.start, self.end) = (frames.start, frames.end);
    }

    /// Samples that read `frames` but hold no entries: a sampled field in the base of a dataset
    /// written as time tiles.
    pub(crate) fn over(frames: Range<u64>) -> Samples {
        let mut empty = Samples::from_frame(frames.start);
        empty.reads(frames);
        empty
    }

    /// The entries of `level` this version reads: from the entry containing frame `start` through
    /// the last entry that ends by frame `end`.
    fn visible(&self, level: u32) -> Range<u64> {
        let k = 3 * level;
        self.start >> k..self.end >> k
    }

    /// Writable copies of the logs, covering at least levels 0 through [`LEVELS`] and `blocks` row
    /// blocks.
    fn logs(&self, blocks: usize) -> Logs {
        self.logs_at(blocks, LEVELS)
    }

    /// The highest level with stored pages. The binary format records it rather than assuming
    /// [`LEVELS`], which only bounds the levels appends write.
    pub(crate) fn levels(&self) -> u32 {
        self.axes.iter().rposition(|log| log.read(|pages| !pages.is_empty())).unwrap_or(0) as u32
    }

    /// The row blocks it stores values for, each of [`PAGE_ROWS`] rows.
    pub(crate) fn blocks(&self) -> usize {
        self.blocks.len()
    }

    fn logs_at(&self, blocks: usize, level: u32) -> Logs {
        let levels = (level as usize + 1).max(self.axes.len());
        let slots = 1 + 2 * levels.saturating_sub(1);
        let mut axes = self.axes.to_vec();
        axes.resize_with(levels, Log::default);
        let mut all = self.blocks.to_vec();
        all.resize_with(blocks.max(all.len()), Vec::new);
        for block in &mut all {
            block.resize_with(slots, Log::default);
        }
        Logs { axes, blocks: all }
    }

    fn keep(&mut self, logs: Logs) {
        self.layout = new_lineage();
        self.append_history = self.layout;
        self.replace_logs(logs);
    }

    /// Installs new page logs. An append preserves both the existing layout and the prefix
    /// used by cached trace plans.
    fn replace_logs(&mut self, logs: Logs) {
        #[cfg(feature = "gpu")]
        {
            self.recorded = None;
        }
        self.axes = logs.axes.into();
        self.blocks = logs.blocks.into();
    }

    /// The log of row block `block` holding `level`'s `side` values.
    fn log(&self, block: usize, level: u32, side: usize) -> Option<&Log<FramePage>> {
        self.blocks.get(block)?.get(slot(level, side))
    }

    /// The coordinate page of `level` containing entry `index`, if this version reads that entry
    /// and it is present.
    fn axis_page(&self, level: u32, index: u64) -> Option<AxisPage> {
        if !self.visible(level).contains(&index) {
            return None;
        }
        holding(self.axes.get(level as usize)?, index)
    }

    /// Whether no entry of any level is present.
    pub(crate) fn is_empty(&self) -> bool {
        self.axes.iter().enumerate().all(|(level, log)| first_held(log, self.visible(level as u32)).is_none())
    }

    /// Whether entry `index` of `level` is present.
    pub(crate) fn held(&self, level: u32, index: u64) -> bool {
        self.axis_page(level, index).is_some()
    }

    /// Coordinate `which` of entry `index` of `level`: a frame's own, or a bucket's first (0) or
    /// last (1) frame's.
    pub(crate) fn coordinate(&self, level: u32, index: u64, which: u32) -> Option<f64> {
        self.axis_page(level, index)?.coordinate(index, which)
    }

    /// The coordinate at which entry `index` of `level` is drawn: a frame's own, or a bucket's
    /// midpoint.
    pub(crate) fn drawn_at(&self, level: u32, index: u64) -> Option<f64> {
        self.axis_page(level, index)?.drawn(index)
    }

    /// The coordinate each entry of `run` is drawn at: a frame's own, or a bucket's midpoint. NaN
    /// for a missing entry.
    pub(crate) fn drawn(&self, run: &Run) -> Vec<f64> {
        let (at, _) = self.read(run, &[]);
        if run.level == 0 { at } else { at.chunks(2).map(|c| f64::midpoint(c[0], c[1])).collect() }
    }

    /// The coordinate of `frame`, if present.
    pub(crate) fn at(&self, frame: u64) -> Option<f64> {
        self.coordinate(0, frame, 0)
    }

    /// The runs of present entries, level by level, each run as long as its entries are contiguous.
    pub(crate) fn runs(&self) -> Vec<Run> {
        let mut runs = Vec::new();
        for (level, log) in self.axes.iter().enumerate() {
            let level = level as u32;
            for (_, entries) in held(log, self.visible(level)) {
                join(&mut runs, Run { level, entries });
            }
        }
        runs
    }

    /// Entries a time archive can publish. A bucket crossing the retention boundary may
    /// still serve an in-memory view, but its extrema include frames the archive has dropped.
    pub(super) fn archive_runs(&self) -> Vec<Run> {
        let mut runs = self.runs();
        runs.retain_mut(|run| {
            run.entries.start = run.entries.start.max(self.start.div_ceil(bucket_frames(run.level)));
            !run.entries.is_empty()
        });
        runs
    }

    /// The runs the binary format stores: every present run, minus the buckets whose eight entries
    /// one level below are all present, since decoding derives those.
    pub(crate) fn stored_runs(&self) -> Vec<Run> {
        let runs = self.runs();
        let mut stored = Vec::new();
        for run in &runs {
            if run.level == 0 {
                stored.push(run.clone());
                continue;
            }
            // Buckets derivable from the runs one level below, in order. This run omits them.
            let derived = runs
                .iter()
                .filter(|r| r.level + 1 == run.level)
                .map(|r| r.entries.start.div_ceil(8)..r.entries.end / 8)
                .filter(|d| !d.is_empty());
            let mut at = run.entries.start;
            for d in derived {
                let (from, to) = (d.start.max(at), d.end.min(run.entries.end));
                if from >= to {
                    continue;
                }
                if at < from {
                    stored.push(Run { level: run.level, entries: at..from });
                }
                at = to;
            }
            if at < run.entries.end {
                stored.push(Run { level: run.level, entries: at..run.entries.end });
            }
        }
        stored
    }

    /// The first and last coordinates of the entries this version reads: its first and last frames'
    /// where it holds them, else those of the coarser buckets covering them, as time tiles hold
    /// before their finer spans arrive. Forgetting frames moves the first to the first kept.
    pub(crate) fn span(&self) -> Option<[f64; 2]> {
        #[cfg(feature = "gpu")]
        if let Some((time, _)) = self.recorded {
            return Some(time);
        }
        let mut span: Option<[f64; 2]> = None;
        for (level, log) in self.axes.iter().enumerate() {
            let pages = held(log, self.visible(level as u32));
            let (Some((first, a)), Some((last, b))) = (pages.first(), pages.last()) else { continue };
            let (Some(lo), Some(hi)) = (first.coordinate(a.start, 0), last.coordinate(b.end - 1, 1)) else { continue };
            span = Some(span.map_or([lo, hi], |s| [s[0].min(lo), s[1].max(hi)]));
        }
        // A held frame at either end is exact. A coarser bucket covering an end can reach past it,
        // as one that began before the frames forgotten does.
        let first = self.at(self.start);
        let last = self.end.checked_sub(1).and_then(|frame| self.at(frame));
        span.map(|[lo, hi]| [first.unwrap_or(lo), last.unwrap_or(hi)])
    }

    /// Whether a newer version appended frames past this version's end, which an append here
    /// numbers again with its own values.
    fn outgrown(&self) -> bool {
        self.axes.first().is_some_and(|log| {
            let stored = |page: AxisPage| page.first + (page.read(<[f64]>::len) / page.per.max(1) as usize) as u64;
            log.outgrown() || log.last().is_some_and(|page| stored(page) > self.end)
        })
    }

    fn append_logs(&mut self, blocks: usize) -> Logs {
        let mut logs = self.logs(blocks);
        if self.outgrown() {
            logs.cap_at(self.end);
            self.filling = Arc::default();
            self.branch();
        } else if self.lineage == UNWRITTEN {
            self.branch();
        }
        logs
    }

    /// The coordinate of the last frame, or if that frame is missing, the end of the span across
    /// all levels.
    fn last_coordinate(&self) -> Option<f64> {
        self.end.checked_sub(1).and_then(|f| self.at(f)).or_else(|| self.span().map(|s| s[1]))
    }

    #[cfg(test)]
    pub(crate) fn append(&mut self, at: &[f64], values: &Values, rows: usize) -> Result<()> {
        self.append_with(at, values, rows, None)
    }

    /// Appends frame-major values. Whole buckets inside this batch can reuse a sibling field's time signatures.
    pub(super) fn append_with(
        &mut self,
        at: &[f64],
        values: &Values,
        rows: usize,
        sibling: Option<&Self>,
    ) -> Result<()> {
        let first = self.end;
        let sibling = sibling.filter(|s| s.end.checked_sub(at.len() as u64) == Some(first));

        if at.len().checked_mul(rows) != Some(values.len()) {
            return Err(Error::invalid(format!("{} values for {} frames of {rows} rows", values.len(), at.len())));
        }
        self.end.checked_add(at.len() as u64).ok_or_else(|| Error::invalid("too many frames"))?;
        let mut last = self.last_coordinate();
        for &t in at {
            if !t.is_finite() {
                return Err(Error::invalid("a frame's coordinate must be finite"));
            }
            if last.is_some_and(|last| t < last) {
                return Err(Error::invalid("frame coordinates must not decrease"));
            }
            last = Some(t);
        }
        let blocks = rows.div_ceil(PAGE_ROWS);
        let mut logs = self.append_logs(blocks);
        let filling = self.filling.clone();
        let mut filling = filling.lock().unwrap_or_else(PoisonError::into_inner);
        // The values as `f32`, NaN where missing: as stored when they are, else converted at once.
        let converted: Vec<f32>;
        let floats = if let Some(floats) = values.floats() {
            floats
        } else {
            converted = values.map_numbers(|value| value.map_or(f32::NAN, |x| x as f32));
            &converted
        };
        for (f, &t) in at.iter().enumerate() {
            let frame = self.end;
            let frame_values = &floats[f * rows..(f + 1) * rows];
            let block = |b: usize| frame_values.get(b * PAGE_ROWS..rows.min((b + 1) * PAGE_ROWS)).unwrap_or(&[]);
            // Every row block opens its next page in the same frame: make room for them all at once.
            let opens = |log: &Vec<Log<FramePage>>| {
                !log[0].last().is_some_and(|p| p.takes(frame, block(0).len(), FRAME_PAGE_WORDS))
            };
            if blocks > 1 && logs.blocks.first().is_some_and(opens) {
                crate::room::make_room(blocks * FRAME_PAGE_WORDS * size_of::<f32>());
            }
            for (b, log) in logs.blocks.iter_mut().enumerate().take(blocks) {
                grow(&mut log[0], frame, block(b), FRAME_PAGE_WORDS, OPENED);
            }
            grow(&mut logs.axes[0], frame, &[t], FRAME_PAGE_WORDS / 2, OPENED);
            self.end += 1;
            filling.fold(1, frame, logs.blocks.len(), |b| ([block(b), block(b)], &[][..]));
            seal(&mut logs, frame, &mut filling, first, sibling);
        }
        self.replace_logs(logs);
        Ok(())
    }

    /// Appends frames for some rows: `values` holds `at.len()` frames of one value per row in
    /// `rows`, frame-major. The other rows of `total` repeat their value from the last frame, or
    /// are missing if there is none.
    pub(crate) fn append_rows(
        &mut self,
        at: &[f64],
        values: &Values,
        rows: &[usize],
        total: usize,
        sibling: Option<&Self>,
    ) -> Result<()> {
        let given = rows.len();
        if at.len().checked_mul(given) != Some(values.len()) {
            return Err(Error::invalid(format!("{} values for {} frames of {given} rows", values.len(), at.len())));
        }
        let mut frame = vec![f32::NAN; total];
        if self.end > self.start {
            self.read_frame(self.end - 1, &mut frame);
        }
        let mut dense =
            Vec::with_capacity(at.len().checked_mul(total).ok_or_else(|| Error::invalid("too many values"))?);
        let floats = values.map_numbers(|value| value.map_or(f32::NAN, |x| x as f32));
        for f in 0..at.len() {
            for (k, &row) in rows.iter().enumerate() {
                frame[row] = floats[f * given + k];
            }
            dense.extend_from_slice(&frame);
        }
        self.append_with(at, &Values::from(dense), total, sibling)
    }

    /// Inserts `run`, none of whose entries may be present yet. `coordinates` holds
    /// [`coordinates`] per entry, and `values` holds its values for `rows` rows, entry-major. At
    /// level 0 that is one value per row. Above it, every entry's least values come first, then
    /// every entry's greatest. Frames the run covers outside this version's range extend the range.
    ///
    /// Errors if the level is above [`MAX_LEVEL`], the sizes do not match, the coordinates are not
    /// finite and non-decreasing, the run starts before forgotten frames, or an entry is present.
    pub(crate) fn insert(
        &mut self,
        run: &Run,
        coordinates: &[f64],
        values: &[f32],
        rows: usize,
        buckets: &[BucketInfo],
    ) -> Result<()> {
        self.validate_run(run, coordinates, values, rows, buckets)?;
        self.check_times(run, coordinates)?;
        self.insert_run(run, coordinates, values, rows, buckets)
    }

    fn validate_run(
        &self,
        run: &Run,
        coordinates: &[f64],
        values: &[f32],
        rows: usize,
        buckets: &[BucketInfo],
    ) -> Result<()> {
        let expected = if run.level == 0 { 0 } else { run.len() };
        if buckets.len() != expected || buckets.iter().any(|b| !b.valid(rows)) {
            return Err(Error::invalid("invalid bucket metadata"));
        }
        let level = run.level;
        if level > MAX_LEVEL {
            return Err(Error::invalid(format!("level {level} is above the highest level, {MAX_LEVEL}")));
        }
        if run.entries.is_empty() || run.sizes(rows) != Some((coordinates.len(), values.len())) {
            return Err(Error::invalid(format!("wrong sizes for {} level-{level} entries and {rows} rows", run.len())));
        }
        if coordinates.iter().any(|c| !c.is_finite()) || coordinates.windows(2).any(|w| w[1] < w[0]) {
            return Err(Error::invalid("a run's coordinates must be finite and must not decrease"));
        }
        let frames = run.frames();
        if run.entries.end.checked_mul(bucket_frames(level)).is_none() {
            return Err(Error::invalid("the run ends past the largest frame number"));
        }
        if frames.start < self.forgotten {
            return Err(Error::invalid("the run starts at a forgotten frame"));
        }
        Ok(())
    }

    fn check_times(&self, run: &Run, at: &[f64]) -> Result<()> {
        let frames = run.frames();
        for (level, log) in self.axes.iter().enumerate() {
            if log.len() == 0 {
                continue;
            }
            let level = level as u32;
            let width = bucket_frames(level);
            let overlap = frames.start / width..frames.end.div_ceil(width);
            let visible = self.visible(level);
            let before = last_coordinate_in(log, visible.start..overlap.start.min(visible.end));
            let after =
                first_held(log, overlap.end.max(visible.start)..visible.end).and_then(|i| self.coordinate(level, i, 0));
            if before.is_some_and(|t| t > at[0]) || after.is_some_and(|t| t < at[at.len() - 1]) {
                return Err(Error::invalid("a field's coordinates must not decrease between runs"));
            }
            if level != run.level {
                for (page, entries) in self.axis_pages(level, overlap) {
                    let per = coordinates(level);
                    let start = (entries.start - page.first) as usize * per;
                    let end = (entries.end - page.first) as usize * per;
                    let other = Run { level, entries };
                    if !page.read(|times| run.ordered_with(at, &other, &times[start..end])) {
                        return Err(Error::invalid("a bucket's coordinates conflict with its frames"));
                    }
                }
            }
        }
        Ok(())
    }

    fn insert_run(
        &mut self,
        run: &Run,
        coordinates: &[f64],
        values: &[f32],
        rows: usize,
        buckets: &[BucketInfo],
    ) -> Result<()> {
        let level = run.level;
        let (per, sides) = (self::coordinates(level), sides(level));
        let frames = run.frames();
        let visible = self.visible(level);
        let within = run.entries.start.max(visible.start)..run.entries.end.min(visible.end);
        if self.axes.get(level as usize).is_some_and(|log| first_held(log, within).is_some()) {
            return Err(Error::invalid(format!("entries {:?} of level {level} are already present", run.entries)));
        }
        if self.lineage == UNWRITTEN {
            self.lineage = new_lineage();
        }
        let blocks = rows.div_ceil(PAGE_ROWS);
        let mut logs = self.logs_at(blocks, level);
        logs.cap_at(self.end);
        put(&mut logs.axes[level as usize], &run.entries, coordinates, per, FRAME_PAGE_WORDS / 2);
        if level > 0 {
            for (page, part) in held(&logs.axes[level as usize], run.entries.clone()) {
                for i in part {
                    page.push_bucket(i, buckets[(i - run.entries.start) as usize].clone());
                }
            }
        }
        let n = run.len();
        for (b, block) in logs.blocks.iter_mut().enumerate().take(blocks) {
            let width = rows.min((b + 1) * PAGE_ROWS) - b * PAGE_ROWS;
            for side in 0..sides {
                let side_values = &values[side * n * rows..(side + 1) * n * rows];
                let mut page = Vec::with_capacity(n * width);
                for entry in side_values.chunks(rows) {
                    page.extend_from_slice(&entry[b * PAGE_ROWS..b * PAGE_ROWS + width]);
                }
                let log = &mut block[slot(level, side)];
                put(log, &run.entries, &page, width, FRAME_PAGE_WORDS);
            }
        }
        self.keep(logs);
        if self.start == self.end {
            (self.start, self.end) = (frames.start, frames.end);
        } else {
            self.start = self.start.min(frames.start);
            self.end = self.end.max(frames.end);
        }
        Ok(())
    }

    /// Removes the entries within `run`, as when a time tile span is no longer
    /// needed. The entries left hold what they held, so the lineage stays: whoever inserts the
    /// entries again with values that may differ takes a new one first (see [`branch`](Samples::branch)).
    pub(crate) fn remove(&mut self, run: &Run) {
        self.remove_ranges(run.level, std::slice::from_ref(&run.entries));
    }

    fn remove_ranges(&mut self, level: u32, ranges: &[Range<u64>]) {
        if self.axes.get(level as usize).is_none() {
            return;
        }
        let mut logs = self.logs_at(0, level);
        take_out(&mut logs.axes[level as usize], ranges);
        for block in &mut logs.blocks {
            for side in 0..sides(level) {
                take_out(&mut block[slot(level, side)], ranges);
            }
        }
        self.keep(logs);
    }

    fn stored_rows(&self, level: u32, entries: Range<u64>) -> usize {
        (0..self.blocks.len())
            .rev()
            .find_map(|block| {
                self.pages(block, level, 0, entries.clone())
                    .iter()
                    .map(|(p, _)| block * PAGE_ROWS + p.per as usize)
                    .max()
            })
            .unwrap_or(0)
    }

    /// Count resident entries and find their changed parents in bounded batches.
    fn changed_parents(
        &self,
        run: &Run,
        at: &[f64],
        values: &[f32],
        rows: usize,
        buckets: &[BucketInfo],
    ) -> (usize, Vec<Range<u64>>) {
        let mut count = 0;
        let mut changes: Vec<Range<u64>> = Vec::new();
        let per = coordinates(run.level);
        for (axis, entries) in self.axis_pages(run.level, run.entries.clone()) {
            let width = self.stored_rows(run.level, entries.clone());
            let batch = (FRAME_PAGE_WORDS / width.max(1) / per).max(1) as u64;
            let mut first = entries.start;
            while first < entries.end {
                let past = first.saturating_add(batch).min(entries.end);
                let part = Run { level: run.level, entries: first..past };
                let (times, old) = self.read_all(&part, width);
                count += part.len();
                for (j, entry) in part.entries.clone().enumerate() {
                    let parent = entry / 8;
                    if changes.last().is_some_and(|r| parent < r.end) {
                        continue;
                    }
                    let i = (entry - run.entries.start) as usize;
                    let same = times[j * per..(j + 1) * per]
                        .iter()
                        .zip(&at[i * per..])
                        .all(|(a, b)| a.to_bits() == b.to_bits())
                        && (run.level == 0 || axis.bucket(entry, |b| *b == buckets[i]))
                        && (0..sides(run.level)).all(|side| {
                            let a = (side * part.len() + j) * width;
                            let b = (side * run.len() + i) * rows;
                            same_values(&old[a..a + width], &values[b..b + rows])
                        });
                    if !same {
                        match changes.last_mut() {
                            Some(r) if r.end == parent => r.end += 1,
                            _ => changes.push(parent..parent + 1),
                        }
                    }
                }
                first = past;
            }
        }
        (count, changes)
    }

    /// Writes a patch run. Replacing a suffix changes every intersecting ancestor and
    /// the partial buckets an append was filling. Rebuild only the affected subtree.
    pub(super) fn write_run(
        &mut self,
        run: &Run,
        at: &[f64],
        values: &[f32],
        table_rows: usize,
        buckets: &[BucketInfo],
    ) -> Result<bool> {
        let level = run.level;
        if Run::checked(level, run.entries.clone()).is_none() {
            return Err(Error::invalid("invalid sampled run range or level"));
        }
        let per_row = run.sizes(1).ok_or_else(|| Error::invalid("too many entries"))?.1;
        let rows = values.len() / per_row;
        if rows > table_rows {
            return Err(Error::invalid(format!("values for {rows} rows, but the table has {table_rows}")));
        }
        self.validate_run(run, at, values, rows, buckets)?;
        let visible = self.visible(level);
        let replaced = self.axes.get(level as usize).is_some_and(|log| {
            let first = run.entries.start.max(visible.start);
            first_held(log, first..run.entries.end.min(visible.end)).is_some()
                && first_held(log, run.entries.end..visible.end).is_none()
        });
        let top = self.levels();
        if replaced {
            let (held, mut changes) = self.changed_parents(run, at, values, rows, buckets);
            if changes.is_empty() && held == run.len() {
                return Ok(false);
            }
            self.remove(&Run { level, entries: run.entries.start..u64::MAX });
            if !changes.is_empty() {
                for parent in level + 1..=top {
                    self.remove_ranges(parent, &changes);
                    for r in &mut changes {
                        *r = r.start / 8..r.end.div_ceil(8);
                    }
                    merge_sorted(&mut changes);
                }
            }
        }
        self.check_times(run, at)?;
        self.branch();
        self.filling = Arc::default();
        self.insert_run(run, at, values, rows, buckets)?;
        let frames = run.frames();
        for parent in level.min(top + 1).max(1)..=top.max(level) {
            let width = bucket_frames(parent);
            let entries =
                if parent > top { self.visible(parent) } else { frames.start / width..frames.end.div_ceil(width) };
            self.derive_within(parent, entries, true)?;
        }
        Ok(true)
    }

    /// Writes each missing bucket whose eight children are present.
    pub(crate) fn derive(&mut self, level: u32) -> Result<()> {
        self.derive_within(level, self.visible(level), false)
    }

    fn derive_within(&mut self, level: u32, entries: Range<u64>, check_held: bool) -> Result<()> {
        let children = entries.start.saturating_mul(8)..entries.end.saturating_mul(8);
        let mut below = Vec::new();
        for (_, entries) in self.axis_pages(level - 1, children) {
            join(&mut below, Run { level: level - 1, entries });
        }
        for run in below {
            let buckets = run.entries.start.div_ceil(8)..run.entries.end / 8;
            if check_held {
                for (_, entries) in self.axis_pages(level, buckets.clone()) {
                    self.derive_run(&Run { level, entries }, true)?;
                }
            }
            for entries in self.missing(level, buckets) {
                self.derive_run(&Run { level, entries }, false)?;
            }
        }
        Ok(())
    }

    fn derive_run(&mut self, run: &Run, present: bool) -> Result<()> {
        let level = run.level;
        let children = run.entries.start * 8..run.entries.end * 8;
        let rows = self.stored_rows(level - 1, children);
        let rows = if present { rows.max(self.stored_rows(level, run.entries.clone())) } else { rows };
        let logs = self.logs_at(self.blocks.len(), level);
        let n = run.len();
        let mut coordinates = Vec::with_capacity(n * 2);
        let mut values = vec![f32::NAN; n * 2 * rows];
        let mut infos = Vec::with_capacity(n);
        for (i, entry) in run.entries.clone().enumerate() {
            let children = entry * 8..entry * 8 + 8;
            let pages = held(&logs.axes[level as usize - 1], children.clone());
            coordinates.extend([
                pages[0].0.coordinate(children.start, 0).expect("held child"),
                pages.last().expect("held children").0.coordinate(children.end - 1, 1).expect("held child"),
            ]);
            let summaries = read_bucket(&logs, level, &children);
            for (block, summary) in summaries.iter().enumerate() {
                for (side, v) in summary.sides.iter().enumerate().filter(|(_, v)| !v.is_empty()) {
                    let start = (side * n + i) * rows + block * PAGE_ROWS;
                    values[start..start + v.len()].copy_from_slice(v);
                }
            }
            infos.push(bucket_info(time_signature(level, &pages), &summaries));
        }
        if present {
            let (at, stored) = self.read_all(run, rows);
            if !at.iter().zip(coordinates).all(|(a, b)| a.to_bits() == b.to_bits())
                || !same_values(&stored, &values)
                || self.bucket_infos(run) != infos
            {
                return Err(Error::invalid(format!("level {level} bucket conflicts with its children")));
            }
            Ok(())
        } else {
            self.validate_run(run, &coordinates, &values, rows, &infos)?;
            self.insert_run(run, &coordinates, &values, rows, &infos)
        }
    }

    /// The ranges of `entries` of `level` that are present, each as long as its entries are
    /// contiguous.
    pub(crate) fn present(&self, level: u32, entries: Range<u64>) -> Vec<Range<u64>> {
        let mut out: Vec<Range<u64>> = Vec::new();
        let Some(log) = self.axes.get(level as usize) else { return out };
        let visible = self.visible(level);
        for (_, range) in held(log, entries.start.max(visible.start)..entries.end.min(visible.end)) {
            match out.last_mut() {
                Some(last) if last.end == range.start => last.end = range.end,
                _ => out.push(range),
            }
        }
        out
    }

    /// The ranges of `entries` of `level` that are not present.
    fn missing(&self, level: u32, entries: Range<u64>) -> Vec<Range<u64>> {
        let mut out = Vec::new();
        let mut at = entries.start;
        for range in self.present(level, entries.clone()) {
            if at < range.start {
                out.push(at..range.start);
            }
            at = range.end;
        }
        if at < entries.end {
            out.push(at..entries.end);
        }
        out
    }

    /// `run`'s coordinates, and its values for rows `rows` in that order, in
    /// [`insert`](Samples::insert)'s layout. Missing entries read as NaN.
    pub(crate) fn read(&self, run: &Run, rows: &[usize]) -> (Vec<f64>, Vec<f32>) {
        let per = coordinates(run.level);
        let n = run.len();
        let mut at = Vec::with_capacity(n * per);
        for (page, range) in self.axis_pages(run.level, run.entries.clone()) {
            let (from, to) = ((range.start - page.first) as usize * per, (range.end - page.first) as usize * per);
            page.read(|c| at.extend_from_slice(&c[from..to]));
        }
        at.resize(n * per, f64::NAN);
        let sides = sides(run.level);
        let mut values = vec![f32::NAN; sides * n * rows.len()];
        // Group rows by row block, so each page is read once for all of a block's rows.
        let mut by_block: Vec<(usize, usize)> =
            rows.iter().enumerate().map(|(i, &row)| (row >> PAGE_BITS, i)).collect();
        by_block.sort_unstable();
        for group in by_block.chunk_by(|a, b| a.0 == b.0) {
            for side in 0..sides {
                for (page, range) in self.pages(group[0].0, run.level, side, run.entries.clone()) {
                    page.read(|stored| {
                        for e in range {
                            let base = ((e - page.first) * u64::from(page.per)) as usize;
                            let out = side * n * rows.len() + (e - run.entries.start) as usize * rows.len();
                            for &(_, i) in group {
                                let local = rows[i] & PAGE_MASK;
                                if local < page.per as usize {
                                    values[out + i] = stored[base + local];
                                }
                            }
                        }
                    });
                }
            }
        }
        (at, values)
    }

    /// Forgets frames before coordinate `before`, dropping pages that contain only forgotten
    /// entries. Returns whether anything was forgotten.
    pub(crate) fn forget(&mut self, before: f64) -> bool {
        let first = self.bound(before, false).min(self.end);
        if first <= self.start {
            return false;
        }
        (self.start, self.forgotten) = (first, first);
        let mut logs = self.logs(0);
        for (level, log) in logs.axes.iter_mut().enumerate() {
            forget_before(log, first >> (3 * level));
        }
        for block in &mut logs.blocks {
            for (s, log) in block.iter_mut().enumerate() {
                forget_before(log, first >> (3 * s.div_ceil(2)));
            }
        }
        self.keep(logs);
        true
    }

    /// Counts the entries of `level` before `at`, or at or before it with `past`. Compares each
    /// entry's coordinate `which`. The last coordinate (1) counts entries wholly before `at`, and
    /// the first (0) counts entries begun before it. Returns `Ok(count)` when the present entries
    /// determine it, or `Err(start)` with the first entry of the gap containing `at`.
    fn locate(&self, level: u32, at: f64, past: bool, which: u32) -> std::result::Result<u64, u64> {
        let before = |t: f64| if past { t <= at } else { t < at };
        let visible = self.visible(level);
        let Some(log) = self.axes.get(level as usize) else { return Err(visible.start) };
        // Where the entries are present, a binary search over their coordinates finds it. Across a
        // gap, the search over pages below tells which coarser level holds it.
        let coordinate = |i| holding(log, i).and_then(|p| p.coordinate(i, which));
        let (mut lo, mut hi) = (visible.start, visible.end);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let Some(t) = coordinate(mid) else { break };
            if before(t) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo == hi
            && (lo == visible.start || coordinate(lo - 1).is_some_and(before))
            && (lo == visible.end || coordinate(lo).is_some_and(|t| !before(t)))
        {
            return Ok(lo);
        }
        let pages = held(log, visible.clone());
        // The first page whose last entry does not lie before `at`.
        let i = pages.partition_point(|(p, r)| p.coordinate(r.end - 1, which).is_some_and(before));
        let gap = if i == 0 { visible.start } else { pages[i - 1].1.end };
        let Some((page, range)) = pages.get(i) else {
            return if gap == visible.end { Ok(gap) } else { Err(gap) };
        };
        let per = page.per as usize;
        let edge = (which as usize).min(per - 1);
        let n = page.read(|c| {
            let entries = &c[(range.start - page.first) as usize * per..(range.end - page.first) as usize * per];
            let (mut lo, mut hi) = (0, entries.len() / per);
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if before(entries[mid * per + edge]) {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            lo
        }) as u64;
        if n > 0 || range.start == gap { Ok(range.start + n) } else { Err(gap) }
    }

    /// The number of frames before `at` (at or before it, with `past`), as an absolute frame index
    /// clamped to `start..=end`. Counts frames where present, and elsewhere whole buckets of the
    /// finest level present. If no level determines it, returns where the gap containing `at`
    /// starts.
    pub(crate) fn bound(&self, at: f64, past: bool) -> u64 {
        let mut hole = None;
        for level in 0..self.axes.len() as u32 {
            match self.locate(level, at, past, 1) {
                Ok(n) => return n.saturating_mul(bucket_frames(level)).clamp(self.start, self.end),
                Err(gap) if first_held(&self.axes[level as usize], self.visible(level)).is_some() => {
                    hole = Some(gap.saturating_mul(bucket_frames(level)));
                }
                Err(_) => {}
            }
        }
        hole.unwrap_or(self.start).clamp(self.start, self.end)
    }

    /// The fractional number of frames at or before `at`, as precise as the finest level that
    /// determines it. Exact where frames are present. Elsewhere it is the whole buckets at or
    /// before `at`, plus a fraction of the next bucket set by where `at` lies between that bucket's
    /// first and last frame coordinates. A level whose every bucket lies before `at` does not
    /// determine it while frames follow its last whole bucket: their coordinates are unknown to it.
    fn position(&self, at: f64) -> Option<f64> {
        (0..self.axes.len() as u32).find_map(|level| {
            let n = self.locate(level, at, true, 1).ok()?;
            let span = bucket_frames(level);
            if n == self.visible(level).end && n.saturating_mul(span) < self.end {
                return None;
            }
            let into = match (self.coordinate(level, n, 0), self.coordinate(level, n, 1)) {
                (Some(first), Some(last)) if level > 0 && first <= at && first < last => (at - first) / (last - first),
                _ => 0.0,
            };
            Some((n as f64 + into) * span as f64)
        })
    }

    /// The frames a trace over coordinates `across` draws. They run from the last frame at or
    /// before its start through the first frame after its end, as precisely as the present levels
    /// allow, and to the first or last frame where they cannot tell.
    pub(crate) fn across(&self, [x0, x1]: [f64; 2]) -> Range<u64> {
        let first = self.position(x0).map_or(self.start, |a| (a.floor() as u64).saturating_sub(1).max(self.start));
        let last = self.position(x1).map_or(self.end, |b| (b.ceil() as u64).saturating_add(1).min(self.end));
        first..last.max(first)
    }

    /// One past the last frame at or before coordinate `at`, as precisely as the present levels
    /// allow, and the end where they cannot tell.
    pub(crate) fn through(&self, at: f64) -> u64 {
        self.position(at).map_or(self.end, |n| (n.floor() as u64).clamp(self.start, self.end))
    }

    /// The first frame from `frame` on that any level has present, which is where a gap ends.
    fn next_held(&self, frame: u64) -> Option<u64> {
        let mut next: Option<u64> = None;
        for (level, log) in self.axes.iter().enumerate() {
            let (span, visible) = (bucket_frames(level as u32), self.visible(level as u32));
            if let Some(entry) = first_held(log, (frame / span).max(visible.start)..visible.end) {
                let at = (entry * span).max(frame);
                next = Some(next.map_or(at, |n| n.min(at)));
            }
        }
        next
    }

    /// The entries covering frames `frames`, left to right, as `(level, index)`. Each step takes
    /// the coarsest present bucket that fits in the remaining frames, or a present frame (level 0).
    /// If neither exists, it takes the finest present bucket containing the frame, which can extend
    /// past `frames`. Frames no level has are skipped.
    pub(crate) fn pieces(&self, frames: Range<u64>) -> Vec<(u32, u64)> {
        let mut pieces = Vec::new();
        let (mut f, end) = (frames.start.max(self.start), frames.end.min(self.end));
        while f < end {
            let fits = (1..=self.levels()).rev().find(|&k| {
                let span = bucket_frames(k);
                f.is_multiple_of(span) && f.saturating_add(span) <= end && self.held(k, f / span)
            });
            if let Some(k) = fits {
                pieces.push((k, f / bucket_frames(k)));
                f += bucket_frames(k);
            } else if self.held(0, f) {
                pieces.push((0, f));
                f += 1;
            } else if let Some(k) = (1..=self.levels()).find(|&k| self.held(k, f / bucket_frames(k))) {
                let bucket = f / bucket_frames(k);
                pieces.push((k, bucket));
                f = (bucket + 1) * bucket_frames(k);
            } else {
                let Some(next) = self.next_held(f + 1) else { break };
                f = next;
            }
        }
        pieces
    }

    /// The runs that draw frames `frames` at `level`, left to right. Uses that level's entries
    /// where present. Elsewhere it uses finer entries that hold all of a missing entry's frames,
    /// which draw them exactly. Failing that, it uses, as a placeholder, the entry of the nearest
    /// coarser level that contains them, and failing that, what finer entries there are. Frames no
    /// level has are not drawn.
    pub(crate) fn cover(&self, frames: Range<u64>, level: u32) -> Vec<Run> {
        let mut runs = Vec::new();
        let frames = frames.start.max(self.start)..frames.end.min(self.end);
        self.cover_into(frames, level.min(self.levels()), &mut runs);
        runs
    }

    fn cover_into(&self, frames: Range<u64>, level: u32, runs: &mut Vec<Run>) {
        let span = bucket_frames(level);
        let (mut e, last) = (frames.start / span, frames.end.div_ceil(span));
        let visible = self.visible(level);
        while e < last {
            let here = self
                .axes
                .get(level as usize)
                .and_then(|log| first_range(log, e.max(visible.start)..last.min(visible.end)));
            if let Some(range) = here.filter(|r| r.start == e) {
                e = range.end;
                join(runs, Run { level, entries: range });
                continue;
            }
            let frame = (e * span).max(frames.start);
            let entry_end = (e + 1).saturating_mul(span).min(frames.end);
            if level > 0 && self.whole(frame..entry_end, level - 1) {
                self.cover_into(frame..entry_end, level - 1, runs);
                e += 1;
                continue;
            }
            if let Some(k) = (level + 1..=self.levels()).find(|&k| self.held(k, frame / bucket_frames(k))) {
                let bucket = frame / bucket_frames(k);
                join(runs, Run { level: k, entries: bucket..bucket + 1 });
                e = (bucket + 1).saturating_mul(bucket_frames(k)).div_ceil(span);
                continue;
            }
            match self.next_held(frame) {
                Some(next) if next < entry_end && level > 0 => {
                    self.cover_into(next..entry_end, level - 1, runs);
                    e += 1;
                }
                Some(next) => e = (next / span).max(e + 1),
                None => break,
            }
        }
    }

    /// Whether `level` and the levels below it hold every one of `frames` between them.
    fn whole(&self, frames: Range<u64>, level: u32) -> bool {
        let span = bucket_frames(level);
        let entries = frames.start / span..frames.end.div_ceil(span);
        self.missing(level, entries).into_iter().all(|gap| {
            let within = (gap.start * span).max(frames.start)..(gap.end.saturating_mul(span)).min(frames.end);
            level > 0 && self.whole(within, level - 1)
        })
    }

    /// Folds piece `(level, index)` of row block `block` into `extent`, which holds a least and a
    /// greatest value per row of the block (NaN until a value is read).
    pub(crate) fn fold(&self, block: usize, (level, index): (u32, u64), extent: &mut [[f32; 2]]) {
        if !self.held(level, index) {
            return;
        }
        for side in 0..sides(level) {
            let Some(page) = self.log(block, level, side).and_then(|log| holding(log, index)) else { continue };
            let base = ((index - page.first) * u64::from(page.per)) as usize;
            page.read(|values| {
                for (e, &v) in extent.iter_mut().zip(&values[base..base + page.per as usize]) {
                    if level == 0 || side == 0 {
                        e[0] = e[0].min(v);
                    }
                    if level == 0 || side == 1 {
                        e[1] = e[1].max(v);
                    }
                }
            });
        }
    }

    /// Widest per-row extent of a resident summary, reading only rows stored in its pages.
    #[cfg(feature = "gpu")]
    pub(crate) fn widest(&self, level: u32, entry: u64) -> f32 {
        debug_assert!(level > 0);
        let mut width = 0f32;
        for block in 0..self.blocks() {
            let page = |side| holding(self.log(block, level, side)?, entry);
            let (Some(low), Some(high)) = (page(0), page(1)) else { continue };
            let slice = |p: &FramePage| {
                let start = (entry - p.first) as usize * p.per as usize;
                start..start + p.per as usize
            };
            low.read(|a| {
                high.read(|b| {
                    for (least, greatest) in a[slice(&low)].iter().zip(&b[slice(&high)]) {
                        width = width.max(greatest - least);
                    }
                });
            });
        }
        width
    }

    pub(crate) fn bucket<T>(&self, level: u32, entry: u64, f: impl FnOnce(&BucketInfo) -> T) -> Option<T> {
        Some(holding(self.axes.get(level as usize)?, entry)?.bucket(entry, f))
    }

    pub(crate) fn bucket_infos(&self, run: &Run) -> Vec<BucketInfo> {
        if run.level == 0 {
            return Vec::new();
        }
        self.axis_pages(run.level, run.entries.clone())
            .into_iter()
            .flat_map(|(page, held)| held.map(move |entry| page.bucket(entry, Clone::clone)))
            .collect()
    }

    /// The last frame at or before `at`. `None` if `at` lies before the first frame or in a gap in
    /// the frames.
    pub(crate) fn frame_at(&self, at: f64) -> Option<u64> {
        let frame = self.locate(0, at, true, 0).ok()?.checked_sub(1)?;
        self.held(0, frame).then_some(frame)
    }

    /// Where a read `lag` behind `at` samples the field, the same for every row (see
    /// [`SamplePoint::coordinate`]). A read that steps mixes toward no next frame.
    pub(crate) fn point(&self, at: Option<f64>, lag: f64, step: bool) -> SamplePoint {
        let Some(at) = SamplePoint::coordinate(at, lag, || {
            #[cfg(feature = "gpu")]
            if let Some(([_, last], _)) = self.recorded {
                return Some(last);
            }
            self.end.checked_sub(1).and_then(|f| self.at(f)).or_else(|| self.span().map(|s| s[1]))
        }) else {
            return SamplePoint::default();
        };
        let frame = self.frame_at(at);
        let t = if step { 0.0 } else { frame.map_or(0.0, |f| self.t(f, at)) };
        SamplePoint { frame, t }
    }

    /// How far `at` lies from `frame` toward the next frame, in `0..=1`. 0 if the next frame is
    /// missing.
    fn t(&self, frame: u64, at: f64) -> f32 {
        match (self.at(frame), self.at(frame + 1)) {
            (Some(a), Some(b)) if b > a => ((at - a) / (b - a)).clamp(0.0, 1.0) as f32,
            _ => 0.0,
        }
    }

    /// The frame page of row block `block` containing `frame`, and the word offset where that
    /// frame starts in it.
    pub(crate) fn cursor(&self, block: usize, frame: u64) -> Option<(FramePage, u32)> {
        if !self.held(0, frame) {
            return None;
        }
        let page = holding(self.log(block, 0, 0)?, frame)?;
        let base = (frame - page.first) * u64::from(page.per);
        Some((page, base as u32))
    }

    /// The pages of row block `block` containing any of `level`'s `entries` that this version
    /// reads, each with the range it contains: frames, or buckets' least (`side` 0) or greatest (1)
    /// values.
    pub(crate) fn pages(
        &self,
        block: usize,
        level: u32,
        side: usize,
        entries: Range<u64>,
    ) -> Vec<(FramePage, Range<u64>)> {
        let visible = self.visible(level);
        let entries = entries.start.max(visible.start)..entries.end.min(visible.end);
        self.log(block, level, side).map_or_else(Vec::new, |log| held(log, entries))
    }

    /// The least and greatest value row block `block` holds over `level`'s `entries`, passing over
    /// missing values: [`NO_EXTENT`] where it holds none. Whole buckets come from the coarsest level
    /// that holds them, and only the entries at either end from finer levels: a bucket keeps the
    /// least and greatest of the eight entries below it, so the answer is exact from O(8 × levels)
    /// entries, each worked out across the block's rows once (see [`FramePage::extent`]).
    pub(crate) fn extent(&self, block: usize, level: u32, entries: Range<u64>) -> [f32; 2] {
        let mut out = NO_EXTENT;
        let mut fold = |at: u32, entries: Range<u64>| {
            // A frame's one value is its least and its greatest. A bucket keeps each on a side.
            let stored = sides(at);
            for side in 0..stored {
                for (page, held) in self.pages(block, at, side, entries.clone()) {
                    let [lo, hi] = page.extent(held);
                    let least = if side == 0 { lo } else { f32::INFINITY };
                    let greatest = if side + 1 == stored { hi } else { f32::NEG_INFINITY };
                    out = widen(out, [least, greatest]);
                }
            }
        };
        let (mut range, mut at) = (entries, level);
        while !range.is_empty() {
            let up = range.start.div_ceil(8)..range.end / 8;
            if up.is_empty() || at >= self.levels() || !self.holds_all(at + 1, &up) {
                fold(at, range);
                break;
            }
            fold(at, range.start..up.start * 8);
            fold(at, up.end * 8..range.end);
            (range, at) = (up, at + 1);
        }
        out
    }

    /// The least and greatest value the entries of `run` hold, from the blocks' summaries.
    pub(crate) fn value_extent(&self, run: &Run) -> [f32; 2] {
        let blocks = 0..self.blocks.len();
        blocks.fold(NO_EXTENT, |bounds, block| widen(bounds, self.extent(block, run.level, run.entries.clone())))
    }

    /// The finite values available for a manifest's domain. Non-finite extrema need a page scan.
    pub(super) fn finite_extent(&self, run: &Run) -> [f32; 2] {
        let cached = self.value_extent(run);
        if cached == NO_EXTENT || cached.iter().all(|v| v.is_finite()) {
            return cached;
        }
        let mut extent = NO_EXTENT;
        for block in 0..self.blocks.len() {
            for side in 0..sides(run.level) {
                for (page, entries) in self.pages(block, run.level, side, run.entries.clone()) {
                    let width = page.per as usize;
                    let start = (entries.start - page.first) as usize * width;
                    let end = (entries.end - page.first) as usize * width;
                    page.read(|values| {
                        for &v in &values[start..end] {
                            if v.is_finite() {
                                extent = widen(extent, [v, v]);
                            }
                        }
                    });
                }
            }
        }
        extent
    }

    /// Whether every entry of `level` in `entries` is present.
    fn holds_all(&self, level: u32, entries: &Range<u64>) -> bool {
        let held: u64 = self.axis_pages(level, entries.clone()).iter().map(|(_, r)| r.end - r.start).sum();
        held == entries.end - entries.start
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn has_below(&self, level: u32, frames: &Range<u64>) -> bool {
        self.axes.iter().take(level as usize).enumerate().any(|(k, axis)| {
            let width = bucket_frames(k as u32);
            first_range(axis, frames.start / width..frames.end.div_ceil(width)).is_some()
        })
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn coverage(&self, top: u32, frames: Range<u64>) -> Vec<Range<u64>> {
        let mut ranges = Vec::new();
        for level in 0..=top.min(self.levels()) {
            let span = bucket_frames(level);
            for (_, entries) in self.axis_pages(level, frames.start / span..frames.end.div_ceil(span)) {
                ranges.push((entries.start * span).max(frames.start)..(entries.end * span).min(frames.end));
            }
        }
        merged_ranges(ranges)
    }

    /// The coordinate pages of `level` containing any of `entries` that this version reads, each
    /// with the range it contains.
    pub(crate) fn axis_pages(&self, level: u32, entries: Range<u64>) -> Vec<(AxisPage, Range<u64>)> {
        let visible = self.visible(level);
        let entries = entries.start.max(visible.start)..entries.end.min(visible.end);
        self.axes.get(level as usize).map_or_else(Vec::new, |log| held(log, entries))
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn trace_axis(&self) -> TraceAxis {
        TraceAxis { levels: self.axes.clone(), frames: self.start..self.end, history: self.append_history }
    }

    /// The value of `row` in `frame`, or `None` when missing.
    pub(crate) fn value(&self, row: usize, frame: u64) -> Option<f64> {
        self.entry(row, 0, 0, frame)
    }

    /// The value of `row` at entry `index` of `level`. That is a frame's value, or a bucket's least
    /// (`side` 0) or greatest (1). `None` when missing.
    pub(crate) fn entry(&self, row: usize, level: u32, side: usize, index: u64) -> Option<f64> {
        if !self.held(level, index) {
            return None;
        }
        let page = holding(self.log(row >> PAGE_BITS, level, side)?, index)?;
        let local = (row & PAGE_MASK) as u32;
        let value = (local < page.per)
            .then(|| page.read(|v| v[((index - page.first) * u64::from(page.per) + u64::from(local)) as usize]))?;
        (!value.is_nan()).then_some(f64::from(value))
    }

    /// Writes `frame`'s values for the first `out.len()` rows into `out`. Rows without a value are
    /// NaN.
    fn read_frame(&self, frame: u64, out: &mut [f32]) {
        out.fill(f32::NAN);
        let rows = out.len();
        for block in 0..rows.div_ceil(PAGE_ROWS) {
            let Some((page, base)) = self.cursor(block, frame) else { continue };
            let start = block * PAGE_ROWS;
            let n = (page.per as usize).min(rows - start);
            page.read(|v| out[start..start + n].copy_from_slice(&v[base as usize..base as usize + n]));
        }
    }

    /// The samples of rows `rows`, in that order, at every level.
    pub(crate) fn gather(&self, rows: &[usize]) -> Samples {
        self.gather_runs(rows, &self.runs(), self.start..self.end)
    }

    /// The samples of rows `rows` over `runs`, reading frames `frames`.
    fn gather_runs(&self, rows: &[usize], runs: &[Run], frames: Range<u64>) -> Samples {
        let mut gathered = Samples::from_frame(frames.start);
        for run in runs {
            let (at, values) = self.read(run, rows);
            gathered
                .insert(
                    run,
                    &at,
                    &values,
                    rows.len(),
                    &self.bucket_infos(run).iter().map(|b| b.gather(rows)).collect::<Vec<_>>(),
                )
                .expect("runs do not overlap");
        }
        gathered.reads(frames);
        gathered
    }

    /// Adds to `gathered` the entries of rows `rows`, one row block at most, past those it holds. It
    /// must hold what these samples held where they held it (see the `layout` field).
    pub(crate) fn gather_suffix(&self, rows: &[usize], gathered: &mut Samples) {
        debug_assert!(rows.len() <= PAGE_ROWS);
        let layout = if gathered.layout == 0 || gathered.outgrown() { new_lineage() } else { gathered.layout };
        let mut logs = gathered.logs_at(1, self.levels());
        for level in 0..=self.levels() {
            let Some(axis) = self.axes.get(level as usize) else { continue };
            let span = bucket_frames(level);
            let entries = (gathered.end / span).max(self.visible(level).start)..self.visible(level).end;
            for (_, part) in held(axis, entries) {
                let run = Run { level, entries: part };
                let (at, values) = self.read(&run, rows);
                let start = run.entries.start;
                grow_many(&mut logs.axes[level as usize], start, coordinates(level), &at, FRAME_PAGE_WORDS / 2, 1);
                if level > 0 {
                    for (axis, part) in held(&logs.axes[level as usize], run.entries.clone()) {
                        for e in part {
                            axis.push_bucket(e, self.bucket(level, e, |b| b.gather(rows)).expect("held bucket"));
                        }
                    }
                }
                let n = run.len() * rows.len();
                if n > 0 {
                    for (side, values) in values.chunks_exact(n).enumerate() {
                        grow_many(
                            &mut logs.blocks[0][slot(level, side)],
                            start,
                            rows.len(),
                            values,
                            FRAME_PAGE_WORDS,
                            1,
                        );
                    }
                }
            }
        }
        gathered.keep(logs);
        gathered.reads(self.start..self.end);
        gathered.layout = layout;
        gathered.lineage = crate::stamp::stamp_of((self.lineage, rows));
    }
}

/// After `frame` is appended to `logs`, writes each bucket it completes, level by level, while the
/// bucket's eight entries one level below are all present. A bucket stores its first and last
/// frame's coordinates and, per row block, the least of its entries' least values and the greatest
/// of their greatest values: as `filling` folded them in, else read from its entries. Each bucket
/// written is folded into the level above.
fn seal(logs: &mut Logs, frame: u64, filling: &mut Filling, first_new: u64, sibling: Option<&Samples>) {
    let next = frame + 1;
    for level in 1..=LEVELS {
        let span = bucket_frames(level);
        if !next.is_multiple_of(span) {
            break;
        }
        let bucket = next / span - 1;
        let children = bucket * 8..bucket * 8 + 8;
        let below = held(&logs.axes[level as usize - 1], children.clone());
        if below.iter().map(|(_, r)| (r.end - r.start) as usize).sum::<usize>() != 8 {
            break;
        }
        let first = below[0].0.coordinate(children.start, 0);
        let last = below[below.len() - 1].0.coordinate(children.end - 1, 1);
        let (Some(first), Some(last)) = (first, last) else { break };
        grow(&mut logs.axes[level as usize], bucket, &[first, last], FRAME_PAGE_WORDS / 2, 1);
        let blocks = logs.blocks.len();
        let sealed = filling.take(level, bucket, blocks).unwrap_or_else(|| read_bucket(logs, level, &children));
        let signature = sibling
            .filter(|_| next - span >= first_new)
            .and_then(|s| s.bucket(level, bucket, |b| b.signature))
            .unwrap_or_else(|| time_signature(level, &below));
        let info = bucket_info(signature, &sealed);
        logs.axes[level as usize].last().expect("just appended").push_bucket(bucket, info);
        for (log, summary) in logs.blocks.iter_mut().zip(&sealed) {
            let [least, greatest] = &summary.sides;
            if !least.is_empty() && !greatest.is_empty() {
                grow(&mut log[slot(level, 0)], bucket, least, FRAME_PAGE_WORDS, 1);
                grow(&mut log[slot(level, 1)], bucket, greatest, FRAME_PAGE_WORDS, 1);
            }
        }
        if level < LEVELS {
            filling.fold(level + 1, bucket, blocks, |b| ([&sealed[b].sides[0], &sealed[b].sides[1]], &sealed[b].mixed));
        }
        // The next bucket overwrites these rows. Keep their buffers across seals.
        if let Some(slot) = filling.0.get_mut(level as usize - 1) {
            slot.blocks = sealed;
        }
    }
}

fn time_signature(level: u32, pages: &[(AxisPage, Range<u64>)]) -> [u8; 32] {
    const DOMAIN: &[u8] = b"latkit.time.v1";
    const HEADER: usize = DOMAIN.len() + 1;
    let mut bytes = [0; HEADER + 8 * 32];
    bytes[..DOMAIN.len()].copy_from_slice(DOMAIN);
    bytes[DOMAIN.len()] = level as u8;
    let mut end = HEADER;
    for (page, part) in pages {
        let range = (part.start - page.first) as usize..(part.end - page.first) as usize;
        if level == 1 {
            page.read(|values| {
                for &t in &values[range] {
                    bytes[end..end + 8].copy_from_slice(&(if t == 0.0 { 0 } else { t.to_bits() }).to_le_bytes());
                    end += 8;
                }
            });
        } else {
            page.with_buckets(|buckets| {
                for b in &buckets[range] {
                    bytes[end..end + 32].copy_from_slice(&b.signature);
                    end += 32;
                }
            });
        }
    }
    let signature = if level == 1 { blake3::hash(&bytes[..HEADER + 64]) } else { blake3::hash(&bytes) };
    *signature.as_bytes()
}

fn bucket_info(signature: [u8; 32], blocks: &[Summary]) -> BucketInfo {
    let mut mixed = Vec::new();
    for (b, block) in blocks.iter().enumerate().filter(|(_, b)| !b.mixed.is_empty()) {
        mixed.resize(b * PAGE_ROWS / 64, 0);
        mixed.extend_from_slice(&block.mixed);
    }
    BucketInfo { signature, mixed }
}

/// Per row block, the least and greatest values of `level`'s bucket over `children`, read from
/// those entries one level below: none where the block holds none of them.
fn read_bucket(logs: &Logs, level: u32, children: &Range<u64>) -> Vec<Summary> {
    let child_level = level - 1;
    let blocks = logs.blocks.len();
    let mut folded = Filling::default();
    // A checkpoint may have several row widths. Reuse a padded row buffer for each stored side.
    let count = sides(child_level);
    let mut data: Vec<Vec<Vec<f32>>> = logs
        .blocks
        .iter()
        .map(|block| {
            let width = held(&block[slot(child_level, 0)], children.clone())
                .iter()
                .map(|(p, _)| p.per as usize)
                .max()
                .unwrap_or(0);
            vec![vec![f32::NAN; width]; count]
        })
        .collect();
    for entry in children.clone() {
        let info = (child_level > 0)
            .then(|| holding(&logs.axes[child_level as usize], entry).expect("held child").bucket(entry, Clone::clone));
        for (block, rows) in logs.blocks.iter().zip(&mut data) {
            for (side, row) in rows.iter_mut().enumerate() {
                let mut filled = 0;
                if let Some(page) = holding(&block[slot(child_level, side)], entry) {
                    filled = page.per as usize;
                    let start = (entry - page.first) as usize * filled;
                    page.read(|v| row[..filled].copy_from_slice(&v[start..start + filled]));
                }
                row[filled..].fill(f32::NAN);
            }
        }
        folded.fold(level, entry, blocks, |b| {
            let start = b * PAGE_ROWS / 64;
            let bits = info.as_ref().and_then(|i| i.mixed.get(start..)).unwrap_or_default();
            ([&data[b][0], &data[b][count - 1]], &bits[..bits.len().min(PAGE_ROWS / 64)])
        });
    }
    folded.take(level, children.start / 8, blocks).expect("eight children")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_frames_rebuilds_intersecting_buckets_and_unfinished_appends() {
        let times: Vec<_> = (0..128).map(f64::from).collect();
        let mut corrected = Samples::default();
        let mut values = vec![1_f32; 66];
        values[63..].fill(9999.);
        corrected.append(&times[..66], &Values::from(values), 1).unwrap();
        let original = corrected.clone();
        let mut at = times[63..66].to_vec();
        at[0] -= 0.5;
        corrected.write_run(&Run { level: 0, entries: 63..66 }, &at, &[1., f32::NAN, 1.], 1, &[]).unwrap();
        corrected.append(&times[66..], &Values::from(vec![1.; 62]), 1).unwrap();

        let mut expected = Samples::default();
        let mut times = times;
        times[63] = at[0];
        let mut values = vec![1.; 128];
        values[64] = f32::NAN;
        expected.append(&times, &Values::from(values), 1).unwrap();
        for run in expected.runs().iter().filter(|r| r.level > 0) {
            assert_eq!(
                corrected.span_bytes("t", "v", 1, std::slice::from_ref(run)),
                expected.span_bytes("t", "v", 1, std::slice::from_ref(run))
            );
        }
        assert_eq!(original.at(63), Some(63.));
        assert_eq!(original.entry(0, 2, 1, 0), Some(9999.));
    }

    #[test]
    fn a_sparse_replacement_invalidates_only_its_ancestor() {
        let mut samples = Samples::default();
        let coarse = Run { level: 1, entries: 0..3 };
        let infos = vec![BucketInfo { signature: [7; 32], mixed: vec![] }; 3];
        samples.insert(&coarse, &[0., 7., 8., 15., 16., 23.], &[1., 2., 3., 4., 5., 6.], 1, &infos).unwrap();
        let raw = Run { level: 0, entries: 10..11 };
        samples.write_run(&raw, &[10.], &[2.], 1, &[]).unwrap();
        samples.write_run(&raw, &[10.], &[9.], 1, &[]).unwrap();
        assert_eq!(samples.entry(0, 1, 1, 0), Some(4.));
        assert_eq!(samples.entry(0, 1, 1, 1), None);
        assert_eq!(samples.entry(0, 1, 1, 2), Some(6.));
        assert_eq!(samples.value(0, 10), Some(9.));
    }

    #[test]
    fn a_mixed_suffix_preserves_unchanged_sparse_buckets() {
        let times: Vec<_> = (0..24).map(f64::from).collect();
        let values: Vec<_> = (0..24).flat_map(|i| [i as f32, if i == 16 { 9. } else { f32::NAN }]).collect();
        let mut full = Samples::default();
        full.append(&times, &Values::from(values), 2).unwrap();
        let coarse = Run { level: 1, entries: 0..3 };
        let (at, extrema) = full.read_all(&coarse, 2);
        let mut samples = Samples::default();
        samples.write_run(&coarse, &at, &extrema, 2, &full.bucket_infos(&coarse)).unwrap();
        for i in [7, 16] {
            let run = Run { level: 0, entries: i..i + 1 };
            let (at, values) = full.read_all(&run, 2);
            samples.write_run(&run, &at, &values, 2, &[]).unwrap();
        }
        let run = Run { level: 0, entries: 7..17 };
        let (at, values) = full.read_all(&run, 1);
        assert!(samples.write_run(&run, &at, &values, 2, &[]).unwrap());
        assert_eq!(samples.span(), Some([0., 16.]));
        assert_eq!(samples.bucket(1, 0, Clone::clone), full.bucket(1, 0, Clone::clone));
        assert_eq!(samples.bucket(1, 1, Clone::clone), full.bucket(1, 1, Clone::clone));
        assert!(!samples.held(1, 2));
        assert_eq!(samples.value(1, 16), None);
        assert!(!samples.write_run(&run, &at, &values, 2, &[]).unwrap());
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn raw_axes_compare_across_page_boundaries_and_stop_at_holes() {
        let mut whole = Samples::default();
        let mut split = Samples::default();
        let coordinates: Vec<_> = (0..12).map(f64::from).collect();
        let insert = |s: &mut Samples, range: Range<usize>| {
            let run = Run { level: 0, entries: range.start as u64..range.end as u64 };
            s.insert(&run, &coordinates[range.clone()], &vec![0.0; range.len()], 1, &[]).unwrap();
        };
        insert(&mut whole, 0..12);
        insert(&mut split, 0..4);
        insert(&mut split, 6..12);
        let axis = whole.trace_axis();
        assert!(!axis.same_timestamps(&split.trace_axis(), 0..12));
        insert(&mut split, 4..6);
        assert!(axis.same_timestamps(&split.trace_axis(), 0..12));
        assert!(split.trace_axis().same_timestamps(&axis, 1..11));
    }

    #[test]
    fn archived_buckets_preserve_ordered_times_and_row_gaps() {
        let run = Run { level: 2, entries: 0..1 };
        let encode = |midpoint: f64, zero: f64| {
            let mut samples = Samples::default();
            let mut times: Vec<_> = (0..64).map(f64::from).collect();
            times[0] = zero;
            times[32] = midpoint;
            let values: Vec<_> = (0..64).flat_map(|i| [1_f32, if i == 32 { f32::NAN } else { 2.0 }]).collect();
            samples.append(&times, &Values::from(values), 2).unwrap();
            samples.span_bytes("t", "v", 2, std::slice::from_ref(&run))
        };
        let mut bytes = encode(32.0, 0.0);
        let restored = Samples::prepared_span(&bytes).unwrap();
        let reordered = restored.gather(&[1, 0]);
        assert_eq!(reordered.bucket(2, 0, |b| b.mixed.clone()), Some(vec![1]));
        assert_eq!(restored.bucket(2, 0, |b| b.mixed.clone()), Some(vec![2]));
        let signature = |bytes: &[u8]| Samples::prepared_span(bytes).unwrap().bucket(2, 0, |b| b.signature);
        assert_eq!(signature(&bytes), signature(&encode(32.0, -0.0)));
        assert_ne!(signature(&bytes), signature(&encode(32.5, 0.0)));
        let word = bytes.len() - 8;
        for invalid in [0, 4] {
            bytes[word] = invalid;
            assert!(Samples::prepared_span(&bytes).is_none());
        }
        assert!(Samples::prepared_span(&bytes[..word]).is_none());
    }

    #[test]
    fn sparse_span_payloads_align_each_coordinate_run() {
        let mut samples = Samples::default();
        for (entry, t, v) in [(1, 1.25, 2.5), (6, 6.75, 7.5)] {
            samples.insert(&Run { level: 0, entries: entry..entry + 1 }, &[t], &[v], 1, &[]).unwrap();
        }
        let archive = samples.span_bytes("t", "v", 1, &samples.runs());
        Samples::check_span("t", "v", 0, [1..2, 6..7].into_iter(), 1, &archive).unwrap();
        let bytes = &archive;
        let mut unaligned = vec![0];
        unaligned.extend_from_slice(bytes);
        for encoded in [&bytes[..], &unaligned[1..]] {
            let decoded = Samples::prepared_span(encoded).unwrap();
            assert_eq!(decoded.value(0, 1), Some(2.5));
            assert_eq!(decoded.at(5), None);
            assert_eq!(decoded.value(0, 6), Some(7.5));
        }
        assert!(Samples::prepared_span(&bytes[..bytes.len() - 1]).is_none());
        // Reject missing, extra, or shifted entries, including a file that ends early.
        for expected in [vec![1..2, 5..7], vec![1..2, 6..7, 7..8], vec![1..2, 5..6]] {
            assert!(Samples::check_span("t", "v", 0, expected.into_iter(), 1, &archive).is_err());
        }
        assert!(Samples::check_span("t", "v", 0, std::iter::once(1..2), 1, &archive).is_err());
    }

    #[test]
    fn levels_keep_each_buckets_least_and_greatest() {
        let mut samples = Samples::default();
        for t in 0..130 {
            let v = if t == 70 { -5.0 } else { f64::from(t) };
            samples.append(&[f64::from(t)], &Values::from(vec![v, 2.0 * v]), 2).expect("frame");
        }
        assert!(samples.held(1, 15) && !samples.held(1, 16), "130 frames complete 16 buckets of 8");
        assert!(samples.held(2, 1) && !samples.held(2, 2), "and 2 of 64");
        // Bucket 8 spans frames 64..72, where frame 70 dips to -5.
        assert_eq!(samples.entry(0, 1, 0, 8), Some(-5.0));
        assert_eq!(samples.entry(1, 1, 0, 8), Some(-10.0));
        assert_eq!(samples.entry(1, 1, 1, 8), Some(142.0));
        // Bucket 1 of level 2 spans frames 64..128.
        assert_eq!(samples.entry(1, 2, 0, 1), Some(-10.0));
        assert_eq!(samples.entry(0, 2, 1, 1), Some(127.0));
        assert_eq!(samples.coordinate(2, 1, 0), Some(64.0), "a bucket holds its first frame's coordinate");
        assert_eq!(samples.coordinate(2, 1, 1), Some(127.0), "and its last's");
        assert_eq!(samples.drawn_at(2, 1), Some(95.5), "and draws at their middle");
        // An extent over any frames is every frame's least and greatest, reading the whole buckets
        // inside them from above.
        for frames in [0..130, 3..127, 64..72, 70..71, 9..10] {
            let mut exact = NO_EXTENT;
            for (frame, row) in frames.clone().flat_map(|frame| (0..2).map(move |row| (frame, row))) {
                let v = samples.value(row, frame).expect("a value") as f32;
                exact = widen(exact, [v, v]);
            }
            assert_eq!(samples.extent(0, 0, frames.clone()), exact, "frames {frames:?}");
        }
    }

    #[test]
    fn appends_read_back_by_coordinate() {
        let mut samples = Samples::default();
        samples.append(&[0.0, 1.0], &Values::from(vec![1.0_f64, 2.0, 3.0, 4.0]), 2).expect("frames");
        assert_eq!(samples.end(), 2);
        assert_eq!(samples.frame_at(0.5), Some(0));
        assert_eq!(samples.value(1, 1), Some(4.0));
        assert_eq!(samples.frame_at(-1.0), None);
        assert_eq!(samples.bound(0.5, false), 1);
        assert!(samples.append(&[0.5], &Values::from(vec![0.0_f64, 0.0]), 2).is_err());
    }

    #[test]
    fn newest_version_grows_in_place_and_older_versions_fork() {
        let mut newest = Samples::default();
        newest.append(&[0.0], &Values::from(vec![1.0_f64]), 1).expect("frame");
        let older = newest.clone();
        newest.append(&[1.0], &Values::from(vec![2.0_f64]), 1).expect("frame");
        let page = |s: &Samples| s.cursor(0, 0).expect("a page").0.id;
        assert_eq!(page(&newest), page(&older));
        let mut forked = older.clone();
        forked.append(&[2.0], &Values::from(vec![3.0_f64]), 1).expect("frame");
        assert_eq!(forked.value(0, 1), Some(3.0));
        assert_eq!(newest.value(0, 1), Some(2.0));
        assert_eq!(older.end(), 1);
        assert_eq!(older.value(0, 1), None, "a version reads only its own frames");
        // Both fill bucket 0 in turn, each sealing its own frames' least and greatest.
        for frame in 2..8 {
            let t = f64::from(frame);
            newest.append(&[t], &Values::from(vec![10.0 + t]), 1).expect("frame");
            forked.append(&[t + 1.0], &Values::from(vec![20.0 + t]), 1).expect("frame");
        }
        assert_eq!([0, 1].map(|side| newest.entry(0, 1, side, 0)), [Some(1.0), Some(17.0)]);
        assert_eq!([0, 1].map(|side| forked.entry(0, 1, side, 0)), [Some(1.0), Some(27.0)]);
    }

    #[test]
    fn an_older_version_writing_past_its_end_ignores_newer_frames() {
        let mut newest = Samples::default();
        newest.append(&[0.0, 1.0], &Values::from(vec![1.0_f64, 2.0]), 1).expect("frames");
        let (mut older, lineage) = (newest.clone(), newest.lineage());
        newest.append(&[2.0, 3.0], &Values::from(vec![3.0_f64, 4.0]), 1).expect("frames");
        assert_eq!(newest.lineage(), lineage, "appending leaves every entry held as it was");
        let mut forked = older.clone();
        // The older version has frames 0 and 1. Inserting frames 4 and 5 extends it, leaving a gap
        // at 2 and 3.
        let run = Run { level: 0, entries: 4..6 };
        older.insert(&run, &[4.0, 5.0], &[5.0, 6.0], 1, &[]).expect("a run");
        assert_eq!(older.value(0, 2), None, "the newer version's frame 2 is not the older one's");
        assert_eq!(older.value(0, 4), Some(5.0));
        assert_eq!(newest.value(0, 2), Some(3.0));
        older.remove(&run);
        assert_eq!(older.lineage(), lineage, "inserting entries not held and removing them keep the lineage");
        // Frame 2 again, with another value than the newer version's.
        forked.append(&[2.0], &Values::from(vec![9.0_f64]), 1).expect("a frame");
        assert_ne!(forked.lineage(), lineage, "appending where a newer version appended starts another");
    }

    #[test]
    fn a_range_past_the_last_whole_bucket_runs_to_the_last_frame() {
        // Buckets of frames 0..16 of 20, as time tiles hold them before the finer spans past them.
        let mut samples = Samples::over(0..20);
        let buckets = Run { level: 1, entries: 0..2 };
        samples
            .insert(
                &buckets,
                &[0.0, 7.0, 8.0, 15.0],
                &[1.0, 2.0, 3.0, 4.0],
                1,
                &vec![crate::BucketInfo { signature: [1; 32], mixed: vec![] }; buckets.len()],
            )
            .expect("buckets");
        assert_eq!(samples.across([0.0, 100.0]), 0..20, "frames 16..20 may lie in view");
        assert_eq!(samples.across([0.0, 7.5]), 0..9, "where the buckets tell, they do");
    }

    #[test]
    fn forgetting_keeps_frame_numbers_and_older_versions() {
        let rows = 4096;
        let mut samples = Samples::default();
        for t in 0..100 {
            samples.append(&[f64::from(t)], &Values::from(vec![t as f32; rows]), rows).expect("frame");
        }
        let older = samples.clone();
        let pages = |s: &Samples| s.blocks[0][0].read(<[FramePage]>::len);
        let before = pages(&samples);
        let first = samples.blocks[0][0].read(|pages| pages[0].kept());
        assert!(samples.forget(50.0));
        assert!(!samples.forget(50.0), "nothing more to forget");
        assert_eq!((samples.start(), samples.end()), (50, 100));
        assert_eq!(samples.value(7, 60), Some(60.0), "frames keep their numbers");
        assert_eq!(samples.at(49), None);
        assert_eq!(samples.span(), Some([50.0, 99.0]), "the span starts at the first kept frame, not its bucket");
        assert!(pages(&samples) < before, "whole pages before the first kept frame drop");
        assert_eq!(older.value(7, 10), Some(10.0), "an older version still reads them");
        drop(older);
        assert!(first.upgrade().is_none(), "once no version reads a forgotten page, its storage is freed");
        samples.append(&[100.0], &Values::from(vec![1.0_f32; rows]), rows).expect("frame");
        assert_eq!(samples.end(), 101);
        let run = Run { level: 0, entries: 10..11 };
        assert!(samples.insert(&run, &[10.0], &vec![0.0; rows], rows, &[]).is_err(), "forgotten frames stay forgotten");
    }

    #[test]
    fn gather_keeps_each_rows_history() {
        let mut samples = Samples::default();
        samples.append(&[0.0, 1.0], &Values::from(vec![1.0_f64, 2.0, 3.0, 4.0]), 2).expect("frames");
        let gathered = samples.gather(&[1]);
        assert_eq!(gathered.value(0, 0), Some(2.0));
        assert_eq!(gathered.value(0, 1), Some(4.0));
    }

    /// Level 1 buckets 0..4 (frames 0..32) and the frames of bucket 1, of two rows.
    fn holed() -> (Samples, Run, Run) {
        let mut samples = Samples::default();
        let buckets = Run { level: 1, entries: 0..4 };
        let at: Vec<f64> = (0..4).flat_map(|b| [f64::from(b * 8), f64::from(b * 8 + 7)]).collect();
        let least: Vec<f32> = (0..4).flat_map(|b| [b as f32, -(b as f32)]).collect();
        let greatest: Vec<f32> = (0..4).flat_map(|b| [b as f32 + 10.0, 10.0 - b as f32]).collect();
        samples
            .insert(
                &buckets,
                &at,
                &[least, greatest].concat(),
                2,
                &vec![crate::BucketInfo { signature: [1; 32], mixed: vec![] }; buckets.len()],
            )
            .expect("buckets");
        let frames = Run { level: 0, entries: 8..16 };
        let coordinates: Vec<f64> = (8..16).map(f64::from).collect();
        let values: Vec<f32> = (8..16).flat_map(|f| [f as f32, -(f as f32)]).collect();
        samples.insert(&frames, &coordinates, &values, 2, &[]).expect("frames");
        (samples, buckets, frames)
    }

    #[test]
    fn runs_fill_any_span_and_cover_draws_the_finest_stored() {
        let (mut samples, buckets, frames) = holed();
        assert_eq!((samples.start(), samples.end()), (0, 32));
        let (at, values) = samples.read(&frames, &[0, 1]);
        assert!(samples.insert(&frames, &at, &values, 2, &[]).is_err(), "already present");
        assert_eq!(
            samples.cover(0..32, 0),
            vec![Run { level: 1, entries: 0..1 }, Run { level: 0, entries: 8..16 }, Run { level: 1, entries: 2..4 },],
            "frames where stored, buckets elsewhere"
        );
        assert_eq!(samples.cover(0..32, 1), vec![buckets.clone()]);
        assert_eq!(samples.entry(1, 1, 1, 2), Some(8.0));
        assert_eq!(samples.value(0, 9), Some(9.0));
        assert_eq!(samples.frame_at(12.5), Some(12));
        assert_eq!(samples.frame_at(20.0), None, "frame 20 is not stored");
        assert_eq!(samples.bound(20.0, false), 16, "past the stored frames, bounds fall on whole buckets");
        assert_eq!(samples.pieces(0..32), vec![(1, 0), (1, 1), (1, 2), (1, 3)]);
        let read = samples.read(&buckets, &[0, 1]);
        let mut copy = Samples::default();
        copy.insert(&buckets, &read.0, &read.1, 2, &samples.bucket_infos(&buckets)).expect("read back");
        assert_eq!(copy.entry(0, 1, 0, 3), Some(3.0));
        assert_eq!(samples.runs(), vec![frames.clone(), buckets.clone()]);
        let stored = vec![frames.clone(), Run { level: 1, entries: 0..1 }, Run { level: 1, entries: 2..4 }];
        assert_eq!(samples.stored_runs(), stored);
        samples.remove(&frames);
        assert!(!samples.held(0, 9), "a removed span is no longer stored");
        assert_eq!(samples.cover(0..32, 0), vec![buckets]);
    }

    #[test]
    fn derived_buckets_follow_from_the_entries_below() {
        let mut samples = Samples::default();
        for t in 0..64 {
            samples.append(&[f64::from(t)], &Values::from(vec![f64::from(t % 10)]), 1).expect("frame");
        }
        let stored = samples.stored_runs();
        assert_eq!(stored, vec![Run { level: 0, entries: 0..64 }], "every bucket follows from the frames");
        let mut copy = Samples::from_frame(0);
        let (at, values) = samples.read(&stored[0], &[0]);
        copy.insert(&stored[0], &at, &values, 1, &[]).expect("frames");
        for level in 1..=LEVELS {
            copy.derive(level).unwrap();
        }
        assert_eq!(copy.runs(), samples.runs());
        for b in 0..8 {
            assert_eq!(copy.entry(0, 1, 0, b), samples.entry(0, 1, 0, b));
            assert_eq!(copy.entry(0, 1, 1, b), samples.entry(0, 1, 1, b));
            assert_eq!(copy.coordinate(1, b, 1), samples.coordinate(1, b, 1));
        }
        assert_eq!(copy.entry(0, 2, 1, 0), Some(9.0));
    }

    #[test]
    fn appends_after_a_run_seal_only_complete_buckets() {
        let mut samples = Samples::default();
        let run = Run { level: 0, entries: 4..8 };
        samples.insert(&run, &[4.0, 5.0, 6.0, 7.0], &[1.0, 2.0, 3.0, 4.0], 1, &[]).expect("run");
        let at: Vec<f64> = (8..16).map(f64::from).collect();
        samples.append(&at, &Values::from(vec![5.0_f64; 8]), 1).expect("frames");
        assert!(!samples.held(1, 0), "frames 0..4 are missing");
        assert!(samples.held(1, 1));
        assert_eq!(samples.cover(0..16, 1), vec![run, Run { level: 1, entries: 1..2 }]);
    }

    #[test]
    fn finer_entries_holding_a_bucket_draw_it_before_a_coarser_placeholder() {
        let mut samples = Samples::default();
        let frames = Run { level: 0, entries: 0..56 };
        let at: Vec<f64> = (0..56).map(f64::from).collect();
        samples.insert(&frames, &at, &[1.0; 56], 1, &[]).expect("frames");
        samples
            .insert(
                &Run { level: 2, entries: 0..1 },
                &[0.0, 63.0],
                &[1.0, 1.0],
                1,
                &[crate::BucketInfo { signature: [1; 32], mixed: vec![] }],
            )
            .expect("a bucket");
        // Level 1 is missing. The frames draw its first seven buckets exactly, and the coarser
        // bucket stands in only where frames are missing too.
        assert_eq!(samples.cover(0..56, 1), vec![frames]);
        assert_eq!(samples.cover(56..64, 1), vec![Run { level: 2, entries: 0..1 }]);
    }
}
