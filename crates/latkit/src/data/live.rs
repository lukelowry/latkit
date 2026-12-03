//! A live recording: sampled fields that grow by numbered batches of appends and archive
//! themselves as time tiles. The writer, the ingest worker, and every view count entries from the
//! recording's first frame, so each holds the same entries under the same numbers.

use std::sync::Arc;

use super::frames::{FieldIndex, Listed, Manifest, chunks};
use super::patch::{Op, Patch};
use super::samples::{LEVELS, Run, Samples, bucket_frames, sides};
use super::{Field, Name, Snapshot};
use crate::{Error, Result};

/// The metadata [`Recording::open`] reads beside a checkpoint.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Bootstrap {
    fields: Vec<(Name, Name)>,
    chunk: u32,
    max_pending_bytes: u64,
    seq: String,
    archived: Vec<Vec<String>>,
    last: Vec<Option<f64>>,
    indexes: Option<Vec<Option<Arc<FieldIndex>>>>,
    #[serde(rename = "final")]
    finished: bool,
}

/// `s`, an unsigned 64-bit count written in decimal without leading zeros.
fn counter(s: &str) -> Result<u64> {
    s.parse::<u64>()
        .ok()
        .filter(|n| n.to_string() == s)
        .ok_or_else(|| Error::invalid("expected an unsigned decimal counter"))
}

/// Each count of `rows` (see [`counter`]).
fn counters(rows: Vec<Vec<String>>) -> Result<Vec<Vec<u64>>> {
    rows.into_iter().map(|row| row.iter().map(|s| counter(s)).collect()).collect()
}

/// A recording of sampled fields that grows by batches of appends of every row, numbered from 1.
/// Each level of detail is archived in spans of `chunk` entries: [`archive`](Recording::archive)
/// encodes the spans completed since the last publication, and [`publish`](Recording::publish),
/// once they are readable, releases their entries from memory. Unarchived entries stay within
/// `limit` bytes. Its checkpoint is a dataset holding the entries not yet archived.
/// [`Tiles::live`](crate::Tiles::live) draws it, fetching archived entries a view needs again.
///
/// ```
/// use latkit::{Data, Ids, Patch, Recording, Table};
/// let grid = Data::new("grid");
/// grid.apply(Patch::new().axis("time", "s").replace(Table::new("Bus", Ids::count(2))))?;
/// let mut recording = Recording::new(grid.snapshot(), vec![("Bus".into(), "vm".into())], 8, 1 << 20)?;
/// let at: Vec<f64> = (0..10).map(f64::from).collect();
/// recording.append(1, Patch::new().append("Bus", at, [("vm", vec![1.0; 20])]))?;
/// let mut files = std::collections::BTreeMap::new();
/// for (path, bytes) in recording.archive(false) {
///     files.insert(path, bytes);
/// }
/// recording.publish(1, recording.publishable(false), false)?;
/// assert!(files.contains_key("0/0/0.latk"), "the first 8 frames are archived");
/// # Ok::<(), latkit::Error>(())
/// ```
pub struct Recording(RecordingHead);

/// The accepted pages and publication frontier shared by a recording and its readers.
#[derive(Clone)]
pub struct RecordingHead {
    #[cfg(feature = "gpu")]
    origin: super::name::Version,
    head: Snapshot,
    fields: Arc<[(Name, Name)]>,
    /// Local indices sorted by table and field, independent of the declared archive order.
    by_name: Arc<[usize]>,
    file_ids: Arc<[u32]>,
    indexes: Vec<Option<Arc<FieldIndex>>>,
    last: Vec<Option<f64>>,
    archived: Vec<Vec<u64>>,
    chunk: u32,
    seq: u64,
    published: u64,
    limit: u64,
    finished: bool,
}

/// Bytes of prepared coordinates, values, and row-block extents for new frames at every level.
fn suffix_bytes(rows: usize, first: u64, end: u64) -> Option<usize> {
    let width =
        rows.checked_mul(4)?.checked_add(rows.div_ceil(super::column::PAGE_ROWS).checked_mul(8)?)?.checked_add(8)?;
    (0..=LEVELS).try_fold(0usize, |size, level| {
        let count = usize::try_from(end / bucket_frames(level) - first / bucket_frames(level)).ok()?;
        size.checked_add(count.checked_mul(sides(level))?.checked_mul(width)?)
    })
}

impl std::ops::Deref for Recording {
    type Target = RecordingHead;

    fn deref(&self) -> &RecordingHead {
        &self.0
    }
}

/// The entries added by one append. Encoding a feed is optional.
pub struct Appended<'a> {
    head: &'a RecordingHead,
    first: Vec<u64>,
}

impl Appended<'_> {
    /// Encodes only the entries added since the previous batch.
    pub fn encode(&self) -> Vec<u8> {
        self.encode_fields(None)
    }

    /// Encodes a sorted selection of archive field ordinals, or every field when omitted.
    /// Every packet carries the global sequence,
    /// including a batch in which none of the subscribed fields gained frames.
    pub fn encode_fields(&self, selection: Option<&[u32]>) -> Vec<u8> {
        let mut out = crate::wire::Out::default();
        out.bytes(b"LR03");
        out.u64(self.head.seq);
        for (i, &first) in self.first.iter().enumerate() {
            let id = self.head.file_ids[i];
            if selection.is_some_and(|ids| ids.binary_search(&id).is_err()) {
                continue;
            }
            let s = self.head.samples(i);
            let rows = self.head.head.table(&self.head.fields[i].0).expect("declared").len();
            let bytes = suffix_bytes(rows, first, s.end()).expect("stored entries fit in memory");
            out.u32(id);
            out.u64(16 + bytes as u64);
            out.u64(first);
            out.u64(s.end());
            out.0.reserve(bytes);
            s.write_suffix(first, &mut out);
        }
        out.0
    }
}

impl Recording {
    /// Opens a writer at its checkpoint.
    pub fn open(bytes: &[u8], metadata: &str) -> Result<Self> {
        RecordingHead::open(bytes, metadata).map(Self)
    }

    /// Starts a writer from a complete dataset.
    pub fn new(base: Snapshot, fields: Vec<(Name, Name)>, chunk: u32, limit: u64) -> Result<Self> {
        RecordingHead::new(base, fields, chunk, limit).map(Self)
    }

    /// Releases the entries made durable by the store.
    pub fn publish(&mut self, seq: u64, ends: Vec<Vec<u64>>, terminal: bool) -> Result<()> {
        self.0.publish(seq, ends, terminal)
    }
}

impl RecordingHead {
    /// Opens checkpoint `bytes` with `metadata`, the JSON of its fields, `chunk`, `maxPendingBytes`,
    /// `seq`, `archived`, `last`, and `final`.
    pub fn open(bytes: &[u8], metadata: &str) -> Result<Self> {
        let index: Bootstrap = serde_json::from_str(metadata).map_err(|e| Error::invalid(e.to_string()))?;
        let base = Snapshot::from_bytes(bytes)?;
        let chunk = if index.chunk == 0 && index.seq == "0" {
            let width: u64 =
                index.fields.iter().map(|(t, _)| 8 + 4 * base.table(t).map_or(0, |v| v.len() as u64)).sum();
            let per = width.saturating_mul(1 + 2 * u64::from(LEVELS)).max(1);
            ((index.max_pending_bytes / per / 8 * 8).clamp(8, 256)) as u32
        } else {
            index.chunk
        };
        let mut recording = Self::declared(base, index.fields, chunk, index.max_pending_bytes, index.indexes)?;
        recording.seq = counter(&index.seq)?;
        let mut last = index.last;
        if last.len() != recording.fields.len() || last.iter().flatten().any(|t| !t.is_finite()) {
            return Err(Error::invalid("invalid recording checkpoint"));
        }
        // At batch zero the original base may already hold frames, without a separately recorded last.
        if recording.seq == 0 {
            for (coordinate, &from) in last.iter_mut().zip(&recording.last) {
                *coordinate = coordinate.or(from);
            }
        }
        recording.publish(recording.seq, counters(index.archived)?, index.finished)?;
        recording.check(last)?;
        Ok(recording)
    }

    /// Restricts a newly opened reader to the given archive field ordinals, in ascending order.
    /// Open a fresh checkpoint to select another set of fields and replay from its sequence.
    pub fn selected(mut self, ids: Vec<u32>) -> Result<Self> {
        if ids.is_empty()
            || ids.windows(2).any(|w| w[0] >= w[1])
            || ids.iter().any(|i| self.file_ids.binary_search(i).is_err())
        {
            return Err(Error::invalid("invalid recording field selection"));
        }
        for (i, (table, field)) in self.fields.iter().enumerate() {
            if ids.binary_search(&self.file_ids[i]).is_err() {
                self.head.sampled(table, field, |s| {
                    *s = Samples::default();
                    true
                });
            }
        }
        let positions = ids.iter().map(|id| self.file_ids.binary_search(id).expect("validated"));
        self.fields = positions.clone().map(|i| self.fields[i].clone()).collect();
        self.by_name = Self::ordered(&self.fields)?;
        self.indexes = positions.clone().map(|i| self.indexes[i].clone()).collect();
        self.last = positions.clone().map(|i| self.last[i]).collect();
        self.archived = positions.map(|i| self.archived[i].clone()).collect();
        self.file_ids = ids.into();
        Ok(self)
    }

    fn ordered(fields: &[(Name, Name)]) -> Result<Arc<[usize]>> {
        let mut order: Vec<_> = (0..fields.len()).collect();
        order.sort_unstable_by(|&a, &b| fields[a].cmp(&fields[b]));
        if let Some(pair) = order.windows(2).find(|ids| fields[ids[0]] == fields[ids[1]]) {
            let (table, field) = &fields[pair[0]];
            return Err(Error::invalid("duplicate recording field").at(field).at(table));
        }
        Ok(order.into())
    }

    /// The original archive file ordinal of one of this head's fields.
    #[cfg(feature = "gpu")]
    pub(crate) fn file_id(&self, i: usize) -> usize {
        self.file_ids[i] as usize
    }

    /// Decodes each field's archived entry ends, per level, written as decimal strings.
    pub fn published_ends(json: &str) -> Result<Vec<Vec<u64>>> {
        counters(serde_json::from_str(json).map_err(|e| Error::invalid(e.to_string()))?)
    }

    /// The JSON of [`publishable`](RecordingHead::publishable), counts written as decimal strings so
    /// JavaScript reads them without rounding.
    pub fn ends_json(&self, terminal: bool) -> String {
        let ends: Vec<Vec<String>> =
            self.publishable(terminal).iter().map(|r| r.iter().map(ToString::to_string).collect()).collect();
        serde_json::to_string(&ends).expect("counts")
    }

    /// A recording of `fields` of the tables of `base`, in spans of `chunk` entries, holding at most
    /// `limit` bytes of entries not yet archived. A field's place in `fields` is its index in the
    /// archive's paths. Fails unless `chunk` is a multiple of 8 from 8 to 2^20, each field is a
    /// sampled field or new, a span of every level fits `limit`, and the frames `base` holds of
    /// each field are all its frames, from the first, within `limit`.
    fn new(base: Snapshot, fields: Vec<(Name, Name)>, chunk: u32, limit: u64) -> Result<Self> {
        let mut recording = Self::declared(base, fields, chunk, limit, None)?;
        let last = recording.last.clone();
        recording.check(last)?;
        Ok(recording)
    }

    /// A recording of `fields` of `head`, as [`new`](Recording::new) makes one, before what `head`
    /// holds is checked against what is archived.
    fn declared(
        base: Snapshot,
        fields: Vec<(Name, Name)>,
        chunk: u32,
        limit: u64,
        indexes: Option<Vec<Option<Arc<FieldIndex>>>>,
    ) -> Result<Self> {
        if !chunks(chunk) {
            return Err(Error::invalid("a span must hold a multiple of 8 entries, from 8 to 2^20"));
        }
        if fields.is_empty() {
            return Err(Error::invalid("a recording needs at least one sampled field"));
        }
        let mut head = base;
        let mut minimum = 0u64;
        let mut last = Vec::with_capacity(fields.len());
        let by_name = Self::ordered(&fields)?;
        for (table, field) in &fields {
            let rows = head.table(table).ok_or_else(|| Error::invalid("unknown table").at(table))?;
            if rows.field_named(field).is_some_and(|f| !matches!(f, Field::Sampled(..))) {
                return Err(Error::invalid("not a sampled field").at(field).at(table));
            }
            minimum = minimum.saturating_add(
                (rows.len() as u64 * 4 + 8).saturating_mul(u64::from(chunk)).saturating_mul(1 + 2 * u64::from(LEVELS)),
            );
            last.push(Self::sample(&head, table, field).and_then(|s| s.end().checked_sub(1).and_then(|f| s.at(f))));
            if Self::sample(&head, table, field).is_none() {
                head.sampled(table, field, |_| true);
            }
        }
        if minimum > limit {
            return Err(Error::Limit("recording span size exceeds its pending byte limit".into()));
        }
        let archived = vec![vec![0; LEVELS as usize + 1]; fields.len()];
        let indexes = indexes.unwrap_or_else(|| {
            fields
                .iter()
                .map(|(table, field)| {
                    FieldIndex::build(Self::sample(&head, table, field).expect("declared"), chunk).map(Arc::new)
                })
                .collect()
        });
        if indexes.len() != fields.len() {
            return Err(Error::invalid("invalid checkpoint field indexes"));
        }
        let file_ids = (0..fields.len() as u32).collect();
        Ok(Self {
            #[cfg(feature = "gpu")]
            origin: super::name::Version::next(),
            head,
            fields: fields.into(),
            by_name,
            file_ids,
            indexes,
            last,
            archived,
            chunk,
            seq: 0,
            published: 0,
            limit,
            finished: false,
        })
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

    #[cfg(feature = "gpu")]
    pub(crate) fn advance(&mut self, batch: &Appended<'_>) -> Result<()> {
        if self.origin != batch.head.origin
            || self.finished
            || self.seq.checked_add(1) != Some(batch.head.seq)
            || self.file_ids.iter().zip(&self.archived).any(|(&id, ends)| ends != &batch.head.archived[id as usize])
        {
            return Err(Error::invalid("batch does not follow this recording head"));
        }
        if Arc::ptr_eq(&self.fields, &batch.head.fields) {
            self.clone_from(batch.head);
        } else {
            for (i, &id) in self.file_ids.iter().enumerate() {
                let source = id as usize;
                let next = batch.head.samples(source);
                if next.end() != batch.first[source] {
                    let (table, field) = &self.fields[i];
                    self.head.sampled(table, field, |s| {
                        *s = next.clone();
                        true
                    });
                    self.last[i] = batch.head.last[source];
                    self.indexes[i].clone_from(&batch.head.indexes[source]);
                }
            }
            self.seq = batch.head.seq;
            self.published = batch.head.published;
        }
        Ok(())
    }

    /// Installs validated feed entries, checking an early publication before modifying pages.
    pub fn install(&mut self, expected: u64, bytes: &[u8], published: Option<(&[Vec<u64>], bool)>) -> Result<bool> {
        let invalid = || Error::invalid("invalid recording worker response");
        let mut input = crate::wire::In::new(bytes);
        if input.bytes(4) != Some(b"LR03") {
            return Err(invalid());
        }
        let seq = input.u64().ok_or_else(invalid)?;
        if seq != expected || self.finished || self.seq.checked_add(1) != Some(seq) {
            return Err(invalid());
        }
        // Validate the entire layout before growing shared storage.
        let mut check = crate::wire::In::new(input.rest());
        let mut ends = Vec::new();
        for (i, (table, _)) in self.fields.iter().enumerate() {
            if check.u32() != Some(self.file_ids[i]) {
                return Err(invalid());
            }
            let bytes = check.u64().ok_or_else(invalid)?;
            let remaining = check.rest().len();
            let first = check.u64().ok_or_else(invalid)?;
            let end = check.u64().ok_or_else(invalid)?;
            if first != self.samples(i).end() || first > end {
                return Err(invalid());
            }
            let rows = self.head.table(table).expect("declared").len();
            for level in 0..=LEVELS {
                let count = usize::try_from(end / bucket_frames(level) - first / bucket_frames(level))
                    .map_err(|_| invalid())?;
                let entries = count.checked_mul(sides(level)).ok_or_else(invalid)?;
                let mut prior = if level == 0 { self.last[i] } else { None };
                for _ in 0..entries {
                    let time =
                        check.f64().filter(|t| t.is_finite() && prior.is_none_or(|p| *t >= p)).ok_or_else(invalid)?;
                    prior = Some(time);
                }
                let width = rows
                    .checked_mul(4)
                    .and_then(|n| n.checked_add(rows.div_ceil(super::column::PAGE_ROWS).checked_mul(8)?))
                    .ok_or_else(invalid)?;
                check.bytes(entries.checked_mul(width).ok_or_else(invalid)?).ok_or_else(invalid)?;
            }
            if bytes != (remaining - check.rest().len()) as u64 {
                return Err(invalid());
            }
            ends.push(end);
        }
        if !check.is_empty() || self.size(&ends) > self.limit {
            return Err(invalid());
        }
        if published.is_some_and(|(ranges, terminal)| !self.covers(&ends, ranges, terminal)) {
            return Ok(false);
        }
        for (i, (table, field)) in self.fields.iter().enumerate() {
            input.bytes(12).expect("checked field header");
            let first = input.u64().expect("checked");
            let end = input.u64().expect("checked");
            let rows = self.head.table(table).expect("declared").len();
            self.head.sampled(table, field, |s| {
                if s.end() == end {
                    return false;
                }
                s.install_suffix(end, rows, &mut input).expect("checked layout");
                self.last[i] = s.at(end - 1);
                Self::index_suffix(&mut self.indexes[i], s, first, self.chunk);
                true
            });
        }
        self.seq = seq;
        Ok(true)
    }
    /// Per field, the end of the entries archived at each level, from level 0.
    pub fn archived(&self) -> &[Vec<u64>] {
        &self.archived
    }
    /// Per field, the coordinate of its last frame, kept after its entries are archived.
    pub fn last(&self) -> &[Option<f64>] {
        &self.last
    }

    /// The samples of recorded field `i`.
    fn samples(&self, i: usize) -> &Samples {
        let (table, field) = &self.fields[i];
        Self::sample(&self.head, table, field).expect("declared")
    }

    fn index_suffix(index: &mut Option<Arc<FieldIndex>>, samples: &Samples, first: u64, chunk: u32) {
        if first != samples.end()
            && index.as_mut().is_some_and(|i| Arc::make_mut(i).extend(samples, first, chunk).is_none())
        {
            *index = None;
        }
    }

    /// Each field's frame count at this batch.
    fn heads(&self) -> Vec<u64> {
        (0..self.fields.len()).map(|i| self.samples(i).end()).collect()
    }

    /// The bytes of the entries not yet archived when each field's frames end at `ends`.
    fn size(&self, ends: &[u64]) -> u64 {
        self.fields
            .iter()
            .enumerate()
            .map(|(i, (table, _))| {
                let width = self.head.table(table).expect("declared").len() as u64 * 4 + 8;
                (0..=LEVELS)
                    .map(|l| {
                        (ends[i] / bucket_frames(l) - self.archived[i][l as usize])
                            .saturating_mul(width)
                            .saturating_mul(sides(l) as u64)
                    })
                    .fold(0, u64::saturating_add)
            })
            .fold(0, u64::saturating_add)
    }
}
impl Recording {
    /// Accepts the next ordered batch. All validation precedes the first page mutation.
    pub fn append(&mut self, seq: u64, patch: Patch) -> Result<Appended<'_>> {
        if self.finished || self.seq.checked_add(1) != Some(seq) {
            return Err(Error::invalid("expected the next append sequence of an open recording"));
        }
        let first = self.heads();
        let mut last = self.last.clone();
        let mut ends = first.clone();
        for op in &patch.ops {
            let Op::Append { table, at, ids: None, fields } = op else {
                return Err(Error::invalid("live recordings accept only appends of every row"));
            };
            if at.iter().any(|t| !t.is_finite()) || at.windows(2).any(|t| t[1] < t[0]) {
                return Err(Error::invalid("invalid frame values or decreasing coordinates").at(table));
            }
            for (field, values) in fields {
                let slot = self
                    .by_name
                    .binary_search_by(|&i| {
                        let (t, f) = &self.0.fields[i];
                        (t, f).cmp(&(table, field))
                    })
                    .map_err(|_| Error::invalid("undeclared recording field").at(field).at(table))?;
                let i = self.by_name[slot];
                let rows = self.head.table(table).expect("declared").len();
                if at.len().checked_mul(rows) != Some(values.len())
                    || at.first().zip(last[i]).is_some_and(|(&a, b)| a < b)
                {
                    return Err(Error::invalid("invalid frame values or decreasing coordinates").at(field).at(table));
                }
                if let Some(&t) = at.last() {
                    last[i] = Some(t);
                }
                ends[i] = ends[i].checked_add(at.len() as u64).ok_or_else(|| Error::invalid("too many frames"))?;
            }
        }
        if self.size(&ends) > self.limit {
            return Err(Error::Limit("await archive publication before appending".into()));
        }
        let next = self.head.applied(patch)?;
        for (i, (table, field)) in self.0.fields.iter().enumerate() {
            let samples = RecordingHead::sample(&next, table, field).expect("declared");
            RecordingHead::index_suffix(&mut self.0.indexes[i], samples, first[i], self.0.chunk);
        }
        (self.0.head, self.0.last, self.0.seq) = (next, last, seq);
        Ok(Appended { head: &self.0, first })
    }
}

impl RecordingHead {
    /// Cursor, last coordinates, and durable coverage to reopen the current checkpoint.
    pub fn frontier(&self) -> String {
        #[derive(serde::Serialize)]
        struct Frontier<'a> {
            seq: String,
            archived: Vec<Vec<String>>,
            last: &'a [Option<f64>],
            indexes: &'a [Option<Arc<FieldIndex>>],
            #[serde(rename = "final")]
            finished: bool,
        }
        let archived = self.archived.iter().map(|row| row.iter().map(u64::to_string).collect()).collect();
        serde_json::to_string(&Frontier {
            seq: self.seq.to_string(),
            archived,
            last: &self.last,
            indexes: &self.indexes,
            finished: self.finished,
        })
        .expect("frontier")
    }

    /// Whether an unpublished complete span is ready for storage.
    pub fn has_spans(&self) -> bool {
        self.archived.iter().enumerate().any(|(i, levels)| {
            let end = self.samples(i).end();
            levels
                .iter()
                .enumerate()
                .any(|(level, &first)| end / bucket_frames(level as u32) - first >= u64::from(self.chunk))
        })
    }

    /// Entries per archive span.
    pub fn chunk(&self) -> u32 {
        self.chunk
    }

    /// Per field and level, the end of the entries complete spans hold, or with `terminal`, of all.
    pub fn publishable(&self, terminal: bool) -> Vec<Vec<u64>> {
        (0..self.fields.len())
            .map(|i| {
                let end = self.samples(i).end();
                (0..=LEVELS)
                    .map(|level| {
                        let n = end / bucket_frames(level);
                        if terminal { n } else { n - n % u64::from(self.chunk) }
                    })
                    .collect()
            })
            .collect()
    }
}

impl Recording {
    /// Pins the archive's coverage and pages. Each step encodes one immutable file.
    pub fn archive(&self, terminal: bool) -> Archive {
        Archive { head: self.0.clone(), ends: self.publishable(terminal), field: 0, level: 0, start: None }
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
        let (table, field) = &self.head.fields[self.field];
        let rows = self.head.head.table(table).expect("declared").len();
        let (axis, values) = run.sizes(rows).expect("recording fits in memory");
        // The LATK framing and one frames operation, including the three string lengths.
        64 + self.head.head.name().len() + table.len() + field.len() + axis * 8 + values * 4
    }

    /// Skips empty levels and fields. The first nonempty run stays next until it is encoded.
    fn next_run(&mut self) -> Option<Run> {
        while self.field < self.ends.len() {
            let start = self.start.unwrap_or(self.head.archived[self.field][self.level]);
            let end = self.ends[self.field][self.level];
            if start < end {
                let stop = start.saturating_add(u64::from(self.head.chunk)).min(end);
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
        let (table, field) = &self.head.fields[self.field];
        let rows = self.head.head.table(table).expect("declared").len();
        let index = run.entries.start / u64::from(self.head.chunk);
        self.start = Some(run.entries.end);
        let bytes =
            super::frames::span_bytes(self.head.head.name(), table, field, self.head.samples(self.field), rows, [run]);
        Some((format!("{}/{}/{index}.latk", self.field, self.level), bytes))
    }
}

impl RecordingHead {
    /// Marks the entries before `ends` archived after batch `seq`, releasing them from memory. Fails,
    /// changing nothing, unless `ends` lie between those archived and those publishable, and are
    /// whole multiples of `chunk`, or for a `terminal` publication of the last batch, every entry
    /// publishable. A publication older than the last does nothing, and fails if it covers more than
    /// is archived.
    pub fn publish(&mut self, seq: u64, ends: Vec<Vec<u64>>, terminal: bool) -> Result<()> {
        if seq > self.seq || ends.len() != self.fields.len() || (terminal && seq != self.seq) {
            return Err(Error::invalid("publication does not match the recording head"));
        }
        if seq < self.published {
            return if ends
                .iter()
                .zip(&self.archived)
                .all(|(new, old)| new.len() == old.len() && new.iter().zip(old).all(|(a, b)| a <= b))
            {
                Ok(())
            } else {
                Err(Error::invalid("stale publication extends durable coverage"))
            };
        }
        if !self.covers(&self.heads(), &ends, terminal) {
            return Err(Error::invalid("invalid durable entry ranges"));
        }
        for (i, (table, field)) in self.fields.iter().enumerate() {
            if ends[i] != self.archived[i] {
                self.head.sampled(table, field, |s| {
                    for (l, &n) in ends[i].iter().enumerate() {
                        if n > self.archived[i][l] {
                            s.release_level(l as u32, n);
                        }
                    }
                    true
                });
            }
        }
        self.archived = ends;
        self.published = self.published.max(seq);
        self.finished |= terminal;
        Ok(())
    }

    /// Whether a batch with field frame counts `heads` can publish `ends`.
    fn covers(&self, heads: &[u64], ends: &[Vec<u64>], terminal: bool) -> bool {
        ends.len() == heads.len()
            && ends.iter().enumerate().all(|(i, row)| {
                row.len() == LEVELS as usize + 1
                    && row.iter().enumerate().all(|(l, &n)| {
                        let possible = heads[i] / bucket_frames(l as u32);
                        n >= self.archived[i][l]
                            && if terminal {
                                n == possible
                            } else {
                                n <= possible && n.is_multiple_of(u64::from(self.chunk))
                            }
                    })
            })
    }

    /// Takes `last` as each field's last coordinate once the head holds what it should: every
    /// frame from the first, the entries of every level not yet archived, and each field's last
    /// frame at its `last` coordinate, within `limit` bytes.
    fn check(&mut self, last: Vec<Option<f64>>) -> Result<()> {
        for (i, &coordinate) in last.iter().enumerate() {
            let samples = self.samples(i);
            if self.indexes[i]
                .as_ref()
                .is_some_and(|index| index.last != coordinate || !index.valid(&(0..samples.end()), self.chunk))
            {
                return Err(Error::invalid("invalid checkpoint field index"));
            }
            if samples.start() != 0
                || (samples.end() == 0) != coordinate.is_none()
                || samples.end().checked_sub(1).and_then(|f| samples.at(f)).is_some_and(|t| Some(t) != coordinate)
            {
                return Err(Error::invalid("a field's frames must start at its first, and end at its last coordinate"));
            }
            for level in 0..=LEVELS {
                let entries = self.archived[i][level as usize]..samples.end() / bucket_frames(level);
                if !entries.is_empty() && !samples.contains_run(&Run { level, entries }) {
                    return Err(Error::invalid("the head is missing entries not yet archived"));
                }
            }
        }
        if self.size(&self.heads()) > self.limit {
            return Err(Error::Limit("the entries not yet archived pass the pending byte limit".into()));
        }
        self.last = last;
        Ok(())
    }

    /// The base of the archive: the dataset with each field's frame range but none of its entries.
    pub fn base_bytes(&self) -> Vec<u8> {
        let mut base = self.head.clone();
        for (table, field) in self.fields.iter() {
            base.sampled(table, field, |s| {
                *s = Samples::over(0..s.end());
                true
            });
        }
        base.to_bytes()
    }

    /// The `frames.json` of the archive, naming base `base` and span template `template`.
    pub fn manifest(&self, base: &str, template: &str) -> String {
        serde_json::to_string_pretty(&self.listing(base, template)).expect("manifest")
    }

    /// The manifest [`manifest`](Recording::manifest) writes.
    pub(crate) fn listing(&self, base: &str, template: &str) -> Manifest {
        Manifest {
            chunk: self.chunk,
            data: base.into(),
            url: template.into(),
            fields: self
                .fields
                .iter()
                .enumerate()
                .map(|(i, (t, f))| {
                    let end = self.samples(i).end();
                    Listed {
                        table: t.clone(),
                        field: f.clone(),
                        frames: 0..end,
                        levels: (end.checked_ilog2().unwrap_or(0) / 3).min(LEVELS),
                        index: self.indexes[i].clone(),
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
        let mut worker = Recording::new(base, vec![("Bus".into(), "v".into())], 8, 32 << 20).unwrap();
        let mut renderer = worker.0.clone();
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
            if start == 0 {
                first_page = Some(renderer.samples(0).cursor(0, 0).unwrap().0.id);
            }
            if start == 8 {
                assert_eq!(first_page, Some(renderer.samples(0).cursor(0, 8).unwrap().0.id));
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
            worker.publish(seq, ends.clone(), false).unwrap();
            renderer.publish(seq, ends.clone(), false).unwrap();
            if end == 70 {
                let bytes = renderer.snapshot().to_bytes();
                let mut metadata = serde_json::json!({
                    "fields": renderer.fields, "chunk": 8, "maxPendingBytes": 32 << 20,
                    "seq": seq.to_string(), "archived": serde_json::from_str::<serde_json::Value>(&renderer.ends_json(false)).unwrap(),
                    "last": renderer.last, "indexes": renderer.indexes, "final": false
                });
                worker = Recording::open(&bytes, &metadata.to_string()).unwrap();
                metadata["archived"] = serde_json::json!([vec!["0"; LEVELS as usize + 1]]);
                assert!(
                    Recording::open(&bytes, &metadata.to_string()).is_err(),
                    "released frames must be accounted for"
                );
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
    fn prepared_batches_keep_independent_field_cursors_and_reject_truncation_atomically() {
        let fields = vec![("Bus".into(), "v".into()), ("Bus".into(), "p".into())];
        let mut worker = Recording::new(base(1), fields, 8, 1 << 20).unwrap();
        let mut renderer = worker.0.clone();
        #[cfg(feature = "gpu")]
        let mut selected = worker.0.clone().selected(vec![1]).unwrap();
        for (seq, field, start, end) in [(1, "p", 0, 8), (2, "v", 0, 2), (3, "p", 8, 12)] {
            let at = (start..end).map(f64::from).collect::<Vec<_>>();
            let patch = Patch::new().append("Bus", at.clone(), [(field, at)]);
            let batch = worker.append(seq, patch).unwrap();
            let delta = batch.encode();
            #[cfg(feature = "gpu")]
            {
                selected.advance(&batch).unwrap();
                assert_eq!(selected.sequence(), seq);
                assert_eq!(selected.last(), &batch.head.last()[1..]);
            }
            let before = renderer.snapshot().to_bytes();
            let impossible = vec![vec![u64::MAX; LEVELS as usize + 1]; 2];
            assert!(!renderer.install(seq, &delta, Some((&impossible, true))).unwrap());
            assert!(renderer.install(seq, &delta[..delta.len() - 1], None).is_err());
            assert_eq!(renderer.sequence(), seq - 1);
            assert_eq!(renderer.snapshot().to_bytes(), before);
            renderer.install(seq, &delta, None).unwrap();
            assert_eq!(worker.snapshot().to_bytes(), renderer.snapshot().to_bytes());
            let ends = worker.publishable(false);
            worker.publish(seq, ends.clone(), false).unwrap();
            #[cfg(feature = "gpu")]
            selected.publish(seq, ends[1..].to_vec(), false).unwrap();
            renderer.publish(seq, ends, false).unwrap();
        }
        assert_eq!(renderer.last(), [Some(1.), Some(11.)]);
        assert_eq!((renderer.archived()[0][0], renderer.archived()[1][0]), (0, 8));
    }

    #[test]
    fn release_bounds_every_level_through_a_ten_minute_recording() {
        const CHUNK: u64 = 64;
        let mut rec = Recording::new(base(3), vec![("Bus".into(), "v".into())], CHUNK as u32, 1 << 20).unwrap();
        for i in 0..600 {
            let first = i * 100;
            let at = (first..first + 100).map(|f| f as f64 / 100.).collect::<Vec<_>>();
            rec.append(i + 1, Patch::new().append("Bus", at, [("v", vec![1f32; 300])])).unwrap();
            let ends = rec.publishable(false);
            rec.publish(i + 1, ends, false).unwrap();
            let samples = rec.samples(0);
            for run in samples.runs() {
                assert!(run.entries.start >= rec.archived()[0][run.level as usize]);
                assert!(run.entries.end - run.entries.start < CHUNK);
            }
        }
        assert_eq!(rec.samples(0).end(), 60_000);
        assert_eq!(rec.last(), [Some(599.99)]);
        let index = rec.indexes[0].as_ref().unwrap();
        assert!(index.valid(&(0..60_000), CHUNK as u32));
        assert_eq!(index.stride, 8);
        for (i, &at) in index.anchors.iter().enumerate() {
            assert_eq!(at, (i as u64 * index.stride * CHUNK) as f64 / 100.);
        }
    }

    #[test]
    fn invalid_batches_and_publications_leave_the_cursor_and_head_usable() {
        let mut r = Recording::new(base(1), vec![("Bus".into(), "v".into())], 8, 1 << 20).unwrap();
        let patch = Patch::new().append("Bus", (100..108).map(f64::from).collect::<Vec<_>>(), [("v", vec![1.0; 8])]);
        assert!(r.append(2, patch.clone()).is_err());
        r.append(1, patch.clone()).unwrap();
        assert!(r.append(1, patch).is_err());
        let valid = r.publishable(false);
        let mut bad = valid.clone();
        bad[0][2] = 8;
        assert!(r.publish(1, bad, false).is_err());
        r.publish(1, valid, false).unwrap();
        assert!(r.append(2, Patch::new().append("Bus", [106.0], [("v", vec![1.0])])).is_err());
        assert_eq!(r.sequence(), 1);
        assert!(r.samples(0).value(0, 7).is_none());
        r.append(2, Patch::new().append("Bus", [107.0], [("v", vec![2.0])])).unwrap();
        assert_eq!(r.samples(0).value(0, 8), Some(2.0));
        // A base's frames are the recording's first, and count against its limit.
        let held = Data::from(base(1));
        let at: Vec<f64> = (0..1000).map(f64::from).collect();
        held.apply(Patch::new().append("Bus", at, [("v", vec![1.0; 1000])])).unwrap();
        let fields = || vec![("Bus".into(), "v".into())];
        assert!(Recording::new(held.snapshot(), fields(), 8, 1536).is_err(), "past the limit");
        Recording::new(held.snapshot(), fields(), 8, 1 << 20).unwrap();
        held.apply(Patch::new().forget(900.0)).unwrap();
        assert!(Recording::new(held.snapshot(), fields(), 8, 1 << 20).is_err(), "without its first frames");
    }
}
