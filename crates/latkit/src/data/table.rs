use std::ops::Range;
use std::sync::{Arc, OnceLock};

use super::bits::Bits;
use super::column::{Column, Page};
use super::ids::{Ids, Index, RowIds};
use super::name::{Id, IdRef, Name, PageId, Version};
use super::samples::Samples;
use super::values::{Array, Kind, Value, Values};
use crate::{Error, Result};

/// A named set of rows with fields. It holds the rows of one type in a dataset, or rows to write
/// into one.
///
/// ```
/// # use latkit::{Ids, Table};
/// let buses = Table::new("Bus", vec![101_u64, 102, 103])
///     .field("lon", vec![-97.7, -97.6, -97.5])
///     .field("name", vec!["North", "Mid", "South"]);
/// let branches = Table::new("Branch", Ids::count(2)).reference("from", "Bus", vec![101_u64, 102]);
/// ```
#[derive(Clone)]
pub struct Table {
    pub(crate) name: Name,
    pub(crate) ids: RowIds,
    pub(crate) index: Arc<OnceLock<Index>>,
    pub(crate) fields: Vec<(Name, Field)>,
    /// Changes when rows are added or removed.
    pub(crate) structure: Version,
    /// Changes when rows are removed, which moves the rows after them.
    pub(crate) order: Version,
}

/// The values of one field of a table.
#[derive(Clone)]
pub(crate) enum Field {
    Values(Column, Version),
    Reference(Reference),
    Sampled(Samples, Version),
}

/// A field referencing rows of another table by id. Target row numbers are resolved from the ids
/// against the target table.
#[derive(Clone)]
pub(crate) struct Reference {
    pub(crate) to: Name,
    pub(crate) ids: Column,
    /// Each row's target row as a `u32`, missing where the row is unwired or its id names no row.
    /// Its pages line up with the pages of `ids`.
    pub(crate) rows: Column,
    /// The inputs each page of `rows` was resolved from, used to detect stale pages.
    pub(crate) resolved: Arc<[Resolved]>,
    pub(crate) version: Version,
    /// The rows that reference each target row. Built from `rows` on first use and shared by every
    /// snapshot with the same `rows`.
    pub(crate) inverse: Arc<OnceLock<Inverse>>,
}

/// The target row of a reference row that names no row.
pub(crate) const UNWIRED: u32 = u32::MAX;

/// The rows that reference each target row. Target `t` has `rows[starts[t]..starts[t + 1]]`, in
/// row order.
#[derive(Default)]
pub(crate) struct Inverse {
    starts: Vec<u32>,
    rows: Vec<u32>,
}

impl Inverse {
    /// The rows naming each target, given every row's target row, or [`UNWIRED`] where it names
    /// none. Counts the rows per target, prefix-sums the counts, then writes each row into its
    /// target's range.
    pub(crate) fn new(targets: &[u32]) -> Inverse {
        let mut count = 0;
        for &t in targets {
            if t != UNWIRED {
                count = count.max(t as usize + 1);
            }
        }
        let mut starts = vec![0_u32; count + 1];
        for &t in targets {
            if t != UNWIRED {
                starts[t as usize + 1] += 1;
            }
        }
        // Each cursor becomes its range's end as rows are inserted.
        let mut size = 0;
        for cursor in &mut starts[1..] {
            size += std::mem::replace(cursor, size);
        }
        let mut rows = vec![0_u32; size as usize];
        for (row, &t) in targets.iter().enumerate() {
            if t != UNWIRED {
                let cursor = &mut starts[t as usize + 1];
                rows[*cursor as usize] = row as u32;
                *cursor += 1;
            }
        }
        Inverse { starts, rows }
    }

    /// The rows that reference target row `target`.
    pub(crate) fn of(&self, target: usize) -> &[u32] {
        self.over(target as u32..target as u32 + 1)
    }

    /// The rows that reference any of target rows `targets`, by target.
    pub(crate) fn over(&self, targets: Range<u32>) -> &[u32] {
        let at = |target: u32| self.starts.get(target as usize).or(self.starts.last()).map_or(0, |&at| at as usize);
        &self.rows[at(targets.start)..at(targets.end)]
    }

    /// The number of target rows that any row references, up to the last one.
    pub(crate) fn targets(&self) -> usize {
        self.starts.len().saturating_sub(1)
    }
}

/// The inputs one page of a reference's rows was resolved from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Resolved {
    pub(crate) ids: PageId,
    pub(crate) order: Version,
    pub(crate) structure: Version,
    /// Whether an id on the page named no row.
    pub(crate) dangling: bool,
}

impl Field {
    /// The value of `row`. A sampled field's is what `sample` reads of its samples.
    pub(crate) fn value(&self, row: usize, sample: impl FnOnce(&Samples) -> Option<f64>) -> Option<Value> {
        match self {
            Field::Values(column, _) => column.get(row),
            Field::Reference(reference) => reference.ids.get(row),
            Field::Sampled(samples, _) => sample(samples).map(Value::Number),
        }
    }

    pub(crate) fn kind(&self) -> Kind {
        match self {
            Field::Values(column, _) => column.kind(),
            Field::Reference(_) => Kind::Reference,
            Field::Sampled(..) => Kind::Sampled,
        }
    }

    /// Whether the field has held a value, which fixes its kind. A field that holds only missing
    /// values fits any kind.
    pub(crate) fn fixed(&self) -> bool {
        match self {
            Field::Values(column, _) => column.fixed(),
            Field::Reference(reference) => reference.ids.fixed(),
            Field::Sampled(..) => true,
        }
    }

    /// Changes whenever the field's values do.
    pub(crate) fn version(&self) -> Version {
        match self {
            Field::Values(_, v) | Field::Sampled(_, v) => *v,
            Field::Reference(r) => r.version,
        }
    }

    /// The field for rows `rows`, in that order. A reference keeps its target ids, and its target
    /// rows are resolved again when the result is applied. Samples keep every frame.
    pub(crate) fn gather(&self, rows: &[usize]) -> Field {
        match self {
            Field::Values(column, _) => Field::Values(column.gather(rows), Version::next()),
            Field::Reference(reference) => Field::Reference(Reference {
                ids: reference.ids.gather(rows),
                version: Version::next(),
                inverse: Arc::default(),
                ..reference.clone()
            }),
            Field::Sampled(samples, _) => Field::Sampled(samples.gather(rows), Version::next()),
        }
    }
}

impl Reference {
    pub(crate) fn new(to: Name, ids: Column) -> Reference {
        let rows = Column::missing(&Values::from(Vec::<u32>::new()), 0);
        Reference { to, ids, rows, resolved: Arc::new([]), version: Version::next(), inverse: Arc::default() }
    }

    /// The id that row `row` names, whether or not its table has a row with it.
    pub(crate) fn key(&self, row: usize) -> Option<IdRef<'_>> {
        self.ids.at(row).and_then(|(values, i)| super::ids::key(values, i))
    }

    /// The target row that row `row` references, if it is wired.
    pub(crate) fn target(&self, row: usize) -> Option<u32> {
        match self.rows.get(row)? {
            Value::Number(n) => Some(n as u32),
            _ => None,
        }
    }

    /// The target row that row `row` references, or [`UNWIRED`] if it has none or `row` is past the
    /// end. Reads the page's `u32` storage directly, like [`targets`](Reference::targets).
    pub(crate) fn target_row(&self, row: usize) -> u32 {
        let Some((values, i)) = self.rows.at(row) else { return UNWIRED };
        match (&values.array, &values.valid) {
            (Array::U32(rows), None) => rows[i],
            (Array::U32(rows), Some(valid)) => {
                if valid.get(i) {
                    rows[i]
                } else {
                    UNWIRED
                }
            }
            _ => self.target(row).unwrap_or(UNWIRED),
        }
    }

    /// Every row's target row, or [`UNWIRED`] where it names none. Reads a page at a time, not a
    /// value at a time.
    pub(crate) fn targets(&self) -> Vec<u32> {
        let mut out = Vec::with_capacity(self.rows.len());
        self.each_targets(|targets| out.extend_from_slice(targets));
        out
    }

    /// Calls `take` with each page's target rows, as [`targets`](Reference::targets) gives them,
    /// without gathering them first. A page of present rows passes its own values.
    pub(crate) fn each_targets(&self, mut take: impl FnMut(&[u32])) {
        for page in self.rows.pages() {
            let values = &page.values;
            match (&values.array, &values.valid) {
                (Array::U32(rows), None) => take(rows),
                (Array::U32(rows), Some(valid)) => {
                    let rows: Vec<u32> =
                        rows.iter().enumerate().map(|(i, &t)| if valid.get(i) { t } else { UNWIRED }).collect();
                    take(&rows);
                }
                _ => {
                    let rows: Vec<u32> = (0..values.len())
                        .map(|i| match values.get(i) {
                            Some(Value::Number(n)) => n as u32,
                            _ => UNWIRED,
                        })
                        .collect();
                    take(&rows);
                }
            }
        }
    }

    /// The rows that reference each target row, built once.
    pub(crate) fn inverse(&self) -> &Inverse {
        self.inverse.get_or_init(|| Inverse::new(&self.targets()))
    }

    /// Whether `rows` must be resolved again against a target with these versions.
    pub(crate) fn stale(&self, order: Version, structure: Version) -> bool {
        self.resolved.len() != self.ids.pages().len()
            || self
                .ids
                .pages()
                .iter()
                .zip(self.resolved.iter())
                .any(|(page, r)| r.ids != page.id || r.order != order || (r.dangling && r.structure != structure))
    }

    /// Resolves against `target` the pages whose inputs changed, reusing the rest. Errors when the
    /// ids are numbers and the target's are texts. Text ids can name numbered rows by their
    /// decimal text.
    pub(crate) fn resolve(&self, target: &Table) -> Result<Reference> {
        if self.ids.fixed() && self.ids.kind() == Kind::Number && target.ids.kind() == Kind::Text {
            return Err(Error::invalid(format!("number ids for table {}, whose ids are texts", self.to)));
        }
        let index = target.index()?;
        let (order, structure) = (target.order, target.structure);
        let mut pages = Vec::with_capacity(self.ids.pages().len());
        let mut resolved = Vec::with_capacity(self.ids.pages().len());
        for (p, page) in self.ids.pages().iter().enumerate() {
            let old = self.resolved.get(p).zip(self.rows.pages().get(p));
            if let Some((r, rows)) = old
                && r.ids == page.id
                && r.order == order
                && (!r.dangling || r.structure == structure)
            {
                pages.push(rows.clone());
                resolved.push(*r);
                continue;
            }
            // Ids that are their own row numbers share their page.
            if index.names_itself(&page.values) {
                pages.push(page.clone());
                resolved.push(Resolved { ids: page.id, order, structure, dangling: false });
                continue;
            }
            let (rows, dangling) = index.resolve(&target.ids, &page.values, UNWIRED);
            let valid = Bits::from_fn(rows.len(), |i| rows[i] != UNWIRED);
            let values = Values { array: Array::U32(rows.into()), valid: (!valid.all()).then_some(valid) };
            // A dangling reference may still be dangling after unrelated rows arrive. Preserve
            // the resolved page's identity when its row numbers did not change.
            let kept = old.map(|(_, page)| page).filter(|page| {
                page.values.len() == values.len() && (0..values.len()).all(|i| values.same_row(i, &page.values, i))
            });
            pages.push(kept.cloned().unwrap_or_else(|| Page::new(values)));
            resolved.push(Resolved { ids: page.id, order, structure, dangling });
        }
        let rows = Column::of_pages(pages, &Values::from(Vec::<u32>::new()));
        let changed = !rows.shares(&self.rows);
        Ok(Reference {
            to: self.to.clone(),
            ids: self.ids.clone(),
            rows,
            resolved: resolved.into(),
            version: if changed { Version::next() } else { self.version },
            inverse: if changed { Arc::default() } else { self.inverse.clone() },
        })
    }
}

/// A table whose first column sets its row count. The rows have ids from zero.
pub struct Columns(Name);

impl Columns {
    /// Adds the first value column, assigning one row per value.
    pub fn field(self, name: impl Into<Name>, values: impl Into<Values>) -> Table {
        let values = values.into();
        self.rows(values.len()).field(name, values)
    }

    /// Adds the first reference column, assigning one row per target id.
    pub fn reference(self, name: impl Into<Name>, to: impl Into<Name>, ids: impl Into<Ids>) -> Table {
        let ids = ids.into();
        self.rows(ids.len()).reference(name, to, ids)
    }

    fn rows(self, count: usize) -> Table {
        // Table::check reports a length mismatch if a column exceeds the row limit.
        Table::new(self.0, Ids::count(u32::try_from(count).unwrap_or(u32::MAX)))
    }
}

impl Table {
    /// Starts a table with consecutive row ids inferred from the first field or reference.
    pub fn columns(name: impl Into<Name>) -> Columns {
        Columns(name.into())
    }

    /// A table named `name` with rows `ids`. `ids` is a count for rows `0..n`, or a list of numbers
    /// or texts.
    pub fn new(name: impl Into<Name>, ids: impl Into<Ids>) -> Table {
        let version = Version::next();
        Table {
            name: name.into(),
            ids: RowIds::new(&ids.into()),
            index: Arc::default(),
            fields: Vec::new(),
            structure: version,
            order: version,
        }
    }

    /// Adds or replaces field `name`, with one value per row. A length mismatch is an error when
    /// the table is applied.
    #[must_use]
    pub fn field(mut self, name: impl Into<Name>, values: impl Into<Values>) -> Table {
        let column = Column::new(&values.into());
        self.insert(name.into(), Field::Values(column, Version::next()));
        self
    }

    /// Adds or replaces field `name`, referencing rows of table `to` by id, one id per row. `None`
    /// leaves a row unwired. A missing table `to` is an error when the table is applied. An id that
    /// matches no row stays unwired until such a row exists.
    #[must_use]
    pub fn reference(mut self, name: impl Into<Name>, to: impl Into<Name>, ids: impl Into<Ids>) -> Table {
        let ids = match RowIds::new(&ids.into()) {
            RowIds::Count(n) => Column::new(&Values::from((0..u64::from(n)).collect::<Vec<_>>())),
            RowIds::Listed(column) => column,
        };
        self.insert(name.into(), Field::Reference(Reference::new(to.into(), ids)));
        self
    }

    /// Whether two scene declarations contain the same rows and static columns. Shared pages
    /// compare by identity. Separately parsed inputs compare in place without copying columns.
    #[cfg(feature = "gpu")]
    pub(crate) fn same_columns(&self, other: &Self) -> bool {
        let same = |a: &Column, b: &Column| {
            a.len() == b.len()
                && a.kind() == b.kind()
                && a.pages()
                    .iter()
                    .zip(b.pages())
                    .all(|(x, y)| x.id == y.id || (0..x.values.len()).all(|i| x.values.same_row(i, &y.values, i)))
        };
        self.name == other.name
            && self.ids.same(&other.ids)
            && self.fields.len() == other.fields.len()
            && self.fields.iter().zip(&other.fields).all(|((key, a), (other_key, b))| {
                key == other_key
                    && match (a, b) {
                        (Field::Values(a, _), Field::Values(b, _)) => same(a, b),
                        (Field::Reference(a), Field::Reference(b)) => a.to == b.to && same(&a.ids, &b.ids),
                        _ => false,
                    }
            })
    }

    /// The table's name.
    pub fn name(&self) -> &Name {
        &self.name
    }

    /// The number of rows.
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// Whether the table has no rows.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Every row's id, in row order.
    pub fn ids(&self) -> impl Iterator<Item = Id> + '_ {
        (0..self.len()).filter_map(|row| self.ids.id(row))
    }

    /// Every field's name and kind, sorted by name.
    pub fn fields(&self) -> impl Iterator<Item = (&Name, Kind)> + '_ {
        self.fields.iter().map(|(name, field)| (name, field.kind()))
    }

    /// The kind of field `name`, if it exists.
    pub fn kind(&self, name: &str) -> Option<Kind> {
        self.field_named(name).map(Field::kind)
    }

    /// The value of `field` for the row with `id`, or `None` if missing. A sampled field reads its
    /// last frame. A reference returns the target's id.
    pub fn get(&self, id: impl Into<Id>, field: &str) -> Option<Value> {
        let row = self.row(id.into().as_ref())?;
        self.value(row, field, f64::INFINITY)
    }

    /// Every row's value of `field`, in row order. A reference gives target ids and a sampled field
    /// gives its last frame.
    pub fn values(&self, field: &str) -> Option<Values> {
        Some(match self.field_named(field)? {
            Field::Values(column, _) => column.values(),
            Field::Reference(reference) => reference.ids.values(),
            Field::Sampled(samples, _) => {
                let frame = samples.frame_at(f64::INFINITY);
                Values::from((0..self.len()).map(|row| frame.and_then(|f| samples.value(row, f))).collect::<Vec<_>>())
            }
        })
    }

    pub(crate) fn value(&self, row: usize, field: &str, at: f64) -> Option<Value> {
        self.field_named(field)?.value(row, |samples| samples.value(row, samples.frame_at(at)?))
    }

    /// A table of the given `rows` of this one, in that order, with every field. Used to remove
    /// rows.
    pub(crate) fn rows(&self, rows: &[usize]) -> Table {
        let version = Version::next();
        Table {
            name: self.name.clone(),
            ids: self.ids.gather(rows),
            index: Arc::default(),
            fields: self.fields.iter().map(|(name, field)| (name.clone(), field.gather(rows))).collect(),
            structure: version,
            order: version,
        }
    }

    /// The row with `id`.
    pub(crate) fn row(&self, id: IdRef<'_>) -> Option<usize> {
        self.index().ok()?.get(&self.ids, id)
    }

    /// The id row `row` reads another table by: the id `reference` names for it, or without a
    /// reference, its own.
    pub(crate) fn join_key<'a>(&'a self, row: usize, reference: Option<&'a Reference>) -> Option<IdRef<'a>> {
        match reference {
            Some(reference) => reference.key(row),
            None => self.ids.key(row),
        }
    }

    pub(crate) fn index(&self) -> Result<&Index> {
        if let Some(index) = self.index.get() {
            return Ok(index);
        }
        let index = self.ids.index()?;
        Ok(self.index.get_or_init(|| index))
    }

    pub(crate) fn field_named(&self, name: &str) -> Option<&Field> {
        let i = self.fields.binary_search_by(|(n, _)| n.as_str().cmp(name)).ok()?;
        Some(&self.fields[i].1)
    }

    /// Its reference fields.
    pub(crate) fn references(&self) -> impl Iterator<Item = &Reference> {
        self.fields.iter().filter_map(|(_, field)| match field {
            Field::Reference(reference) => Some(reference),
            _ => None,
        })
    }

    pub(crate) fn insert(&mut self, name: Name, field: Field) {
        match self.fields.binary_search_by(|(n, _)| n.cmp(&name)) {
            Ok(i) => self.fields[i].1 = field,
            Err(i) => self.fields.insert(i, (name, field)),
        }
    }

    /// Checks that the table has a name, every row has a unique id, and every field except a
    /// sampled one has one value per row.
    pub(crate) fn check(&self) -> Result<()> {
        if self.name.is_empty() {
            return Err(Error::invalid("a table needs a name"));
        }
        if let Some(row) = self.ids.hole() {
            return Err(Error::invalid("a row needs an id").at(row).at("ids"));
        }
        self.index().map_err(|e| e.at("ids"))?;
        for (name, field) in &self.fields {
            let len = match field {
                Field::Values(column, _) => column.len(),
                Field::Reference(reference) => reference.ids.len(),
                Field::Sampled(..) => continue,
            };
            if len != self.len() {
                return Err(Error::invalid(format!("{len} values for {} rows", self.len())).at(name));
            }
        }
        Ok(())
    }
}

impl std::fmt::Debug for Table {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Table")
            .field("name", &self.name)
            .field("rows", &self.len())
            .field("fields", &self.fields().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}
