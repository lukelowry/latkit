//! Scenes: plain data that describes what a view draws. Each mark names a dataset, and the view
//! draws it from the sources it is given.

pub(crate) mod areas;
pub(crate) mod compile;
mod controls;
mod edges;
mod flow;
mod form;
mod glow;
mod guide;
mod label;
mod layout;
pub(crate) mod lines;
pub(crate) mod mark;
mod marker;
pub(crate) mod path;
mod space;
mod tables;
#[cfg(test)]
mod tests;
mod theme;
mod vertices;

use std::time::Duration;

pub use areas::Areas;
pub(crate) use controls::Control;
pub use controls::{Action, Controls, Gestures, Motion, Reach};
pub use edges::{Edges, Meet};
pub use flow::Flow;
pub(crate) use form::seconds;
pub use glow::Glow;
pub use guide::{Legend, Place, Title};
pub use label::Label;
pub use layout::{Direction, Interpolation, Layered, Layout, Route, Stress};
pub use lines::{Fill, Lines, Trace};
pub use mark::Mark;
pub use marker::{Marker, Shape, StrokeMarker};
pub(crate) use space::sun;
pub use space::{Axis, Earth, Grid, Plane, Plot, Projection, Space, Vertical};
pub use theme::{
    AreaTheme, Converge, EarthTheme, EdgeTheme, FlowTheme, FocusTheme, GridTheme, LineTheme, Parallel, PlotTheme,
    TextTheme, Theme, VertexTheme,
};
pub use vertices::Vertices;

use self::mark::MarkKind;
use crate::{Error, Path, Result, Snapshot, Source, Step};

/// A space and its marks, in drawing order. A scene also sets layout, style, and input controls.
///
/// JSON uses camelCase field names. A mark draws a local table such as `{"vertices": "Bus"}`
/// or a table in a named dataset, such as `{"vertices": ["grid", "Bus"]}`. A view ignores invalid options and lists
/// them in [`failures`](crate::View::failures).
///
/// ```
/// # use latkit::{Colormap, Edges, Earth, Projection, Scene, Vertices, field};
/// let voltage = field("vm").colormap(Colormap::BALANCE).domain(0.95..=1.05);
/// let buses = Vertices::of("grid", "Bus").position(field("lon"), field("lat")).color(voltage);
/// let scene = Scene::new(Earth::default().projection(Projection::Globe))
///     .draw(Edges::of("grid", "Branch").ends("from", "to"))
///     .draw(buses.legend("Bus voltage"))
///     .title("Voltage");
/// ```
#[derive(Clone, PartialEq, Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
pub struct Scene {
    /// The coordinate space for mark positions.
    pub(crate) space: Space,
    /// Static tables owned by this scene. A mark draws one by its bare table name.
    #[serde(default)]
    #[schemars(schema_with = "tables::schema", default)]
    pub(crate) tables: tables::Tables,
    /// The snapshot bound for this view. Only scene and source changes can replace it.
    #[serde(skip)]
    #[schemars(skip)]
    pub(crate) local: Option<Snapshot>,
    /// Marks in drawing order, from back to front.
    #[serde(default)]
    pub(crate) marks: Vec<Mark>,
    /// Layout for vertices without positions on a plane or the earth. Defaults to `none`.
    #[serde(default)]
    pub(crate) layout: Layout,
    /// Default colors and sizes, and the look of text, focus, and each space. Defaults to `dark`.
    /// A mark's own `theme` changes it for that mark.
    #[serde(default)]
    pub(crate) theme: Theme,
    /// How the view responds to the pointer and keyboard.
    #[serde(default)]
    pub(crate) controls: Controls,
    /// Animation duration in seconds for scene and data changes. Defaults to 0.3. Use 0 to disable.
    #[serde(default = "ease", deserialize_with = "form::seconds")]
    #[schemars(with = "f64")]
    pub(crate) ease: Duration,
    /// Title text or title options.
    #[serde(default)]
    pub(crate) title: Option<Title>,
    /// Why options read from JSON were left out, each at its path.
    #[serde(skip)]
    #[schemars(skip)]
    pub(crate) unread: Vec<Error>,
}

/// Reads a scene, leaving out each option it can't read and keeping why. Fails only when the scene
/// isn't an object, or its space, its marks, or a mark's dataset and table can't be read.
impl<'de> serde::Deserialize<'de> for Scene {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Scene, D::Error> {
        use serde_json::{Value, json};
        let (form, tables) = tables::read(deserializer)?;
        let read = |over: &Value| {
            let mut form = form.clone();
            let view_wide = mark_themes(&mut form, over);
            crate::json::lenient::<Strict, D::Error>(form, option).map(|(Strict(scene), mut unread)| {
                unread.splice(0..0, view_wide);
                (scene, unread)
            })
        };
        let over = match form.get("theme") {
            Some(Value::String(name)) => json!({ "base": name }),
            Some(options @ Value::Object(_)) => options.clone(),
            _ => json!({}),
        };
        let (mut scene, mut unread) = read(&over)?;
        // A scene theme it can't read is left out, and the scene draws with the default. So do its
        // marks, each with its own options, rather than lose them to the scene's error.
        let theme = |error: &Error| match error {
            Error::Invalid { path, .. } => matches!(path.0.as_slice(), [Step::Name(n)] if n.as_str() == "theme"),
            _ => false,
        };
        if unread.iter().any(theme) {
            (scene, unread) = read(&json!({}))?;
        }
        scene.tables = tables;
        if scene.marks.iter().any(|m| m.style().local) {
            scene.tables.declare();
        }
        scene.unread = unread;
        Ok(scene)
    }
}

/// Makes the options of each mark's theme in the scene's JSON `form` change the theme options
/// `scene`, as they read: merged over them, unless they name a base theme of their own. Leaves out
/// each option that applies to the whole view, and returns why.
fn mark_themes(form: &mut serde_json::Value, scene: &serde_json::Value) -> Vec<Error> {
    use serde_json::Value;
    let mut failures = Vec::new();
    let Some(marks) = form.get_mut("marks").and_then(Value::as_array_mut) else { return failures };
    for (i, mark) in marks.iter_mut().enumerate() {
        let Some(Value::Object(options)) = mark.get_mut("theme") else { continue };
        for group in theme::VIEW {
            if options.shift_remove(group).is_some() {
                let reason = "only the scene's theme sets this, which applies to the whole view";
                failures.push(Error::invalid(reason).at(group).at("theme").at(i).at("marks"));
            }
        }
        if !options.contains_key("base") {
            let mut merged = scene.clone();
            theme::over(&mut merged, Value::Object(std::mem::take(options)));
            mark["theme"] = merged;
        }
    }
    failures
}

/// A scene read as serde derives it, failing on the first option it can't read.
struct Strict(Scene);

impl<'de> serde::Deserialize<'de> for Strict {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Strict, D::Error> {
        Scene::deserialize(deserializer).map(Strict)
    }
}

/// The option to leave out of a scene for an error at `path`: the path cut short at the option it
/// lies in. `None` when the scene can't be read without that part: its space, its marks, a mark, or
/// a mark's dataset and table.
fn option(path: &Path) -> Option<Path> {
    let steps = &path.0;
    let name = |i: usize| match steps.get(i) {
        Some(Step::Name(name)) => Some(name.as_str()),
        _ => None,
    };
    let (least, most) = match name(0)? {
        "marks" if name(2).is_some_and(|key| MarkKind::ALL.iter().any(|kind| kind.name() == key)) => return None,
        "marks" => (3, if matches!(name(2), Some("label" | "legend")) { 4 } else { 3 }),
        "space" => (3, if name(1) == Some("plot") { 4 } else { 3 }),
        "theme" | "layout" => (1, 3),
        "title" | "controls" => (1, 2),
        _ => (1, 1),
    };
    (steps.len() >= least).then(|| Path(steps[..steps.len().min(most)].to_vec()))
}

/// Resets the comet spacing and length of `theme` to the default's when they use two units, and
/// returns why.
fn comets_alike(theme: &mut Theme) -> Option<Error> {
    let flow = &mut theme.flow;
    if flow.spacing.alike(flow.length) {
        return None;
    }
    let base = Theme::dark().flow;
    (flow.spacing, flow.length) = (base.spacing, base.length);
    let reason = "comet spacing and length must use the same unit, which each row's flow also uses";
    Some(Error::invalid(reason).at("length").at("flow"))
}

/// The default ease duration.
fn ease() -> Duration {
    Duration::from_millis(300)
}

impl Scene {
    /// An empty scene in `space`.
    pub fn new(space: impl Into<Space>) -> Scene {
        Scene {
            space: space.into(),
            tables: tables::Tables::default(),
            local: None,
            marks: Vec::new(),
            layout: Layout::None,
            theme: Theme::default(),
            controls: Controls::default(),
            ease: ease(),
            title: None,
            unread: Vec::new(),
        }
    }

    /// Adds a local table. Its references may target any table declared in this scene.
    ///
    /// ```
    /// use latkit::{Plane, Scene, Table, Vertices, field};
    ///
    /// let scene = Scene::new(Plane::default())
    ///     .table(Table::columns("Bus").field("x", vec![0., 50.]).field("y", vec![0., 0.]))
    ///     .draw(Vertices::local("Bus").position(field("x"), field("y")));
    /// assert!(scene.failures(&[])?.is_empty());
    /// # Ok::<(), latkit::Error>(())
    /// ```
    #[must_use]
    pub fn table(mut self, table: crate::Table) -> Scene {
        self.tables.push(table);
        self.local = None;
        self
    }

    /// Adds `mark`, drawn over the marks added before it.
    #[must_use]
    pub fn draw(mut self, mark: impl Into<Mark>) -> Scene {
        let mark = mark.into();
        if mark.style().local {
            self.tables.declare();
        }
        self.marks.push(mark);
        self
    }

    /// Sets the layout that places vertex rows without a position, on a plane or the earth.
    #[must_use]
    pub fn layout(mut self, layout: impl Into<Layout>) -> Scene {
        self.layout = layout.into();
        self
    }

    /// What the scene's marks compile against: its theme, space, and layout, and whether its plot
    /// traces fields across it.
    pub(crate) fn mark_context(&self) -> mark::Context<'_> {
        mark::Context { theme: &self.theme, space: &self.space, layout: &self.layout, traces_x: self.traces_x() }
    }

    /// Whether the scene is a plot whose lines trace a field across it, `[x, y]`, so its x axis
    /// shows that field's values and not the axis coordinate.
    pub(crate) fn traces_x(&self) -> bool {
        matches!(self.space, Space::Plot(_)) && self.marks.iter().any(Mark::traces_x)
    }

    /// Sets the theme.
    #[must_use]
    pub fn theme(mut self, theme: Theme) -> Scene {
        self.theme = theme;
        self
    }

    /// Sets how the view responds to the pointer and keyboard.
    #[must_use]
    pub fn controls(mut self, controls: Controls) -> Scene {
        self.controls = controls;
        self
    }

    /// Sets how long scene and data changes take to animate. Zero applies them at once. Defaults to
    /// 0.3 s.
    #[must_use]
    pub fn ease(mut self, over: Duration) -> Scene {
        self.ease = over;
        self
    }

    /// Sets the [`Title`]: its text, or title options.
    #[must_use]
    pub fn title(mut self, title: impl Into<Title>) -> Scene {
        self.title = Some(title.into());
        self
    }

    /// The scene's space.
    pub fn space(&self) -> &Space {
        &self.space
    }

    /// What a view drawing this scene from `sources` lists in its
    /// [`failures`](crate::View::failures), found without a GPU, and each mark whose dataset no
    /// source provides. A mark of a dataset from [`Source::Tiles`] is checked as its tiles arrive,
    /// so it is left out. Returns an error for invalid scene-local tables or duplicate source names.
    pub fn failures(&self, sources: &[Source]) -> Result<Vec<Error>> {
        Source::check_names(sources)?;
        let mut scene = self.clone();
        scene.bind_tables(sources, &[])?;
        let mut failures = std::mem::take(&mut scene.unread);
        failures.extend(scene.sanitize());
        let snapshots: Vec<Snapshot> = sources
            .iter()
            .filter_map(|source| match source {
                Source::Data(data) => Some(data.snapshot()),
                Source::Snapshot(snapshot) => Some(snapshot.clone()),
                Source::Tiles(_) => None,
            })
            .chain(scene.local.iter().cloned())
            .collect();
        let context = scene.mark_context();
        for (i, mark) in scene.marks.iter().enumerate() {
            let at = |error: Error| error.at(i).at("marks");
            let style = mark.style();
            if scene.twin(i) {
                failures.push(at(twin()));
                continue;
            }
            if sources.iter().any(|s| matches!(s, Source::Tiles(t) if *t.name() == style.data)) {
                continue;
            }
            let Some(dataset) = snapshots.iter().find(|d| *d.name() == style.data) else {
                let reason = format!("no source provides dataset '{}'", style.data);
                failures.push(at(Error::invalid(reason).at(mark.kind().name())));
                continue;
            };
            if let Some(error) = mark.absent_from(dataset) {
                failures.push(at(error));
                continue;
            }
            match compile::compile(mark, &snapshots, context) {
                Ok(Some(compiled)) => failures.extend(compiled.failures.into_iter().map(at)),
                Ok(None) => {}
                Err(error) => failures.push(at(error)),
            }
        }
        Ok(failures)
    }

    /// Resets each option the scene can't use to its default, and returns why, each at its path: a
    /// plot's layout, a glow out of range or one its mark cannot draw, comet lengths in two units,
    /// and legends without a colormap to show.
    pub(crate) fn sanitize(&mut self) -> Vec<Error> {
        let mut failures = Vec::new();
        if matches!(self.space, Space::Plot(_)) && self.layout != Layout::None {
            self.layout = Layout::None;
            failures.push(Error::invalid("a plot cannot have a layout").at("layout"));
        }
        if let Some(failure) = comets_alike(&mut self.theme) {
            failures.push(failure.at("theme"));
        }
        let fps = &mut self.controls.fps;
        if !(fps.is_finite() && *fps > 0.0) {
            *fps = crate::Controls::default().fps;
            failures.push(Error::invalid("frames a second must be a positive number").at("fps").at("controls"));
        }
        for (i, mark) in self.marks.iter_mut().enumerate() {
            if let Some(failure) = mark.sanitize_glow() {
                failures.push(failure.at(i).at("marks"));
            }
            let style = mark.style_mut();
            if let Some(failure) = style.theme.as_deref_mut().and_then(comets_alike) {
                failures.push(failure.at("theme").at(i).at("marks"));
            }
            if style.legend.is_some() && style.color.as_ref().and_then(crate::Expr::colormap_of).is_none() {
                style.legend = None;
                let reason = "a legend needs a color mapped through a colormap";
                failures.push(Error::invalid(reason).at("legend").at(i).at("marks"));
            }
        }
        failures
    }

    /// Whether mark `i` has the key of an earlier mark: the same kind, table, and name. Views can't
    /// tell the two apart across scenes, so it draws nothing.
    pub(crate) fn twin(&self, i: usize) -> bool {
        let key = self.marks[i].key();
        self.marks[..i].iter().any(|m| m.key() == key)
    }
}

/// Why a [twin](Scene::twin) mark draws nothing.
pub(crate) fn twin() -> Error {
    Error::invalid("draws the same table as an earlier mark of its kind. Give one a `name`.")
}
