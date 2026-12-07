use std::borrow::Cow;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::Deserialize;
use serde::de::value::MapAccessDeserializer;
use serde::de::{self, Deserializer, MapAccess, Visitor};

use super::Interpolation;
use super::mark::{
    Context, Drawing, GEOMETRY, MarkKind, Stroke, StrokeWords, Style, extra_word, mark, stroke_methods, style_methods,
};
use crate::expr::compile::{Compiler, Store};
use crate::expr::{Binary, Node, Unary, node};
use crate::gpu::shaders as wgsl;
use crate::{Error, Expr, Kind, Name, Result, Space};

mark!(
/// Rows drawn as lines along a path field (roads, rivers, borders) or a polygon field's rings (area
/// outlines). On a plot, each row traces a sampled field's history across the data's axis, like a
/// monitor. On the earth, paths follow the globe's curve and stay unbroken across the antimeridian.
///
/// ```
/// # use latkit::{Lines, field};
/// let roads = Lines::of("city", "roads").width(2.0);
/// let height = Lines::of("body", "Body").trace("height");
/// let percent = Lines::of("grid", "Bus").trace(field("vm") * 100.0);
/// let change = Lines::of("grid", "Bus").trace(field("vm") - field("nominal"));
/// ```
Lines("lines") + stroke {
    /// Soft light outside the row's outline.
    glow: Option<crate::Glow>,
    /// The path or polygon field each row runs along. Defaults to the field named `geometry`. Not
    /// allowed on a plot.
    geometry: Option<Name>,
    /// What each row traces across the data's axis: a sampled field's name, with or without `$`, or
    /// an expression that multiplies the field by a value and adds one, such as
    /// `{ "mul": ["$vm", 100] }`, or `{ "sub": ["$vm", "$nominal"] }` for each row's change from a
    /// number it holds. Required on a plot, and allowed only there. A field with no frames yet draws
    /// nothing until its first frame arrives.
    trace: Option<Trace> as "string | ExprInput",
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

    /// Sets what each row traces across the data's axis: a sampled field, or the field times a
    /// value plus a value, such as `field("vm") * 100.0` or `field("vm") - field("nominal")`. Plots
    /// only. Unless the mark is [named](Lines::named), the field's name identifies it across scenes.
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

    /// The field each row draws from: the sampled field it traces, else its path field.
    pub(crate) fn traced(&self) -> Name {
        let traced = self.trace.as_ref().map(|trace| trace.field().cloned().unwrap_or_else(|| "trace".into()));
        traced.or_else(|| self.geometry.clone()).unwrap_or_else(|| GEOMETRY.into())
    }

    pub(crate) fn compile(&self, c: &mut Compiler<'_>, context: Context<'_>) -> Result<Drawing> {
        let mut drawing = Drawing::new(MarkKind::Lines);
        let traces = matches!(context.space, Space::Plot(_));
        if traces {
            if self.geometry.is_some() {
                return Err(Error::invalid("in a plot, use trace instead of geometry").at("geometry"));
            }
            let Some(trace) = &self.trace else {
                return Err(Error::invalid("name the sampled field each row traces").at("trace"));
            };
            let Some((field, terms)) = &trace.0 else {
                return Err(Error::invalid("trace a sampled field, times a value plus a value").at("trace"));
            };
            drawing.trace = match c.kind(field) {
                // Streamed data may not have its first frame yet. The mark recompiles when it
                // arrives.
                None => wgsl::NONE,
                _ => c.traced(field).map_err(|e| e.at("trace"))?,
            };
            // A number is the same for every row. Anything else is a word of each row's own.
            for (value, term) in [wgsl::VALUE_TRACE_SCALE, wgsl::VALUE_TRACE_OFFSET].into_iter().zip(terms) {
                let stored = if let Some(same) = number(term) {
                    ((same as f32).to_bits(), false)
                } else {
                    let word = extra_word(&mut drawing);
                    c.number("trace", term, word, false)?;
                    (word, true)
                };
                drawing.values.set(value, stored);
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
        match &self.style.color {
            Some(expr) => c.channel("color", expr, color)?,
            None => c.theme("color", wgsl::THEME_LINE, color)?,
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
}

/// The widest a trace strokes, in CSS pixels.
pub(crate) const TRACE_WIDEST: f32 = 64.0;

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

/// What a line traces across a plot's axis: a sampled field, or the field times a value plus a
/// value. `field("vm") * 100.0` draws per-unit values as percent, and
/// `field("vm") - field("nominal")` draws each row's change from a number it holds. A value is a
/// number or any expression that does not read the field, and where it differs by row, each row
/// draws at its own. A row draws nothing where one is missing. The line, its hits, and the plot's
/// fit all use the value drawn. A name traces that field.
#[derive(Clone, PartialEq, Debug)]
pub struct Trace(
    /// The field, and the scale and offset each row draws it at (`value × scale + offset`), or
    /// `None` when the expression is not that.
    Option<(Name, [Expr; 2])>,
);

impl Trace {
    /// The sampled field traced, unless the expression traces none.
    pub(crate) fn field(&self) -> Option<&Name> {
        self.0.as_ref().map(|(field, _)| field)
    }

    /// The scale and offset each row draws the field's values at, unless the expression traces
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
        Trace(Some((field, [1.0.into(), 0.0.into()])))
    }
}

impl From<Expr> for Trace {
    fn from(expr: Expr) -> Trace {
        Trace(linear(&expr))
    }
}

/// `expr` as a field of the mark's own table times a value plus a value: the field, and the scale
/// and offset, each a number where the expression gives one. Where both sides of an operation
/// read such a field, it is the first. `None` for any other expression.
fn linear(expr: &Expr) -> Option<(Name, [Expr; 2])> {
    if let Some(field) = expr.field_name() {
        return Some((field.clone(), [1.0.into(), 0.0.into()]));
    }
    match &*expr.0 {
        Node::Unary(Unary::Neg, a) => linear(a).map(|(field, terms)| (field, terms.map(negated))),
        Node::Binary(op, a, b) => {
            // The side that reads the field, and the other as a value.
            let ((field, [scale, offset]), value, first) = match (linear(a), linear(b)) {
                (Some(traced), _) => (traced, b, true),
                (None, Some(traced)) => (traced, a, false),
                (None, None) => return None,
            };
            if value.any(&|e| e.field_name() == Some(&field)) {
                return None;
            }
            let value = constant(value).map_or_else(|| value.clone(), Expr::from);
            let terms = match (op, first) {
                (Binary::Add, _) => [scale, fold(Binary::Add, offset, value)],
                (Binary::Sub, true) => [scale, fold(Binary::Sub, offset, value)],
                (Binary::Sub, false) => [negated(scale), fold(Binary::Sub, value, offset)],
                (Binary::Mul, _) => [scale, offset].map(|term| fold(Binary::Mul, term, value.clone())),
                (Binary::Div, true) if number(&value) != Some(0.0) => {
                    [scale, offset].map(|term| fold(Binary::Div, term, value.clone()))
                }
                _ => return None,
            };
            Some((field, terms))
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
/// one changes nothing. An offset of zero stays zero times or over a value: a row missing that
/// value has no scale, and draws nothing.
fn fold(op: Binary, a: Expr, b: Expr) -> Expr {
    match (op, number(&a), number(&b)) {
        (_, Some(x), Some(y)) if let Some(folded) = arithmetic(op, x, y) => folded.into(),
        (Binary::Add, Some(0.0), _) | (Binary::Mul, Some(1.0), _) => b,
        (Binary::Add | Binary::Sub, _, Some(0.0))
        | (Binary::Mul | Binary::Div, _, Some(1.0))
        | (Binary::Mul | Binary::Div, Some(0.0), _) => a,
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

/// A string names the field, with or without the `$` an expression reads a field with. Anything
/// else is an expression.
impl<'de> Deserialize<'de> for Trace {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Trace, D::Error> {
        struct Reading;

        impl<'de> Visitor<'de> for Reading {
            type Value = Trace;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a sampled field's name, or an expression of one")
            }

            fn visit_str<E: de::Error>(self, field: &str) -> std::result::Result<Trace, E> {
                Ok(Trace::from(field.strip_prefix('$').filter(|name| !name.is_empty()).unwrap_or(field)))
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> std::result::Result<Trace, A::Error> {
                Expr::deserialize(MapAccessDeserializer::new(map)).map(Trace::from)
            }
        }

        deserializer.deserialize_any(Reading)
    }
}

impl JsonSchema for Trace {
    fn schema_name() -> Cow<'static, str> {
        "Trace".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let expr = generator.subschema_for::<Expr>();
        json_schema!({
            "description": "A sampled field's name, with or without `$`, or an expression that multiplies the field by a value and adds one. A value is a number or any expression that does not read the field.",
            "anyOf": [{ "type": "string" }, expr],
        })
    }
}

style_methods!(Lines);
stroke_methods!(Lines);
