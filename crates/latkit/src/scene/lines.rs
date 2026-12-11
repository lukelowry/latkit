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
use crate::expr::FieldRef;
use crate::expr::compile::{Compiler, Sampled, Store};
use crate::expr::linear::{Linear, Read, Terms, linear, number};
use crate::expr::{Colormap, ColormapKind, Curve, Domain, Mapping, Node};
use crate::gpu::shaders as wgsl;
use crate::{Error, Expr, Kind, Name, Result, Space};

mark!(
/// Rows drawn as lines along a path field (roads, rivers, borders) or a polygon field's rings (area
/// outlines). On a plot, each row traces a sampled field's history across the data's axis, like a
/// monitor, or one sampled field against another. On the earth, paths follow the globe's curve and
/// stay unbroken across the antimeridian.
///
/// ```
/// # use latkit::{Lines, coordinate, field};
/// let roads = Lines::of("city", "roads").width(2.0);
/// let height = Lines::of("body", "Body").trace("height");
/// let percent = Lines::of("grid", "Bus").trace(field("vm") * 100.0);
/// let change = Lines::of("grid", "Bus").trace(field("vm") - field("nominal"));
/// let phasor = Lines::of("grid", "Bus").trace((field("vr"), field("vi")));
/// let time_up = Lines::of("grid", "Bus").trace((field("vm"), coordinate()));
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
    /// number it holds. `[x, y]` draws two sides against each other, one across the plot and one
    /// up it, through each row's samples in the order they were recorded. A side is such a field,
    /// or `{ "state": "coordinate" }` times a value plus a value, so time can run up the plot. An
    /// `x` of exactly the coordinate traces `y` across it. Fields on both sides need frames at
    /// matching timestamps. Required on a plot, and allowed only there. A field with no frames yet
    /// draws nothing until its first frame arrives. A continuous colormap can color each sample. A
    /// separate color field needs frames at matching timestamps, and the line takes the theme's
    /// missing color where they differ. Where a pixel column draws buckets of frames, the line runs
    /// from each bucket's least value to its greatest, colored from its color's least to its
    /// greatest. A fitted domain with a per-row gain or offset colors each row at the playhead.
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
    /// `(x, y)`, as `(field("vr"), field("vi"))`, draws one side across the plot and the other up
    /// it, and a side of [`coordinate()`](crate::coordinate) runs time across or up. Plots only.
    /// Unless the mark is [named](Lines::named), the name of the field up the plot, else across it,
    /// identifies it across scenes. A color that maps a sampled field through a colormap colors
    /// each sample. Where a pixel column draws buckets of frames, the line runs from each bucket's
    /// least value to its greatest, colored from its color's least to its greatest.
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

    /// The field each row draws from: the sampled field whose plan its trace follows, else its path
    /// field.
    pub(crate) fn traced(&self) -> Name {
        let traced = self.trace.as_ref().map(|trace| trace.planned().cloned().unwrap_or_else(|| "trace".into()));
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
                    Read::Field(_) => read.own().is_some_and(|field| c.kind(field) == Some(Kind::Sampled)),
                    Read::Coordinate => true,
                }
        });
        // A trace still waiting for its field's first frame draws nothing, so its color waits with
        // it, as it may read the same field.
        let waiting = traces && drawing.trace == wgsl::NONE;
        match (&self.style.color, sampled) {
            (_, Some((mapped, (read, terms)))) => {
                let (column, coordinates) = match &read {
                    Read::Field(f) => (c.traced(&f.name)?, false),
                    Read::Coordinate => (drawing.trace, true),
                };
                scaled(c, &mut drawing, "color", [wgsl::VALUE_COLOR_SCALE, wgsl::VALUE_COLOR_OFFSET], &terms)?;
                let terms = Terms::of(&terms);
                let compiled = c.sampled("color", mapped, color, Sampled { column, coordinates, terms })?;
                let curve = mapped.0.curve;
                drawing.sampled = compiled.map(|[op, domain]| SampledColor { column, coordinates, op, domain, curve });
            }
            (Some(expr), None) if !waiting => c.channel("color", expr, color)?,
            (_, None) => c.theme("color", wgsl::THEME_LINE, color)?,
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
        drawing.flags = match self.interpolation {
            Interpolation::Linear => 0,
            Interpolation::StepBefore => wgsl::STEP_BEFORE,
            Interpolation::StepAfter => wgsl::STEP_AFTER,
        };
        let up = [wgsl::VALUE_TRACE_SCALE, wgsl::VALUE_TRACE_OFFSET];
        let Some(x) = &trace.x else {
            if traces_x {
                let reason = "another line traces a field across this plot, so trace [x, y] too";
                return Err(Error::invalid(reason).at("trace"));
            }
            let Some(field) = side(c, drawing, &trace.y, None, up)? else {
                return Err(Error::invalid("trace a sampled field across the axis coordinate").at("trace"));
            };
            // Streamed data may have no frame of the field yet: the mark recompiles when one arrives.
            if c.kind(field).is_some() {
                drawing.trace = c.traced(field).map_err(|e| e.at("trace"))?;
            }
            return self.compile_fill(c, drawing);
        };
        if self.fill.is_some() {
            return Err(Error::invalid("only a line across the axis coordinate fills").at("fill"));
        }
        if self.interpolation != Interpolation::Linear {
            let reason = "a line of [x, y] runs straight from each sample to the next";
            return Err(Error::invalid(reason).at("interpolation"));
        }
        let across = side(c, drawing, x, Some(0), [wgsl::VALUE_TRACE_X_SCALE, wgsl::VALUE_TRACE_X_OFFSET])?;
        let up = side(c, drawing, &trace.y, Some(1), up)?;
        // Each sample draws at both sides' values, so the line waits until each field it reads has
        // a frame. A side that reads the coordinate reads it from the other side's samples.
        if [across, up].into_iter().flatten().any(|field| c.kind(field).is_none()) {
            return Ok(());
        }
        let mut column = |field: &Name, side: usize| c.traced(field).map_err(|e| e.at(side).at("trace"));
        let (trace, across, flag) = match (across, up) {
            (Some(x), Some(y)) => (column(y, 1)?, column(x, 0)?, 0),
            (None, Some(y)) => {
                let y = column(y, 1)?;
                (y, y, wgsl::TRACE_ACROSS_COORDINATE)
            }
            (Some(x), None) => {
                let x = column(x, 0)?;
                (x, x, wgsl::TRACE_UP_COORDINATE)
            }
            (None, None) => return Err(Error::invalid("trace a sampled field on one side").at("trace")),
        };
        (drawing.trace, drawing.trace_x) = (trace, across);
        drawing.flags |= flag;
        Ok(())
    }

    /// Compiles what a line across the axis coordinate fills to.
    fn compile_fill(&self, c: &mut Compiler<'_>, drawing: &mut Drawing) -> Result<()> {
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
    let linear = linear(&mapping.input, &Read::traced)?;
    // A fitted domain with row-dependent terms needs the ordinary reduction across rows.
    if mapping.domain == Domain::Fit && linear.1.iter().any(|term| number(term).is_none()) {
        return None;
    }
    Some(((mapping, colormap), linear))
}

/// The sampled field that `traced`, side `side` of a trace's `[x, y]`, reads, or `None` for the axis
/// coordinate. Sets `values` to the scale and offset it draws at.
fn side<'t>(
    c: &mut Compiler<'_>,
    drawing: &mut Drawing,
    traced: &'t Traced,
    side: Option<usize>,
    values: [u32; 2],
) -> Result<Option<&'t Name>> {
    let Some((read, terms)) = &traced.0 else {
        let invalid = Error::invalid("trace a sampled field of the row or coordinate(), times a value plus a value");
        return Err(match side {
            Some(side) => invalid.at(side).at("trace"),
            None => invalid.at("trace"),
        });
    };
    scaled(c, drawing, "trace", values, terms)?;
    Ok(read.own())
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
/// or `(x, y)`, two sides drawn against each other, which draws each row's samples at the two
/// values it holds there, in the order they were recorded. Each side is a sampled field, or
/// [`coordinate()`](crate::coordinate) for each sample's axis coordinate, so time can run up the
/// plot, times a value plus a value. `field("vm") * 100.0` draws per-unit values as percent, and
/// `field("vm") - field("nominal")` draws each row's change from a number it holds. A value is a
/// number or any expression that does not read the field, and where it differs by row, each row
/// draws at its own. A row draws nothing where one is missing. The line, its hits, and the plot's
/// fit all use the values drawn. A name traces that field, and an `x` of exactly
/// [`coordinate()`](crate::coordinate) traces `y` across the axis coordinate.
#[derive(Clone, PartialEq, Debug)]
pub struct Trace {
    /// What each row draws across the plot, where it is not the axis coordinate.
    pub(crate) x: Option<Traced>,
    /// What each row draws up the plot.
    pub(crate) y: Traced,
}

/// One side of a trace: a sampled field or the axis coordinate, and the scale and offset each row
/// draws it at (`value × scale + offset`), or `None` when the expression is not that.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Traced(Option<Linear>);

impl Trace {
    /// What each row draws on each side of the plot: across it, where that is not the axis
    /// coordinate, then up it.
    pub(crate) fn sides(&self) -> impl Iterator<Item = &Traced> {
        self.x.iter().chain([&self.y])
    }

    /// The sampled field whose plan the line follows: the one drawn up the plot, else the one drawn
    /// across it.
    pub(crate) fn planned(&self) -> Option<&Name> {
        self.y.field().or_else(|| self.x.as_ref()?.field())
    }
}

impl Traced {
    /// `expr`, where it reads a sampled field or the coordinate times a value plus a value.
    fn of(expr: &Expr) -> Traced {
        Traced(linear(expr, &Read::traced))
    }

    /// The sampled field drawn, unless the side draws the coordinate or the expression draws none.
    pub(crate) fn field(&self) -> Option<&Name> {
        self.0.as_ref()?.0.own()
    }

    /// The scale and offset each row draws the side's values at, unless the expression draws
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
        Trace { x: None, y: Traced(Some((Read::Field(FieldRef::own(field, None)), [1.0.into(), 0.0.into()]))) }
    }
}

impl From<Expr> for Trace {
    fn from(expr: Expr) -> Trace {
        Trace { x: None, y: Traced::of(&expr) }
    }
}

impl<X: Into<Expr>, Y: Into<Expr>> From<(X, Y)> for Trace {
    fn from((x, y): (X, Y)) -> Trace {
        let x = Traced::of(&x.into());
        let across = matches!(&x.0, Some((Read::Coordinate, _))) && x.scale() == Some([1.0, 0.0]);
        Trace { x: (!across).then_some(x), y: Traced::of(&y.into()) }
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
            "description": "A sampled field's name, with or without `$`, or an expression that multiplies the field by a value and adds one, drawn up the plot across the axis coordinate. A value is a number or any expression that does not read the field. `[x, y]` draws two sides against each other, one across the plot and one up it. A side is such a field or `{ \"state\": \"coordinate\" }`, the sample's axis coordinate, times a value plus a value, so time can run up the plot. An `x` of exactly the coordinate traces `y` across it.",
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
