use std::borrow::Cow;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::Deserialize;
use serde::de::value::MapAccessDeserializer;
use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};

use super::Interpolation;
use super::mark::{
    Context, Drawing, GEOMETRY, MarkKind, Stroke, StrokeWords, Style, extra_word, mark, stroke_methods, style_methods,
};
use crate::expr::compile::{Compiler, Sampled, Store};
use crate::expr::{Binary, Colormap, ColormapKind, Curve, Domain, Mapping, Node, State, Unary, node};
use crate::gpu::shaders as wgsl;
use crate::{Error, Expr, Kind, Name, Result, Space};

mark!(
/// Rows drawn as lines along a path field (roads, rivers, borders) or a polygon field's rings (area
/// outlines). On a plot, each row traces a sampled field's history across the data's axis, like a
/// monitor, or one sampled field against another. On the earth, paths follow the globe's curve and
/// stay unbroken across the antimeridian.
///
/// ```
/// # use latkit::{Lines, field};
/// let roads = Lines::of("city", "roads").width(2.0);
/// let height = Lines::of("body", "Body").trace("height");
/// let percent = Lines::of("grid", "Bus").trace(field("vm") * 100.0);
/// let change = Lines::of("grid", "Bus").trace(field("vm") - field("nominal"));
/// let phasor = Lines::of("grid", "Bus").trace((field("vr"), field("vi")));
/// ```
Lines("lines") + stroke {
    /// Soft light outside the row's outline.
    glow: Option<crate::Glow>,
    /// The path or polygon field each row runs along. Defaults to the field named `geometry`. Not
    /// allowed on a plot.
    geometry: Option<Name>,
    /// What each row traces up the plot, across the data's axis: a sampled field's name, with or
    /// without `$`, or an expression that multiplies the field by a value and adds one, such as
    /// `{ "mul": ["$vm", 100] }`, or `{ "sub": ["$vm", "$nominal"] }` for each row's change from a
    /// number it holds. `[x, y]` draws one such field across the plot and another up it, through
    /// each row's samples in the order they were recorded, where both have frames at matching
    /// timestamps. Required on a plot, and allowed only there. A field with no frames yet draws
    /// nothing until its first frame arrives. A continuous colormap can color each sample. A
    /// separate color field needs individual frames at matching timestamps, otherwise the line
    /// takes the theme's missing color. A fitted domain with a per-row gain or offset colors each
    /// row at the playhead.
    trace: Option<Trace> as "string | ExprInput | [string | ExprInput, string | ExprInput]",
    /// How each row runs between its samples on a plot. Defaults to `linear`.
    interpolation: Interpolation,
    /// What each row fills to on a plot, from its trace: another sampled field's name, or a value.
    /// The area between takes the row's color at the theme's `line.fill` opacity, and draws under
    /// the mark's lines. A field draws at the trace's scale and offset, as a value does. Allowed
    /// only on a plot.
    fill: Option<Fill> as "string | number",
});

impl Lines {
    /// Draws the rows of `table` in dataset `data`.
    pub fn of(data: impl Into<Name>, table: impl Into<Name>) -> Lines {
        Lines {
            style: Style::new(data.into(), table.into()),
            glow: None,
            stroke: Stroke::default(),
            geometry: None,
            trace: None,
            interpolation: Interpolation::Linear,
            fill: None,
        }
    }

    /// Sets the path or polygon field each row runs along. Defaults to the field named `geometry`.
    /// Not allowed on a plot.
    #[must_use]
    pub fn geometry(mut self, field: impl Into<Name>) -> Lines {
        self.geometry = Some(field.into());
        self
    }

    /// Sets what each row traces up the plot, across the data's axis: a sampled field, or the field
    /// times a value plus a value, such as `field("vm") * 100.0` or `field("vm") - field("nominal")`.
    /// `(x, y)`, as `(field("vr"), field("vi"))`, draws one across the plot and the other up it.
    /// Plots only. Unless the mark is [named](Lines::named), the name of the field up the plot
    /// identifies it across scenes. A color that maps a sampled field through a colormap colors
    /// each sample.
    #[must_use]
    pub fn trace(mut self, trace: impl Into<Trace>) -> Lines {
        self.trace = Some(trace.into());
        self
    }

    /// Sets how each row runs between its samples on a plot. Defaults to linear.
    #[must_use]
    pub fn interpolation(mut self, interpolation: Interpolation) -> Lines {
        self.interpolation = interpolation;
        self
    }

    /// Sets what each row fills to on a plot, from its trace: another sampled field, or a value,
    /// as `Lines::of("grid", "Area").trace("greatest").fill("least")` fills the band between
    /// two fields and `.fill(0.0)` the area down to zero. Plots only.
    #[must_use]
    pub fn fill(mut self, fill: impl Into<Fill>) -> Lines {
        self.fill = Some(fill.into());
        self
    }

    /// Whether its color maps a field of the row or the coordinate through a colormap, which a
    /// trace draws at each sample where the field is sampled (see [`SampledColor`]).
    pub(crate) fn maps_samples(&self) -> bool {
        self.trace.is_some() && self.style.color.as_ref().is_some_and(|color| sampled_color(color).is_some())
    }

    /// The field each row draws from: the sampled field it traces up the plot, else its path field.
    pub(crate) fn traced(&self) -> Name {
        let traced = self.trace.as_ref().map(|trace| trace.y.field().cloned().unwrap_or_else(|| "trace".into()));
        traced.or_else(|| self.geometry.clone()).unwrap_or_else(|| GEOMETRY.into())
    }

    pub(crate) fn compile(&self, c: &mut Compiler<'_>, context: Context<'_>) -> Result<Drawing> {
        let mut drawing = Drawing::new(MarkKind::Lines);
        let traces = matches!(context.space, Space::Plot(_));
        if traces {
            self.compile_trace(c, &mut drawing, context.traces_x)?;
        } else {
            if self.trace.is_some() {
                return Err(Error::invalid("outside a plot, use geometry instead of trace").at("trace"));
            }
            if self.fill.is_some() {
                return Err(Error::invalid("only a line on a plot fills").at("fill"));
            }
            let field = self.geometry.clone().unwrap_or_else(|| GEOMETRY.into());
            match c.kind(&field) {
                Some(Kind::Path | Kind::Parts | Kind::Polygons) => {}
                Some(_) => return Err(Error::invalid("not a path or polygon field").at(&field).at("geometry")),
                None if self.geometry.is_some() => {
                    return Err(Error::invalid("no such field").at(&field).at("geometry"));
                }
                None => return Err(Error::invalid("name the path field each row runs along").at("geometry")),
            }
            // On the earth, a line follows a derived copy of its path that bends with the globe.
            drawing.geometry = if matches!(context.space, Space::Earth(_)) {
                c.derived_path(&path_of(&field))
            } else {
                c.path(&field)
            };
        }
        let color = Store::Color { word: wgsl::LINE_COLOR, fallback: wgsl::THEME_LINE };
        // A trace colors each sample by what its color maps: a field with frames, read at the
        // sample, or the sample's coordinate. Its strokes and fills draw only the samples' colors.
        let sampled = self.style.color.as_ref().and_then(sampled_color).filter(|(_, (read, _))| {
            drawing.trace != wgsl::NONE
                && match read {
                    Read::Field(field) => c.kind(field) == Some(Kind::Sampled),
                    Read::Coordinate => true,
                }
        });
        match (&self.style.color, sampled) {
            (_, Some((mapped, (read, terms)))) => {
                let (column, coordinates) = match &read {
                    Read::Field(field) => (c.traced(field)?, false),
                    Read::Coordinate => (drawing.trace, true),
                };
                scaled(c, &mut drawing, "color", [wgsl::VALUE_COLOR_SCALE, wgsl::VALUE_COLOR_OFFSET], &terms)?;
                let terms = number(&terms[0]).zip(number(&terms[1])).map(<[f64; 2]>::from);
                let compiled = c.sampled("color", mapped, color, Sampled { column, coordinates, terms })?;
                let curve = mapped.0.curve;
                drawing.sampled = compiled.map(|[op, domain]| SampledColor { column, coordinates, op, domain, curve });
            }
            (Some(expr), None) => c.channel("color", expr, color)?,
            (None, None) => c.theme("color", wgsl::THEME_LINE, color)?,
        }
        c.channel(
            "visible",
            &self.style.visible,
            Store::Flag { word: wgsl::LINE_FLAGS, bit: wgsl::VISIBLE, unset: true },
        )?;
        let words = StrokeWords {
            width: wgsl::LINE_WIDTH,
            flow: wgsl::LINE_FLOW,
            flags: wgsl::LINE_FLAGS,
            theme_width: wgsl::THEME_LINE_WIDTH,
        };
        // A strip of a slate draws the segments within a stroke's reach of it, so a trace's has a
        // bound.
        let cap = if traces { TRACE_WIDEST } else { f32::INFINITY };
        self.stroke.compile(c, &words, &mut drawing, cap)?;
        Ok(drawing)
    }

    /// Compiles what a line on a plot traces, how it steps and what it fills to. `traces_x` is
    /// whether a line of the plot traces `[x, y]`, which every line of it must then.
    fn compile_trace(&self, c: &mut Compiler<'_>, drawing: &mut Drawing, traces_x: bool) -> Result<()> {
        if self.geometry.is_some() {
            return Err(Error::invalid("in a plot, use trace instead of geometry").at("geometry"));
        }
        let Some(trace) = &self.trace else {
            return Err(Error::invalid("name the sampled field each row traces").at("trace"));
        };
        let y = [wgsl::VALUE_TRACE_SCALE, wgsl::VALUE_TRACE_OFFSET];
        match &trace.x {
            None if traces_x => {
                let reason = "another line traces a field across this plot, so trace [x, y] too";
                return Err(Error::invalid(reason).at("trace"));
            }
            None => drawing.trace = traced_column(c, drawing, &trace.y, None, y)?,
            Some(x) => {
                if self.fill.is_some() {
                    return Err(Error::invalid("only a line across the axis coordinate fills").at("fill"));
                }
                if self.interpolation != Interpolation::Linear {
                    let reason = "a line of [x, y] runs straight from each sample to the next";
                    return Err(Error::invalid(reason).at("interpolation"));
                }
                drawing.trace = traced_column(c, drawing, &trace.y, Some(1), y)?;
                let x_values = [wgsl::VALUE_TRACE_X_SCALE, wgsl::VALUE_TRACE_X_OFFSET];
                drawing.trace_x = traced_column(c, drawing, x, Some(0), x_values)?;
                // Each sample draws at both fields' values, so the line waits for both.
                if drawing.trace_x == wgsl::NONE {
                    drawing.trace = wgsl::NONE;
                }
            }
        }
        drawing.flags = match self.interpolation {
            Interpolation::Linear => 0,
            Interpolation::StepBefore => wgsl::STEP_BEFORE,
            Interpolation::StepAfter => wgsl::STEP_AFTER,
        };
        match &self.fill {
            // Like the trace, the field may have no frame yet.
            Some(Fill::Field(field)) if c.kind(field).is_some() && drawing.trace != wgsl::NONE => {
                drawing.fill = c.traced(field).map_err(|e| e.at("fill"))?;
            }
            Some(Fill::Value(value)) => drawing.fill_value = Some(*value),
            _ => {}
        }
        Ok(())
    }
}

/// The widest a trace strokes, in CSS pixels.
pub(crate) const TRACE_WIDEST: f32 = 64.0;

/// How a line on a plot colors each sample, where its color maps a sampled field or the sample's
/// coordinate through a colormap: the traced program column it reads, whether it reads the
/// column's coordinates rather than its values, the colormap op whose layer the view writes, where
/// the mapping's domain record starts in the constants, and the curve the domain's ends lie on.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct SampledColor {
    pub(crate) column: u32,
    pub(crate) coordinates: bool,
    pub(crate) op: u32,
    pub(crate) domain: u32,
    pub(crate) curve: Curve,
}

/// The mapping and colormap `color` maps each sample through, with what it reads at each sample
/// and the scale and offset it reads it at, where `color` maps a field of the row or the coordinate
/// times a value plus a value through a colormap that is not categorical. Categories do not blend
/// between samples, so a categorical colormap colors whole rows.
fn sampled_color(color: &Expr) -> Option<((&Mapping, &Colormap), Linear)> {
    let Node::Colormap(mapping, colormap) = &*color.0 else { return None };
    if colormap.kind() == ColormapKind::Categorical {
        return None;
    }
    let linear = linear(&mapping.input)?;
    // A fitted domain with row-dependent terms needs the ordinary reduction across rows.
    if !matches!(mapping.domain, Domain::Fixed(_)) && linear.1.iter().any(|term| number(term).is_none()) {
        return None;
    }
    Some(((mapping, colormap), linear))
}

/// The program column of the sampled field `traced` draws, side `side` of a trace's `[x, y]`, or
/// `NONE` while the field has no frame yet, as streamed data may not: the mark recompiles when it
/// arrives. Sets `values` to the scale and offset it draws the field at.
fn traced_column(
    c: &mut Compiler<'_>,
    drawing: &mut Drawing,
    traced: &Traced,
    side: Option<usize>,
    values: [u32; 2],
) -> Result<u32> {
    let at = |e: Error| match side {
        Some(side) => e.at(side).at("trace"),
        None => e.at("trace"),
    };
    let Some((field, terms)) = &traced.0 else {
        return Err(at(Error::invalid("trace a sampled field, times a value plus a value")));
    };
    let column = match c.kind(field) {
        None => wgsl::NONE,
        _ => c.traced(field).map_err(at)?,
    };
    scaled(c, drawing, "trace", values, terms)?;
    Ok(column)
}

/// Sets `values`, a scale and an offset, to `terms`: a number is the same for every row, and
/// anything else is a word of each row's own, which channel `name` writes.
fn scaled(c: &mut Compiler<'_>, drawing: &mut Drawing, name: &str, values: [u32; 2], terms: &[Expr; 2]) -> Result<()> {
    for (value, term) in values.into_iter().zip(terms) {
        let stored = if let Some(same) = number(term) {
            ((same as f32).to_bits(), false)
        } else {
            let word = extra_word(drawing);
            c.number(name, term, word, false)?;
            (word, true)
        };
        drawing.values.set(value, stored);
    }
    Ok(())
}

/// The name of the derived field holding path field `field` as drawn on the earth: unwrapped across
/// the antimeridian, with a point added every few degrees along long segments.
pub(crate) fn path_of(field: &str) -> Name {
    format!("{field}.path").into()
}

/// What a line on a plot fills to, from its trace: another sampled field of its table, or a value.
#[derive(Clone, PartialEq, Debug, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Fill {
    /// A value, in the trace's field's units.
    Value(f64),
    /// A sampled field's name.
    Field(Name),
}

impl From<f64> for Fill {
    fn from(value: f64) -> Fill {
        Fill::Value(value)
    }
}

impl From<&str> for Fill {
    fn from(field: &str) -> Fill {
        Fill::Field(field.into())
    }
}

impl From<Name> for Fill {
    fn from(field: Name) -> Fill {
        Fill::Field(field)
    }
}

/// What a line traces on a plot: a sampled field up the plot, across the data's axis coordinate,
/// or `(x, y)`, one sampled field across the plot and another up it, which draws each row's samples
/// at the two values it holds there, in the order they were recorded. Each is a field, or the field
/// times a value plus a value. `field("vm") * 100.0` draws per-unit values as percent, and
/// `field("vm") - field("nominal")` draws each row's change from a number it holds. A value is a
/// number or any expression that does not read the field, and where it differs by row, each row
/// draws at its own. A row draws nothing where one is missing. The line, its hits, and the plot's
/// fit all use the values drawn. A name traces that field, and an `x` of
/// [`coordinate()`](crate::coordinate) runs across the axis coordinate.
#[derive(Clone, PartialEq, Debug)]
pub struct Trace {
    /// What each row draws across the plot, where it is not the axis coordinate.
    pub(crate) x: Option<Traced>,
    /// What each row draws up the plot.
    pub(crate) y: Traced,
}

/// A sampled field a line on a plot draws, and the scale and offset each row draws it at
/// (`value × scale + offset`), or `None` when the expression is not that.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Traced(Option<(Name, [Expr; 2])>);

/// What a line on a plot reads at each of its samples: a sampled field of its table, or the
/// sample's axis coordinate.
#[derive(Clone, PartialEq, Debug)]
enum Read {
    Field(Name),
    Coordinate,
}

/// What an expression reads at each sample, and the scale and offset it reads it at.
type Linear = (Read, [Expr; 2]);

impl Trace {
    /// What each row draws on each side of the plot: across it, where that is not the axis
    /// coordinate, then up it.
    pub(crate) fn sides(&self) -> impl Iterator<Item = &Traced> {
        self.x.iter().chain([&self.y])
    }
}

impl Traced {
    /// `expr`, where it reads a sampled field times a value plus a value.
    fn of(expr: &Expr) -> Traced {
        Traced(linear(expr).and_then(|(read, terms)| match read {
            Read::Field(field) => Some((field, terms)),
            Read::Coordinate => None,
        }))
    }

    /// The sampled field drawn, unless the expression draws none.
    pub(crate) fn field(&self) -> Option<&Name> {
        self.0.as_ref().map(|(field, _)| field)
    }

    /// The scale and offset each row draws the field's values at, unless the expression draws
    /// none.
    pub(crate) fn terms(&self) -> Option<&[Expr; 2]> {
        self.0.as_ref().map(|(_, terms)| terms)
    }

    /// The scale and offset, where every row draws at the same ones.
    pub(crate) fn scale(&self) -> Option<[f64; 2]> {
        let [scale, offset] = self.terms()?;
        Some([number(scale)?, number(offset)?])
    }

    /// Whether rows draw at their own scale or offset.
    pub(crate) fn by_row(&self) -> bool {
        self.terms().is_some() && self.scale().is_none()
    }
}

impl From<&str> for Trace {
    fn from(field: &str) -> Trace {
        Trace::from(Name::from(field))
    }
}

impl From<String> for Trace {
    fn from(field: String) -> Trace {
        Trace::from(Name::from(field))
    }
}

impl From<Name> for Trace {
    fn from(field: Name) -> Trace {
        Trace { x: None, y: Traced(Some((field, [1.0.into(), 0.0.into()]))) }
    }
}

impl From<Expr> for Trace {
    fn from(expr: Expr) -> Trace {
        Trace { x: None, y: Traced::of(&expr) }
    }
}

impl<X: Into<Expr>, Y: Into<Expr>> From<(X, Y)> for Trace {
    fn from((x, y): (X, Y)) -> Trace {
        let x = x.into();
        Trace { x: (read(&x) != Some(Read::Coordinate)).then(|| Traced::of(&x)), y: Traced::of(&y.into()) }
    }
}

/// What `expr` reads at each sample, where it is a field of the mark's own table or the axis
/// coordinate.
fn read(expr: &Expr) -> Option<Read> {
    match &*expr.0 {
        Node::State(State::Coordinate) => Some(Read::Coordinate),
        _ => expr.field_name().cloned().map(Read::Field),
    }
}

/// `expr` as what it reads at each sample (see [`read`]) times a value plus a value: what it reads,
/// and the scale and offset, each a number where the expression gives one. Where both sides of an
/// operation read something, it is the first. `None` for any other expression.
fn linear(expr: &Expr) -> Option<Linear> {
    if let Some(base) = read(expr) {
        return Some((base, [1.0.into(), 0.0.into()]));
    }
    match &*expr.0 {
        Node::Unary(Unary::Neg, a) => linear(a).map(|(base, terms)| (base, terms.map(negated))),
        Node::Binary(op, a, b) => {
            // The side that reads, and the other as a value.
            let ((base, [scale, offset]), value, first) =
                linear(a).map(|trace| (trace, b, true)).or_else(|| linear(b).map(|trace| (trace, a, false)))?;
            if value.any(&|e| read(e).as_ref() == Some(&base)) {
                return None;
            }
            let value = constant(value).map_or_else(|| value.clone(), Expr::from);
            let terms = match (op, first) {
                (Binary::Add, _) => [scale, fold(Binary::Add, offset, value)],
                (Binary::Sub, true) => [scale, fold(Binary::Sub, offset, value)],
                (Binary::Sub, false) => [negated(scale), fold(Binary::Sub, value, offset)],
                (Binary::Mul | Binary::Div, _) if *op == Binary::Mul || (first && number(&value) != Some(0.0)) => {
                    // The scale retains a missing multiplier or divisor, even if the scale is
                    // zero. A zero offset therefore needs no second row expression.
                    let scale = fold(*op, scale, value.clone());
                    let offset = if number(&offset) == Some(0.0) { offset } else { fold(*op, offset, value) };
                    [scale, offset]
                }
                _ => return None,
            };
            Some((base, terms))
        }
        _ => None,
    }
}

/// `expr`, when it is a number.
fn number(expr: &Expr) -> Option<f64> {
    match &*expr.0 {
        Node::Number(n) => Some(*n),
        _ => None,
    }
}

/// `expr` as a number, when it is arithmetic on numbers alone.
fn constant(expr: &Expr) -> Option<f64> {
    match &*expr.0 {
        Node::Number(n) => Some(*n),
        Node::Unary(Unary::Neg, a) => constant(a).map(|n| -n),
        Node::Binary(op, a, b) => arithmetic(*op, constant(a)?, constant(b)?),
        _ => None,
    }
}

/// `a` `op` `b`, for the arithmetic a trace takes.
fn arithmetic(op: Binary, a: f64, b: f64) -> Option<f64> {
    match op {
        Binary::Add => Some(a + b),
        Binary::Sub => Some(a - b),
        Binary::Mul => Some(a * b),
        Binary::Div => Some(a / b),
        _ => None,
    }
}

/// `a` `op` `b` as a trace's scale or offset: a number where both are, and the other side where
/// one changes nothing.
fn fold(op: Binary, a: Expr, b: Expr) -> Expr {
    match (op, number(&a), number(&b)) {
        (_, Some(x), Some(y)) if let Some(folded) = arithmetic(op, x, y) => folded.into(),
        (Binary::Add, Some(0.0), _) | (Binary::Mul, Some(1.0), _) => b,
        (Binary::Add | Binary::Sub, _, Some(0.0)) | (Binary::Mul | Binary::Div, _, Some(1.0)) => a,
        (Binary::Sub, Some(0.0), _) => -b,
        _ => node(Node::Binary(op, a, b)),
    }
}

/// `-term`, as a number where `term` is one.
fn negated(term: Expr) -> Expr {
    match number(&term) {
        Some(n) => (-n).into(),
        None => -term,
    }
}

/// A string names the field, with or without the `$` an expression reads a field with, and an
/// array of two is `[x, y]`. Anything else is an expression.
impl<'de> Deserialize<'de> for Trace {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Trace, D::Error> {
        deserializer.deserialize_any(Reading)
    }
}

/// Reads a trace: one side, drawn up the plot, or `[x, y]`.
#[derive(Clone, Copy)]
struct Reading;

impl<'de> Visitor<'de> for Reading {
    type Value = Trace;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a sampled field's name, an expression of one, or [x, y] of two")
    }

    fn visit_str<E: de::Error>(self, field: &str) -> std::result::Result<Trace, E> {
        Side.visit_str(field).map(Trace::from)
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> std::result::Result<Trace, A::Error> {
        Side.visit_map(map).map(Trace::from)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Trace, A::Error> {
        let x = seq.next_element_seed(Side)?.ok_or_else(|| de::Error::invalid_length(0, &self))?;
        let y = seq.next_element_seed(Side)?.ok_or_else(|| de::Error::invalid_length(1, &self))?;
        if seq.next_element::<de::IgnoredAny>()?.is_some() {
            return Err(de::Error::invalid_length(3, &self));
        }
        Ok(Trace::from((x, y)))
    }
}

/// Reads one side of a trace: a sampled field's name, with or without the `$` an expression reads
/// a field with, or an expression of one.
struct Side;

impl<'de> DeserializeSeed<'de> for Side {
    type Value = Expr;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> std::result::Result<Expr, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Side {
    type Value = Expr;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a sampled field's name, or an expression of one")
    }

    fn visit_str<E: de::Error>(self, field: &str) -> std::result::Result<Expr, E> {
        Ok(crate::field(field.strip_prefix('$').filter(|name| !name.is_empty()).unwrap_or(field)))
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> std::result::Result<Expr, A::Error> {
        Expr::deserialize(MapAccessDeserializer::new(map))
    }
}

impl JsonSchema for Trace {
    fn schema_name() -> Cow<'static, str> {
        "Trace".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let expr = generator.subschema_for::<Expr>();
        let side = json_schema!({ "anyOf": [{ "type": "string" }, expr] });
        json_schema!({
            "description": "A sampled field's name, with or without `$`, or an expression that multiplies the field by a value and adds one, drawn up the plot across the axis coordinate. A value is a number or any expression that does not read the field. `[x, y]` draws one such field across the plot and another up it.",
            "anyOf": [
                { "type": "string" },
                expr,
                { "type": "array", "prefixItems": [side, side], "minItems": 2, "maxItems": 2 },
            ],
        })
    }
}

style_methods!(Lines);
stroke_methods!(Lines);
