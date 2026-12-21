use std::sync::Arc;

use super::{Areas, Edges, Flow, Label, Lines, Marker, StrokeMarker, Vertices};
use crate::expr::Node;
use crate::expr::compile::{Compiler, Store};
use crate::shader as wgsl;
use crate::{Error, Expr, Format, Length, Name, Place, Result, Size, Space};

/// One table a scene draws. In JSON, the mark's kind is the key that holds its dataset and table,
/// next to its options: `{ "vertices": ["grid", "Bus"], "radius": 4 }`.
#[derive(Clone, PartialEq, Debug)]
#[non_exhaustive]
pub enum Mark {
    /// Rows drawn as markers.
    Vertices(Vertices),
    /// Rows drawn as strokes between two vertices.
    Edges(Edges),
    /// Rows drawn as lines along their paths, or on a plot through their samples.
    Lines(Lines),
    /// Rows drawn as the areas their polygons cover.
    Areas(Areas),
}

impl<'de> serde::Deserialize<'de> for Mark {
    /// Reads all the options first, since the key naming the kind can come after them.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Mark, D::Error> {
        use serde::de::Error as _;
        let form = serde_json::Map::deserialize(deserializer)?;
        let mut kinds = MarkKind::ALL.into_iter().filter(|kind| form.contains_key(kind.name()));
        let (Some(kind), None) = (kinds.next(), kinds.next()) else {
            return Err(D::Error::custom(
                "a mark names its dataset and table under exactly one of vertices, edges, lines, or areas",
            ));
        };
        let form = serde_json::Value::Object(form);
        match kind {
            MarkKind::Vertices => crate::json::nested(&form).map(Mark::Vertices),
            MarkKind::Edges => crate::json::nested(&form).map(Mark::Edges),
            MarkKind::Lines => crate::json::nested(&form).map(Mark::Lines),
            MarkKind::Areas => crate::json::nested(&form).map(Mark::Areas),
        }
    }
}

impl schemars::JsonSchema for Mark {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Mark".into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let kinds = [
            generator.subschema_for::<Vertices>(),
            generator.subschema_for::<Edges>(),
            generator.subschema_for::<Lines>(),
            generator.subschema_for::<Areas>(),
        ];
        schemars::json_schema!({
            "description": "One table a scene draws. The mark's kind is the key that holds its table, next to its options: `{ vertices: [data, table], radius: 4 }`.",
            "oneOf": kinds,
        })
    }
}

impl From<Vertices> for Mark {
    fn from(mark: Vertices) -> Mark {
        Mark::Vertices(mark)
    }
}

impl From<Edges> for Mark {
    fn from(mark: Edges) -> Mark {
        Mark::Edges(mark)
    }
}

impl From<Lines> for Mark {
    fn from(mark: Lines) -> Mark {
        Mark::Lines(mark)
    }
}

impl From<Areas> for Mark {
    fn from(mark: Areas) -> Mark {
        Mark::Areas(mark)
    }
}

/// The default name of the field a mark reads geometry from, the name geographic tables use.
pub(crate) const GEOMETRY: &str = "geometry";

/// A bare table name belongs to the scene. A pair always names an external dataset.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
#[schemars(inline)]
pub(crate) enum TableRef {
    Local(Name),
    Named((Name, Name)),
}

impl TableRef {
    pub(super) fn names(&self) -> (Name, Name) {
        match self {
            Self::Local(table) => (super::tables::LOCAL.into(), table.clone()),
            Self::Named(names) => names.clone(),
        }
    }
}

/// Options every mark has.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Style {
    pub(crate) local: bool,
    pub(crate) data: Name,
    pub(crate) table: Name,
    pub(crate) color: Option<Expr>,
    pub(crate) visible: Expr,
    /// Each row's priority, read from its data alone.
    pub(crate) priority: Option<Expr>,
    pub(crate) name: Option<Name>,
    pub(crate) interaction: Interaction,
    pub(crate) label: Option<Label>,
    pub(crate) legend: Option<super::Legend>,
    /// The mark's own theme, in place of the scene's.
    pub(crate) theme: Option<Box<super::Theme>>,
}

/// Options of marks that draw strokes: edges and lines.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Stroke {
    pub(crate) width: Option<Size>,
    pub(crate) dash: Expr,
    pub(crate) flow: Flow,
    pub(crate) markers: Vec<StrokeMarker>,
    /// Where along its path each row's color goes from its first to its second: the fractions
    /// where the change starts and ends.
    pub(crate) blend: Option<[Expr; 2]>,
}

impl Default for Stroke {
    fn default() -> Stroke {
        Stroke { width: None, dash: false.into(), flow: Flow::of(0.0), markers: Vec::new(), blend: None }
    }
}

/// The row words where a stroke mark stores its width, flow, and flags, and the theme slot of its
/// default width.
pub(crate) struct StrokeWords {
    pub(crate) width: u32,
    pub(crate) flow: u32,
    pub(crate) flags: u32,
    pub(crate) theme_width: u32,
}

impl Stroke {
    /// The widest any row draws, in CSS pixels: the theme's `theme` CSS pixels when unset.
    /// Otherwise the most its width and its bounds give where their forms say (see
    /// [`Expr::most`]), which may be infinite.
    pub(crate) fn widest(&self, theme: f32) -> f32 {
        self.width.as_ref().map_or(theme, Size::widest)
    }

    /// Compiles the dash, flow, and width channels, and into `drawing` the CSS pixels each row's
    /// width stays within, at most `cap`, and the size of its comets where the mark gives one. A
    /// width is in CSS pixels unless given in position units. The theme's width is in CSS pixels.
    pub(crate) fn compile(
        &self,
        c: &mut Compiler<'_>,
        words: &StrokeWords,
        drawing: &mut Drawing,
        cap: f32,
    ) -> Result<()> {
        c.channel("dash", &self.dash, Store::Flag { word: words.flags, bit: wgsl::DASH, unset: false })?;
        c.channel("flow", &self.flow.speed, Store::Number { word: words.flow, fallback: None })?;
        // A row's comet width is named as its width is, since both set how its segments join.
        c.within("flow", |c| {
            if let Some(width) = &self.flow.width {
                if width.bounded() {
                    return Err(Error::invalid("a comet's width takes no bounds").at("width"));
                }
                let value = uniform_or_row(c, drawing, "width", &width.expr)?;
                drawing.values.set(wgsl::VALUE_FLOW_WIDTH, value);
                drawing.flags |= if width.units { wgsl::FLOW_WIDTH_UNITS } else { 0 };
            }
            if let Some(length) = &self.flow.length {
                let value = uniform_or_row(c, drawing, "length", length)?;
                drawing.values.set(wgsl::VALUE_FLOW_LENGTH, value);
            }
            Ok(())
        })?;
        let width = |units| Store::Size { word: words.width, units, fallback: Some(words.theme_width) };
        match &self.width {
            Some(size) => c.channel("width", &size.expr, width(size.units))?,
            None => c.theme("width", words.theme_width, width(false))?,
        }
        let any = Size::from(0.0);
        let size = self.width.as_ref().unwrap_or(&any);
        let range = c.within("width", |c| range(c, drawing, "", size, 1.0, cap, None))?;
        drawing.values.set(wgsl::VALUE_SIZE_RANGE, range);
        Ok(())
    }
}

/// A mark's values a row may hold its own of (the `VALUE_` codes of `lib/types.wesl`): each the
/// same for every row, or the row word that holds each row's.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(crate) struct Values {
    words: [u32; wgsl::VALUES as usize],
    /// Bit `k` is set where value `k` is a row word.
    by_row: u32,
    /// Bit `k` is set where the mark gives value `k`. Its theme gives the others.
    given: u32,
}

impl Values {
    /// Sets value `value` to what [`uniform_or_row`] or [`range`] compiled.
    pub(crate) fn set(&mut self, value: u32, (word, by_row): (u32, bool)) {
        self.words[value as usize] = word;
        self.given |= 1 << value;
        self.by_row |= u32::from(by_row) << value;
    }

    /// Writes the values the mark gives into `mark`'s uniform, over its theme's.
    pub(crate) fn write(&self, mark: &mut wgsl::Mark) {
        for (k, word) in mark.values.as_flattened_mut().iter_mut().enumerate() {
            if self.given & 1 << k != 0 {
                *word = self.words[k];
            }
        }
        mark.by_row = self.by_row;
    }
}

/// How a mark's rows respond to the pointer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Interaction {
    /// Whether the pointer hovers, clicks, and picks rows. When unset, the mark's kind decides (see
    /// [`Mark::picks`]).
    pub(crate) pick: Option<bool>,
    pub(crate) select: bool,
    pub(crate) drag: bool,
}

impl Default for Interaction {
    fn default() -> Interaction {
        Interaction { pick: None, select: true, drag: false }
    }
}

impl Style {
    pub(crate) fn new(data: Name, table: Name) -> Style {
        Style {
            local: false,
            data,
            table,
            color: None,
            visible: true.into(),
            priority: None,
            name: None,
            interaction: Interaction::default(),
            label: None,
            legend: None,
            theme: None,
        }
    }
}

/// The kind of a mark.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum MarkKind {
    Vertices,
    Edges,
    Lines,
    Areas,
}

impl MarkKind {
    pub(crate) const ALL: [MarkKind; 4] = [MarkKind::Vertices, MarkKind::Edges, MarkKind::Lines, MarkKind::Areas];

    /// The primitive its rows draw with.
    pub(crate) fn primitive(self) -> Primitive {
        match self {
            MarkKind::Vertices => Primitive::Points,
            MarkKind::Edges | MarkKind::Lines => Primitive::Strokes,
            MarkKind::Areas => Primitive::Triangles,
        }
    }

    /// The code shaders identify it by.
    pub(crate) fn code(self) -> u32 {
        match self {
            MarkKind::Vertices => wgsl::MARK_VERTICES,
            MarkKind::Edges => wgsl::MARK_EDGES,
            MarkKind::Lines => wgsl::MARK_LINES,
            MarkKind::Areas => wgsl::MARK_AREAS,
        }
    }

    /// Kind words per row.
    pub(crate) fn stride(self) -> u32 {
        match self {
            MarkKind::Vertices => wgsl::VERTEX_WORDS,
            MarkKind::Edges => wgsl::EDGE_WORDS,
            MarkKind::Lines => wgsl::LINE_WORDS,
            MarkKind::Areas => wgsl::AREA_WORDS,
        }
    }

    /// The ordinary and focused shaders for this primitive.
    pub(crate) fn shaders(self) -> (wgsl::Shader, wgsl::Shader) {
        use wgsl::Shader;
        match self {
            Self::Vertices => (Shader::Points, Shader::PointsFocus),
            Self::Edges | Self::Lines => (Shader::Strokes, Shader::StrokesFocus),
            Self::Areas => (Shader::Areas, Shader::AreasFocus),
        }
    }

    /// Whether its opaque shader draws all of its rows, so where depth varies they draw nothing more.
    pub(crate) fn opaque_whole(self) -> bool {
        matches!(self, MarkKind::Areas)
    }

    /// The bounds shader entry point that measures its extents for a fit. `None` for edges,
    /// since their rows lie between their vertices. Edges through bends measure as strokes (see
    /// `MarkVariants::bounds`).
    pub(crate) fn bounds(self) -> Option<&'static str> {
        match self {
            MarkKind::Vertices => Some("points"),
            MarkKind::Lines => Some("strokes"),
            MarkKind::Areas => Some("areas"),
            MarkKind::Edges => None,
        }
    }

    /// The key that names a mark's kind, dataset, and table in JSON.
    pub(crate) fn name(self) -> &'static str {
        match self {
            MarkKind::Vertices => "vertices",
            MarkKind::Edges => "edges",
            MarkKind::Lines => "lines",
            MarkKind::Areas => "areas",
        }
    }
}

/// Identifies a mark across scenes. A mark in a new scene with the same key eases from the old one.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Key {
    pub(crate) kind: MarkKind,
    pub(crate) data: Name,
    pub(crate) table: Name,
    pub(crate) name: Option<Name>,
}

/// The primitive a mark draws its rows with: points, strokes, or triangles.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Primitive {
    Points,
    Strokes,
    Triangles,
}

impl Primitive {
    pub(crate) fn code(self) -> u32 {
        match self {
            Primitive::Points => wgsl::POINTS,
            Primitive::Strokes => wgsl::STROKES,
            Primitive::Triangles => wgsl::TRIANGLES,
        }
    }

    /// Vertices per instance: 4 for the quad of a point or segment, 3 for a triangle.
    pub(crate) fn corners(self) -> u32 {
        match self {
            Primitive::Points | Primitive::Strokes => 4,
            Primitive::Triangles => 3,
        }
    }
}

/// How a vertex mark's markers draw: the marker kind (built in or custom), its shape, and the
/// inputs it reads.
#[derive(Clone, PartialEq, Debug, Default)]
pub(crate) struct Markers {
    pub(crate) marker: u32,
    pub(crate) shape: u32,
    pub(crate) corner: f32,
    pub(crate) hole: f32,
    /// The number of inputs, and the extra word holding the first.
    pub(crate) inputs: u32,
    pub(crate) input: u32,
    /// A pie's packed slice colors. For an icon or symbol marker, its pictures' layers, filled in
    /// when they are packed.
    pub(crate) palette: Vec<u32>,
    /// An icon marker's images.
    pub(crate) icons: Vec<crate::Image>,
    /// A symbol marker's paths, and the width they are stroked at, or `None` for filled.
    pub(crate) symbols: Vec<Arc<str>>,
    pub(crate) stroke: Option<Length>,
}

/// How one of a stroke mark's markers draws: its marker, and the words that describe it in the
/// mark's uniform (see `lib/along.wesl`). `palette` is where its pictures' palette starts in the
/// mark's, set when the mark is packed.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct StrokeMarking {
    pub(crate) markers: Markers,
    pub(crate) words: [u32; wgsl::STROKE_MARKER_WORDS as usize],
    pub(crate) palette: u32,
}

/// How a compiled mark's labels draw: the extra word where the label words start, the program
/// column of the text, the font size and the wrap width in the size's unit, and how far the text
/// moves from its place, right then down. Each frame gives its shaders the size and the offset in
/// CSS pixels at its zoom.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Labeling {
    pub(crate) extra: u32,
    pub(crate) column: u32,
    pub(crate) size: Length,
    pub(crate) offset: [Length; 2],
    pub(crate) max_width: Option<f32>,
    /// The label's font, or the theme's when the label sets none.
    pub(crate) font: std::sync::Arc<str>,
    /// For a label that writes numbers, its mark's `number` word and its unit.
    pub(crate) number: Option<(u32, Option<Arc<str>>)>,
}

/// The context a mark compiles in: the theme it falls back on, the space, and the layout.
#[derive(Clone, Copy)]
pub(crate) struct Context<'a> {
    pub(crate) theme: &'a super::Theme,
    pub(crate) space: &'a Space,
    pub(crate) layout: &'a super::Layout,
    /// Whether the scene's plot traces fields across it (see [`Scene::traces_x`](super::Scene::traces_x)).
    pub(crate) traces_x: bool,
}

impl Context<'_> {
    /// Whether the scene's layout places vertex rows without a position on a plane or the earth.
    pub(crate) fn placed(&self) -> bool {
        matches!(self.space, Space::Plane(_) | Space::Earth(_)) && !matches!(self.layout, super::Layout::None)
    }
}

/// Everything a compiled mark draws with besides its program.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Drawing {
    pub(crate) kind: MarkKind,
    /// The path a stroke's segments follow, or where a triangle's corners come from: one of the
    /// `PATH_*` codes.
    pub(crate) path: u32,
    /// Extra words per row, after the kind's own.
    pub(crate) extras: u32,
    pub(crate) flags: u32,
    pub(crate) markers: Markers,
    /// A stroke mark's markers along its paths.
    pub(crate) stroke_markers: Vec<StrokeMarking>,
    /// The values a row may hold its own of: the CSS pixels its size stays within, its comets'
    /// size, where its color changes, and its glow's opacity.
    pub(crate) values: Values,
    /// The program column a line traces up a plot, or `NONE`.
    pub(crate) trace: u32,
    /// The program column a line traces across a plot, or `NONE` where it runs across the axis
    /// coordinate.
    pub(crate) trace_x: u32,
    /// What a line on a plot fills to: the program column of a sampled field (`NONE` for none), or
    /// a value.
    pub(crate) fill: u32,
    pub(crate) fill_value: Option<f64>,
    /// How a line on a plot colors each sample, where its color maps a sampled field through a
    /// colormap.
    pub(crate) sampled: Option<super::lines::SampledColor>,
    /// Program columns, `NONE` when absent. `geometry` holds the points a stroke's path runs
    /// through (a net's star, bends, or a line's path) or an area's triangles. `lane` holds each
    /// row's lane among edges joining the same two vertices.
    pub(crate) geometry: u32,
    pub(crate) lane: u32,
    pub(crate) label: Option<Labeling>,
}

impl Drawing {
    /// A drawing of a `kind` mark, before its options are compiled. [`Mark::compile`] sets its path.
    pub(crate) fn new(kind: MarkKind) -> Drawing {
        Drawing {
            kind,
            path: wgsl::PATH_ENDS,
            extras: 0,
            flags: 0,
            markers: Markers::default(),
            stroke_markers: Vec::new(),
            values: Values::default(),
            trace: wgsl::NONE,
            trace_x: wgsl::NONE,
            fill: wgsl::NONE,
            fill_value: None,
            sampled: None,
            geometry: wgsl::NONE,
            lane: wgsl::NONE,
            label: None,
        }
    }
}

impl Mark {
    pub(crate) fn glow(&self) -> Option<&crate::Glow> {
        match self {
            Mark::Vertices(m) => m.glow.as_ref(),
            Mark::Lines(m) => m.glow.as_ref(),
            Mark::Edges(m) => m.glow.as_ref(),
            Mark::Areas(_) => None,
        }
    }

    fn supports_glow(&self) -> bool {
        match self {
            Mark::Vertices(v) => match v.marker {
                Marker::Shape(crate::Shape::Ellipse) => v.size.as_ref().is_none_or(|s| s[0] == s[1]),
                Marker::Shape(crate::Shape::Rectangle | crate::Shape::Rounded) | Marker::Block { .. } => true,
                _ => false,
            },
            Mark::Edges(_) | Mark::Lines(_) => true,
            Mark::Areas(_) => false,
        }
    }

    fn glow_mut(&mut self) -> Option<&mut Option<crate::Glow>> {
        match self {
            Mark::Vertices(m) => Some(&mut m.glow),
            Mark::Lines(m) => Some(&mut m.glow),
            Mark::Edges(m) => Some(&mut m.glow),
            Mark::Areas(_) => None,
        }
    }

    /// The glow the mark draws: `None` if it has none, or one that shows nothing, which asks
    /// nothing of its mark. Errs with why the mark cannot draw the glow it has, at the option at
    /// fault.
    fn drawn_glow(&self) -> Result<Option<&crate::Glow>> {
        let Some(glow) = self.glow() else { return Ok(None) };
        glow.validate()?;
        if !glow.active() {
            return Ok(None);
        }
        if !self.supports_glow() {
            return Err(Error::invalid("a glow needs a circle, rectangle, rounded rectangle, block, or stroke"));
        }
        Ok(Some(glow))
    }

    /// Leaves out a glow the mark cannot draw, and returns why, at its path from the mark. The mark
    /// draws without it, as it does without any option a scene cannot use.
    pub(crate) fn sanitize_glow(&mut self) -> Option<Error> {
        let failure = self.drawn_glow().err()?;
        *self.glow_mut()? = None;
        Some(failure.at("glow"))
    }

    /// The glow the mark draws, if it draws one. A scene leaves out a glow its mark cannot draw
    /// before its marks compile (see [`sanitize_glow`](Mark::sanitize_glow)), and a mark that was
    /// not draws none either.
    pub(crate) fn active_glow(&self) -> Option<&crate::Glow> {
        self.drawn_glow().ok().flatten()
    }

    /// The theme the mark draws with: its own, or else the scene's `theme`.
    pub(crate) fn theme_or<'a>(&'a self, theme: &'a super::Theme) -> &'a super::Theme {
        self.style().theme.as_deref().unwrap_or(theme)
    }

    pub(crate) fn style(&self) -> &Style {
        match self {
            Mark::Vertices(m) => &m.style,
            Mark::Edges(m) => &m.style,
            Mark::Lines(m) => &m.style,
            Mark::Areas(m) => &m.style,
        }
    }

    pub(crate) fn style_mut(&mut self) -> &mut Style {
        match self {
            Mark::Vertices(m) => &mut m.style,
            Mark::Edges(m) => &mut m.style,
            Mark::Lines(m) => &mut m.style,
            Mark::Areas(m) => &mut m.style,
        }
    }

    pub(crate) fn kind(&self) -> MarkKind {
        match self {
            Mark::Vertices(_) => MarkKind::Vertices,
            Mark::Edges(_) => MarkKind::Edges,
            Mark::Lines(_) => MarkKind::Lines,
            Mark::Areas(_) => MarkKind::Areas,
        }
    }

    /// Label-only vertices take part in fits and queries, but have no marker to draw.
    pub(crate) fn draws_rows(&self) -> bool {
        !matches!(self, Mark::Vertices(vertices) if vertices.marker == super::Marker::None)
    }

    /// Strokes, shapes and symbols can cover part of a pixel at full material opacity.
    /// Icons and composite markers carry their own alpha. Areas use multisampling.
    pub(crate) fn draws_coverage(&self) -> bool {
        match self {
            Mark::Edges(_) | Mark::Lines(_) => true,
            Mark::Vertices(v) => matches!(v.marker, super::Marker::Shape(_) | super::Marker::Symbol { .. }),
            Mark::Areas(_) => false,
        }
    }

    /// Whether it is a line whose color its pipelines map at each sample (see
    /// [`Lines::maps_samples`]).
    pub(crate) fn maps_samples(&self) -> bool {
        matches!(self, Mark::Lines(lines) if lines.maps_samples())
    }

    /// Whether it is a line that traces one field across a plot and another up it, `[x, y]`.
    pub(crate) fn traces_x(&self) -> bool {
        matches!(self, Mark::Lines(lines) if lines.trace.as_ref().is_some_and(|trace| trace.x.is_some()))
    }

    /// Whether the pointer hovers, clicks, and picks the mark's rows. `pick` decides when set.
    /// Otherwise vertices, edges, and plot traces pick, and geometry (areas, and lines along
    /// paths such as coasts, borders, and roads) does not, so hovering never probes it.
    pub(crate) fn picks(&self) -> bool {
        self.style().interaction.pick.unwrap_or(match self {
            Mark::Vertices(_) => self.draws_rows(),
            Mark::Edges(_) => true,
            Mark::Lines(lines) => lines.trace.is_some(),
            Mark::Areas(_) => false,
        })
    }

    /// The error when `data`, the dataset this mark names, lacks the mark's table. `None` when the
    /// table exists.
    pub(crate) fn absent_from(&self, data: &crate::Snapshot) -> Option<Error> {
        let style = self.style();
        data.table(&style.table).is_none().then(|| {
            let reason = if style.local {
                format!("no scene-local table '{}'", style.table)
            } else {
                format!("dataset '{}' has no table '{}'", style.data, style.table)
            };
            Error::invalid(reason).at(self.kind().name())
        })
    }

    /// Whether the mark's rows can carry comets: a stroke mark whose `flow` is anything but the
    /// constant 0.
    pub(crate) fn flows(&self) -> bool {
        self.stroke().is_some_and(|stroke| stroke.flow.speed != Stroke::default().flow.speed)
    }

    /// Whether the mark's rows can dash: a stroke mark whose `dash` is anything but the constant
    /// false.
    pub(crate) fn dashes(&self) -> bool {
        self.stroke().is_some_and(|stroke| stroke.dash != Stroke::default().dash)
    }

    /// The options of a mark that draws strokes.
    pub(crate) fn stroke(&self) -> Option<&Stroke> {
        match self {
            Mark::Edges(m) => Some(&m.stroke),
            Mark::Lines(m) => Some(&m.stroke),
            Mark::Vertices(_) | Mark::Areas(_) => None,
        }
    }

    /// The markers along its strokes.
    pub(crate) fn stroke_markers(&self) -> &[StrokeMarker] {
        self.stroke().map_or(&[], |stroke| &stroke.markers)
    }

    /// Whether its strokes carry markers.
    pub(crate) fn marked(&self) -> bool {
        !self.stroke_markers().is_empty()
    }

    /// Whether a marker sits part of the way along its strokes' paths, which a path of several
    /// segments measures. One at a path's start or end reads only its own segment.
    pub(crate) fn measures_markers(&self) -> bool {
        self.stroke_markers().iter().any(|marker| marker.end().is_none())
    }

    /// Whether its rows say where along their paths their colors change.
    pub(crate) fn blended(&self) -> bool {
        self.stroke().is_some_and(|stroke| stroke.blend.is_some())
    }

    /// Whether strokes need cumulative path lengths: for dashes, moving comets, markers a fraction
    /// of the way along, or a change of color along the way.
    pub(crate) fn measures_paths(&self) -> bool {
        self.dashes() || self.flows() || self.measures_markers() || self.blended()
    }

    /// Whether its rows end where their paths meet their vertices' markers.
    pub(crate) fn meets(&self) -> bool {
        matches!(self, Mark::Edges(edges) if edges.meet == super::Meet::Nearest)
    }

    /// Whether its markers turn by a bearing.
    pub(crate) fn turns(&self) -> bool {
        matches!(self, Mark::Vertices(vertices) if vertices.bearing.is_some())
    }

    /// Whether its labels take a place or an offset.
    pub(crate) fn places_labels(&self) -> bool {
        self.style().label.as_ref().is_some_and(|label| label.place.is_some() || label.offset.is_some())
    }

    /// The path a stroke mark's rows follow, or where a triangle's corners come from: one of the
    /// `PATH_` codes its pipelines are built for. A net follows the star the view derives from
    /// its members. On a plot a line traces its samples, and elsewhere it follows its path field.
    /// Vertices have no path and use `PATH_ENDS`.
    pub(crate) fn path(&self, space: &Space) -> u32 {
        match self {
            Mark::Edges(e) if e.joins.is_some() => wgsl::PATH_GEOMETRY,
            Mark::Edges(e) if e.bends.is_some() => wgsl::PATH_BENDS,
            Mark::Lines(_) if matches!(space, Space::Plot(_)) => wgsl::PATH_TRACE,
            Mark::Lines(_) | Mark::Areas(_) => wgsl::PATH_GEOMETRY,
            Mark::Vertices(_) | Mark::Edges(_) => wgsl::PATH_ENDS,
        }
    }

    /// Calls `f` with every expression in the mark's options.
    pub(crate) fn for_each_expr<'a>(&'a self, f: &mut impl FnMut(&'a Expr)) {
        let style = self.style();
        if let Some(glow) = self.active_glow() {
            f(&glow.opacity);
        }
        if let Mark::Lines(lines) = self
            && let Some(trace) = &lines.trace
        {
            trace.sides().filter_map(super::lines::Traced::terms).flatten().for_each(&mut *f);
        }
        style.color.iter().chain([&style.visible]).chain(&style.priority).for_each(&mut *f);
        if let Some(label) = &style.label {
            let offset = label.offset.iter().flatten().map(|size| &size.expr);
            [&label.text].into_iter().chain(&label.color).chain(offset).for_each(&mut *f);
        }
        if let Some(stroke) = self.stroke() {
            stroke.width.iter().flat_map(Size::exprs).chain([&stroke.dash]).for_each(&mut *f);
            stroke.flow.exprs().for_each(&mut *f);
            stroke.markers.iter().flat_map(StrokeMarker::exprs).for_each(&mut *f);
            stroke.blend.iter().flatten().for_each(&mut *f);
        }
        if let Mark::Vertices(v) = self {
            v.position.iter().flatten().chain([&v.elevation]).for_each(&mut *f);
            v.radius.iter().chain(v.size.iter().flatten()).flat_map(Size::exprs).for_each(&mut *f);
            v.ring.iter().chain(&v.bearing).chain(v.marker.inputs()).for_each(&mut *f);
        }
    }

    /// The datasets besides its own whose tables its options read.
    pub(crate) fn joins(&self) -> Vec<Name> {
        let own = &self.style().data;
        let mut joins: Vec<Name> = Vec::new();
        self.for_each_expr(&mut |expr| {
            expr.for_each_field(&mut |field| {
                if let Some((data, _)) = &field.from
                    && data != own
                    && !joins.contains(data)
                {
                    joins.push(data.clone());
                }
            });
        });
        joins
    }

    /// The key that identifies this mark across scenes. An unnamed line mark is keyed by the field
    /// it draws.
    pub(crate) fn key(&self) -> Key {
        let style = self.style();
        let name = match self {
            Mark::Lines(lines) => style.name.clone().or_else(|| Some(lines.traced().clone())),
            _ => style.name.clone(),
        };
        Key { kind: self.kind(), data: style.data.clone(), table: style.table.clone(), name }
    }

    /// Whether `other` draws the same, ignoring interaction options.
    pub(crate) fn draws_like(&self, other: &Mark) -> bool {
        let mut a = self.clone();
        a.style_mut().interaction = other.style().interaction;
        a == *other
    }

    pub(crate) fn compile(&self, compiler: &mut Compiler<'_>, context: Context<'_>) -> Result<Drawing> {
        let mut drawing = match self {
            Mark::Vertices(m) => m.compile(compiler, context),
            Mark::Edges(m) => m.compile(compiler, context),
            Mark::Lines(m) => m.compile(compiler, context),
            Mark::Areas(m) => m.compile(compiler, context),
        }?;
        drawing.path = self.path(context.space);
        let style = self.style();
        if let Some(priority) = &style.priority {
            compiler.check_data("priority", priority)?;
        }
        if let Some(label) = &style.label {
            compiler.within("label", |c| compile_label(label, c, context, &mut drawing))?;
        }
        if let Some(stroke) = self.stroke() {
            compiler.within("markers", |c| compile_markers(&stroke.markers, c, context, &mut drawing))?;
            if let Some(blend) = &stroke.blend {
                compiler.within("blend", |c| compile_blend(blend, c, &mut drawing))?;
            }
        }
        if let Some(glow) = self.active_glow() {
            compiler.within("glow", |c| {
                let opacity = uniform_or_row(c, &mut drawing, "opacity", &glow.opacity)?;
                drawing.values.set(wgsl::VALUE_GLOW_OPACITY, opacity);
                if glow.color.is_some() {
                    drawing.flags |= wgsl::GLOW_TINT;
                }
                Ok(())
            })?;
        }
        Ok(drawing)
    }
}

/// Compiles where a stroke mark's rows change color, its `blend`. Both places share one value when
/// they are the same.
fn compile_blend(blend: &[Expr; 2], c: &mut Compiler<'_>, drawing: &mut Drawing) -> Result<()> {
    if drawing.path == wgsl::PATH_TRACE {
        return Err(Error::invalid("a line that traces a field has one color"));
    }
    let from = uniform_or_row(c, drawing, "from", &blend[0])?;
    let to = if blend[0] == blend[1] { from } else { uniform_or_row(c, drawing, "to", &blend[1])? };
    drawing.values.set(wgsl::VALUE_BLEND_FROM, from);
    drawing.values.set(wgsl::VALUE_BLEND_TO, to);
    drawing.flags |= wgsl::STROKE_BLENDED;
    Ok(())
}

/// The next row word after the mark's others.
pub(super) fn extra_word(drawing: &mut Drawing) -> u32 {
    drawing.extras += 1;
    drawing.kind.stride() + drawing.extras - 1
}

/// Compiles `value` as a mark's uniform holds it: its bits, when it is the same for every
/// row, or with `true`, the row word that holds each row's (see `uniform_or_row_word` in `lib/state.wesl`).
fn uniform_or_row(c: &mut Compiler<'_>, drawing: &mut Drawing, name: &str, value: &Expr) -> Result<(u32, bool)> {
    if let Node::Number(same) = &*value.0 {
        return Ok(((*same as f32).to_bits(), false));
    }
    let word = extra_word(drawing);
    c.channel(name, value, Store::Number { word, fallback: None })?;
    Ok((word, true))
}

/// Compiles the CSS pixels `size` stays within, times `scale` and at most `cap`, as a mark's uniform
/// holds a range: packed (see [`Size::range`]), when both bounds are numbers, or with `true`, the
/// row word that packs each row's, which the channels `{name}atLeast` and `{name}atMost` store. That
/// word is `word`, or the next of the row's extra words.
pub(crate) fn range(
    c: &mut Compiler<'_>,
    drawing: &mut Drawing,
    name: &str,
    size: &Size,
    scale: f32,
    cap: f32,
    word: Option<u32>,
) -> Result<(u32, bool)> {
    if let Some([least, most]) = size.px(scale) {
        return Ok((Size::range([least, most.min(cap)]), false));
    }
    let word = word.unwrap_or_else(|| extra_word(drawing));
    let scaled = |bound: &Expr| if scale == 1.0 { bound.clone() } else { bound.clone() * f64::from(scale) };
    let cap = f64::from(cap);
    let most = if cap.is_finite() { scaled(&size.most).fallback(cap).min(cap) } else { scaled(&size.most) };
    c.channel(&format!("{name}atLeast"), &scaled(&size.least), Store::Range { word, upper: false })?;
    c.channel(&format!("{name}atMost"), &most, Store::Range { word, upper: true })?;
    Ok((word, true))
}

/// Compiles a stroke mark's `markers` into their descriptors, and each option that differs by row
/// into an extra word after the mark's others. An option that is the same for every row takes no
/// word: its value goes in the descriptor.
fn compile_markers(
    markers: &[StrokeMarker],
    c: &mut Compiler<'_>,
    context: Context<'_>,
    drawing: &mut Drawing,
) -> Result<()> {
    if markers.is_empty() {
        return Ok(());
    }
    if markers.len() > wgsl::STROKE_MARKERS as usize {
        return Err(Error::invalid(format!("a stroke takes at most {} markers", wgsl::STROKE_MARKERS)));
    }
    if drawing.path == wgsl::PATH_TRACE {
        return Err(Error::invalid("a line that traces a field takes no markers"));
    }
    let theme = if drawing.kind == MarkKind::Edges { wgsl::THEME_EDGE } else { wgsl::THEME_LINE };
    for (k, marker) in markers.iter().enumerate() {
        let marking = c.within(k, |c| {
            if !marker.marker.along() {
                return Err(Error::invalid("a stroke's marker is a shape, an icon, or a symbol").at("marker"));
            }
            let mut words = [0_u32; wgsl::STROKE_MARKER_WORDS as usize];
            let mut flags = 0_u32;
            let row = extra_word;
            // Stores `value` in word `at` of the marker's, with flag `by_row` where it reads data.
            let mut set = |c: &mut Compiler<'_>, drawing: &mut Drawing, name: &str, value: &Expr, at: u32, by_row| {
                let (word, read) = uniform_or_row(c, drawing, &format!("marker{k}{name}"), value)?;
                words[at as usize] = word;
                Ok::<u32, Error>(if read { by_row } else { 0 })
            };
            match marker.end() {
                Some(false) => flags |= wgsl::ALONG_START,
                Some(true) => flags |= wgsl::ALONG_END,
                None => flags |= set(c, drawing, "at", &marker.at, wgsl::ALONG_AT, wgsl::ALONG_AT_ROW)?,
            }
            if marker.offset.bounded() {
                return Err(Error::invalid("a marker's offset takes no bounds").at("offset"));
            }
            flags |= set(c, drawing, "offset", &marker.offset.expr, wgsl::ALONG_OFFSET, wgsl::ALONG_OFFSET_ROW)?;
            flags |= if marker.offset.units { wgsl::ALONG_OFFSET_UNITS } else { 0 };
            // Without a size, that of a vertex's marker.
            let size = marker.size.clone().unwrap_or_else(|| (2.0 * context.theme.vertex.radius).into());
            flags |= set(c, drawing, "size", &size.expr, wgsl::ALONG_SIZE, wgsl::ALONG_SIZE_ROW)?;
            flags |= if size.units { wgsl::ALONG_SIZE_UNITS } else { 0 };
            let (bounds, by_row) =
                c.within("size", |c| range(c, drawing, &format!("marker{k}"), &size, 1.0, f32::INFINITY, None))?;
            flags |= if by_row { wgsl::ALONG_RANGE_ROW } else { 0 };
            match marker.color.as_ref().map(|color| (&*color.0, color)) {
                None => {}
                Some((Node::Color(color), _)) => {
                    words[wgsl::ALONG_COLOR as usize] = color.packed();
                    flags |= wgsl::ALONG_COLOR_OWN;
                }
                Some((_, color)) => {
                    let word = row(drawing);
                    c.channel(&format!("marker{k}color"), color, Store::Color { word, fallback: theme })?;
                    words[wgsl::ALONG_COLOR as usize] = word;
                    flags |= wgsl::ALONG_COLOR_OWN | wgsl::ALONG_COLOR_ROW;
                }
            }
            if !matches!(&*marker.visible.0, Node::Bool(true)) {
                let word = row(drawing);
                let store = Store::Flag { word, bit: wgsl::VISIBLE, unset: true };
                c.channel(&format!("marker{k}visible"), &marker.visible, store)?;
                flags |= wgsl::ALONG_VISIBLE_ROW | word << wgsl::ALONG_VISIBLE_SHIFT;
            }
            // A picture's index is its marker's one input. An index of 0 for every row takes no word.
            let inputs = marker.marker.inputs();
            let constant = inputs.iter().all(|input| matches!(&*input.0, Node::Number(index) if *index == 0.0));
            let first = drawing.extras;
            let mut markers = marker.marker.markers(first);
            if constant {
                markers.inputs = 0;
            } else {
                for (i, input) in inputs.iter().enumerate() {
                    let word = row(drawing);
                    c.channel(&format!("marker{k}input{i}"), input, Store::Number { word, fallback: None })?;
                }
            }
            words[wgsl::ALONG_FLAGS as usize] = flags | wgsl::ALONG_PRESENT;
            words[wgsl::ALONG_RANGE as usize] = bounds;
            Ok(StrokeMarking { markers, words, palette: 0 })
        })?;
        drawing.stroke_markers.push(marking);
    }
    drawing.flags |= wgsl::STROKE_MARKED;
    Ok(())
}

/// Compiles `label`'s text or number and color into extra words after the mark's own. A number is
/// written on the GPU. A text or number that does not fit the data shows no label.
fn compile_label(label: &Label, c: &mut Compiler<'_>, context: Context<'_>, drawing: &mut Drawing) -> Result<()> {
    let theme = context.theme;
    let extra = drawing.extras;
    let word = |k: u32| drawing.kind.stride() + extra + k;
    let code = word(wgsl::LABEL_CODE);
    let number = c.writes_number(&label.text).then(|| {
        let format = match label.format {
            Format::Auto => wgsl::FORMAT_AUTO,
            Format::Fixed => wgsl::FORMAT_FIXED,
            Format::Scientific => wgsl::FORMAT_SCIENTIFIC,
            Format::Engineering => wgsl::FORMAT_ENGINEERING,
        };
        let places = label.precision.map_or(wgsl::NUMBER_TRIM, |p| u32::from(p.min(7)) << 2);
        let unit = if label.unit.is_some() { wgsl::NUMBER_UNIT } else { 0 };
        (format | places | unit, label.unit.clone())
    });
    let text = |c: &mut Compiler<'_>| {
        if number.is_some() {
            c.number("text", &label.text, code, true)?;
            return Ok(wgsl::NONE);
        }
        c.text("text", &label.text, code)
    };
    let Some(column) = c.option(text) else { return Ok(()) };
    let color = Store::Color { word: word(wgsl::LABEL_COLOR), fallback: wgsl::THEME_TEXT };
    match &label.color {
        Some(expr) => c.channel("color", expr, color)?,
        None => c.theme("color", wgsl::THEME_TEXT, color)?,
    }
    let mut words = wgsl::LABEL_WORDS;
    let mut flags = wgsl::LABELED;
    // One place for every row goes in the mark's flags, as a code from 1. A field of names
    // compiles to the conditional `is` already gives, as a third label word.
    match &label.place {
        None => {}
        Some(super::label::Placed::At(place)) => flags |= place.code() << wgsl::LABEL_PLACE_SHIFT,
        Some(super::label::Placed::Field(name)) => {
            let code = Place::ALL.into_iter().fold(Expr::from(0.0), |rest, place| {
                crate::when(crate::field(name.clone()).is(place.name())).then(f64::from(place.code())).otherwise(rest)
            });
            c.channel("place", &code, Store::Number { word: word(wgsl::LABEL_PLACE), fallback: None })?;
            flags |= wgsl::LABEL_PLACED_BY_ROW;
            words += 1;
        }
    }
    // An offset the same for every row goes in the mark's uniform. One that reads data goes in two
    // more label words, as each row's own.
    let mut offset = [Length::Px(0.0); 2];
    if let Some(sizes) = &label.offset {
        if sizes.iter().any(Size::bounded) {
            return Err(Error::invalid("a label's offset takes no bounds").at("offset"));
        }
        let same = |size: &Size| match &*size.expr.0 {
            Node::Number(value) if size.units => Some(Length::Units(*value as f32)),
            Node::Number(value) => Some(Length::Px(*value as f32)),
            _ => None,
        };
        if let [Some(right), Some(down)] = [same(&sizes[0]), same(&sizes[1])] {
            offset = [right, down];
        } else {
            let sides = [(wgsl::LABEL_RIGHT, wgsl::LABEL_RIGHT_UNITS), (wgsl::LABEL_DOWN, wgsl::LABEL_DOWN_UNITS)];
            for (size, (at, units)) in sizes.iter().zip(sides) {
                let store = Store::Number { word: word(at), fallback: None };
                c.within("offset", |c| c.channel(&format!("offset{at}"), &size.expr, store))?;
                flags |= if size.units { units } else { 0 };
            }
            flags |= wgsl::LABEL_OFFSET_BY_ROW;
            words = wgsl::LABEL_DOWN + 1;
        }
    }
    drawing.extras += words;
    drawing.flags |= flags;
    drawing.label = Some(Labeling {
        extra,
        column,
        size: label.size.unwrap_or(Length::Px(theme.text.size)),
        offset,
        max_width: label.max_width,
        font: label.font.clone().unwrap_or_else(|| theme.text.font.clone()),
        number,
    });
    Ok(())
}

/// A mark's doc lines as its schema description: the prose before the first code block, with lines
/// joined into paragraphs.
pub(crate) fn described(lines: &[&str]) -> String {
    let prose =
        lines.iter().map(|line| line.strip_prefix(' ').unwrap_or(line)).take_while(|line| !line.starts_with("```"));
    let paragraphs: Vec<String> =
        prose.collect::<Vec<_>>().split(|line| line.is_empty()).map(|p| p.join(" ")).collect();
    paragraphs.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n")
}

/// The options every mark's JSON form has, and those of the marks drawn as strokes. The key naming
/// the kind stays in each mark's own form.
const MARK_OPTIONS: [&str; 9] = ["color", "visible", "priority", "name", "pick", "select", "drag", "label", "legend"];
const STROKE_OPTIONS: [&str; 3] = ["width", "dash", "flow"];

/// Builds a mark's schema from its form's schema. The options every mark has move to a
/// `MarkOptions` definition and, when `stroked`, the stroke options move to `StrokeOptions`. The
/// mark's schema extends both, so each option is described once.
pub(crate) fn extending(
    generator: &mut schemars::SchemaGenerator,
    mut form: schemars::Schema,
    stroked: bool,
) -> schemars::Schema {
    let mut parts = vec![shared(generator, &mut form, "MarkOptions", "The options every mark has.", &MARK_OPTIONS)];
    if stroked {
        let about = "The options of marks drawn as strokes: edges and lines.";
        parts.push(shared(generator, &mut form, "StrokeOptions", about, &STROKE_OPTIONS));
    }
    // The combined schema rejects keys no part has. A part alone cannot, since it lacks the other
    // parts' keys.
    form.remove("additionalProperties");
    parts.push(form.into());
    schemars::json_schema!({ "allOf": parts, "unevaluatedProperties": false })
}

/// Moves `keys` from `form`'s properties into the definition `name`, described as `about`. The
/// first mark to share the definition creates it. Returns a reference to the definition.
fn shared(
    generator: &mut schemars::SchemaGenerator,
    form: &mut schemars::Schema,
    name: &str,
    about: &str,
    keys: &[&str],
) -> serde_json::Value {
    use serde_json::{Value, json};
    let properties = form.get_mut("properties").and_then(Value::as_object_mut).expect("a mark's form has options");
    let moved: serde_json::Map<String, Value> = keys
        .iter()
        .map(|&key| {
            (key.to_owned(), properties.shift_remove(key).unwrap_or_else(|| panic!("every mark has option {key}")))
        })
        .collect();
    let required: Vec<Value> = match form.get_mut("required").and_then(Value::as_array_mut) {
        Some(required) => {
            let (shared, own) = required.drain(..).partition(|key| key.as_str().is_some_and(|key| keys.contains(&key)));
            *required = own;
            shared
        }
        None => Vec::new(),
    };
    if form.get("required").and_then(Value::as_array).is_some_and(Vec::is_empty) {
        form.remove("required");
    }
    generator.definitions_mut().entry(name).or_insert_with(|| {
        let mut definition = json!({ "type": "object", "description": about, "properties": moved });
        if !required.is_empty() {
            definition["required"] = required.into();
        }
        definition
    });
    json!({ "$ref": format!("#/$defs/{name}") })
}

/// Declares a mark type and its flat JSON form. The struct holds the options every mark has, the
/// stroke options when it draws strokes, and its own options. In the JSON form, the key `$key`
/// names the kind, dataset, and table. The type deserializes from the form and takes its schema
/// from it. Each option is declared once, here.
macro_rules! mark {
    ($(#[doc = $line:literal])* $name:ident($key:literal) $(+ $stroke:ident)? {
        $($(#[$doc:meta])* $field:ident: $ty:ty $(as $ts:literal)? $(= $default:literal)?),* $(,)?
    }) => {
        $(#[doc = $line])*
        #[derive(Clone, PartialEq, Debug)]
        pub struct $name {
            pub(crate) style: $crate::scene::mark::Style,
            $(pub(crate) $stroke: $crate::scene::mark::Stroke,)?
            $($(#[$doc])* pub(crate) $field: $ty,)*
        }

        $crate::scene::mark::mark!(@form $key $(+ $stroke)? { $($(#[$doc])* $field: $ty $(as $ts)? $(= $default)?),* });

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<$name, D::Error> {
                let form = <Form as serde::Deserialize>::deserialize(deserializer)?;
                Ok($name {
                    style: form.style(),
                    $($stroke: form.stroke(),)?
                    $($field: form.$field,)*
                })
            }
        }

        impl $name {
            /// Draws the scene-local table named `table`.
            pub fn local(table: impl Into<$crate::Name>) -> Self {
                let mut mark = Self::of($crate::scene::tables::LOCAL, table);
                mark.style.local = true;
                mark
            }
        }

        impl schemars::JsonSchema for $name {
            fn schema_name() -> std::borrow::Cow<'static, str> {
                stringify!($name).into()
            }

            fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
                let form = <Form as schemars::JsonSchema>::json_schema(generator);
                let stroke: &[&str] = &[$(stringify!($stroke)),*];
                let mut schema = $crate::scene::mark::extending(generator, form, !stroke.is_empty());
                schema.insert("description".into(), $crate::scene::mark::described(&[$($line),*]).into());
                schema
            }
        }
    };
    (@form $key:literal { $($(#[$doc:meta])* $field:ident: $ty:ty $(as $ts:literal)? $(= $default:literal)?),* }) => {
        $crate::scene::mark::mark!(@struct $key { $($(#[$doc])* $field: $ty $(as $ts)? $(= $default)?),* } {});
    };
    (@form $key:literal + stroke { $($(#[$doc:meta])* $field:ident: $ty:ty $(as $ts:literal)? $(= $default:literal)?),* }) => {
        $crate::scene::mark::mark!(@struct $key { $($(#[$doc])* $field: $ty $(as $ts)? $(= $default)?),* } {
            /// Each row's width in CSS pixels, unless given in `units`. Defaults to the theme's
            /// width.
            width: Option<$crate::Size>,
            /// Whether each row is dashed, using the theme's `dash` period. Defaults to `false`.
            #[serde(default = "crate::scene::mark::no")]
            dash: $crate::Expr,
            /// Comets along each row: their speed per second, in the unit of the theme's `flow`
            /// lengths, or `{ speed, width, length }` to give each row's comets their own size.
            /// Negative speeds flow backward. 0 draws no comets. Defaults to 0. When the speed
            /// changes, comets continue from where they are.
            #[serde(default = "crate::scene::mark::still")]
            flow: $crate::Flow,
            /// Markers along each row's path, such as a breaker's square or a transformer's
            /// symbol: at most four. A shape's name alone, as `"rectangle"`, sits at the path's end.
            #[serde(default)]
            markers: Vec<$crate::StrokeMarker>,
            /// Where along each row's path its color goes from its first to its second: a
            /// fraction, from 0 at the path's start to 1 at its end, for a sharp change there, or
            /// `[from, to]` to blend between two places. A row with no color of its own takes the
            /// colors of its two ends. Defaults to `[0, 1]`, which blends from end to end.
            #[serde(default, deserialize_with = "crate::expr::form::one_or_two")]
            #[schemars(schema_with = "crate::expr::form::one_or_two_schema")]
            blend: Option<[$crate::Expr; 2]>,
        });

        impl Form {
            fn stroke(&self) -> $crate::scene::mark::Stroke {
                $crate::scene::mark::Stroke {
                    width: self.width.clone(),
                    dash: self.dash.clone(),
                    flow: self.flow.clone(),
                    markers: self.markers.clone(),
                    blend: self.blend.clone(),
                }
            }
        }
    };
    (@struct $key:literal { $($(#[$doc:meta])* $field:ident: $ty:ty $(as $ts:literal)? $(= $default:literal)?),* } { $($stroke:tt)* }) => {
        /// The mark's JSON form: the key naming its kind, its own options, then the stroke options
        /// and the options every mark has.
        #[derive(serde::Deserialize, schemars::JsonSchema)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Form {
            /// A scene-local table name or an external `[dataset, table]` pair.
            #[serde(rename = $key)]
            #[schemars(extend("tsType" = "string | TableInput"))]
            of: $crate::scene::mark::TableRef,
            $($(#[$doc])* $(#[schemars(extend("tsType" = $ts))])? #[serde(default $(= $default)?)] $field: $ty,)*
            $($stroke)*
            /// Each row's color: a CSS color, a value through a colormap, or a conditional that
            /// picks between colors. Defaults to the theme's color for the mark.
            color: Option<$crate::Expr>,
            /// Whether each row is drawn and can be picked. Defaults to `true`.
            #[serde(default = "crate::scene::mark::yes")]
            visible: $crate::Expr,
            /// Each row's priority. It reads only data, not view state. Higher rows draw on top,
            /// keep their labels where labels overlap, and are dropped last when a large table is
            /// thinned.
            priority: Option<$crate::Expr>,
            /// Distinguishes two marks of the same table across scenes, and names the mark in hits.
            name: Option<$crate::Name>,
            /// Whether the pointer hovers, clicks, and picks rows. Defaults to on for vertices,
            /// edges, and plot traces, and off for geometry: areas, and lines along paths
            /// such as coasts, borders, and roads. Either way, the mark shows which rows are
            /// selected and hovered.
            pick: Option<bool>,
            /// Whether clicking a row selects it. Defaults to `true`.
            #[serde(default = "crate::scene::mark::on")]
            select: bool,
            /// Whether pressing and moving a row drags it instead of panning the camera. Drags are
            /// reported as [`Event::Drag`](crate::Event). Defaults to `false`.
            #[serde(default)]
            drag: bool,
            /// Each row's label: a text field, or label options.
            label: Option<$crate::Label>,
            /// A legend of the mark's colors: its title, or legend options.
            legend: Option<$crate::Legend>,
            /// How the mark looks: the scene's theme with these options changed, for this mark
            /// alone. It takes the groups marks read: `vertex`, `edge`, `line`, `area`, `text`,
            /// `focus`, `flow`, `dash`, `missing`, and `contrast`. `{ focus: { dim: 1 } }` keeps
            /// the mark at full opacity while rows of others are selected.
            theme: Option<Box<$crate::Theme>>,
        }

        impl Form {
            fn style(&self) -> $crate::scene::mark::Style {
                let (data, table) = self.of.names();
                $crate::scene::mark::Style {
                    local: matches!(self.of, $crate::scene::mark::TableRef::Local(_)),
                    data,
                    table,
                    color: self.color.clone(),
                    visible: self.visible.clone(),
                    priority: self.priority.clone(),
                    name: self.name.clone(),
                    interaction: $crate::scene::mark::Interaction { pick: self.pick, select: self.select, drag: self.drag },
                    label: self.label.clone(),
                    legend: self.legend.clone(),
                    theme: self.theme.clone(),
                }
            }
        }
    };
}

pub(crate) use mark;

/// Defaults for options of the JSON forms.
pub(crate) fn yes() -> Expr {
    true.into()
}

pub(crate) fn no() -> Expr {
    false.into()
}

pub(crate) fn still() -> Flow {
    Flow::of(0.0)
}

pub(crate) fn on() -> bool {
    true
}

pub(crate) fn zero() -> Expr {
    0.0.into()
}

/// Builder methods for the options every mark has.
macro_rules! style_methods {
    ($mark:ty) => {
        impl $mark {
            /// Sets each row's color: a [`Color`](crate::Color), a value through a colormap, or a
            /// conditional that picks between colors. Defaults to the theme's color for the mark.
            #[must_use]
            pub fn color(mut self, color: impl Into<$crate::Expr>) -> Self {
                self.style.color = Some(color.into());
                self
            }

            /// Sets whether each row is drawn and can be picked. Defaults to all rows.
            #[must_use]
            pub fn visible(mut self, visible: impl Into<$crate::Expr>) -> Self {
                self.style.visible = visible.into();
                self
            }

            /// Sets each row's priority. It reads only data, not view state. Higher rows draw on
            /// top, keep their labels where labels overlap, and are dropped last when a large table
            /// is thinned.
            #[must_use]
            pub fn priority(mut self, priority: impl Into<$crate::Expr>) -> Self {
                self.style.priority = Some(priority.into());
                self
            }

            /// Names the mark, to distinguish two marks of the same table across scenes and to
            /// identify the mark in hits.
            #[must_use]
            pub fn named(mut self, name: impl Into<$crate::Name>) -> Self {
                self.style.name = Some(name.into());
                self
            }

            /// Sets whether the pointer hovers, clicks, and picks rows. Defaults to on for
            /// vertices, edges, and plot traces, and off for geometry: areas, and lines
            /// along paths such as coasts, borders, and roads. Either way, the mark shows which
            /// rows are selected and hovered.
            #[must_use]
            pub fn pick(mut self, on: bool) -> Self {
                self.style.interaction.pick = Some(on);
                self
            }

            /// Sets whether clicking a row selects it. Defaults to on.
            #[must_use]
            pub fn select(mut self, on: bool) -> Self {
                self.style.interaction.select = on;
                self
            }

            /// Sets whether pressing and moving a row drags it instead of panning the camera.
            /// Defaults to off.
            #[must_use]
            pub fn drag(mut self, on: bool) -> Self {
                self.style.interaction.drag = on;
                self
            }

            /// Labels each row.
            #[must_use]
            pub fn label(mut self, label: $crate::Label) -> Self {
                self.style.label = Some(label);
                self
            }

            /// Draws a [`Legend`](crate::Legend) of the mark's colors: a title, or legend options.
            /// The color must map through a colormap (see [`Legend`](crate::Legend)).
            #[must_use]
            pub fn legend(mut self, legend: impl Into<$crate::Legend>) -> Self {
                self.style.legend = Some(legend.into());
                self
            }

            /// Sets how the mark looks, in place of the scene's [`Theme`](crate::Theme). The
            /// groups marks read apply: `vertex`, `edge`, `line`, `area`, `text`, `focus`,
            /// `flow`, `dash`, `missing`, and `contrast`. To change a few options, start from the
            /// scene's theme:
            ///
            /// ```
            /// # use latkit::{Areas, Theme};
            /// let mut land = Theme::dark();
            /// land.focus.dim = 1.0;
            /// let land = Areas::of("map", "land").theme(land);
            /// ```
            #[must_use]
            pub fn theme(mut self, theme: $crate::Theme) -> Self {
                self.style.theme = Some(Box::new(theme));
                self
            }
        }
    };
}

/// Builder methods for the stroke options of edges and lines.
macro_rules! stroke_methods {
    ($mark:ty) => {
        impl $mark {
            /// Sets each row's width in CSS pixels, unless given in [`units`](crate::units).
            #[must_use]
            pub fn width(mut self, width: impl Into<$crate::Size>) -> Self {
                self.stroke.width = Some(width.into());
                self
            }

            /// Sets whether each row is dashed, using the theme's dash period.
            #[must_use]
            pub fn dash(mut self, dash: impl Into<$crate::Expr>) -> Self {
                self.stroke.dash = dash.into();
                self
            }

            /// Sets the comets along each row: their speed per second, in the unit of the theme's
            /// [`flow`](crate::FlowTheme) lengths, or a [`Flow`](crate::Flow) that also gives each
            /// row's comets their own size. Negative speeds flow backward. 0 draws no comets. When
            /// the speed changes, comets continue from where they are.
            #[must_use]
            pub fn flow(mut self, flow: impl Into<$crate::Flow>) -> Self {
                self.stroke.flow = flow.into();
                self
            }

            /// Sets the markers along each row's path, such as a breaker's square or a
            /// transformer's symbol: at most four. See [`StrokeMarker`](crate::StrokeMarker).
            #[must_use]
            pub fn markers<M: Into<$crate::StrokeMarker>>(mut self, markers: impl IntoIterator<Item = M>) -> Self {
                self.stroke.markers = markers.into_iter().map(Into::into).collect();
                self
            }

            /// Sets where along each row's path its color goes from its first to its second, as
            /// fractions from 0 at the path's start to 1 at its end: it blends from `from` to `to`,
            /// and with both the same, changes sharply there. A row with no color of its own takes
            /// the colors of its two ends. Without this, a row blends from end to end.
            #[must_use]
            pub fn blend(mut self, from: impl Into<$crate::Expr>, to: impl Into<$crate::Expr>) -> Self {
                self.stroke.blend = Some([from.into(), to.into()]);
                self
            }
        }
    };
}

pub(crate) use {stroke_methods, style_methods};
