//! Evaluates expressions on the CPU, for work that needs only data: layouts, row priorities, fitted
//! domains of paged tables, and queries (filters, sort keys, and selections). The GPU evaluates the same expressions
//! for drawing. Here they read only fields, with sampled fields read at one axis coordinate.

use std::cell::{OnceCell, RefCell};
use std::sync::{Arc, Weak};

use rustc_hash::FxHashMap;

use super::linear::{Read, Terms, applied, linear, union};
use super::{Binary, Domain, Expr, FieldRef, Node, Unary};
use crate::Kind;
use crate::data::Name;
use crate::data::{Field, Geometry, Reference, SamplePoint, Samples, Snapshot, Table, Value};

/// One way rows read a sampled field: its samples, the coordinate's bits, and the lag and step of
/// the read.
#[derive(Hash, PartialEq, Eq)]
struct SampleRead {
    field: *const Samples,
    at: Option<u64>,
    lag: u64,
    step: bool,
}

/// A weak handle reserves the address of a dropped input until its extent leaves the cache.
/// This keeps temporary expressions distinct without retaining their subtrees.
type Fits = FxHashMap<(*const Node, bool), (Weak<Node>, [f64; 2])>;

/// The rows an expression reads: a table, and every dataset its joins may name.
pub(crate) struct Rows<'a> {
    pub(crate) table: &'a Table,
    pub(crate) all: &'a [Snapshot],
    /// The axis coordinate at which sampled fields are read. Without one, each is read at its own
    /// last frame.
    at: Option<f64>,
    /// The coordinate at which a joined dataset's sampled fields are read, where it differs.
    joined_at: Option<&'a dyn Fn(&Name) -> f64>,
    /// Where each read samples its field, found once for every row.
    points: RefCell<FxHashMap<SampleRead, SamplePoint>>,
    /// Extents already computed, keyed by their input node and whether they cover its history.
    fitted: RefCell<Fits>,
    /// The texts `contains` looks for, lowercased once.
    lowered: RefCell<FxHashMap<Arc<str>, Arc<str>>>,
    /// The dataset that holds `table`, found the first time a field is read through a reference.
    home: OnceCell<Option<&'a Snapshot>>,
}

impl<'a> Rows<'a> {
    pub(crate) fn new(table: &'a Table, all: &'a [Snapshot]) -> Rows<'a> {
        Rows {
            table,
            all,
            at: None,
            joined_at: None,
            points: RefCell::default(),
            fitted: RefCell::default(),
            lowered: RefCell::default(),
            home: OnceCell::new(),
        }
    }

    /// `text` lowercased for `contains`, cached.
    fn lowered(&self, text: &Arc<str>) -> Arc<str> {
        self.lowered.borrow_mut().entry(text.clone()).or_insert_with(|| text.to_lowercase().into()).clone()
    }

    /// These rows, with sampled fields read at axis coordinate `at`, or without one, each at its
    /// own last frame.
    pub(crate) fn at(mut self, at: Option<f64>) -> Rows<'a> {
        self.at = at;
        self
    }

    /// These rows, with the sampled fields of each joined dataset read at the coordinate `shown`
    /// gives for it. A view of tiles shows each dataset at the coordinate it holds frames around.
    #[cfg(feature = "gpu")]
    pub(crate) fn joined_at(mut self, shown: &'a dyn Fn(&Name) -> f64) -> Self {
        self.joined_at = Some(shown);
        self
    }

    /// `expr` evaluated for `row`. `None` where the result is missing or not a finite number.
    pub(crate) fn number(&self, expr: &Expr, row: usize) -> Option<f64> {
        let v = self.eval(expr, row);
        v.is_finite().then_some(v)
    }

    /// The column `expr` reads as the data stores it, when it is a plain numeric field of the
    /// table: its pages hold what [`numbers`](Rows::numbers) would compute from it.
    #[cfg(feature = "gpu")]
    pub(crate) fn stored(&self, expr: &Expr) -> Option<&'a crate::data::Column> {
        let Node::Field(f) = &*expr.0 else { return None };
        match self.table.field_named(&f.name)? {
            Field::Values(column, _) if f.is_own() && f.component.is_none() && column.kind() == Kind::Number => {
                Some(column)
            }
            _ => None,
        }
    }

    /// `expr` evaluated for every row and converted by `make`, with NaN for missing values. A
    /// constant fills every row, and a plain field of the table is read page by page. Anything else
    /// is evaluated row by row.
    pub(crate) fn numbers<T>(&self, expr: &Expr, mut make: impl FnMut(f64) -> T) -> Vec<T> {
        let n = self.table.len();
        let mut out = Vec::with_capacity(n);
        // Resolve the column once for numeric predicates such as load > 0.9.
        if let Node::Binary(op, left, right) = &*expr.0
            && let (Node::Field(f), Node::Number(k)) = (&*left.0, &*right.0)
            && f.is_own()
            && f.component.is_none()
            && let Some(Field::Values(column, _)) = self.table.field_named(&f.name)
            && matches!(column.kind(), Kind::Number | Kind::Bool)
        {
            for page in column.pages() {
                page.values.extend_numbers(&mut out, |x| make(binary(*op, x.unwrap_or(f64::NAN), *k)));
            }
            return out;
        }
        match &*expr.0 {
            Node::Number(v) => {
                out.resize_with(n, || make(*v));
                return out;
            }
            Node::Field(f) if f.from.is_none() && f.of.is_none() => {
                if let Some(Field::Values(column, _)) = self.table.field_named(&f.name) {
                    let pages = column.pages().iter().map(|p| &p.values);
                    match (column.kind(), f.component) {
                        (Kind::Number | Kind::Bool, None) => {
                            pages.for_each(|v| v.extend_numbers(&mut out, |x| make(x.unwrap_or(f64::NAN))));
                            return out;
                        }
                        (Kind::Point, Some(k)) => {
                            let k = usize::from(k.min(1));
                            for v in pages {
                                let coords = v.geometry().map_or(&[][..], Geometry::coords);
                                out.extend(
                                    (0..v.len()).map(|i| make(if v.is_valid(i) { coords[i][k] } else { f64::NAN })),
                                );
                            }
                            return out;
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        out.extend((0..n).map(|row| make(self.eval(expr, row))));
        out
    }

    /// The table named `name` in the dataset that holds these rows' table.
    fn beside(&self, name: &Name) -> Option<&'a Table> {
        let holds = |d: &&Snapshot| d.table(self.table.name()).is_some_and(|t| t.structure == self.table.structure);
        (*self.home.get_or_init(|| self.all.iter().find(holds)))?.table(name)
    }

    /// The table field `f` is read from, and the reference its `of` names, if any.
    pub(crate) fn source(&self, f: &FieldRef) -> Option<(&'a Table, Option<&'a Reference>)> {
        let reference = match &f.of {
            Some(reference) => match self.table.field_named(reference)? {
                Field::Reference(reference) => Some(reference),
                _ => return None,
            },
            None => None,
        };
        let table = match (&f.from, reference) {
            (Some((data, table)), _) => self.all.iter().find(|d| d.name() == data)?.table(table)?,
            (None, Some(reference)) => self.beside(&reference.to)?,
            (None, None) => self.table,
        };
        Some((table, reference))
    }

    /// Whether the field holds frames, in this table or the one it joins.
    pub(crate) fn sampled(&self, f: &FieldRef) -> bool {
        self.source(f).is_some_and(|(table, _)| matches!(table.field_named(&f.name), Some(Field::Sampled(..))))
    }

    /// Field `f`'s value in `row`: from the table, from the joined table's row with the same id,
    /// from the row that its `of` reference names, or with both, from the joined table's row with
    /// the id the reference names. A sampled field is read its lag behind the coordinate.
    fn value(&self, f: &FieldRef, row: usize) -> Option<Value> {
        let (table, row) = self.joined(f, row)?;
        let value = table.field_named(&f.name)?.value(row, |samples| {
            let at = f.from.as_ref().zip(self.joined_at).map(|((data, _), shown)| shown(data)).or(self.at);
            let key = SampleRead { field: samples, at: at.map(f64::to_bits), lag: f.lag.to_bits(), step: f.step };
            let point = *self.points.borrow_mut().entry(key).or_insert_with(|| samples.point(at, f.lag, f.step));
            point.value(samples, row)
        })?;
        Some(match (value, f.component) {
            (Value::Point(p), Some(k)) => Value::Number(p[usize::from(k.min(1))]),
            (value, _) => value,
        })
    }

    /// The table field `f` is read from, and its row that `row` reads it in (see
    /// [`value`](Rows::value)).
    fn joined(&self, f: &FieldRef, row: usize) -> Option<(&'a Table, usize)> {
        let (table, reference) = self.source(f)?;
        let row = match (&f.from, reference) {
            (Some(_), _) => table.row(self.table.join_key(row, reference)?)?,
            (None, Some(reference)) => reference.target(row)? as usize,
            (None, None) => row,
        };
        Some((table, row))
    }

    /// `expr` computed as the GPU computes it, with NaN for missing.
    pub(crate) fn eval(&self, expr: &Expr, row: usize) -> f64 {
        match &*expr.0 {
            Node::Number(v) => *v,
            Node::Bool(b) => f64::from(u8::from(*b)),
            Node::Field(f) => match self.value(f, row) {
                Some(Value::Number(n)) => n,
                Some(Value::Bool(b)) => f64::from(u8::from(b)),
                _ => f64::NAN,
            },
            Node::Unary(op, a) => unary(*op, self.eval(a, row)),
            Node::Binary(op, a, b) => binary(*op, self.eval(a, row), self.eval(b, row)),
            Node::When(c, a, b) => {
                if self.eval(c, row) > 0.5 {
                    self.eval(a, row)
                } else {
                    self.eval(b, row)
                }
            }
            Node::Is(a, text) => {
                let Node::Field(f) = &*a.0 else { return f64::NAN };
                f64::from(u8::from(matches!(self.value(f, row), Some(Value::Text(t)) if *t == **text)))
            }
            Node::Contains(a, text) => {
                let Node::Field(f) = &*a.0 else { return f64::NAN };
                let needle = self.lowered(text);
                f64::from(u8::from(matches!(self.value(f, row), Some(Value::Text(t)) if super::holds(&t, &needle))))
            }
            Node::Scale(mapping, range) => {
                let curve = mapping.curve;
                let x = curve.apply(self.eval(&mapping.input, row));
                if !x.is_finite() {
                    return x;
                }
                // The curve keeps the order of values, so a fit's ends are those of its extent.
                let [lo, hi] = match mapping.domain {
                    Domain::Fixed(ends) => ends.map(|v| curve.apply(v)),
                    Domain::Fit | Domain::All => {
                        curve.ends(self.fit(&mapping.input, mapping.domain == Domain::All).map(|v| curve.apply(v)))
                    }
                };
                let span = hi - lo;
                let t = if span == 0.0 { 0.5 } else { (x - lo) / span };
                range[0] + (range[1] - range[0]) * t.clamp(0.0, 1.0)
            }
            Node::Color(_) | Node::Missing | Node::State(_) | Node::Colormap(..) => f64::NAN,
        }
    }

    /// The extent of `input` over every row, as a fitted domain computes it, or with `history`,
    /// of a sampled field, times a value plus a value, over every frame too. `[0, 1]` when it has
    /// no value.
    fn fit(&self, input: &Expr, history: bool) -> [f64; 2] {
        let key = (Arc::as_ptr(&input.0), history);
        if let Some(&(_, extent)) = self.fitted.borrow().get(&key) {
            return extent;
        }
        let extent = if history
            && let Node::Field(f) = &*input.0
            && self.sampled(f)
        {
            self.history(f, false, &Terms::Same([1., 0.]))
        } else if history
            && let Some((Read::Field(f), terms)) =
                linear(input, &|read| matches!(read, Read::Field(f) if self.sampled(f)))
        {
            self.history(&f, false, &Terms::of(&terms))
        } else {
            self.row_extent(input)
        }
        .unwrap_or([0., 1.]);
        self.fitted.borrow_mut().insert(key, (Arc::downgrade(&input.0), extent));
        extent
    }

    /// The least and greatest of each value sampled field `f` holds in any row and frame, or with
    /// `coordinates`, each axis coordinate it holds, at the scale and offset `terms` gives. Where
    /// they are not numbers, each row reads its own, and spans the values of the field in the row
    /// it reads it from, of its own table or joined to it. `None` where the field holds no value.
    pub(crate) fn history(&self, f: &FieldRef, coordinates: bool, terms: &Terms) -> Option<[f64; 2]> {
        let (table, _) = self.source(f)?;
        let Some(Field::Sampled(samples, _)) = table.field_named(&f.name) else { return None };
        match terms {
            Terms::Same(terms) if f.is_own() => {
                let every = if coordinates {
                    samples.span()
                } else {
                    table.history_extent(&f.name, samples).map(|extent| extent.map(f64::from))
                };
                Some(applied(every?, *terms))
            }
            _ => {
                let rows = (0..self.table.len()).filter_map(|row| {
                    let (_, read) = self.joined(f, row)?;
                    let terms = match terms {
                        Terms::Same(pair) => *pair,
                        Terms::Rows(pair) => [self.number(&pair[0], row)?, self.number(&pair[1], row)?],
                    };
                    Some((read, terms))
                });
                if coordinates {
                    let span = samples.span()?;
                    rows.map(|(_, terms)| applied(span, terms)).reduce(union)
                } else {
                    table.row_history(&f.name, samples, rows)
                }
            }
        }
    }

    /// The extent of the finite values of `input` over every row.
    pub(crate) fn row_extent(&self, input: &Expr) -> Option<[f64; 2]> {
        let mut extent = [f64::INFINITY, f64::NEG_INFINITY];
        for row in 0..self.table.len() {
            let x = self.eval(input, row);
            if x.is_finite() {
                extent = [extent[0].min(x), extent[1].max(x)];
            }
        }
        (extent[0] <= extent[1]).then_some(extent)
    }
}

fn unary(op: Unary, a: f64) -> f64 {
    match op {
        Unary::Neg => -a,
        Unary::Not => f64::from(u8::from(a <= 0.5)),
        Unary::Abs => a.abs(),
        Unary::Sqrt => a.sqrt(),
        Unary::Sin => a.sin(),
        Unary::Cos => a.cos(),
        Unary::Floor => a.floor(),
        Unary::Ln => a.ln(),
        Unary::Exp => a.exp(),
    }
}

fn binary(op: Binary, a: f64, b: f64) -> f64 {
    let truth = |v: bool| f64::from(u8::from(v));
    match op {
        Binary::Fallback => {
            if a.is_finite() {
                a
            } else {
                b
            }
        }
        Binary::Add => a + b,
        Binary::Sub => a - b,
        Binary::Mul => a * b,
        Binary::Div => a / b,
        Binary::Rem => a - b * (a / b).floor(),
        Binary::Brightness => f64::NAN, // Colors have no numeric value in CPU row queries.
        Binary::Pow => a.powf(b),
        Binary::Min => a.min(b),
        Binary::Max => a.max(b),
        Binary::Lt => truth(a < b),
        Binary::Le => truth(a <= b),
        Binary::Gt => truth(a > b),
        Binary::Ge => truth(a >= b),
        Binary::Eq => truth(a == b),
        Binary::Ne => truth(a != b),
        Binary::And => truth(a > 0.5 && b > 0.5),
        Binary::Or => truth(a > 0.5 || b > 0.5),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Ids, Table, field, when};

    #[cfg(feature = "gpu")]
    #[test]
    fn a_joined_sample_uses_its_own_datasets_shown_coordinate() {
        let all = ["home", "other"].map(|name| {
            let data = crate::Data::new(name);
            data.apply(crate::Patch::new().set(Table::new("T", Ids::count(1))).append(
                "T",
                [0., 1.],
                [("w", [0., 10.])],
            ))
            .unwrap();
            data.snapshot()
        });
        let rows = Rows::new(all[0].table("T").unwrap(), &all).at(Some(0.25)).joined_at(&|_| 0.75);
        let difference = field("w").from_table("other", "T") - field("w");
        assert_eq!(rows.number(&difference, 0), Some(5.));
    }

    #[test]
    fn a_domain_over_all_values_spans_each_rows_history_at_its_own_scale() {
        let data = crate::Data::new("d");
        let table = Table::new("T", Ids::count(2)).field("k", vec![1.0, -10.0]);
        // Both rows of G read row 1 of T, which runs over 1 to 3: at 2, 2 to 6, and at 1, 1 to 3.
        let joined = Table::new("G", Ids::count(2)).reference("bus", "T", vec![1_u64, 1]).field("g", vec![2.0, 1.0]);
        // Row 0 runs over 0 to 2, so 5 to 7, and row 1 over 1 to 3, so -25 to -5.
        let frames = [("v", [0., 1., 2., 3.])];
        data.apply(crate::Patch::new().set(table).set(joined).append("T", [0., 1.], frames)).unwrap();
        let all = [data.snapshot()];
        let rows = Rows::new(all[0].table("T").unwrap(), &all);
        let v = FieldRef::own("v".into(), None);
        assert_eq!(rows.history(&v, false, &Terms::of(&[field("k"), 5.0.into()])), Some([-25.0, 7.0]));
        let scaled: Expr = (field("v") * field("k") + 5.0).scale(0.0..=1.0).domain_all().into();
        assert_eq!(rows.number(&scaled, 0), Some(1.0), "row 0 shows 2, so 7, the greatest");
        assert_eq!(rows.history(&v, true, &Terms::of(&[field("k"), 0.0.into()])), Some([-10.0, 1.0]));
        let rows = Rows::new(all[0].table("G").unwrap(), &all);
        assert_eq!(rows.fit(&field("v").of("bus"), true), [1., 3.], "both references read only row 1");
        let scaled: Expr = (field("v").of("bus") * field("g")).scale(0.0..=1.0).domain_all().into();
        let shown = [0, 1].map(|row| rows.number(&scaled, row));
        assert_eq!(shown, [Some(1.0), Some(0.4)], "6 and 3 over 1 to 6, through the reference");
    }

    #[test]
    fn cpu_evaluation_matches_the_gpu() {
        let table = Table::new("T", Ids::count(3))
            .field("w", vec![Some(10.0), None, Some(30.0)])
            .field("on", vec![true, false, true]);
        let rows = Rows::new(&table, &[]);
        let size = field("w") * 2.0 + 4.0;
        assert_eq!(rows.number(&size, 0), Some(24.0));
        assert_eq!(rows.number(&size, 1), None, "missing stays missing");
        let pick = when(field("on")).then(1.0).otherwise(2.0);
        assert_eq!((0..3).map(|r| rows.number(&pick, r)).collect::<Vec<_>>(), [Some(1.0), Some(2.0), Some(1.0)]);
        let scaled: Expr = field("w").scale(0.0..=1.0).into();
        assert_eq!(rows.number(&scaled, 2), Some(1.0), "a fitted domain spans the values");
        let centered: Expr = field("w").scale(0.0..=1.0).center(0.0).exponent(0.5).into();
        let root = 0.5 + 0.5 * (10.0_f64 / 30.0).sqrt();
        let got = rows.number(&centered, 0).expect("a number");
        assert!((got - root).abs() < 1e-12, "a centered domain reaches as far either side: {got}");
        let filled = field("w").fallback(5.0);
        assert_eq!((0..3).map(|r| rows.number(&filled, r)).collect::<Vec<_>>(), [Some(10.0), Some(5.0), Some(30.0)]);
    }
}
