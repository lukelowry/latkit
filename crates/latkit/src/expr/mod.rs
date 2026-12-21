//! Expressions: per-row values computed from fields and view state, compiled to bytecode the GPU
//! runs.

mod color;
mod colormap;
#[cfg(feature = "gpu")]
pub(crate) mod compile;
pub(crate) mod cpu;
pub(crate) mod form;
mod length;
pub(crate) mod linear;
mod ramp;

use std::ops::{Add, BitAnd, BitOr, Div, Mul, Neg, Not, RangeInclusive, Rem, Sub};
use std::sync::Arc;

pub use color::Color;
#[cfg(feature = "gpu")]
pub(crate) use colormap::ColormapKey;
pub use colormap::{Category, Colormap, ColormapKind, Stop};
pub use length::Length;

use crate::Name;

/// A per-row value of a mark: a constant, a color, a field, view state, or arithmetic on them.
/// Color options take an expression that computes a color: a [`Color`], a value through a
/// colormap, or a conditional that picks between colors.
///
/// ```
/// # use latkit::{field, when, selected, Colormap, Color};
/// let color = field("vm").colormap(Colormap::BALANCE).domain(0.95..=1.05);
/// let radius = 4.0 + field("load") / 100.0;
/// let status = when(selected()).then(Color::hex("#ffb000").unwrap()).otherwise(color);
/// let high_voltage = field("kv").ge(230.0) & field("kind").is("substation");
/// ```
///
/// An expression compiles to a shader for its operations, with its constants and fields held
/// beside it, so changing a value compiles nothing and only a new shape of operations compiles a
/// shader. In JSON, a string
/// starting with `$` reads the field it names, and any other string is a CSS color.
#[derive(Clone, PartialEq, Debug)]
pub struct Expr(pub(crate) Arc<Node>);

#[derive(PartialEq, Debug)]
pub(crate) enum Node {
    Number(f64),
    Bool(bool),
    Color(Color),
    Missing,
    Field(FieldRef),
    State(State),
    Unary(Unary, Expr),
    Binary(Binary, Expr, Expr),
    When(Expr, Expr, Expr),
    Is(Expr, Arc<str>),
    Contains(Expr, Arc<str>),
    Scale(Mapping, [f64; 2]),
    Colormap(Mapping, Colormap),
}

/// A value mapped across a domain: the input, the domain, and the curve between the domain's ends.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Mapping {
    pub(crate) input: Expr,
    pub(crate) domain: Domain,
    pub(crate) curve: Curve,
}

impl Mapping {
    fn of(input: Expr) -> Mapping {
        Mapping { input, domain: Domain::Fit, curve: Curve::default() }
    }

    /// The input on the mapping's curve, where the domain's ends are measured too.
    pub(crate) fn curved(&self) -> Expr {
        let x = match self.curve.center {
            Some(center) if center != 0.0 => self.input.clone() - center,
            _ => self.input.clone(),
        };
        if self.curve.exponent == 1.0 {
            return x;
        }
        when(x.clone().lt(0.0)).then(-1.0).otherwise(1.0) * x.abs().pow(self.curve.exponent)
    }
}

/// How a mapping spreads values between its domain's ends: by each value's distance from `center`,
/// or from 0 without one, raised to `exponent` with its sign kept. A domain fitted with a center
/// reaches as far below it as above.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Curve {
    pub(crate) center: Option<f64>,
    pub(crate) exponent: f64,
}

impl Default for Curve {
    fn default() -> Curve {
        Curve { center: None, exponent: 1.0 }
    }
}

impl Curve {
    /// Where `value` lies on the curve.
    pub(crate) fn apply(self, value: f64) -> f64 {
        let x = value - self.center.unwrap_or(0.0);
        if self.exponent == 1.0 { x } else { x.abs().powf(self.exponent).copysign(x) }
    }

    /// The value that lies at `curved` on the curve.
    pub(crate) fn invert(self, curved: f64) -> f64 {
        let x = if self.exponent == 1.0 { curved } else { curved.abs().powf(self.exponent.recip()).copysign(curved) };
        x + self.center.unwrap_or(0.0)
    }

    /// The ends of a domain fitted to values that reach from `least` to `greatest` on the curve.
    pub(crate) fn ends(self, [least, greatest]: [f64; 2]) -> [f64; 2] {
        let reach = least.abs().max(greatest.abs());
        if self.center.is_some() { [-reach, reach] } else { [least, greatest] }
    }
}

/// A field reference: a field of the mark's own table, of another dataset's table joined by row
/// id, or of the row that a reference field of the mark's table names. With both `from` and `of`,
/// it is a field of the row of `from` that has the id the reference names.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct FieldRef {
    pub(crate) name: Name,
    pub(crate) from: Option<(Name, Name)>,
    /// The reference field of the mark's table whose row the field is read from.
    pub(crate) of: Option<Name>,
    pub(crate) step: bool,
    /// How far behind the shown coordinate a sampled field is read, in axis units.
    pub(crate) lag: f64,
    /// The component read from a point field: 0 for x, 1 for y.
    pub(crate) component: Option<u8>,
}

impl FieldRef {
    /// Field `name` of the mark's own table, or component `component` of it.
    pub(crate) fn own(name: Name, component: Option<u8>) -> FieldRef {
        FieldRef { name, from: None, of: None, step: false, lag: 0.0, component }
    }

    /// Whether it reads a field of the mark's own table, not one joined to its rows.
    pub(crate) fn is_own(&self) -> bool {
        self.from.is_none() && self.of.is_none()
    }
}

/// View state of each row: `selected`, `hovered`, `related` (one reference from a selected or
/// hovered row), `pointer` (CSS pixels from a vertex to the pointer), `elapsed` (seconds since the
/// view was created), `zoom` (the camera's zoom), or `coordinate` (the axis coordinate shown, or
/// each sample's).
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum State {
    Selected,
    Hovered,
    Related,
    Pointer,
    Elapsed,
    Zoom,
    Coordinate,
}

/// An operation on one value. `sin` and `cos` take radians. `not` treats values above 0.5 as
/// true.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Unary {
    Neg,
    Not,
    Abs,
    Sqrt,
    Sin,
    Cos,
    Floor,
    Ln,
    Exp,
}

/// An operation on two values: arithmetic, `min` and `max`, comparisons (1 for true, 0 for
/// false), logic, and a fallback for missing values. `rem` is a floored remainder, which takes the
/// sign of the divisor. `and` and `or` treat values above 0.5 as true.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Binary {
    Fallback,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Pow,
    Brightness,
    Min,
    Max,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    And,
    Or,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Domain {
    /// Fitted to the extent of the values shown, computed by a reduction on the GPU.
    Fit,
    Fixed([f64; 2]),
    /// The extent of every value the input takes, in every frame of a sampled field, across every
    /// mark of a view that maps the same input.
    All,
}

pub(crate) fn node(node: Node) -> Expr {
    Expr(Arc::new(node))
}

/// Whether `text` contains `needle`, ignoring case. `needle` must already be lowercase. Queries and
/// marks share this test for `contains`.
pub(crate) fn holds(text: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if text.is_ascii() && needle.is_ascii() {
        return text.as_bytes().windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle.as_bytes()));
    }
    text.to_lowercase().contains(needle)
}

/// The value of field `name` in each row, written `"$name"` in JSON.
pub fn field(name: impl Into<Name>) -> Expr {
    Expr::read(name.into(), None)
}

/// Starts a conditional: `when(c).then(a).when(d).then(b).otherwise(e)`.
pub fn when(condition: impl Into<Expr>) -> When {
    When { cases: Vec::new(), condition: condition.into() }
}

/// Whether the row is selected.
pub fn selected() -> Expr {
    node(Node::State(State::Selected))
}

/// Whether the row is hovered, by the pointer, by keyboard stepping, or by the application.
pub fn hovered() -> Expr {
    node(Node::State(State::Hovered))
}

/// Whether the row is one reference from a selected or hovered row: a row it references, or one
/// that references it, such as a branch of a selected bus. The selected row may be one that another
/// view shares.
pub fn related() -> Expr {
    node(Node::State(State::Related))
}

/// CSS pixels from each vertex to the pointer. Use it only in vertex marks, and not in a position.
pub fn pointer() -> Expr {
    node(Node::State(State::Pointer))
}

/// Seconds since the view was created. A mark that reads it redraws every frame.
pub fn elapsed() -> Expr {
    node(Node::State(State::Elapsed))
}

/// The camera's zoom: the web mercator zoom level on the earth, and log₂ of CSS pixels per unit
/// elsewhere. Options that read it update as the camera zooms, like levels of detail.
pub fn zoom() -> Expr {
    node(Node::State(State::Zoom))
}

/// The axis coordinate shown, which a sampled field is read at. In the color of a line on a plot,
/// mapped through a colormap, each sample's own: `coordinate().colormap(Colormap::VIRIDIS)`
/// colors a trace from its earliest sample to its latest.
pub fn coordinate() -> Expr {
    node(Node::State(State::Coordinate))
}

/// A size in position units (degrees on the earth). It scales with the zoom. [`Size::at_least`]
/// and [`Size::at_most`] bound it in CSS pixels.
pub fn units(size: impl Into<Expr>) -> Size {
    Size::of(size.into(), true)
}

/// A length given in meters, in degrees of arc: the earth's unit for positions, elevations, and
/// sizes in [`units`]. A degree is 111,194.93 meters on a sphere of the earth's mean radius.
pub fn meters(length: impl Into<Expr>) -> Expr {
    length.into() / 111_194.93
}

/// How an axis writes its tick values, or a label its number.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Format {
    /// Fixed decimals, scientific past a million or below a ten-thousandth.
    #[default]
    Auto,
    /// Fixed decimals: `1500.0`.
    Fixed,
    /// A significand and a power of ten: `1.5e3`.
    Scientific,
    /// A significand and a power of ten that is a multiple of three: `1.5e3`, `150e-6`.
    Engineering,
}

macro_rules! unary {
    ($($(#[$doc:meta])* $name:ident => $op:ident),* $(,)?) => {$(
        $(#[$doc])*
        #[must_use]
        pub fn $name(self) -> Expr {
            node(Node::Unary(Unary::$op, self))
        }
    )*};
}

macro_rules! binary {
    ($($(#[$doc:meta])* $name:ident => $op:ident),* $(,)?) => {$(
        $(#[$doc])*
        #[must_use]
        pub fn $name(self, other: impl Into<Expr>) -> Expr {
            node(Node::Binary(Binary::$op, self, other.into()))
        }
    )*};
}

impl Expr {
    /// The greatest number it gives for any row, where its form alone says: a number, the greater
    /// branch of a choice, or the lesser or greater of two such.
    pub(crate) fn most(&self) -> Option<f64> {
        match &*self.0 {
            Node::Number(n) => Some(*n),
            Node::When(_, a, b) | Node::Binary(Binary::Max, a, b) => Some(a.most()?.max(b.most()?)),
            Node::Binary(Binary::Min, a, b) => match (a.most(), b.most()) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (one, other) => one.or(other),
            },
            _ => None,
        }
    }

    /// A missing value, `null` in JSON. An option that evaluates to missing uses the theme's value.
    pub fn missing() -> Expr {
        node(Node::Missing)
    }

    unary!(
        /// The absolute value.
        abs => Abs,
        /// The square root.
        sqrt => Sqrt,
        /// The sine of an angle in radians.
        sin => Sin,
        /// The cosine of an angle in radians.
        cos => Cos,
        /// The largest integer not greater than the value.
        floor => Floor,
        /// The natural logarithm.
        ln => Ln,
        /// `e` raised to the value.
        exp => Exp,
    );

    binary!(
        /// The smaller of the value and `other`.
        min => Min,
        /// The larger of the value and `other`.
        max => Max,
        /// The value raised to `other`.
        pow => Pow,
        /// Multiplies straight sRGB channels by the factor, clamped to `0..=1`, preserving alpha.
        brightness => Brightness,
        /// Whether the value is less than `other`.
        lt => Lt,
        /// Whether the value is at most `other`.
        le => Le,
        /// Whether the value is greater than `other`.
        gt => Gt,
        /// Whether the value is at least `other`.
        ge => Ge,
        /// Whether the value equals `other`.
        eq => Eq,
        /// Whether the value differs from `other`.
        ne => Ne,
        /// The value, or `other` where the value is missing. Numbers and colors both work.
        fallback => Fallback,
    );

    /// The value clamped to `low..=high`.
    #[must_use]
    pub fn clamp(self, low: impl Into<Expr>, high: impl Into<Expr>) -> Expr {
        self.max(low).min(high)
    }

    /// 0 below `from`, 1 above `to`, and a smooth step between.
    #[must_use]
    pub fn smoothstep(self, from: impl Into<Expr>, to: impl Into<Expr>) -> Expr {
        let (from, to) = (from.into(), to.into());
        let t = ((self - from.clone()) / (to - from)).clamp(0.0, 1.0);
        t.clone() * t.clone() * (3.0 - 2.0 * t)
    }

    /// Whether a text field equals `text` exactly.
    #[must_use]
    pub fn is(self, text: &str) -> Expr {
        node(Node::Is(self, text.into()))
    }

    /// The result of the first case the value equals, else `otherwise`. A number compares as
    /// [`eq`](Expr::eq) does, and a text as [`is`](Expr::is) does.
    ///
    /// ```
    /// # use latkit::{field, Color, Expr};
    /// let width = field("kv").matched([(69, 1.9), (138, 2.6)], 1.5);
    /// let color = field("fuel").matched([("gas", Color::BLACK)], Expr::missing());
    /// ```
    #[must_use]
    pub fn matched<C: Into<Category>, V: Into<Expr>>(
        self,
        cases: impl IntoIterator<Item = (C, V)>,
        otherwise: impl Into<Expr>,
    ) -> Expr {
        let cases: Vec<(Category, Expr)> =
            cases.into_iter().map(|(case, result)| (case.into(), result.into())).collect();
        cases.into_iter().rev().fold(otherwise.into(), |rest, (case, result)| {
            let holds = match case {
                Category::Number(number) => self.clone().eq(number),
                Category::Text(text) => self.clone().is(&text),
            };
            node(Node::When(holds, result, rest))
        })
    }

    /// Whether a text field contains `text`, ignoring case. In a mark, the field must belong to the
    /// mark's own table. The view recomputes matches on the CPU when the field changes.
    #[must_use]
    pub fn contains(self, text: &str) -> Expr {
        node(Node::Contains(self, text.into()))
    }

    /// Reads this expression's fields from `table` of dataset `data`, joined by row id. With
    /// [`of`](Expr::of), each row reads the row of `table` that has the id its reference names, so
    /// an edge reads a recording of its buses as `field("va").from_table("run", "Bus").of("from")`.
    #[must_use]
    pub fn from_table(self, data: impl Into<Name>, table: impl Into<Name>) -> Expr {
        let from = (data.into(), table.into());
        self.map_fields(&|f| FieldRef { from: Some(from.clone()), ..f.clone() })
    }

    /// Reads this expression's fields from the row that reference field `reference` of the mark's
    /// table names, such as `field("kv").of("from")` for an edge's first bus. Many rows can name
    /// one row, so writing that row's fields changes them all. A row whose reference names no row
    /// reads missing values.
    ///
    /// A table too large to draw at once is paged by its rows' own position fields. A position
    /// that adds a field read through a reference moves its rows without paging the table again.
    #[must_use]
    pub fn of(self, reference: impl Into<Name>) -> Expr {
        let reference = reference.into();
        self.map_fields(&|f| FieldRef { of: Some(reference.clone()), ..f.clone() })
    }

    /// Reads sampled fields at the last frame at or before the shown coordinate, without
    /// interpolating to the next.
    #[must_use]
    pub fn step(self) -> Expr {
        self.map_fields(&|f| FieldRef { step: true, ..f.clone() })
    }

    /// Reads this expression's sampled fields `by` axis units behind the shown coordinate,
    /// interpolated as they are there, and missing before a field's first frame. Lags add. A rate
    /// over half a second is `(field("w") - field("w").lag(0.5)) / 0.5`.
    #[must_use]
    pub fn lag(self, by: f64) -> Expr {
        self.map_fields(&|f| FieldRef { lag: f.lag + by, ..f.clone() })
    }

    /// The value mapped through `colormap`. The domain defaults to the extent of the values shown.
    /// Set it with [`Mapped::domain`]. A categorical map ignores the domain. It bins values by
    /// their integer part, or with [`values`](Colormap::values), by which of them each equals.
    pub fn colormap(self, colormap: impl Into<Colormap>) -> Mapped {
        Mapped(node(Node::Colormap(Mapping::of(self), colormap.into())))
    }

    /// The category of each row for a map with `values`: the place among them of the one this
    /// value equals, through the conditional [`matched`](Expr::matched) writes. A value among none
    /// of them is missing. `None` for no values, where a value's integer part is its category.
    pub(crate) fn binned(&self, values: &[Category]) -> Option<Expr> {
        let places = values.iter().cloned().zip(0_u32..).map(|(value, place)| (value, f64::from(place)));
        (!values.is_empty()).then(|| self.clone().matched(places, Expr::missing()))
    }

    /// The number this expression gives a row whose `input` is `value`, where that alone decides
    /// it: a constant, or a conditional that compares `input` with numbers or texts, as
    /// [`matched`](Expr::matched) writes. A legend sizes a category's sample with it.
    pub(crate) fn given(&self, input: &Expr, value: &Category) -> Option<f64> {
        match &*self.0 {
            Node::Number(number) => Some(*number),
            Node::When(condition, then, otherwise) => {
                let holds = match (&*condition.0, value) {
                    (Node::Binary(Binary::Eq, a, b), Category::Number(v)) if a == input => match &*b.0 {
                        Node::Number(number) => number == v,
                        _ => return None,
                    },
                    (Node::Is(a, text), Category::Text(v)) if a == input => text == v,
                    (Node::Binary(Binary::Eq, a, _) | Node::Is(a, _), _) if a == input => false,
                    _ => return None,
                };
                if holds { then.given(input, value) } else { otherwise.given(input, value) }
            }
            _ => None,
        }
    }

    /// The value mapped onto `range`, clamped. The domain defaults to the extent of the values
    /// shown. Set it with [`Mapped::domain`]. The mapping is linear unless given a
    /// [`Mapped::exponent`].
    pub fn scale(self, range: RangeInclusive<f64>) -> Mapped {
        Mapped(node(Node::Scale(Mapping::of(self), [*range.start(), *range.end()])))
    }

    pub(crate) fn component(name: impl Into<Name>, component: u8) -> Expr {
        Expr::read(name.into(), Some(component))
    }

    /// Field `name` of the mark's own table, or one component of it.
    fn read(name: Name, component: Option<u8>) -> Expr {
        node(Node::Field(FieldRef::own(name, component)))
    }

    fn map_fields(&self, f: &impl Fn(&FieldRef) -> FieldRef) -> Expr {
        match &*self.0 {
            Node::Field(field) => node(Node::Field(f(field))),
            Node::Unary(op, a) => node(Node::Unary(*op, a.map_fields(f))),
            Node::Binary(op, a, b) => node(Node::Binary(*op, a.map_fields(f), b.map_fields(f))),
            Node::When(c, a, b) => node(Node::When(c.map_fields(f), a.map_fields(f), b.map_fields(f))),
            Node::Is(a, text) => node(Node::Is(a.map_fields(f), text.clone())),
            Node::Contains(a, text) => node(Node::Contains(a.map_fields(f), text.clone())),
            Node::Scale(mapping, range) => {
                node(Node::Scale(Mapping { input: mapping.input.map_fields(f), ..*mapping }, *range))
            }
            Node::Colormap(mapping, colormap) => {
                node(Node::Colormap(Mapping { input: mapping.input.map_fields(f), ..*mapping }, colormap.clone()))
            }
            Node::Number(_) | Node::Bool(_) | Node::Color(_) | Node::Missing | Node::State(_) => self.clone(),
        }
    }

    /// The expressions this one is made of, in order: an operand or input, a binary operation's
    /// two sides, or a conditional's condition, value, and alternative.
    pub(crate) fn children(&self) -> impl Iterator<Item = &Expr> {
        let (a, b, c) = match &*self.0 {
            Node::Unary(_, a)
            | Node::Is(a, _)
            | Node::Contains(a, _)
            | Node::Scale(Mapping { input: a, .. }, _)
            | Node::Colormap(Mapping { input: a, .. }, _) => (Some(a), None, None),
            Node::Binary(_, a, b) => (Some(a), Some(b), None),
            Node::When(c, a, b) => (Some(c), Some(a), Some(b)),
            Node::Number(_) | Node::Bool(_) | Node::Color(_) | Node::Missing | Node::Field(_) | Node::State(_) => {
                (None, None, None)
            }
        };
        [a, b, c].into_iter().flatten()
    }

    /// Whether `test` holds for this expression or any expression it is made of.
    pub(crate) fn any(&self, test: &impl Fn(&Expr) -> bool) -> bool {
        test(self) || self.children().any(|child| child.any(test))
    }

    /// Calls `f` with each field that a `contains` in the expression tests, and the text it looks
    /// for.
    pub(crate) fn for_each_contains<'e>(&'e self, f: &mut impl FnMut(&'e FieldRef, &'e str)) {
        match &*self.0 {
            Node::Contains(a, text) if let Node::Field(field) = &*a.0 => f(field, text),
            _ => self.children().for_each(|child| child.for_each_contains(f)),
        }
    }

    /// Calls `f` with every field the expression reads.
    pub(crate) fn for_each_field<'e>(&'e self, f: &mut impl FnMut(&'e FieldRef)) {
        match &*self.0 {
            Node::Field(field) => f(field),
            _ => self.children().for_each(|child| child.for_each_field(f)),
        }
    }

    /// The field, when the expression is a whole field of the mark's own table, read with any lag
    /// or step.
    pub(crate) fn own_field(&self) -> Option<&FieldRef> {
        match &*self.0 {
            Node::Field(f) if f.is_own() && f.component.is_none() => Some(f),
            _ => None,
        }
    }

    /// The field's name, when the expression is a plain field of the mark's own table.
    pub(crate) fn field_name(&self) -> Option<&Name> {
        self.own_field().filter(|f| f.lag == 0.0 && !f.step).map(|f| &f.name)
    }

    /// The first colormap the expression maps through, with its mapping. A legend shows it. A
    /// conditional's `otherwise` is searched before its cases, since it is the general case.
    pub(crate) fn colormap_of(&self) -> Option<(&Colormap, &Mapping)> {
        match &*self.0 {
            Node::Colormap(mapping, colormap) => Some((colormap, mapping)),
            Node::Unary(_, a) | Node::Is(a, _) | Node::Contains(a, _) => a.colormap_of(),
            Node::Binary(_, a, b) => a.colormap_of().or_else(|| b.colormap_of()),
            Node::When(c, a, b) => b.colormap_of().or_else(|| a.colormap_of()).or_else(|| c.colormap_of()),
            Node::Scale(mapping, _) => mapping.input.colormap_of(),
            Node::Number(_) | Node::Bool(_) | Node::Color(_) | Node::Missing | Node::Field(_) | Node::State(_) => None,
        }
    }
}

/// A value mapped through a colormap or onto a range. Its domain and its curve can be set.
#[derive(Clone, PartialEq, Debug)]
pub struct Mapped(Expr);

impl Mapped {
    /// Sets the input values that map to the ends of the range or colormap.
    #[must_use]
    pub fn domain(self, domain: RangeInclusive<f64>) -> Mapped {
        self.with(|mapping| mapping.domain = Domain::Fixed([*domain.start(), *domain.end()]))
    }

    /// Sets the domain to the extent of every value the input takes, in every frame of a sampled
    /// field, so colors stay put as the shown coordinate moves. Every mark of a view that maps the
    /// same input through the same colormap, or onto a range, shares it, so a quantity spread
    /// across tables takes one scale. The input must be a field of the row, or joined to it, times a
    /// value plus a value, which may each read fields without frames, of the row or joined to it:
    /// `field("v") * field("base")` spans each row's values at its own base.
    #[must_use]
    pub fn domain_all(self) -> Mapped {
        self.with(|mapping| mapping.domain = Domain::All)
    }

    /// Sets the value that maps to the middle. A domain fitted to the values shown, or to all of
    /// them, then reaches as far below the center as above it: `center(0.0)` keeps zero in the
    /// middle of a diverging colormap, whatever the values. An [`exponent`](Mapped::exponent)
    /// measures from the center. A domain given as two values stays as given.
    #[must_use]
    pub fn center(self, center: f64) -> Mapped {
        self.with(|mapping| mapping.curve.center = Some(center))
    }

    /// Maps each value by its distance from the center, or from zero without one, raised to
    /// `exponent` with its sign kept. The domain's ends map the same way. `0.5` spreads small
    /// values apart as a square root does. It must be above 0. Defaults to 1, a linear mapping.
    #[must_use]
    pub fn exponent(self, exponent: f64) -> Mapped {
        self.with(|mapping| mapping.curve.exponent = exponent)
    }

    fn with(self, set: impl FnOnce(&mut Mapping)) -> Mapped {
        let changed = |mapping: &Mapping| {
            let mut mapping = mapping.clone();
            set(&mut mapping);
            mapping
        };
        Mapped(match &*self.0.0 {
            Node::Colormap(mapping, colormap) => node(Node::Colormap(changed(mapping), colormap.clone())),
            Node::Scale(mapping, range) => node(Node::Scale(changed(mapping), *range)),
            _ => unreachable!("a mapped value is a colormap or a scale"),
        })
    }
}

impl From<Mapped> for Expr {
    fn from(mapped: Mapped) -> Expr {
        mapped.0
    }
}

/// A conditional started by [`when`], waiting for [`then`](When::then) to give the value for its
/// latest condition.
pub struct When {
    cases: Vec<(Expr, Expr)>,
    condition: Expr,
}

/// A conditional started by [`when`], waiting for another case or for
/// [`otherwise`](Then::otherwise).
pub struct Then {
    cases: Vec<(Expr, Expr)>,
}

impl When {
    /// The value where the condition holds.
    pub fn then(mut self, value: impl Into<Expr>) -> Then {
        self.cases.push((self.condition, value.into()));
        Then { cases: self.cases }
    }
}

impl Then {
    /// Another case, tried when the earlier ones do not hold.
    pub fn when(self, condition: impl Into<Expr>) -> When {
        When { cases: self.cases, condition: condition.into() }
    }

    /// The value where no case holds.
    pub fn otherwise(self, value: impl Into<Expr>) -> Expr {
        self.cases.into_iter().rev().fold(value.into(), |otherwise, (c, v)| node(Node::When(c, v, otherwise)))
    }
}

/// A size. A bare value is in CSS pixels, and [`units`] makes it position units, which scale with
/// the zoom. [`Size::at_least`] and [`Size::at_most`] bound it in CSS pixels.
#[derive(Clone, PartialEq, Debug)]
pub struct Size {
    pub(crate) expr: Expr,
    /// Whether it is in position units rather than CSS pixels.
    pub(crate) units: bool,
    /// The CSS pixels it stays within at any zoom. Without a bound, 0 and infinity.
    pub(crate) least: Expr,
    pub(crate) most: Expr,
}

impl Size {
    /// Conservative upper bound in CSS pixels, infinite for an unbounded expression.
    pub(crate) fn widest(&self) -> f32 {
        let most = |expr: &Expr| expr.most().map_or(f32::INFINITY, |px| px as f32);
        let width = if self.units { f32::INFINITY } else { most(&self.expr) };
        width.min(most(&self.most)).max(most(&self.least))
    }

    fn of(expr: Expr, units: bool) -> Size {
        Size { expr, units, least: 0.0.into(), most: f64::INFINITY.into() }
    }

    /// Sets a minimum size of `px` CSS pixels on screen, however far the view zooms out. For
    /// example, `units(field("r")).at_least(2.0)` scales with the map but never shrinks below 2
    /// pixels. A marker is bounded on its larger side and keeps its proportions. `px` is a number,
    /// or an expression that gives each row its own. Negative values count as 0, and a row with no
    /// value has no minimum.
    #[must_use]
    pub fn at_least(mut self, px: impl Into<Expr>) -> Size {
        self.least = px.into();
        self
    }

    /// Sets a maximum on-screen size of `px` CSS pixels, however far the view zooms in: a number,
    /// or an expression that gives each row its own. Negative values count as 0, and a row with no
    /// value has no maximum.
    #[must_use]
    pub fn at_most(mut self, px: impl Into<Expr>) -> Size {
        self.most = px.into();
        self
    }

    /// Its bounds times `scale`, in CSS pixels, when both are numbers.
    pub(crate) fn px(&self, scale: f32) -> Option<[f32; 2]> {
        match (&*self.least.0, &*self.most.0) {
            (Node::Number(least), Node::Number(most)) => {
                Some([*least as f32, *most as f32].map(|px| px.max(0.0) * scale))
            }
            _ => None,
        }
    }

    /// Its expressions: its value, then its bounds.
    pub(crate) fn exprs(&self) -> impl Iterator<Item = &Expr> {
        [&self.expr, &self.least, &self.most].into_iter()
    }

    /// Whether it has a bound.
    pub(crate) fn bounded(&self) -> bool {
        self.px(1.0) != Some([0.0, f32::INFINITY])
    }

    /// The word that packs the range `px` of CSS pixels, as `pack_range` in `lib/state.wesl` does:
    /// each end in 16 bits, in 1/16 pixel, the upper all ones where it has no bound.
    pub(crate) fn range([least, most]: [f32; 2]) -> u32 {
        let end = |px: f32| (px.clamp(0.0, 4095.9375) * 16.0).round() as u32;
        let top = if most > 4095.9375 { 0xffff } else { end(most) };
        end(least) | top << 16
    }
}

impl<T: Into<Expr>> From<T> for Size {
    fn from(value: T) -> Size {
        Size::of(value.into(), false)
    }
}

impl From<f64> for Expr {
    fn from(value: f64) -> Expr {
        node(Node::Number(value))
    }
}

impl From<f32> for Expr {
    fn from(value: f32) -> Expr {
        node(Node::Number(f64::from(value)))
    }
}

impl From<i32> for Expr {
    fn from(value: i32) -> Expr {
        node(Node::Number(f64::from(value)))
    }
}

impl From<bool> for Expr {
    fn from(value: bool) -> Expr {
        node(Node::Bool(value))
    }
}

impl From<Color> for Expr {
    fn from(value: Color) -> Expr {
        node(Node::Color(value))
    }
}

impl From<&Expr> for Expr {
    fn from(value: &Expr) -> Expr {
        value.clone()
    }
}

macro_rules! operators {
    ($($trait:ident $method:ident $op:ident),*) => {$(
        impl<R: Into<Expr>> $trait<R> for Expr {
            type Output = Expr;

            fn $method(self, other: R) -> Expr {
                node(Node::Binary(Binary::$op, self, other.into()))
            }
        }

        impl $trait<Expr> for f64 {
            type Output = Expr;

            fn $method(self, other: Expr) -> Expr {
                node(Node::Binary(Binary::$op, Expr::from(self), other))
            }
        }
    )*};
}

operators!(Add add Add, Sub sub Sub, Mul mul Mul, Div div Div, Rem rem Rem, BitAnd bitand And, BitOr bitor Or);

impl Neg for Expr {
    type Output = Expr;

    fn neg(self) -> Expr {
        node(Node::Unary(Unary::Neg, self))
    }
}

impl Not for Expr {
    type Output = Expr;

    fn not(self) -> Expr {
        node(Node::Unary(Unary::Not, self))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn when_folds_right_to_left() {
        let e = when(selected()).then(1.0).when(hovered()).then(2.0).otherwise(3.0);
        let Node::When(c, a, rest) = &*e.0 else { panic!("a when") };
        assert_eq!(c, &selected());
        assert_eq!(a, &Expr::from(1.0));
        assert!(matches!(&*rest.0, Node::When(..)));
    }

    #[test]
    fn a_mapping_takes_its_options_in_any_order() {
        let a: Expr = field("vm").colormap(Colormap::BALANCE).exponent(0.5).domain(0.9..=1.1).center(1.0).into();
        let Node::Colormap(mapping, _) = &*a.0 else { panic!("a colormap") };
        assert_eq!(mapping.domain, Domain::Fixed([0.9, 1.1]));
        let curve = mapping.curve;
        assert_eq!(curve, Curve { center: Some(1.0), exponent: 0.5 });
        assert_eq!([0.75, 1.0, 1.25].map(|v| curve.apply(v)), [-0.5, 0.0, 0.5], "the sign is kept");
        assert_eq!(curve.invert(-0.5), 0.75);
        assert_eq!(curve.ends([-0.5, 0.2]), [-0.5, 0.5], "a fitted domain reaches as far either side");
    }

    #[test]
    fn a_join_a_reference_and_a_lag_apply_to_every_field() {
        let e = (field("a") + field("b").lag(1.0)).from_table("weather", "Station").of("from").lag(0.5);
        let Node::Binary(_, a, b) = &*e.0 else { panic!("a sum") };
        let lags = [a, b].map(|side| {
            let Node::Field(f) = &*side.0 else { panic!("a field") };
            assert_eq!(f.from, Some(("weather".into(), "Station".into())));
            assert_eq!(f.of, Some("from".into()));
            f.lag
        });
        assert_eq!(lags, [0.5, 1.5], "lags add");
    }
}
