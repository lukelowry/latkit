//! A live recording: sampled fields that grow by numbered batches of appends and archive
//! themselves as time tiles. A field joins the recording with its first append. A batch may
//! instead give a field frames, recorded or not: the end of its history, whose spans before are
//! already in the store. The writer, the ingest worker, and every view count entries from the
//! field's first frame, so each holds the same entries under the same numbers.
//!
//! A batch travels as `LR05`, its number, and one section for each field it carries: the field's
//! file, the byte length of the rest, and the field's entries. A section holds either the entries
//! of every level since the batch before, or with [`HEAD`] set in its file, the field's head: its
//! table, name, span size, last coordinate, and index, and every entry not yet archived. A reader
//! holds the fields its last batch carried, and takes a field it did not hold from its head.

use std::sync::Arc;

use rustc_hash::FxHashMap;

mod session;
pub use session::{LiveTaker, RecordingAnswer, RecordingCommand, RecordingReply, RecordingSession};

use super::column::PAGE_ROWS;
use super::frames::{FieldIndex, Listed, Manifest, chunks};
use super::patch::{Op, Patch};
use super::samples::{LEVELS, Run, Samples, bucket_frames};
use super::{Field, Name, Snapshot};
use crate::wire::{In, Out};
use crate::{Error, Result};

/// The levels a recording stores: 0 through [`LEVELS`].
const STORED: usize = LEVELS as usize + 1;

/// The bytes one span of a field's frames stays under unless the recording sets a span size, so a
/// view showing one frame reads about this much.
const SPAN_BYTES: u64 = 1 << 20;

/// Set in the file of a batch's section that holds a field's head.
const HEAD: u32 = 1 << 31;

/// A recorded field as `live.json` lists it. Its files hold spans of `chunk` entries.
#[derive(Clone, PartialEq, Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct LiveField {
    /// Its table.
    pub table: Name,
    /// Its name.
    pub field: Name,
    /// The entries a span holds: a multiple of 8 from 8 to 2^20.
    pub chunk: u32,
}

/// A recording's head at one batch: what opens it again with the dataset in `data`. Counts are
/// written in decimal, so JavaScript reads them without rounding.
#[derive(Clone, PartialEq, Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct LiveCheckpoint {
    /// The last batch the head took.
    pub seq: String,
    /// The fields the rows of `archived`, `last` and `indexes` are for, in file order.
    pub fields: Vec<LiveField>,
    /// Per field and level, the end of the entries archived.
    pub archived: Vec<Vec<String>>,
    /// Each field's last coordinate.
    #[serde(deserialize_with = "super::frames::coordinates::last_per_field")]
    pub last: Vec<Option<f64>>,
    /// Each field's index of its coordinates, which only the recording reads.
    #[schemars(with = "Vec<serde_json::Value>")]
    indexes: Vec<Arc<FieldIndex>>,
    /// Whether the recording ended at this batch.
    #[serde(rename = "final")]
    pub finished: bool,
    /// The file of the head's dataset. Empty for a head captured in memory.
    pub data: String,
}

/// What a recording's store holds of it after one batch.
#[derive(Clone, PartialEq, Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct LiveCoverage {
    /// The batch the archive was written after.
    pub seq: String,
    /// Per field, in file order, and level, the end of the entries archived.
    pub archived: Vec<Vec<String>>,
    /// Whether every entry is archived and the recording has ended.
    #[serde(rename = "final")]
    pub finished: bool,
}

/// `live.json`: where a recording stands in its store. See `docs/formats.md`.
#[derive(Clone, PartialEq, Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LiveIndex {
    /// The recording's name: 1 to 128 ASCII letters, digits, underscores, or hyphens.
    pub recording: String,
    /// Every field that has joined, in file order: at least the checkpoint's.
    pub fields: Vec<LiveField>,
    /// The entries per span every field takes, or 0 for each field's own.
    pub chunk: u32,
    /// The most bytes of entries not yet archived.
    pub max_pending_bytes: u64,
    /// The path of a span, with `{field}`, `{level}` and `{index}` in place of its numbers.
    pub url: String,
    /// Where readers and a resumed writer start.
    pub checkpoint: LiveCheckpoint,
    /// What the store holds.
    pub published: LiveCoverage,
    /// The last batch of a recording whose finish began, which takes none after it.
    pub ending: Option<String>,
}

impl LiveCheckpoint {
    /// Reads a checkpoint from its JSON.
    #[inline]
    pub fn from_json(json: &str) -> Result<Self> {
        serde_json::from_str(json).map_err(|e| Error::invalid(e.to_string()))
    }
}

/// The largest whole number JavaScript holds exactly.
const SAFE: u64 = (1 << 53) - 1;

impl LiveIndex {
    /// The index of a new recording named `recording`, whose spans hold `chunk` entries, or each
    /// field's own without one, with at most `limit` bytes of entries not yet archived.
    #[inline]
    pub fn new(recording: &str, chunk: Option<u32>, limit: u64) -> Result<Self> {
        let index = Self {
            recording: recording.into(),
            fields: Vec::new(),
            chunk: chunk.unwrap_or(0),
            max_pending_bytes: limit,
            url: format!("{recording}/{{field}}/{{level}}/{{index}}.latk"),
            checkpoint: LiveCheckpoint {
                seq: "0".into(),
                fields: Vec::new(),
                archived: Vec::new(),
                last: Vec::new(),
                indexes: Vec::new(),
                finished: false,
                data: format!("{recording}/base.latk"),
            },
            published: LiveCoverage { seq: "0".into(), archived: Vec::new(), finished: false },
            ending: None,
        };
        if chunk == Some(0) {
            return Err(Error::invalid("chunk must be a multiple of eight between 8 and 2^20"));
        }
        index.check()?;
        Ok(index)
    }

    /// Reads `live.json`.
    #[inline]
    pub fn read(bytes: &[u8]) -> Result<Self> {
        // Read as text, as a checkpoint is, so the two share one reader's code.
        let invalid = |e: &dyn std::fmt::Display| Error::invalid(format!("invalid live index: {e}"));
        let json = std::str::from_utf8(bytes).map_err(|e| invalid(&e))?;
        let index: Self = serde_json::from_str(json).map_err(|e| invalid(&e))?;
        index.check()?;
        Ok(index)
    }

    /// `live.json` as the store holds it.
    #[inline]
    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("a live index")
    }

    #[inline]
    fn check(&self) -> Result<()> {
        let named = !self.recording.is_empty()
            && self.recording.len() <= 128
            && self.recording.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !named {
            return Err(Error::invalid("a recording name is 1 to 128 ASCII letters, digits, underscores, or hyphens"));
        }
        if self.chunk != 0 && !chunks(self.chunk) {
            return Err(Error::invalid("chunk must be a multiple of eight between 8 and 2^20"));
        }
        if self.max_pending_bytes == 0 || self.max_pending_bytes > SAFE {
            return Err(Error::invalid("maxPendingBytes must be a positive safe integer"));
        }
        let listed = |fields: &[LiveField]| fields.iter().all(|f| chunks(f.chunk));
        if !listed(&self.fields)
            || !listed(&self.checkpoint.fields)
            || !["{field}", "{level}", "{index}"].iter().all(|key| self.url.contains(key))
        {
            return Err(Error::invalid("invalid live index"));
        }
        let (checkpoint, published) = (counter(&self.checkpoint.seq)?, counter(&self.published.seq)?);
        match &self.ending {
            Some(ending) => {
                let ending = counter(ending)?;
                if ending < checkpoint || ending < published || (self.published.finished && ending != published) {
                    return Err(Error::invalid("invalid end of recording"));
                }
            }
            None if self.published.finished => return Err(Error::invalid("final publication has no end")),
            None => {}
        }
        Ok(())
    }
}

/// Whether two lists of archived entry ends are equal, a field one leaves out having none.
fn same(a: &[Vec<String>], b: &[Vec<String>]) -> bool {
    fn at(rows: &[Vec<String>], i: usize, level: usize) -> &str {
        rows.get(i).and_then(|row| row.get(level)).map_or("0", String::as_str)
    }
    (0..a.len().max(b.len())).all(|i| (0..STORED).all(|level| at(a, i, level) == at(b, i, level)))
}

/// `rows` with each count written in decimal.
fn decimals<R: AsRef<[u64]>>(rows: impl Iterator<Item = R>) -> Vec<Vec<String>> {
    rows.map(|row| row.as_ref().iter().map(u64::to_string).collect()).collect()
}

/// `s`, an unsigned 64-bit count written in decimal without leading zeros.
fn counter(s: &str) -> Result<u64> {
    crate::wire::decimal(s).ok_or_else(|| Error::invalid("expected an unsigned decimal counter"))
}

/// Each count of `rows` (see [`counter`]).
fn counters(rows: &[Vec<String>]) -> Result<Vec<Vec<u64>>> {
    rows.iter().map(|row| row.iter().map(|s| counter(s)).collect()).collect()
}

/// A recording of sampled fields that grows by batches of appends of every row, numbered from 1.
/// A field joins with its first append, or with frames that end a history the store holds the
/// rest of, and its files take the next place in the archive. Each level of detail is
/// archived in spans of the field's `chunk` entries:
/// [`archive`](Recording::archive) encodes the spans completed since the last publication, and
/// [`publish`](RecordingHead::publish), once they are readable, releases their entries from
/// memory. Unarchived entries stay within `limit` bytes. Its checkpoint is a dataset holding the
/// entries not yet archived. [`Tiles::live`](crate::Tiles::live) draws it. Its head keeps archived
/// entries while all it holds fits `limit`, and past it releases the earliest no view draws. A view
/// fetches the ones released that it needs again.
///
/// ```
/// use latkit::{Data, Ids, Patch, Recording, Table};
/// let grid = Data::new("grid");
/// grid.apply(Patch::new().axis("time", "s").replace(Table::new("Bus", Ids::count(2))))?;
/// let mut recording = Recording::new(grid.snapshot(), Some(8), 1 << 20)?;
/// let at: Vec<f64> = (0..10).map(f64::from).collect();
/// recording.append(1, Patch::new().append("Bus", at, [("vm", vec![1.0; 20])]))?;
/// let mut files = std::collections::BTreeMap::new();
/// for (path, bytes) in recording.archive(false) {
///     files.insert(path, bytes);
/// }
/// let ends = recording.publishable(false);
/// recording.publish(1, &ends, false)?;
/// assert!(files.contains_key("0/0/0.latk"), "the first 8 frames are archived");
/// # Ok::<(), latkit::Error>(())
/// ```
pub struct Recording {
    head: RecordingHead,
    /// The places of the head's fields, sorted by table and field.
    by_name: Vec<usize>,
}

/// A recorded field: where its files sit, how long its spans are, and what is archived.
#[derive(Clone)]
struct Recorded {
    table: Name,
    field: Name,
    /// Its place among the recording's files, and its row in lists of archived ends.
    file: u32,
    /// Entries per span.
    chunk: u32,
    index: Arc<FieldIndex>,
    /// The coordinate of its last frame, kept after its entries are archived.
    last: Option<f64>,
    /// The end of the entries archived at each level, from level 0. The head holds every entry
    /// after it, and of those before, the ones it keeps (see `make_room`).
    archived: [u64; STORED],
}

/// The accepted pages and publication frontier shared by a recording and its readers.
#[derive(Clone)]
pub struct RecordingHead {
    #[cfg(feature = "gpu")]
    origin: super::name::Version,
    head: Snapshot,
    /// The fields held, by file. A writer holds every field, and a reader those its last batch
    /// carried.
    fields: Vec<Recorded>,
    /// The entries per span every field takes, or `None` for each field's own (see `joining`).
    chunk: Option<u32>,
    seq: u64,
    published: u64,
    limit: u64,
    /// For a reader, by set and file, the runs each set drawing the recording draws: archived
    /// entries stay in memory while all it holds fits `limit`, and those a set draws stay past it
    /// (see `make_room`). `None` for a writer, which keeps none.
    views: Option<FxHashMap<(u64, u32), Vec<Run>>>,
    /// A reader still over budget retries eviction when its views release entries.
    over_budget: bool,
    finished: bool,
}

/// The bytes of one entry of every level for `rows` rows: what each entry of a span reserves.
fn entry_bytes(rows: usize) -> u64 {
    (0..=LEVELS).map(|level| level_bytes(rows, level)).sum()
}

fn level_bytes(rows: usize, level: u32) -> u64 {
    let side = rows as u64 * 4 + 8 + rows.div_ceil(PAGE_ROWS) as u64 * 8;
    if level == 0 { side } else { 2 * side + 36 + rows.div_ceil(64) as u64 * 8 }
}

/// Upper bound including serialized extents, time signatures, and all interrupted rows.
fn pending(rows: usize, first: &[u64; STORED], end: u64) -> u64 {
    (0..=LEVELS)
        .map(|level| {
            (end / bucket_frames(level)).saturating_sub(first[level as usize]).saturating_mul(level_bytes(rows, level))
        })
        .fold(0, u64::saturating_add)
}

/// Where a publication's `row` leaves a field of spans of `chunk` entries, `archived` so far, whose
/// frames end at `end`: at every entry for a `terminal` one, else at whole spans. One `ahead` of
/// the field's frames reaches the whole spans they make. A level's count behind `archived` leaves
/// it there: frames a batch gave since moved the field on. `None` when the row goes past what the
/// frames hold.
fn fitted(
    archived: &[u64; STORED],
    chunk: u32,
    row: &[u64],
    end: u64,
    ahead: bool,
    terminal: bool,
) -> Option<[u64; STORED]> {
    let chunk = u64::from(chunk);
    let mut to = *archived;
    if row.len() != STORED {
        return None;
    }
    for (level, (&n, to)) in row.iter().zip(&mut to).enumerate() {
        let possible = end / bucket_frames(level as u32);
        let n = if ahead { n.min(possible - possible % chunk) } else { n }.max(*to);
        if !(if terminal { n == possible } else { n <= possible && n.is_multiple_of(chunk) }) {
            return None;
        }
        *to = n;
    }
    Some(to)
}

impl std::ops::Deref for Recording {
    type Target = RecordingHead;

    fn deref(&self) -> &RecordingHead {
        &self.head
    }
}

/// The fields of a batch as it is checked, those recorded and then those joining: each one's
/// frames before the batch, where they will end, and its last coordinate.
struct Checked {
    first: Vec<u64>,
    ends: Vec<u64>,
    last: Vec<Option<f64>>,
    /// Whether the batch gives each field frames, which it takes in place of appends. None until
    /// the batch names the field.
    past: Vec<Option<bool>>,
    joined: Vec<Recorded>,
    /// The bytes the fields' spans reserve.
    reserved: u64,
}

/// The entries added by one append. Encoding a feed is optional.
pub struct Appended<'a> {
    head: &'a RecordingHead,
    /// Each field's frames before the batch. None for a field the batch brings whole: one that
    /// joined, or one it gave the end of its history.
    since: Vec<Option<u64>>,
    /// How many fields the recording had before the batch.
    known: usize,
}

impl Appended<'_> {
    /// Encodes the batch for a reader that holds every field: each field's entries added since
    /// the previous batch, and the head of a field the batch brings whole.
    pub fn encode(&self) -> Vec<u8> {
        self.encode_fields(None, &[])
    }
}

impl Recording {
    /// Opens a writer of the recording `index` describes (see [`RecordingHead::open`]).
    #[inline]
    pub fn open(bytes: &[u8], index: &LiveIndex, at: Option<&LiveCheckpoint>) -> Result<Self> {
        RecordingHead::open(bytes, index, at).map(Self::of)
    }

    /// Starts a recording of `base`, which holds the tables' rows, with at most `limit` bytes of
    /// entries not yet archived. Each field joins with its first append, and a field `base` holds
    /// frames of joins with them as its first. Every field's spans hold `chunk` entries, a multiple
    /// of 8 from 8 to 2^20. Without one, each field takes the most from 8 to 256 that keep a span of
    /// its frames under 1 MiB and fit `limit`.
    pub fn new(base: Snapshot, chunk: Option<u32>, limit: u64) -> Result<Self> {
        if chunk.is_some_and(|chunk| !chunks(chunk)) {
            return Err(Error::invalid("a span must hold a multiple of 8 entries, from 8 to 2^20"));
        }
        Ok(Self::of(RecordingHead {
            #[cfg(feature = "gpu")]
            origin: super::name::Version::next(),
            head: base,
            fields: Vec::new(),
            chunk,
            seq: 0,
            published: 0,
            limit,
            views: None,
            over_budget: false,
            finished: false,
        }))
    }

    #[inline]
    fn of(head: RecordingHead) -> Self {
        let by_name = ordered(&head.fields).expect("an open head's fields are distinct");
        Self { head, by_name }
    }

    /// Releases the entries made durable by the store (see [`RecordingHead::publish`]).
    pub fn publish(&mut self, seq: u64, ends: &[Vec<u64>], terminal: bool) -> Result<bool> {
        self.head.publish(seq, ends, terminal)
    }

    /// Where field `field` of `table` sits in `by_name`, or where it would.
    fn slot(&self, table: &Name, field: &Name) -> std::result::Result<usize, usize> {
        slot(&self.head.fields, &self.by_name, table, field)
    }

    /// The place of field `field` of `table` among the fields of `batch`, which gives it frames
    /// when `past`, and appends otherwise: one or the other. A field joins the first time a batch
    /// names it.
    fn place(&self, batch: &mut Checked, table: &Name, field: &Name, past: bool) -> Result<usize> {
        let known = self.head.fields.len();
        let named = |join: &Recorded| (&join.table, &join.field) == (table, field);
        let i = match (self.slot(table, field), batch.joined.iter().position(named)) {
            (Ok(slot), _) => self.by_name[slot],
            (Err(_), Some(j)) => known + j,
            (Err(_), None) => {
                let join = self.head.joining(table, field, known + batch.joined.len(), batch.reserved)?;
                let span = entry_bytes(self.head.rows(&join)).saturating_mul(u64::from(join.chunk));
                batch.reserved = batch.reserved.saturating_add(span);
                let frames = RecordingHead::sample(&self.head.head, table, field).map_or(0, Samples::end);
                batch.first.push(frames);
                batch.ends.push(frames);
                batch.last.push(join.last);
                batch.past.push(None);
                batch.joined.push(join);
                known + batch.joined.len() - 1
            }
        };
        if batch.past[i].replace(past).is_some_and(|before| before != past) {
            return Err(Error::invalid("a batch gives a field appends or frames, not both").at(field).at(table));
        }
        Ok(i)
    }
}

/// Where field `field` of `table` sits in `order`, the places of some of `fields` sorted by table
/// and field, or where it would.
fn slot(fields: &[Recorded], order: &[usize], table: &Name, field: &Name) -> std::result::Result<usize, usize> {
    order.binary_search_by(|&i| (&fields[i].table, &fields[i].field).cmp(&(table, field)))
}

/// The places of `fields` sorted by table and field. `None` when two are the same field.
fn ordered(fields: &[Recorded]) -> Option<Vec<usize>> {
    let mut order = Vec::with_capacity(fields.len());
    for (i, field) in fields.iter().enumerate() {
        let at = slot(fields, &order, &field.table, &field.field).err()?;
        order.insert(at, i);
    }
    Some(order)
}

impl RecordingHead {
    /// Opens the head of the recording `index` describes from the dataset in `bytes`: the one
    /// its checkpoint names, or the one `at` describes, a head captured since.
    #[inline]
    pub fn open(bytes: &[u8], index: &LiveIndex, at: Option<&LiveCheckpoint>) -> Result<Self> {
        let limit = index.max_pending_bytes;
        let chunk = (index.chunk != 0).then_some(index.chunk);
        let index = at.unwrap_or(&index.checkpoint);
        let mut head = Snapshot::from_bytes(bytes)?;
        let count = index.fields.len();
        if index.archived.len() != count
            || index.last.len() != count
            || index.indexes.len() != count
            || chunk.is_some_and(|chunk| !chunks(chunk))
        {
            return Err(Error::invalid("invalid recording checkpoint"));
        }
        let mut fields = Vec::with_capacity(count);
        let mut reserved = 0u64;
        for (file, (LiveField { table, field, chunk }, index)) in
            index.fields.iter().cloned().zip(index.indexes.iter().cloned()).enumerate()
        {
            let rows = head.table(&table).ok_or_else(|| Error::invalid("unknown table").at(&table))?;
            if rows.field_named(&field).is_some_and(|f| !matches!(f, Field::Sampled(..))) {
                return Err(Error::invalid("not a sampled field").at(&field).at(&table));
            }
            if !chunks(chunk) {
                return Err(Error::invalid("a span must hold a multiple of 8 entries, from 8 to 2^20"));
            }
            reserved = reserved.saturating_add(entry_bytes(rows.len()).saturating_mul(u64::from(chunk)));
            if Self::sample(&head, &table, &field).is_none() {
                head.sampled(&table, &field, |_| true);
            }
            let samples = Self::sample(&head, &table, &field).expect("declared");
            // At batch zero the base may already hold frames, without a separately recorded last.
            let last = samples.end().checked_sub(1).and_then(|f| samples.at(f));
            let archived = [0; STORED];
            fields.push(Recorded { table, field, file: file as u32, chunk, index, last, archived });
        }
        if ordered(&fields).is_none() {
            return Err(Error::invalid("duplicate recording field"));
        }
        if reserved > limit {
            return Err(Error::Limit("recording span size exceeds its pending byte limit".into()));
        }
        let mut recording = Self {
            #[cfg(feature = "gpu")]
            origin: super::name::Version::next(),
            head,
            fields,
            chunk,
            seq: counter(&index.seq)?,
            published: 0,
            limit,
            views: None,
            over_budget: false,
            finished: false,
        };
        let mut last = index.last.clone();
        if recording.seq == 0 {
            for (coordinate, field) in last.iter_mut().zip(&recording.fields) {
                *coordinate = coordinate.or(field.last);
            }
        }
        recording.publish(recording.seq, &counters(&index.archived)?, index.finished)?;
        recording.check(&last)?;
        Ok(recording)
    }

    /// How many fields the head holds.
    pub fn field_count(&self) -> usize {
        self.fields.len()
    }

    /// The fields held, in file order, as `live.json` lists them.
    pub fn fields(&self) -> Vec<LiveField> {
        (self.fields.iter())
            .map(|f| LiveField { table: f.table.clone(), field: f.field.clone(), chunk: f.chunk })
            .collect()
    }

    /// The archive file of the field at place `i`.
    #[cfg(feature = "gpu")]
    pub(crate) fn file_id(&self, i: usize) -> usize {
        self.fields[i].file as usize
    }

    /// The end of the entries archived at each level of the field at place `i`.
    #[cfg(feature = "gpu")]
    pub(crate) fn archived_at(&self, i: usize) -> &[u64] {
        &self.fields[i].archived
    }

    /// This head as a reader holds it for its views: archived entries stay in memory while they
    /// fit `limit`, and those a view draws stay past it.
    #[cfg(feature = "gpu")]
    pub(crate) fn keeping(mut self) -> Self {
        self.views = Some(FxHashMap::default());
        self
    }

    /// Replaces all the runs a view draws before releasing entries it no longer needs.
    #[cfg(feature = "gpu")]
    pub(crate) fn set_pins(&mut self, set: u64, drawn: impl IntoIterator<Item = (usize, Run)>) {
        let Some(views) = &mut self.views else { return };
        views.retain(|&(drawing, _), _| drawing != set);
        for (file, run) in drawn {
            if !run.entries.is_empty() {
                views.entry((set, file as u32)).or_default().push(run);
            }
        }
        if self.over_budget {
            self.make_room();
        }
    }

    /// Decodes each field's archived entry ends, per level, written as decimal strings.
    pub fn published_ends(json: &str) -> Result<Vec<Vec<u64>>> {
        let rows: Vec<Vec<String>> = serde_json::from_str(json).map_err(|e| Error::invalid(e.to_string()))?;
        counters(&rows)
    }

    /// The samples of field `field` of `table` in `data`, if it is a sampled field.
    fn sample<'a>(data: &'a Snapshot, table: &Name, field: &Name) -> Option<&'a Samples> {
        match data.table(table)?.field_named(field)? {
            Field::Sampled(s, _) => Some(s),
            _ => None,
        }
    }

    /// The dataset as recorded so far, sharing its pages.
    pub fn snapshot(&self) -> Snapshot {
        self.head.clone()
    }
    /// The number of the last batch appended, 0 before the first.
    pub fn sequence(&self) -> u64 {
        self.seq
    }

    /// Takes the pages of `batch`, an append to the recording this head was cloned from. The
    /// archived entries it kept stay.
    #[cfg(feature = "gpu")]
    pub(crate) fn advance(&mut self, batch: &Appended<'_>) -> Result<()> {
        if self.origin != batch.head.origin
            || self.finished
            || self.seq.checked_add(1) != Some(batch.head.seq)
            || self.fields.len() > batch.head.fields.len()
            || (self.fields.iter().zip(&batch.head.fields).zip(&batch.since))
                .any(|((held, next), since)| since.is_some() && held.archived != next.archived)
        {
            return Err(Error::invalid("batch does not follow this recording head"));
        }
        let mut before = std::mem::replace(self, batch.head.clone());
        self.views = before.views.take();
        // The batch's head holds no archived entry. A field it carries on keeps those this head
        // held, and one it brought whole holds only what its head holds.
        let followed = self.fields.iter().zip(&before.fields).zip(&batch.since).filter(|(_, since)| since.is_some());
        for ((field, held), _) in followed {
            let source = before.samples(held);
            let runs: Vec<Run> = (0..STORED as u32)
                .flat_map(|level| {
                    let archived = source.present(level, 0..held.archived[level as usize]);
                    archived.into_iter().map(move |entries| Run { level, entries })
                })
                .collect();
            if !runs.is_empty() {
                self.head.sampled(&field.table, &field.field, |samples| {
                    for run in &runs {
                        samples.borrow_run(source, run);
                    }
                    true
                });
            }
        }
        self.make_room();
        Ok(())
    }

    /// Installs the batch numbered `expected` from its bytes, checking them whole before changing
    /// anything, and with them `published`, a publication of this batch that came ahead of it:
    /// false, changing nothing, when the two disagree. The head then holds the fields the batch
    /// carries: a field it did not hold comes as its head, and one the batch leaves out is dropped.
    pub fn install(&mut self, expected: u64, bytes: &[u8], published: Option<(&[Vec<u64>], bool)>) -> Result<bool> {
        let invalid = || Error::invalid("invalid recording worker response");
        let mut input = In::new(bytes);
        if input.bytes(4) != Some(b"LR05") {
            return Err(invalid());
        }
        let seq = input.u64().ok_or_else(invalid)?;
        if seq != expected || self.finished || self.seq.checked_add(1) != Some(seq) {
            return Err(invalid());
        }
        let mut sections: Vec<Section<'_>> = Vec::new();
        while !input.is_empty() {
            let section = self.section(&mut input).ok_or_else(invalid)?;
            if sections.last().is_some_and(|last| last.file >= section.file) {
                return Err(invalid());
            }
            sections.push(section);
        }
        let size = sections.iter().map(|s| pending(s.rows, &s.field(self).archived, s.end));
        if size.fold(0, u64::saturating_add) > self.limit {
            return Err(invalid());
        }
        if let Some((ends, terminal)) = published {
            let agrees = sections.iter().all(|s| match ends.get(s.file as usize) {
                Some(row) => {
                    let field = s.field(self);
                    fitted(&field.archived, field.chunk, row, s.end, false, terminal).is_some()
                }
                None => !terminal,
            });
            if !agrees {
                return Ok(false);
            }
        }
        let mut kept = vec![false; self.fields.len()];
        let mut fields = Vec::with_capacity(sections.len());
        for Section { end, head, held, rows, entries, .. } in sections {
            let mut entries = In::new(entries);
            if let Some(i) = held {
                kept[i] = true;
            }
            fields.push(if let Some(field) = head {
                let mut samples = Samples::default();
                let from = |level: u32| field.archived[level as usize];
                samples.install_from(from, end, rows, &mut entries).expect("checked layout");
                self.head.sampled(&field.table, &field.field, |s| {
                    *s = samples;
                    true
                });
                field
            } else {
                let mut field = self.fields[held.expect("checked")].clone();
                self.head.sampled(&field.table, &field.field, |s| {
                    let first = s.end();
                    if first == end {
                        return false;
                    }
                    let from = |level| first / bucket_frames(level);
                    s.install_from(from, end, rows, &mut entries).expect("checked layout");
                    field.last = s.at(end - 1);
                    Self::index_suffix(&mut field.index, s, first, field.chunk);
                    true
                });
                field
            });
        }
        for (field, _) in self.fields.iter().zip(kept).filter(|(_, kept)| !kept) {
            self.head.sampled(&field.table, &field.field, |s| {
                *s = Samples::default();
                true
            });
        }
        self.fields = fields;
        self.seq = seq;
        self.make_room();
        Ok(true)
    }

    /// Reads one section of a batch and checks all it holds, changing nothing. `None` for bytes
    /// that are not a section this head can take.
    fn section<'a>(&self, input: &mut In<'a>) -> Option<Section<'a>> {
        let tag = input.u32()?;
        let file = tag & !HEAD;
        let length = usize::try_from(input.u64()?).ok()?;
        let mut body = In::new(input.bytes(length)?);
        let held = self.fields.binary_search_by_key(&file, |f| f.file).ok();
        let (head, rows, starts, end, mut prior) = if tag & HEAD == 0 {
            let field = &self.fields[held?];
            let (first, end) = (body.u64()?, body.u64()?);
            if first != self.samples(field).end() || first > end {
                return None;
            }
            let starts: [u64; STORED] = std::array::from_fn(|level| first / bucket_frames(level as u32));
            (None, self.rows(field), starts, end, field.last)
        } else {
            let (table, field) = (Name::from(body.str()?), Name::from(body.str()?));
            let chunk = body.u32()?;
            let last = Some(body.f64()?).filter(|t| !t.is_nan());
            let index = Arc::new(serde_json::from_str::<FieldIndex>(body.str()?).ok()?);
            let end = body.u64()?;
            let mut archived = [0; STORED];
            for start in &mut archived {
                *start = body.u64()?;
            }
            let rows = self.head.table(&table)?;
            if !chunks(chunk)
                || rows.field_named(&field).is_some_and(|f| !matches!(f, Field::Sampled(..)))
                || held.is_some_and(|i| (&self.fields[i].table, &self.fields[i].field) != (&table, &field))
                || (end == 0) != last.is_none()
                || last.is_some_and(|t| !t.is_finite())
                || index.last != last
                || !index.valid(&(0..end), chunk)
                || archived.iter().enumerate().any(|(level, &start)| start > end / bucket_frames(level as u32))
            {
                return None;
            }
            let rows = rows.len();
            let head = Recorded { table, field, file, chunk, index, last, archived };
            (Some(head), rows, archived, end, None)
        };
        let entries = body.rest();
        for (level, &start) in starts.iter().enumerate() {
            let level = level as u32;
            let run = Run { level, entries: start..end / bucket_frames(level) };
            run.check_payload(rows, &mut body, &mut prior)?;
            if level == 0 && !run.entries.is_empty() && head.as_ref().is_some_and(|field| field.last != prior) {
                return None;
            }
            prior = None;
        }
        body.is_empty().then_some(Section { file, end, head, held, rows, entries })
    }

    /// Writes field `field`'s section of a batch: its entries since frame `since`, or without one,
    /// its head.
    fn write_section(&self, out: &mut Out, field: &Recorded, since: Option<u64>) {
        let samples = self.samples(field);
        out.u32(field.file | if since.is_some() { 0 } else { HEAD });
        let length = out.0.len();
        out.u64(0);
        if let Some(first) = since {
            out.u64(first);
            out.u64(samples.end());
            out.0.reserve(pending(self.rows(field), &[0; STORED], samples.end() - first) as usize);
            samples.write_from(self.rows(field), |level| first / bucket_frames(level), out);
        } else {
            let index = serde_json::to_string(&field.index).expect("an index");
            out.str(&field.table);
            out.str(&field.field);
            out.u32(field.chunk);
            out.f64(field.last.unwrap_or(f64::NAN));
            out.str(&index);
            out.u64(samples.end());
            for start in field.archived {
                out.u64(start);
            }
            samples.write_from(self.rows(field), |level| field.archived[level as usize], out);
        }
        let bytes = (out.0.len() - length - 8) as u64;
        out.0[length..length + 8].copy_from_slice(&bytes.to_le_bytes());
    }

    /// Per field held, in file order, the end of the entries archived at each level, from level 0.
    pub fn archived(&self) -> Vec<Vec<u64>> {
        self.fields.iter().map(|f| f.archived.to_vec()).collect()
    }
    /// Per field held, in file order, the coordinate of its last frame, kept after its entries are
    /// archived.
    pub fn last(&self) -> Vec<Option<f64>> {
        self.fields.iter().map(|f| f.last).collect()
    }

    /// The samples of recorded field `field`.
    fn samples(&self, field: &Recorded) -> &Samples {
        Self::sample(&self.head, &field.table, &field.field).expect("declared")
    }

    /// The rows of the table of recorded field `field`.
    fn rows(&self, field: &Recorded) -> usize {
        self.head.table(&field.table).expect("declared").len()
    }

    fn index_suffix(index: &mut Arc<FieldIndex>, samples: &Samples, first: u64, chunk: u32) {
        if first != samples.end() {
            Arc::make_mut(index).extend(samples, first, chunk);
        }
    }

    /// The bytes the fields' spans reserve: one span of every level of each.
    fn reserved(&self) -> u64 {
        (self.fields.iter())
            .map(|f| entry_bytes(self.rows(f)).saturating_mul(u64::from(f.chunk)))
            .fold(0, u64::saturating_add)
    }

    /// Field `field` of `table` as it joins the recording at `file`, while the fields before it
    /// reserve `reserved` bytes. Its spans hold the recording's `chunk` entries, or without one, the
    /// most from 8 to 256 that keep a span of its frames under [`SPAN_BYTES`]. Fails unless one span
    /// of every level fits what `limit` has left, and the frames the head holds of the field are
    /// all its frames, from the first.
    fn joining(&self, table: &Name, field: &Name, file: usize, reserved: u64) -> Result<Recorded> {
        let rows = self.head.table(table).ok_or_else(|| Error::invalid("unknown table").at(table))?;
        if rows.field_named(field).is_some_and(|f| !matches!(f, Field::Sampled(..))) {
            return Err(Error::invalid("not a sampled field").at(field).at(table));
        }
        let frame = level_bytes(rows.len(), 0);
        let room = self.limit.saturating_sub(reserved) / entry_bytes(rows.len());
        let chunk = self.chunk.map_or((SPAN_BYTES / frame).clamp(8, 256).min(room) / 8 * 8, u64::from);
        if chunk < 8 || chunk > room {
            return Err(Error::Limit("no room in maxPendingBytes for another field".into()).at(field).at(table));
        }
        let chunk = chunk as u32;
        let empty = Samples::default();
        let samples = Self::sample(&self.head, table, field).unwrap_or(&empty);
        let joined = Recorded {
            table: table.clone(),
            field: field.clone(),
            file: file as u32,
            chunk,
            index: Arc::new(FieldIndex::build(samples, chunk, &samples.archive_runs())),
            last: samples.end().checked_sub(1).and_then(|f| samples.at(f)),
            archived: [0; STORED],
        };
        Self::whole(&joined, samples, joined.last)?;
        Ok(joined)
    }

    /// Makes `field` what it is once a batch gave frames of it, which `data` holds: the end of its
    /// history, whose spans before are in the store. The buckets the entries held make whole are
    /// derived. Each level's entries from the first span boundary of the run that reaches its end
    /// are then the recording's to archive, and those before are released as archived. Fails
    /// unless the frames reach the field's last, and each level's entries run from a span boundary
    /// to its end.
    fn ends_with(field: &mut Recorded, data: &mut Snapshot) -> Result<()> {
        let chunk = u64::from(field.chunk);
        let mut samples = Self::sample(data, &field.table, &field.field).expect("given frames").clone();
        let end = samples.end();
        samples.reads(0..end);
        for level in 1..=LEVELS {
            samples.derive(level)?;
        }
        let runs = samples.runs();
        field.index = Arc::new(FieldIndex::handoff(&samples, field.chunk, &runs));
        for (level, archived) in field.archived.iter_mut().enumerate() {
            let entries = end / bucket_frames(level as u32);
            let held = runs.iter().find(|run| run.level as usize == level && run.entries.end == entries);
            let start = held.map_or(entries, |run| run.entries.start);
            let boundary = start.div_ceil(chunk).checked_mul(chunk).filter(|&n| n <= entries);
            *archived = (*archived).max(boundary.ok_or_else(|| {
                Error::invalid("frames end a field's history with each level's entries from a span boundary on")
            })?);
            samples.release_level(level as u32, *archived);
        }
        field.last = end.checked_sub(1).and_then(|frame| samples.at(frame));
        Self::whole(field, &samples, field.last)?;
        data.sampled(&field.table, &field.field, |s| {
            *s = samples;
            true
        });
        Ok(())
    }

    /// Checks that `samples` hold what a head should of `field`, whose last frame is at `last`:
    /// every frame from the first, and the entries of every level not yet archived.
    fn whole(field: &Recorded, samples: &Samples, last: Option<f64>) -> Result<()> {
        if field.index.last != last || !field.index.valid(&(0..samples.end()), field.chunk) {
            return Err(Error::invalid("invalid checkpoint field index"));
        }
        if samples.start() != 0
            || (samples.end() == 0) != last.is_none()
            || samples.end().checked_sub(1).and_then(|f| samples.at(f)).is_some_and(|t| Some(t) != last)
        {
            return Err(Error::invalid("a field's frames must start at its first, and end at its last coordinate"));
        }
        for level in 0..=LEVELS {
            let entries = field.archived[level as usize]..samples.end() / bucket_frames(level);
            if !entries.is_empty() && !samples.contains_run(&Run { level, entries }) {
                return Err(Error::invalid("the head is missing entries not yet archived"));
            }
        }
        Ok(())
    }
}

/// One field's section of a batch, checked (see [`RecordingHead::section`]).
struct Section<'a> {
    file: u32,
    /// The frame the field's entries end at.
    end: u64,
    /// The field a head declares, with the entry each level starts from as its `archived`.
    head: Option<Recorded>,
    /// The field's place among those the reader holds.
    held: Option<usize>,
    rows: usize,
    entries: &'a [u8],
}

impl Section<'_> {
    /// The section's field as `head` holds it once the section is installed.
    fn field<'a>(&'a self, head: &'a RecordingHead) -> &'a Recorded {
        self.head.as_ref().unwrap_or_else(|| &head.fields[self.held.expect("checked")])
    }
}

impl Recording {
    /// Accepts the next ordered batch: appends of every row, and frames that end a field's
    /// history. A field the batch appends to for the first time joins the recording as recorded
    /// from its first frame. Frames it gives of a field, recorded or not, are the end of that
    /// field's history, and the store holds the spans before them. An invalid batch leaves the
    /// recording at its previous sequence.
    pub fn append(&mut self, seq: u64, patch: Patch) -> Result<Appended<'_>> {
        if self.finished || self.seq.checked_add(1) != Some(seq) {
            return Err(Error::invalid("expected the next append sequence of an open recording"));
        }
        let known = self.head.fields.len();
        let first: Vec<u64> = self.head.fields.iter().map(|f| self.head.samples(f).end()).collect();
        let mut batch = Checked {
            ends: first.clone(),
            first,
            last: self.head.fields.iter().map(|f| f.last).collect(),
            past: vec![None; known],
            joined: Vec::new(),
            reserved: self.head.reserved(),
        };
        for op in &patch.ops {
            match op {
                Op::Append { table, at, ids: None, fields } => {
                    if at.iter().any(|t| !t.is_finite()) || at.windows(2).any(|t| t[1] < t[0]) {
                        return Err(Error::invalid("invalid frame values or decreasing coordinates").at(table));
                    }
                    for (field, values) in fields {
                        let i = self.place(&mut batch, table, field, false)?;
                        let rows = self.head.head.table(table).expect("placed").len();
                        if at.len().checked_mul(rows) != Some(values.len())
                            || at.first().zip(batch.last[i]).is_some_and(|(&a, b)| a < b)
                        {
                            return Err(Error::invalid("invalid frame values or decreasing coordinates")
                                .at(field)
                                .at(table));
                        }
                        if let Some(&t) = at.last() {
                            batch.last[i] = Some(t);
                        }
                        let end = batch.ends[i].checked_add(at.len() as u64);
                        batch.ends[i] = end.ok_or_else(|| Error::invalid("too many frames"))?;
                    }
                }
                Op::Frames { table, field, run, at, values, .. } if run.level <= LEVELS => {
                    self.place(&mut batch, table, field, true)?;
                    let rows = self.head.head.table(table).expect("placed").len();
                    if run.sizes(rows) != Some((at.len(), values.len())) {
                        return Err(Error::invalid("recorded frames need values for every row").at(field).at(table));
                    }
                }
                _ => {
                    return Err(Error::invalid(
                        "a recording takes appends of every row, and frames that end a field's history",
                    ));
                }
            }
        }
        let Checked { mut first, mut ends, mut last, past, joined, .. } = batch;
        let given = |i: usize| past[i] == Some(true);
        // The fields the batch brings whole, each as it leaves it at its place: those recorded
        // that it gives frames, then those joining.
        let moved = (0..known).filter(|&i| given(i)).map(|i| (i, self.head.fields[i].clone()));
        let mut whole: Vec<(usize, Recorded)> = moved.chain((known..).zip(joined)).collect();
        // Whether the entries not yet archived fit the limit once the fields' frames end at `ends`.
        let fits = |whole: &[(usize, Recorded)], ends: &[u64]| {
            let mut brought = whole.iter().peekable();
            let size = (ends.iter().enumerate())
                .map(|(i, &end)| {
                    let field = brought
                        .next_if(|(place, _)| *place == i)
                        .map_or_else(|| &self.head.fields[i], |(_, field)| field);
                    pending(self.head.rows(field), &field.archived, end)
                })
                .fold(0, u64::saturating_add);
            if size > self.limit {
                return Err(Error::Limit("await archive publication before appending".into()));
            }
            Ok(())
        };
        fits(&whole, &ends)?;
        let mut next = self.head.head.applied(patch)?;
        if past.contains(&Some(true)) {
            for (i, field) in whole.iter_mut().filter(|(i, _)| given(*i)) {
                RecordingHead::ends_with(field, &mut next).map_err(|e| e.at(&field.field).at(&field.table))?;
                let end = RecordingHead::sample(&next, &field.table, &field.field).expect("given frames").end();
                (first[*i], ends[*i], last[*i]) = (end, end, field.last);
            }
            fits(&whole, &ends)?;
        }
        for (i, field) in whole {
            if i < known {
                self.head.fields[i] = field;
                continue;
            }
            // An append of no frames leaves the field for its first frame to make.
            if RecordingHead::sample(&next, &field.table, &field.field).is_none() {
                next.sampled(&field.table, &field.field, |_| true);
            }
            let slot = self.slot(&field.table, &field.field).expect_err("a field joins once");
            self.by_name.insert(slot, self.head.fields.len());
            self.head.fields.push(field);
        }
        for ((field, &first), last) in self.head.fields.iter_mut().zip(&first).zip(last) {
            let samples = RecordingHead::sample(&next, &field.table, &field.field).expect("declared");
            RecordingHead::index_suffix(&mut field.index, samples, first, field.chunk);
            field.last = last;
        }
        (self.head.head, self.head.seq) = (next, seq);
        let since = first.into_iter().enumerate().map(|(i, first)| (i < known && !given(i)).then_some(first));
        Ok(Appended { head: &self.head, since: since.collect(), known })
    }
}

impl RecordingHead {
    /// What opens the head again with its [`snapshot`](RecordingHead::snapshot) in file `data`:
    /// its cursor, fields, last coordinates, and what is archived.
    #[inline]
    pub fn checkpoint(&self, data: impl Into<String>) -> LiveCheckpoint {
        let fields = &self.fields;
        LiveCheckpoint {
            seq: self.seq.to_string(),
            fields: self.fields(),
            archived: decimals(fields.iter().map(|f| f.archived)),
            last: fields.iter().map(|f| f.last).collect(),
            indexes: fields.iter().map(|f| f.index.clone()).collect(),
            finished: self.finished,
            data: data.into(),
        }
    }

    /// Whether an unpublished complete span is ready for storage.
    pub fn has_spans(&self) -> bool {
        self.fields.iter().any(|field| {
            let end = self.samples(field).end();
            (field.archived.iter().enumerate())
                .any(|(level, &first)| end / bucket_frames(level as u32) - first >= u64::from(field.chunk))
        })
    }

    /// Per field held, in file order, and level, the end of the entries complete spans hold, or
    /// with `terminal`, of all.
    pub fn publishable(&self, terminal: bool) -> Vec<Vec<u64>> {
        (self.fields.iter())
            .map(|field| {
                let end = self.samples(field).end();
                (0..=LEVELS)
                    .map(|level| {
                        let n = end / bucket_frames(level);
                        if terminal { n } else { n - n % u64::from(field.chunk) }
                    })
                    .collect()
            })
            .collect()
    }
}

impl Recording {
    /// Pins the archive's coverage and pages. Each step encodes one immutable file.
    pub fn archive(&self, terminal: bool) -> Archive {
        Archive { head: self.head.clone(), ends: self.publishable(terminal), field: 0, level: 0, start: None }
    }
}

/// An archive pinned to one accepted sequence, even while its writer advances.
pub struct Archive {
    head: RecordingHead,
    ends: Vec<Vec<u64>>,
    field: usize,
    level: usize,
    start: Option<u64>,
}

impl Archive {
    /// The pinned head used to build the coverage and final index.
    pub fn head(&self) -> &RecordingHead {
        &self.head
    }
    /// Upper bound on the encoded bytes of the next file, or zero at the end. A storage
    /// scheduler can reserve space before allocating it, even for a single very large span.
    pub fn next_bytes(&mut self) -> usize {
        let Some(run) = self.next_run() else { return 0 };
        let field = &self.head.fields[self.field];
        let payload = (run.len() as u64).saturating_mul(level_bytes(self.head.rows(field), run.level));
        (64 + field.table.len() + field.field.len()).saturating_add(usize::try_from(payload).unwrap_or(usize::MAX))
    }

    /// Skips empty levels and fields. The first nonempty run stays next until it is encoded.
    fn next_run(&mut self) -> Option<Run> {
        while self.field < self.ends.len() {
            let field = &self.head.fields[self.field];
            let start = self.start.unwrap_or(field.archived[self.level]);
            let end = self.ends[self.field][self.level];
            if start < end {
                let stop = start.saturating_add(u64::from(field.chunk)).min(end);
                return Some(Run { level: self.level as u32, entries: start..stop });
            }
            self.start = None;
            self.level += 1;
            if self.level == self.ends[self.field].len() {
                self.field += 1;
                self.level = 0;
            }
        }
        None
    }
}

impl Iterator for Archive {
    type Item = (String, Vec<u8>);

    fn next(&mut self) -> Option<Self::Item> {
        let run = self.next_run()?;
        let field = &self.head.fields[self.field];
        let index = run.entries.start / u64::from(field.chunk);
        self.start = Some(run.entries.end);
        let (samples, rows) = (self.head.samples(field), self.head.rows(field));
        let bytes = samples.span_bytes(&field.table, &field.field, rows, &[run]);
        Some((format!("{}/{}/{index}.latk", field.file, self.level), bytes))
    }
}

impl RecordingHead {
    /// Marks the entries before `ends` archived after batch `seq`, and releases them from memory.
    /// The head of [`Tiles::live`](crate::Tiles::live) keeps them while all it holds fits its limit.
    /// `ends` lists, by file, the end of the entries archived at each level. A field without a row
    /// keeps what it holds, and a row of a field this head does not hold is passed over. Fails,
    /// changing nothing, unless each row lies between the entries archived and those publishable,
    /// at whole multiples of the field's `chunk`, or for a `terminal` publication of the last
    /// batch, at every entry of every field.
    ///
    /// Returns whether the publication was taken whole. A publication of a batch the head has yet
    /// to install takes only the whole spans the head holds, and returns false: offer it again
    /// after each batch. A publication older than the last does nothing, and fails if it covers
    /// more than is archived.
    pub fn publish(&mut self, seq: u64, ends: &[Vec<u64>], terminal: bool) -> Result<bool> {
        let ahead = seq > self.seq;
        let terminal = terminal && !ahead;
        let row = |field: &Recorded| ends.get(field.file as usize);
        if seq < self.published {
            let within = |field: &Recorded| {
                row(field).is_none_or(|row| row.len() == STORED && row.iter().zip(&field.archived).all(|(a, b)| a <= b))
            };
            return if self.fields.iter().all(within) {
                Ok(true)
            } else {
                Err(Error::invalid("stale publication extends durable coverage"))
            };
        }
        let mut next = Vec::with_capacity(self.fields.len());
        for field in &self.fields {
            let to = match row(field) {
                Some(row) => fitted(&field.archived, field.chunk, row, self.samples(field).end(), ahead, terminal),
                None => (!terminal).then_some(field.archived),
            };
            next.push(to.ok_or_else(|| Error::invalid("invalid durable entry ranges"))?);
        }
        for (field, to) in self.fields.iter_mut().zip(next) {
            field.archived = to;
        }
        self.make_room();
        self.published = self.published.max(seq.min(self.seq));
        self.finished |= terminal;
        Ok(!ahead)
    }

    /// Releases the archived entries the head has no room to keep. A writer keeps none. A reader
    /// keeps them for its views while what it holds fits `limit`, and past it releases those no
    /// view draws, a span at a time, the one that ends earliest first. The entries not yet archived
    /// always fit, and those a view draws stay past `limit`.
    fn make_room(&mut self) {
        if self.views.is_none() {
            for field in &self.fields {
                let samples = self.samples(field);
                let archived = |level: usize| field.archived[level];
                if (0..STORED).all(|level| samples.present(level as u32, 0..archived(level)).is_empty()) {
                    continue;
                }
                self.head.sampled(&field.table, &field.field, |samples| {
                    for level in 0..STORED {
                        samples.release_level(level as u32, archived(level));
                    }
                    true
                });
            }
            return;
        }
        // Each release drops entries the head held, so this ends.
        let mut held = self.held();
        self.over_budget = false;
        while held > self.limit {
            let Some((i, run)) = self.releasable() else {
                self.over_budget = true;
                return;
            };
            let field = &self.fields[i];
            let bytes = (run.entries.end - run.entries.start).saturating_mul(level_bytes(self.rows(field), run.level));
            held = held.saturating_sub(bytes);
            self.head.sampled(&field.table, &field.field, |samples| {
                samples.remove(&run);
                true
            });
        }
    }

    /// The bytes of the entries held: those not yet archived, and the archived ones kept.
    fn held(&self) -> u64 {
        let bytes = |field: &Recorded| {
            let (samples, rows) = (self.samples(field), self.rows(field));
            let kept = (0..STORED as u32).map(|level| {
                let archived = samples.present(level, 0..field.archived[level as usize]);
                let entries: u64 = archived.iter().map(|entries| entries.end - entries.start).sum();
                entries.saturating_mul(level_bytes(rows, level))
            });
            kept.fold(pending(rows, &field.archived, samples.end()), u64::saturating_add)
        };
        self.fields.iter().map(bytes).fold(0, u64::saturating_add)
    }

    /// The archived entries the head holds that no view draws and that end earliest, with the
    /// place of their field: at each level, from the first such entry to the end of its span, or
    /// to the next entry drawn or not held. Levels compete by their entries' last coordinate, so a
    /// bucket leaves after the frames in it.
    fn releasable(&self) -> Option<(usize, Run)> {
        let views = self.views.as_ref()?;
        let mut earliest: Option<(f64, usize, Run)> = None;
        for (i, field) in self.fields.iter().enumerate() {
            let samples = self.samples(field);
            let chunk = u64::from(field.chunk);
            for level in 0..STORED as u32 {
                let drawn = || {
                    let runs = views.iter().filter(|((_, file), _)| *file == field.file).flat_map(|(_, runs)| runs);
                    runs.filter(move |run| run.level == level).map(|run| &run.entries)
                };
                for held in samples.present(level, 0..field.archived[level as usize]) {
                    let mut start = held.start;
                    while let Some(within) = drawn().find(|entries| entries.contains(&start)) {
                        start = within.end;
                    }
                    let end = held.end.min((start / chunk + 1) * chunk);
                    let end = drawn().map(|entries| entries.start).filter(|&first| first > start).fold(end, u64::min);
                    if start >= end {
                        continue;
                    }
                    let last = samples.coordinate(level, end - 1, 1).unwrap_or(f64::NEG_INFINITY);
                    if earliest.as_ref().is_none_or(|(at, ..)| last < *at) {
                        earliest = Some((last, i, Run { level, entries: start..end }));
                    }
                    break;
                }
            }
        }
        earliest.map(|(_, i, run)| (i, run))
    }

    /// Takes `last` as each field's last coordinate once the head holds what it should (see
    /// [`whole`](RecordingHead::whole)), within `limit` bytes.
    fn check(&mut self, last: &[Option<f64>]) -> Result<()> {
        let mut size = 0u64;
        for (field, &coordinate) in self.fields.iter().zip(last) {
            let samples = self.samples(field);
            Self::whole(field, samples, coordinate)?;
            size = size.saturating_add(pending(self.rows(field), &field.archived, samples.end()));
        }
        if size > self.limit {
            return Err(Error::Limit("the entries not yet archived pass the pending byte limit".into()));
        }
        for (field, &coordinate) in self.fields.iter_mut().zip(last) {
            field.last = coordinate;
        }
        Ok(())
    }

    /// The base of the archive: the dataset with each field's frame range but none of its entries.
    pub fn base_bytes(&self) -> Vec<u8> {
        let mut base = self.head.clone();
        for field in &self.fields {
            base.sampled(&field.table, &field.field, |s| {
                *s = Samples::over(0..s.end());
                true
            });
        }
        base.to_bytes()
    }

    /// The `frames.json` of the archive, naming base `base` and span template `template`.
    #[inline]
    pub fn manifest(&self, base: &str, template: &str) -> String {
        serde_json::to_string_pretty(&self.listing(base, template)).expect("manifest")
    }

    /// The manifest [`manifest`](RecordingHead::manifest) writes.
    pub(crate) fn listing(&self, base: &str, template: &str) -> Manifest {
        Manifest {
            schema: super::frames::FrameSchema::Current,
            data: base.into(),
            url: template.into(),
            fields: (self.fields.iter())
                .map(|field| {
                    let end = self.samples(field).end();
                    Listed {
                        table: field.table.clone(),
                        field: field.field.clone(),
                        chunk: field.chunk,
                        frames: 0..end,
                        levels: super::frames::Levels::full(
                            &(0..end),
                            (end.checked_ilog2().unwrap_or(0) / 3).min(LEVELS),
                        ),
                        index: field.index.clone(),
                    }
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Data, Ids, Table};
    use std::collections::BTreeMap;

    fn base(rows: u32) -> Snapshot {
        let d = Data::new("grid");
        d.apply(Patch::new().axis("time", "s").replace(Table::new("Bus", Ids::count(rows)))).unwrap();
        d.snapshot()
    }

    #[test]
    fn a_worker_checkpoint_and_immutable_spans_reproduce_the_whole_recording() {
        let rows = 4097;
        let base = base(rows);
        let reference = Data::from(base.clone());
        let mut worker = Recording::new(base, Some(8), 32 << 20).unwrap();
        let mut renderer = (*worker).clone();
        let mut archived = BTreeMap::new();
        let mut first_page = None;
        for (k, (start, end)) in [(0, 7), (7, 8), (8, 12), (12, 64), (64, 70), (70, 151)].into_iter().enumerate() {
            let seq = k as u64 + 1;
            let times: Vec<_> = (start..end).map(|f| f64::from(f / 2)).collect();
            let values: Vec<_> = (start..end)
                .flat_map(|f| (0..rows).map(move |r| if r == 5 { f32::NAN } else { (f as u32 + r) as f32 }))
                .collect();
            let patch = Patch::to("grid").append("Bus", times, [("v", values)]);
            reference.apply(patch.clone()).unwrap();
            let delta = worker.append(seq, patch).unwrap().encode();
            renderer.install(seq, &delta, None).unwrap();
            assert_eq!(worker.snapshot().to_bytes(), renderer.snapshot().to_bytes());
            let page = |frame| renderer.samples(&renderer.fields[0]).cursor(0, frame).unwrap().0.id;
            if start == 0 {
                first_page = Some(page(0));
            }
            if start == 8 {
                assert_eq!(first_page, Some(page(8)));
            }
            let ends = worker.publishable(false);
            let mut archive = worker.archive(false);
            loop {
                let bound = archive.next_bytes();
                let Some((path, bytes)) = archive.next() else {
                    assert_eq!(bound, 0);
                    break;
                };
                assert!(bytes.len() <= bound);
                assert!(archived.insert(path, bytes).is_none(), "span written twice");
            }
            if end == 7 {
                assert!(archived.is_empty());
            }
            if end == 8 {
                assert_eq!(archived.len(), 1);
            }
            worker.publish(seq, &ends, false).unwrap();
            renderer.publish(seq, &ends, false).unwrap();
            if matches!(end, 7 | 70) {
                let bytes = renderer.snapshot().to_bytes();
                let index = LiveIndex::new("run", Some(8), 32 << 20).unwrap();
                let mut at = renderer.checkpoint("");
                worker = Recording::open(&bytes, &index, Some(&at)).unwrap();
                if end == 7 {
                    continue;
                }
                at.archived = vec![vec!["0".into(); STORED]];
                assert!(Recording::open(&bytes, &index, Some(&at)).is_err(), "released frames must be accounted for");
            }
        }
        for (path, bytes) in worker.archive(true) {
            assert!(archived.insert(path, bytes).is_none());
        }
        let mut expected = BTreeMap::new();
        reference
            .snapshot()
            .to_tiles(8, |p, b| {
                expected.insert(p.to_owned(), b.to_vec());
                Ok(())
            })
            .unwrap();
        assert_eq!(expected.remove("base.latk").unwrap(), worker.base_bytes());
        let index = expected.remove("frames.json").unwrap();
        assert_eq!(worker.manifest("base.latk", "{field}/{level}/{index}.latk").as_bytes(), index);
        assert_eq!(archived.keys().collect::<Vec<_>>(), expected.keys().collect::<Vec<_>>());
        for (path, bytes) in archived {
            assert!(bytes == expected[&path], "{path}");
        }
    }

    #[test]
    fn a_reader_holds_the_fields_its_batches_carry_and_rejects_truncation_atomically() {
        let mut worker = Recording::new(base(1), Some(8), 1 << 20).unwrap();
        let mut renderer = (*worker).clone();
        // Follows `p`, the first field to join, and `v` again from the last batch.
        let mut power = (*worker).clone();
        for (seq, field, start, end) in [(1, "p", 0, 8), (2, "v", 0, 2), (3, "p", 8, 12), (4, "v", 2, 5)] {
            let at = (start..end).map(f64::from).collect::<Vec<_>>();
            let patch = Patch::new().append("Bus", at.clone(), [(field, at)]);
            let batch = worker.append(seq, patch).unwrap();
            let delta = batch.encode();
            let narrow =
                if seq == 4 { batch.encode_fields(Some(&[0, 1]), &[1]) } else { batch.encode_fields(Some(&[0]), &[]) };
            let ends = worker.publishable(false);
            let before = renderer.snapshot().to_bytes();
            let impossible = vec![vec![u64::MAX; STORED]; 2];
            assert!(!renderer.install(seq, &delta, Some((&impossible, true))).unwrap());
            assert!(renderer.install(seq, &delta[..delta.len() - 1], None).is_err());
            assert_eq!(renderer.sequence(), seq - 1);
            assert_eq!(renderer.snapshot().to_bytes(), before);
            assert!(!renderer.publish(seq, &ends, false).unwrap(), "a publication ahead of its batch waits");
            renderer.install(seq, &delta, None).unwrap();
            assert_eq!(worker.snapshot().to_bytes(), renderer.snapshot().to_bytes());
            power.install(seq, &narrow, None).unwrap();
            // A reader holds the fields its last batch carried.
            assert_eq!(power.last().len(), if seq == 4 { 2 } else { 1 });
            worker.publish(seq, &ends, false).unwrap();
            for reader in [&mut renderer, &mut power] {
                assert!(reader.publish(seq, &ends, false).unwrap());
            }
        }
        assert_eq!(power.snapshot().to_bytes(), worker.snapshot().to_bytes(), "a head brings a field back whole");
        assert_eq!(renderer.last(), [Some(11.), Some(4.)]);
        assert_eq!((renderer.archived()[0][0], renderer.archived()[1][0]), (8, 0));
    }

    #[test]
    fn a_reader_takes_every_field_and_checkpoint_whatever_its_last_coordinate() {
        const LIMIT: u64 = 4 << 20;
        let mut worker = Recording::new(base(1), Some(8), LIMIT).unwrap();
        let mut reader = (*worker).clone();
        // A head and a checkpoint carry coordinates as JSON, and sums of steps seldom have short
        // decimals.
        let mut t = 0.0;
        for seq in 1..=400 {
            t += 1.0 / 240.0;
            let patch = Patch::new().append("Bus", [0.0, t], [(seq.to_string(), vec![1.0; 2])]);
            let batch = worker.append(seq, patch).unwrap().encode();
            reader.install(seq, &batch, None).unwrap_or_else(|error| panic!("a field ending at {t}: {error}"));
        }
        let at = serde_json::to_string(&reader.checkpoint("")).unwrap();
        let at: LiveCheckpoint = serde_json::from_str(&at).unwrap();
        let index = LiveIndex::new("run", Some(8), LIMIT).unwrap();
        let opened = RecordingHead::open(&reader.snapshot().to_bytes(), &index, Some(&at)).unwrap();
        assert_eq!(opened.last(), worker.last());
    }

    #[test]
    fn recording_frames_validate_rows_and_run_boundaries_before_advancing() {
        let mut writer = Recording::new(base(2), Some(8), 1 << 20).unwrap();
        let mut reader = (*writer).clone();
        let first = Patch::new().frames("Bus", "v", crate::FrameRun::raw(0, [0., 2.], [1.; 4]));
        reader.install(1, &writer.append(1, first).unwrap().encode(), None).unwrap();
        let before = writer.checkpoint("");
        let snapshot = writer.snapshot().to_bytes();
        let partial = Patch::new().frames("Bus", "v", crate::FrameRun::raw(2, [3.], [1.]));
        let decreasing = Patch::new().frames("Bus", "v", crate::FrameRun::raw(2, [1., 3.], [1.; 4]));
        let bucket = Patch::new().frames("Bus", "new", crate::FrameRun::raw(0, [10., 11., 12., 13.], [1.; 8])).frames(
            "Bus",
            "new",
            crate::FrameRun::raw(4, [0., 1., 2., 3.], [1.; 8]),
        );
        for invalid in [partial, decreasing, bucket] {
            assert!(writer.append(2, invalid).is_err());
            assert_eq!(writer.checkpoint(""), before);
            assert_eq!(writer.snapshot().to_bytes(), snapshot);
        }
        // A retry may give the runs out of entry order, and adjacent coordinates may be equal.
        let next = Patch::new().frames("Bus", "v", crate::FrameRun::raw(4, [4., 5., 6., 7.], [1.; 8])).frames(
            "Bus",
            "v",
            crate::FrameRun::raw(2, [2., 3.], [1.; 4]),
        );
        reader.install(2, &writer.append(2, next).unwrap().encode(), None).unwrap();
        assert_eq!(reader.snapshot().to_bytes(), writer.snapshot().to_bytes());
    }

    #[test]
    fn frames_end_a_field_with_a_history_whose_spans_the_store_holds() {
        const CHUNK: u32 = 8;
        let rows = 3;
        let frames = |frames: std::ops::Range<u64>| {
            let at: Vec<f64> = frames.clone().map(|f| f as f64 / 4.0).collect();
            let values: Vec<f32> = frames.flat_map(|f| (0..rows).map(move |r| ((f * 7 + r) % 13) as f32)).collect();
            (at, values)
        };
        let appended = |range| {
            let (at, values) = frames(range);
            Patch::new().append("Bus", at, [("v", values)])
        };
        let recording = || Recording::new(base(rows as u32), Some(CHUNK), 1 << 20).unwrap();
        // Writes the spans `recording` completed by batch `seq`, and publishes them.
        let archive = |recording: &mut Recording, seq, store: &mut BTreeMap<String, Vec<u8>>| {
            let ends = recording.publishable(false);
            store.extend(recording.archive(false));
            recording.publish(seq, &ends, false).unwrap();
            (seq, ends)
        };
        // The entries `held` has yet to archive, and `runs` of them as frames.
        let unarchived = |held: &Recording| held.samples(&held.fields[0]).runs();
        let ending = |held: &Recording, runs: &[Run]| {
            runs.iter().fold(Patch::new(), |patch, run| {
                let (at, values) = held.samples(&held.fields[0]).read_all(run, rows as usize);
                {
                    let input = if let Some(level) = std::num::NonZeroU32::new(run.level) {
                        crate::FrameRun::Buckets {
                            level,
                            first: run.entries.start,
                            at,
                            values,
                            buckets: held.samples(&held.fields[0]).bucket_infos(run),
                        }
                    } else {
                        crate::FrameRun::raw(run.entries.start, at, values)
                    };
                    patch.frames("Bus", "v", input)
                }
            })
        };
        let index = |held: &RecordingHead| held.fields[0].index.clone();
        let check_index = |index: &FieldIndex, end: u64| {
            assert!(index.valid(&(0..end), CHUNK));
            assert_eq!(index.domain, Some([0., 12.]));
            assert_eq!(index.anchors[0].0, 0);
            assert!(index.anchors.iter().all(|a| a.1 == a.0 as f64 / 4.));
            assert_eq!(index.last, Some((end - 1) as f64 / 4.));
        };
        // One recording takes the field from its first frame, and archives its whole spans.
        let (mut whole, mut store) = (recording(), BTreeMap::new());
        whole.append(1, appended(0..1003)).unwrap();
        archive(&mut whole, 1, &mut store);
        // Another takes it 1003 frames in, as the entries the first has yet to archive.
        let runs = unarchived(&whole);
        let (mut late, mut written) = (recording(), BTreeMap::new());
        let mut reader = (*late).clone();
        // Without its last frames, or a level's entries back to a span boundary, it does not join.
        for missing in 0..runs.len() {
            let rest: Vec<Run> =
                runs.iter().enumerate().filter(|(i, _)| *i != missing).map(|(_, r)| r.clone()).collect();
            assert!(late.append(1, ending(&whole, &rest)).is_err(), "without {:?}", runs[missing]);
            assert_eq!((late.sequence(), late.field_count()), (0, 0));
        }
        let batch = late.append(1, ending(&whole, &runs)).unwrap().encode();
        reader.install(1, &batch, None).unwrap();
        let mut behind = archive(&mut late, 1, &mut written);
        // Its index places coordinates by the entries held, bounds every value, and goes on.
        check_index(&index(&late), 1003);
        // From there both take the same appends and write the same files, and frames given again
        // move it past the appends it did not take.
        let batches = [(2, 1003..1100, true), (3, 1100..1300, true), (4, 1300..2500, false), (5, 2500..2600, true)];
        for (seq, range, appends) in batches {
            whole.append(seq, appended(range.clone())).unwrap();
            archive(&mut whole, seq, &mut store);
            let patch = if appends { appended(range) } else { ending(&whole, &unarchived(&whole)) };
            let batch = late.append(seq, patch).unwrap().encode();
            reader.install(seq, &batch, None).unwrap();
            // The reader takes each publication a batch behind: one pinned before frames moved
            // the field on leaves it where they did.
            let (prior, ends) = std::mem::replace(&mut behind, archive(&mut late, seq, &mut written));
            assert!(reader.publish(prior, &ends, false).unwrap());
            assert_eq!(late.snapshot().to_bytes(), whole.snapshot().to_bytes(), "batch {seq}");
            assert_eq!((late.archived(), late.last()), (whole.archived(), whole.last()));
        }
        reader.publish(behind.0, &behind.1, false).unwrap();
        store.extend(whole.archive(true));
        written.extend(late.archive(true));
        assert!(!written.is_empty() && written.iter().all(|(path, bytes)| store.get(path) == Some(bytes)));
        assert_eq!(reader.snapshot().to_bytes(), whole.snapshot().to_bytes());
        assert_eq!((reader.archived(), reader.last()), (whole.archived(), whole.last()));
        for held in [&*late, &reader] {
            check_index(&index(held), 2600);
        }
        assert_eq!(late.base_bytes(), whole.base_bytes());
        let both = appended(2600..2601).frames("Bus", "v", crate::FrameRun::raw(2601, [650.25], [0.0; 3]));
        assert!(late.append(6, both).is_err(), "a batch gives a field appends or frames");
        // Frames alone join a short history: the buckets they make whole are derived.
        let (at, values) = frames(0..20);
        let (mut short, mut same) = (recording(), recording());
        short.append(1, Patch::new().frames("Bus", "v", crate::FrameRun::raw(0, at, values))).unwrap();
        same.append(1, appended(0..20)).unwrap();
        assert_eq!(short.snapshot().to_bytes(), same.snapshot().to_bytes());
        assert_eq!(short.checkpoint(""), same.checkpoint(""));
    }

    #[test]
    fn release_bounds_every_level_through_a_ten_minute_recording() {
        const CHUNK: u64 = 64;
        let mut rec = Recording::new(base(3), Some(CHUNK as u32), 1 << 20).unwrap();
        let mut reader = RecordingHead { views: Some(FxHashMap::default()), ..(*rec).clone() };
        for i in 0..600 {
            let first = i * 100;
            let at = (first..first + 100).map(|f| f as f64 / 100.).collect::<Vec<_>>();
            let batch = rec.append(i + 1, Patch::new().append("Bus", at, [("v", vec![1f32; 300])])).unwrap().encode();
            reader.install(i + 1, &batch, None).unwrap();
            let ends = rec.publishable(false);
            rec.publish(i + 1, &ends, false).unwrap();
            reader.publish(i + 1, &ends, false).unwrap();
            let samples = rec.samples(&rec.fields[0]);
            for run in samples.runs() {
                assert!(run.entries.start >= rec.archived()[0][run.level as usize]);
                assert!(run.entries.end - run.entries.start < CHUNK);
            }
            assert!(reader.held() <= reader.limit);
        }
        // A reader keeps the latest archived entries of every level that fit its limit, one run a
        // level through its end, and a bucket leaves after the frames in it.
        let samples = reader.samples(&reader.fields[0]);
        let first: [u64; STORED] = std::array::from_fn(|level| {
            let end = 60_000 / bucket_frames(level as u32);
            match &samples.present(level as u32, 0..end)[..] {
                [] => end,
                [held] if held.end == end => held.start,
                runs => panic!("level {level} holds {runs:?}"),
            }
        });
        assert!(first[0] > 0 && first[0].is_multiple_of(CHUNK) && reader.held() > reader.limit / 2);
        for level in 1..STORED {
            assert!(first[level] <= first[level - 1] / 8, "level {level} keeps the buckets of the entries below");
        }
        assert_eq!(rec.samples(&rec.fields[0]).end(), 60_000);
        assert_eq!(rec.last(), [Some(599.99)]);
        let index = rec.fields[0].index.as_ref();
        assert!(index.valid(&(0..60_000), CHUNK as u32));
        assert_eq!(index.stride, 8);
        for (i, &at) in index.anchors.iter().enumerate() {
            assert_eq!(at.1, (i as u64 * index.stride * CHUNK) as f64 / 100.);
        }
        // What a view draws stays past the limit, until it draws it no more. Nothing else does: not
        // what follows it, nor a run it draws from the archive.
        #[cfg(feature = "gpu")]
        {
            let held = |reader: &RecordingHead, run: &Run| reader.samples(&reader.fields[0]).contains_run(run);
            let drawn: Vec<Run> = (0..STORED as u32)
                .map(|level| Run { level, entries: first[level as usize] + CHUNK..first[level as usize] + CHUNK + 1 })
                .filter(|run| held(&reader, run))
                .collect();
            let fetched = Run { level: 0, entries: 0..CHUNK };
            reader.set_pins(1, drawn.iter().cloned().chain([fetched]).map(|run| (0, run)));
            let mut next = |reader: &mut RecordingHead, i: u64| {
                let at = (i * 100..i * 100 + 100).map(|f| f as f64 / 100.).collect::<Vec<_>>();
                let batch = rec.append(i + 1, Patch::new().append("Bus", at, [("v", vec![1f32; 300])])).unwrap();
                reader.install(i + 1, &batch.encode(), None).unwrap();
                let ends = rec.publishable(false);
                rec.publish(i + 1, &ends, false).unwrap();
                reader.publish(i + 1, &ends, false).unwrap();
            };
            for i in 600..700 {
                next(&mut reader, i);
            }
            let pinned: u64 = drawn.iter().map(|run| level_bytes(3, run.level)).sum();
            assert!(!drawn.is_empty() && drawn.iter().all(|run| held(&reader, run)));
            let after = Run { level: 0, entries: drawn[0].entries.end..drawn[0].entries.end + 1 };
            assert!(!held(&reader, &after) && reader.held() <= reader.limit + pinned);
            let limit = reader.limit;
            let archived = reader.fields[0].archived;
            reader.set_pins(
                2,
                archived.into_iter().enumerate().map(|(level, end)| (0, Run { level: level as u32, entries: 0..end })),
            );
            reader.limit = reader.held() - 1;
            reader.make_room();
            reader.set_pins(1, []);
            assert!(reader.held() > reader.limit, "the other view still draws every entry");
            reader.set_pins(2, []);
            assert!(reader.held() <= reader.limit);
            reader.limit = limit;
            next(&mut reader, 700);
            assert!(!drawn.iter().any(|run| held(&reader, run)) && reader.held() <= reader.limit);
        }
    }

    #[test]
    fn invalid_batches_and_publications_leave_the_cursor_and_head_usable() {
        let mut r = Recording::new(base(1), Some(8), 1 << 20).unwrap();
        let patch = Patch::new().append("Bus", (100..108).map(f64::from).collect::<Vec<_>>(), [("v", vec![1.0; 8])]);
        assert!(r.append(2, patch.clone()).is_err());
        r.append(1, patch.clone()).unwrap();
        assert!(r.append(1, patch).is_err());
        let valid = r.publishable(false);
        let mut bad = valid.clone();
        bad[0][2] = 8;
        assert!(r.publish(1, &bad, false).is_err());
        r.publish(1, &valid, false).unwrap();
        assert!(r.append(2, Patch::new().append("Bus", [106.0], [("v", vec![1.0])])).is_err());
        assert_eq!(r.sequence(), 1);
        let v = |r: &Recording, frame| r.samples(&r.fields[0]).value(0, frame);
        assert!(v(&r, 7).is_none());
        r.append(2, Patch::new().append("Bus", [107.0], [("v", vec![2.0])])).unwrap();
        assert_eq!(v(&r, 8), Some(2.0));
        // A base's frames are the recording's first, and count against its limit.
        let held = Data::from(base(1));
        let at: Vec<f64> = (0..1000).map(f64::from).collect();
        held.apply(Patch::new().append("Bus", at, [("v", vec![1.0; 1000])])).unwrap();
        let join = |chunk, limit| {
            let mut recording = Recording::new(held.snapshot(), chunk, limit).unwrap();
            let joined = recording.append(1, Patch::new().append("Bus", [1000.0], [("v", vec![1.0])]));
            joined.map(|batch| batch.head.fields[0].chunk)
        };
        assert!(matches!(join(Some(8), 1536), Err(Error::Limit(_))), "past the limit");
        assert_eq!(join(None, 1 << 20).unwrap(), 256, "a span of a narrow table holds the most frames");
        assert!(matches!(join(None, 1000), Err(Error::Limit(_))), "no room for a span of eight frames");
        held.apply(Patch::new().forget(900.0)).unwrap();
        assert!(join(Some(8), 1 << 20).is_err(), "without its first frames");
    }
}
