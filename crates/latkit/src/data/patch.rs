use std::sync::{Arc, OnceLock};

use super::bytes::DecodeLimits;
use super::column::Column;
use super::ids::Ids;
use super::name::{Id, Name, Version};
use super::samples::{Run, Samples};
use super::snapshot::Inner;
use super::table::{Field, Reference, Table};
use super::values::Values;
use crate::{Error, Result};

/// A list of changes to a dataset. [`Data::apply`](crate::Data::apply) applies them in order, all
/// at once or not at all.
///
/// Patches are built in code or decoded from bytes or JSON. They are the only way to change a
/// dataset. A patch made by [`Patch::to`] names its dataset, as patches in a stream of several
/// datasets do. Applying it to another dataset is an error.
#[derive(Clone, Default, Debug)]
pub struct Patch {
    pub(crate) data: Option<Name>,
    pub(crate) ops: Vec<Op>,
}

#[derive(Clone, Debug)]
pub(crate) enum Op {
    /// Sets the axis sampled fields are recorded over.
    Axis { name: Name, unit: Name },
    /// Replaces a whole table, sampled fields included.
    Replace(Table),
    /// Writes the given fields of the given rows. Unknown ids add rows, and an unknown table is
    /// added.
    Set(Table),
    /// Removes rows by id. Ids that name no row are ignored.
    Remove { table: Name, ids: Ids },
    /// Records frames of sampled fields, with values frame-major. Covers every row, or only the
    /// rows in `ids`. Other rows keep their last values.
    Append { table: Name, at: Vec<f64>, ids: Option<Ids>, fields: Vec<(Name, Values)> },
    /// Forgets every sampled field's frames before a coordinate.
    Forget { before: f64 },
    /// Inserts a run of a sampled field's entries: their coordinates, and their values entry-major.
    Frames { table: Name, field: Name, run: Run, at: Vec<f64>, values: Vec<f32>, buckets: Vec<super::BucketInfo> },
}

/// Raw observations or complete summaries supplied to [`Patch::frames`].
#[derive(Clone, Debug)]
pub enum FrameRun {
    /// Raw frames and their values in row order.
    Frames {
        /// Absolute frame index of the first observation.
        first: u64,
        /// Ordered timestamps.
        at: Vec<f64>,
        /// Frame-major values for every row.
        values: Vec<f32>,
    },
    /// Whole buckets. One signature and interruption bitmap is required per entry.
    Buckets {
        /// Each bucket covers eight to this power frames.
        level: std::num::NonZeroU32,
        /// Absolute bucket index.
        first: u64,
        /// First and last timestamp of each bucket.
        at: Vec<f64>,
        /// The low side of all buckets followed by the high side.
        values: Vec<f32>,
        /// Metadata in bucket order.
        buckets: Vec<super::BucketInfo>,
    },
}

impl FrameRun {
    /// Constructs a run of raw frames.
    pub fn raw(first: u64, at: impl Into<Vec<f64>>, values: impl Into<Vec<f32>>) -> Self {
        Self::Frames { first, at: at.into(), values: values.into() }
    }
}

impl Patch {
    /// Reads the runs of an LS01 field span as a patch.
    pub fn from_span(bytes: &[u8]) -> Result<Self> {
        let bad = || Error::invalid("invalid field span");
        let span = super::samples::SpanFile::parse(bytes).ok_or_else(bad)?;
        let samples = span.install().ok_or_else(bad)?;
        let mut patch = Self::new();
        for run in samples.runs() {
            let (at, values) = samples.read_all(&run, span.rows);
            patch.ops.push(Op::frames(
                span.table.into(),
                span.field.into(),
                run.level,
                run.entries.start,
                at,
                values,
                samples.bucket_infos(&run),
            ));
        }
        Ok(patch)
    }

    /// An empty patch that applies to any dataset.
    pub fn new() -> Patch {
        Patch::default()
    }

    /// An empty patch for dataset `data` only. Applying it to another dataset is an error.
    pub fn to(data: impl Into<Name>) -> Patch {
        Patch { data: Some(data.into()), ops: Vec::new() }
    }

    /// The dataset the patch changes, when it names one.
    pub fn data(&self) -> Option<&Name> {
        self.data.as_ref()
    }

    /// Sets the axis that sampled fields are recorded over, such as `("time", "s")`.
    #[must_use]
    pub fn axis(mut self, name: impl Into<Name>, unit: impl Into<Name>) -> Patch {
        self.ops.push(Op::Axis { name: name.into(), unit: unit.into() });
        self
    }

    /// Replaces table `table.name()` with `table`, sampled fields included, or adds it.
    #[must_use]
    pub fn replace(mut self, table: Table) -> Patch {
        self.ops.push(Op::Replace(table));
        self
    }

    /// Writes the fields of `table` for its rows. Rows with existing ids are updated and new ids
    /// add rows. Fields that `table` leaves out keep their values, or are missing for added rows.
    /// Adds the table if no table has its name.
    #[must_use]
    pub fn set(mut self, table: Table) -> Patch {
        self.ops.push(Op::Set(table));
        self
    }

    /// Removes the rows of `table` with `ids`. Ids that match no row are ignored. A missing table
    /// is an error.
    #[must_use]
    pub fn remove(mut self, table: impl Into<Name>, ids: impl Into<Ids>) -> Patch {
        self.ops.push(Op::Remove { table: table.into(), ids: ids.into() });
        self
    }

    /// Records a frame of `table` at each axis coordinate in `at`. Each field gives a value per row
    /// per coordinate, frame-major: every row's value at the first coordinate, then at the next.
    ///
    /// A field's first append makes it sampled, even of no frames, which declares it so views can
    /// read it before its frames arrive. Coordinates must be finite and must not decrease. At equal
    /// coordinates, reads return the last frame.
    #[must_use]
    pub fn append<F, V>(
        mut self,
        table: impl Into<Name>,
        at: impl AsRef<[f64]>,
        fields: impl IntoIterator<Item = (F, V)>,
    ) -> Patch
    where
        F: Into<Name>,
        V: Into<Values>,
    {
        let fields = fields.into_iter().map(|(name, values)| (name.into(), values.into())).collect();
        self.ops.push(Op::Append { table: table.into(), at: at.as_ref().to_vec(), ids: None, fields });
        self
    }

    /// Like [`append`](Patch::append), but records values only for the rows in `ids`, one per row
    /// per coordinate, frame-major. Other rows keep their last value. An id that names no row is an
    /// error.
    #[must_use]
    pub fn append_rows<F, V>(
        mut self,
        table: impl Into<Name>,
        at: impl AsRef<[f64]>,
        fields: impl IntoIterator<Item = (F, V)>,
        ids: impl Into<Ids>,
    ) -> Patch
    where
        F: Into<Name>,
        V: Into<Values>,
    {
        let fields = fields.into_iter().map(|(name, values)| (name.into(), values.into())).collect();
        self.ops.push(Op::Append { table: table.into(), at: at.as_ref().to_vec(), ids: Some(ids.into()), fields });
        self
    }

    /// Forgets every sampled field's frames before axis coordinate `before`. Whole pages are
    /// dropped, so the cost is O(pages). Later frames keep their numbers, and older snapshots still
    /// read the forgotten frames.
    #[must_use]
    pub fn forget(mut self, before: f64) -> Patch {
        self.ops.push(Op::Forget { before });
        self
    }

    /// Inserts a run of entries of sampled field `field` at level `level`, numbered from `first`,
    /// in the form time tiles store them (such as the tiles `latkit tile` writes). At level 0 the
    /// entries are frames, each with one coordinate in `at` and one value per row of `table` in
    /// `values`. At level `k` they are buckets of `8^k` frames. `at` holds the coordinates of each
    /// bucket's first and last frame. `values` holds every bucket's least value per row, followed
    /// by every bucket's greatest. NaN is missing.
    ///
    /// A run that covers a level's last entry replaces the entries it covers, such as the last
    /// bucket while it fills. Any other entry already present is an error. Entries outside the
    /// field's frame range extend it, and frames in any gap stay missing.
    ///
    /// ```
    /// # use latkit::{Data, Ids, Patch, Table};
    /// let grid = Data::new("grid");
    /// grid.apply(Patch::new().replace(Table::new("Bus", Ids::count(2))))?;
    /// grid.apply(Patch::new().frames("Bus", "vm",
    ///     latkit::FrameRun::raw(100, [100.0, 101.0], [1.0, 0.9, 1.02, 0.98])))?;
    /// assert_eq!(grid.snapshot().describe().span, Some([100.0, 101.0]));
    /// # Ok::<(), latkit::Error>(())
    /// ```
    #[must_use]
    pub fn frames(mut self, table: impl Into<Name>, field: impl Into<Name>, frames: FrameRun) -> Patch {
        let (level, first, at, values, buckets) = match frames {
            FrameRun::Frames { first, at, values } => (0, first, at, values, Vec::new()),
            FrameRun::Buckets { level, first, at, values, buckets } => (level.get(), first, at, values, buckets),
        };
        self.ops.push(Op::frames(table.into(), field.into(), level, first, at, values, buckets));
        self
    }

    /// This patch followed by `next`'s changes. The result keeps this patch's dataset.
    #[must_use]
    pub fn extend(mut self, next: Patch) -> Patch {
        self.ops.extend(next.ops);
        self
    }

    /// Whether the patch changes nothing.
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Encodes the patch as one binary frame, including its dataset's name when it has one.
    pub fn to_bytes(&self) -> Vec<u8> {
        super::bytes::encode(self)
    }

    /// Decodes one whole frame written by [`Patch::to_bytes`] or
    /// [`Snapshot::to_bytes`](crate::Snapshot::to_bytes), with default [`DecodeLimits`]. Returns an
    /// error if `bytes` are malformed, truncated, or extend past the frame.
    pub fn from_bytes(bytes: &[u8]) -> Result<Patch> {
        super::bytes::decode(bytes)
    }

    /// Decodes back-to-back frames from `read`, such as a file, pipe, or socket. Yields each patch
    /// once its whole frame has arrived. Each frame states its length up front, so a frame longer
    /// than `limits` allows fails with [`Error::Limit`](crate::Error::Limit) before its body is
    /// read. An untrusted stream buffers at most one frame at a time. The iterator ends when the
    /// input ends between frames, or after the first error.
    ///
    /// ```
    /// # use latkit::{DecodeLimits, Ids, Patch, Table};
    /// let mut bytes = Patch::to("grid").set(Table::new("Bus", Ids::count(1))).to_bytes();
    /// bytes.extend(Patch::to("grid").remove("Bus", [0_u64]).to_bytes());
    /// let patches = Patch::stream(&bytes[..], DecodeLimits::default()).collect::<latkit::Result<Vec<_>>>()?;
    /// assert_eq!(patches.len(), 2);
    /// assert_eq!(patches[1].data().map(|d| d.as_str()), Some("grid"));
    /// let small = DecodeLimits { frame_bytes: 16, ..DecodeLimits::default() };
    /// assert!(Patch::stream(&bytes[..], small).all(|patch| patch.is_err()), "longer than the limit");
    /// # Ok::<(), latkit::Error>(())
    /// ```
    pub fn stream<R: std::io::Read>(read: R, limits: DecodeLimits) -> impl Iterator<Item = Result<Patch>> {
        super::bytes::stream(read, limits)
    }
}

impl From<Table> for Patch {
    fn from(table: Table) -> Patch {
        Patch::new().set(table)
    }
}

/// Patches are equal when they encode to the same bytes.
impl PartialEq for Patch {
    fn eq(&self, other: &Patch) -> bool {
        self.to_bytes() == other.to_bytes()
    }
}

/// Serializes as the patch's bytes, as [`Patch::to_bytes`] writes them.
impl serde::Serialize for Patch {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_bytes(&self.to_bytes())
    }
}

/// Consecutive appends to the same fields of every row of one table, merged into one append. Each
/// field is then written once, however many changes carried its frames.
pub(crate) struct Appends {
    table: Name,
    at: Vec<f64>,
    fields: Vec<(Name, Vec<Values>)>,
}

impl Appends {
    pub(crate) fn new(table: Name, at: Vec<f64>, fields: Vec<(Name, Values)>) -> Appends {
        Appends { table, at, fields: fields.into_iter().map(|(name, values)| (name, vec![values])).collect() }
    }

    /// Whether an append of `fields` at `at` to `table` (with `rows` rows) can join this run: the
    /// same table, the same fields of the same kinds, a value for every row at each coordinate, and
    /// finite coordinates that do not decrease. An append that cannot join is applied alone, so its
    /// error names it.
    pub(crate) fn continues(&self, table: &Name, at: &[f64], fields: &[(Name, Values)], rows: Option<usize>) -> bool {
        let Some(rows) = rows else { return false };
        let last = self.at.last().copied().unwrap_or(f64::NEG_INFINITY);
        *table == self.table
            && fields.len() == self.fields.len()
            && fields.iter().zip(&self.fields).all(|((name, values), (run, parts))| {
                name == run && values.kind() == parts[0].kind() && values.len() == at.len() * rows
            })
            && at.iter().all(|t| t.is_finite())
            && at.first().is_none_or(|&first| first >= last)
            && at.windows(2).all(|w| w[0] <= w[1])
    }

    pub(crate) fn push(&mut self, at: Vec<f64>, fields: Vec<(Name, Values)>) {
        self.at.extend(at);
        for ((_, parts), (_, values)) in self.fields.iter_mut().zip(fields) {
            parts.push(values);
        }
    }

    /// The run as one append.
    pub(crate) fn op(self) -> Op {
        let fields = self
            .fields
            .into_iter()
            .map(|(name, mut parts)| {
                let values = if parts.len() == 1 {
                    parts.pop().expect("a part")
                } else {
                    Values::concat(&parts.iter().collect::<Vec<_>>())
                };
                (name, values)
            })
            .collect();
        Op::Append { table: self.table, at: self.at, ids: None, fields }
    }
}

impl Op {
    /// An [`Op::Frames`] of entries at `level`, numbered from `first`. The number of coordinates in
    /// `at` sets the entry count.
    pub(crate) fn frames(
        table: Name,
        field: Name,
        level: u32,
        first: u64,
        at: Vec<f64>,
        values: Vec<f32>,
        buckets: Vec<super::BucketInfo>,
    ) -> Op {
        let entries = (at.len() / super::samples::coordinates(level)) as u64;
        let run = Run { level, entries: first..first.saturating_add(entries) };
        Op::Frames { table, field, run, at, values, buckets }
    }

    pub(crate) fn apply(self, data: &mut Inner) -> Result<()> {
        match self {
            Op::Axis { name, unit } => {
                data.axis = Some((name, unit));
                Ok(())
            }
            Op::Replace(table) => {
                let name = table.name.clone();
                table.check().map_err(|e| e.at(&name))?;
                match data.position(&name) {
                    Ok(i) if data.tables[i].ids.same(&table.ids) => data.tables[i] = refill(&data.tables[i], table),
                    Ok(i) => data.tables[i] = table,
                    Err(i) => data.tables.insert(i, table),
                }
                Ok(())
            }
            Op::Set(table) => {
                let name = table.name.clone();
                table.check().map_err(|e| e.at(&name))?;
                if let Some((field, _)) = table.fields.iter().find(|(_, f)| matches!(f, Field::Sampled(..))) {
                    return Err(Error::invalid("sampled fields are written with append, not with set")
                        .at(field)
                        .at(&name));
                }
                match data.position(&name) {
                    Ok(i) => data.tables[i] = set(&data.tables[i], table).map_err(|e| e.at(&name))?,
                    Err(i) => data.tables.insert(i, table),
                }
                Ok(())
            }
            Op::Remove { table, ids } => {
                let i = data.position(&table).map_err(|_| Error::invalid("no such table").at(&table))?;
                data.tables[i] = remove(&data.tables[i], &ids).map_err(|e| e.at(&table))?;
                Ok(())
            }
            Op::Append { table, at, ids, fields } => {
                let i = data.position(&table).map_err(|_| Error::invalid("no such table").at(&table))?;
                let target = &mut data.tables[i];
                let rows = ids.map(|ids| rows_named(target, &ids)).transpose().map_err(|e| e.at(&table))?;
                let share_times = fields.len() > 1 && at.len() >= 8;
                let mut sibling = None;
                for (name, values) in fields {
                    let mut samples = match target.field_named(&name) {
                        None => Samples::default(),
                        Some(Field::Sampled(samples, _)) => samples.clone(),
                        Some(_) => {
                            return Err(Error::invalid("not a sampled field").at(&name).at(&table));
                        }
                    };
                    let appended = match &rows {
                        None => samples.append_with(&at, &values, target.len(), sibling.as_ref()),
                        Some(rows) => samples.append_rows(&at, &values, rows, target.len(), sibling.as_ref()),
                    };
                    appended.map_err(|e| e.at(&name).at(&table))?;
                    if share_times && sibling.is_none() {
                        sibling = Some(samples.clone());
                    }
                    target.insert(name, Field::Sampled(samples, Version::next()));
                }
                Ok(())
            }
            Op::Forget { before } => {
                for table in &mut data.tables {
                    for (_, field) in &mut table.fields {
                        if let Field::Sampled(samples, version) = field
                            && samples.forget(before)
                        {
                            *version = Version::next();
                        }
                    }
                }
                Ok(())
            }
            Op::Frames { table, field, run, at, values, buckets } => {
                let i = data.position(&table).map_err(|_| Error::invalid("no such table").at(&table))?;
                let target = &mut data.tables[i];
                let per_row = run.len() * super::samples::sides(run.level);
                let rows = values.len().checked_div(per_row).unwrap_or(0);
                if rows > target.len() {
                    return Err(Error::invalid(format!("values for {rows} rows, but the table has {}", target.len()))
                        .at(&field)
                        .at(&table));
                }
                let mut samples = match target.field_named(&field) {
                    None => Samples::default(),
                    Some(Field::Sampled(samples, _)) => samples.clone(),
                    Some(_) => return Err(Error::invalid("not a sampled field").at(&field).at(&table)),
                };
                samples.truncate(&run);
                samples.insert(&run, &at, &values, rows, &buckets).map_err(|e| e.at(&field).at(&table))?;
                target.insert(field, Field::Sampled(samples, Version::next()));
                Ok(())
            }
        }
    }
}

/// The row of `table` for each id in `ids`. An id that names no row is an error, since an append
/// records frames only for existing rows.
fn rows_named(table: &Table, ids: &Ids) -> Result<Vec<usize>> {
    let index = table.index()?;
    (0..ids.len())
        .map(|k| {
            let key = ids.key(k).ok_or_else(|| Error::invalid("a row needs an id").at(k).at("ids"))?;
            index.get(&table.ids, key).ok_or_else(|| Error::invalid(format!("no row {key:?}")).at(k).at("ids"))
        })
        .collect()
}

/// `existing` with `input`'s fields written for `input`'s rows.
/// `input`, which replaces `existing` and has the same ids in the same order, written over it as
/// `set` writes. Fields whose values did not change keep their pages and versions. When a field
/// cannot be written over, such as one of another kind, `input` replaces `existing` outright.
fn refill(existing: &Table, input: Table) -> Table {
    if input.fields.iter().any(|(_, field)| matches!(field, Field::Sampled(..))) {
        return input;
    }
    let mut kept = existing.clone();
    kept.fields.retain(|(name, field)| !matches!(field, Field::Sampled(..)) && input.field_named(name).is_some());
    // The same ids in the same order: every row is written where it is, and none is looked up.
    let writes: Vec<(usize, usize)> = (0..input.len()).map(|row| (row, row)).collect();
    write(&kept, input.clone(), &writes, &[]).unwrap_or(input)
}

/// `existing` with `input`'s fields written for `input`'s rows, found by id. Ids it lacks add rows.
fn set(existing: &Table, input: Table) -> Result<Table> {
    let index = existing.index()?;
    let mut added = Vec::new();
    let mut writes = Vec::with_capacity(input.len());
    // Rows given in the table's order, as a whole column or a sorted selection is, need no sort.
    let mut ascending = true;
    for k in 0..input.len() {
        let key = input.ids.key(k).expect("checked ids");
        let row = index.get(&existing.ids, key).unwrap_or_else(|| {
            added.push(key.to_id());
            existing.len() + added.len() - 1
        });
        ascending &= writes.last().is_none_or(|&(last, _)| last < row);
        writes.push((row, k));
    }
    if !ascending {
        writes.sort_unstable();
    }
    write(existing, input, &writes, &added)
}

/// `existing` with `input`'s fields written: each of `writes` is a row of `existing`, or of the
/// rows `added` after them, and the row of `input` written there, ascending.
fn write(existing: &Table, input: Table, writes: &[(usize, usize)], added: &[Id]) -> Result<Table> {
    let len = existing.len() + added.len();
    let mut table = existing.clone();
    if !added.is_empty() {
        table.ids = existing.ids.extend(added).map_err(|e| e.at("ids"))?;
        let index = existing.index()?.extended(&table.ids, existing.len()).map_err(|e| e.at("ids"))?;
        table.index = Arc::new(OnceLock::from(index));
        table.structure = Version::next();
    }
    for (name, field) in input.fields {
        let next = match (existing.field_named(&name), field) {
            // A field whose values did not change keeps its pages and version.
            (Some(Field::Values(column, version)), Field::Values(source, _)) => {
                let written = column.write(len, writes, &source).map_err(|e| e.at(&name))?;
                let version = if written.shares(column) { *version } else { Version::next() };
                Field::Values(written, version)
            }
            (None, Field::Values(source, _)) => {
                let column = Column::missing(source.like(), existing.len()).write(len, writes, &source)?;
                Field::Values(column, Version::next())
            }
            (Some(Field::Reference(old)), Field::Reference(source)) if old.to == source.to => {
                let ids = old.ids.widened_for(&source.ids).write(len, writes, &source.ids).map_err(|e| e.at(&name))?;
                if ids.shares(&old.ids) {
                    Field::Reference(old.clone())
                } else {
                    Field::Reference(Reference {
                        ids,
                        version: Version::next(),
                        inverse: Arc::default(),
                        ..old.clone()
                    })
                }
            }
            // Missing values fit any kind: a field that holds no value yet becomes a reference, a
            // reference that names no row yet can name another table, and missing values write
            // missing references.
            (None, Field::Reference(source)) => {
                let ids = Column::missing(source.ids.like(), existing.len()).write(len, writes, &source.ids)?;
                Field::Reference(Reference::new(source.to, ids))
            }
            (Some(old @ (Field::Values(..) | Field::Reference(..))), Field::Reference(source)) if !old.fixed() => {
                let ids = Column::missing(source.ids.like(), existing.len()).write(len, writes, &source.ids)?;
                Field::Reference(Reference::new(source.to, ids))
            }
            (Some(Field::Reference(old)), Field::Values(source, _)) if !source.fixed() => {
                let missing = Column::missing(old.ids.like(), source.len());
                let ids = old.ids.write(len, writes, &missing).map_err(|e| e.at(&name))?;
                Field::Reference(Reference { ids, version: Version::next(), inverse: Arc::default(), ..old.clone() })
            }
            (Some(Field::Reference(old)), Field::Reference(source)) => {
                let reason = format!("a reference to {} can't name rows of {}", old.to, source.to);
                return Err(Error::invalid(reason).at(&name));
            }
            (Some(old), new) => {
                let reason = format!("{:?} values for a {:?} field", new.kind(), old.kind());
                return Err(Error::invalid(reason).at(&name));
            }
            (None, Field::Sampled(..)) => unreachable!("set refuses sampled fields"),
        };
        table.insert(name, next);
    }
    if !added.is_empty() {
        for (_, field) in &mut table.fields {
            match field {
                Field::Values(column, version) if column.len() < len => {
                    *column = column.write(len, &[], column)?;
                    *version = Version::next();
                }
                Field::Reference(reference) if reference.ids.len() < len => {
                    reference.ids = reference.ids.write(len, &[], &reference.ids)?;
                    reference.version = Version::next();
                }
                _ => {}
            }
        }
    }
    Ok(table)
}

/// `existing` without the rows named by `ids`.
fn remove(existing: &Table, ids: &Ids) -> Result<Table> {
    let index = existing.index()?;
    let mut doomed = vec![false; existing.len()];
    let mut any = false;
    for i in 0..ids.len() {
        if let Some(row) = ids.key(i).and_then(|key| index.get(&existing.ids, key)) {
            doomed[row] = true;
            any = true;
        }
    }
    if !any {
        return Ok(existing.clone());
    }
    let keep: Vec<usize> = (0..existing.len()).filter(|&r| !doomed[r]).collect();
    let mut table = existing.rows(&keep);
    table.index = Arc::new(OnceLock::from(index.without(&doomed, &table.ids)?));
    Ok(table)
}
