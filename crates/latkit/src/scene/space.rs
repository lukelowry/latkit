use schemars::JsonSchema;
use serde::{Deserialize, Deserializer};

use super::form::{preset_schema, presets};
use crate::Format;

/// The coordinate space of a scene's positions: a name, or `{ plane | earth | plot: options }`.
#[derive(Clone, PartialEq, Debug, Deserialize, JsonSchema)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
#[schemars(transform = preset_schema::<Space>)]
pub enum Space {
    /// Longitude and latitude in degrees, on a flat map or a globe.
    Earth(Earth),
    /// Plane units, with elevation. The camera can turn and tilt.
    Plane(Plane),
    /// The data's axis horizontally and values vertically.
    Plot(Plot),
}

presets!(Space {
    "plane" => Space::Plane(Plane::default()),
    "earth" => Space::Earth(Earth::default()),
    "plot" => Space::Plot(Plot::default()),
});

impl Default for Space {
    fn default() -> Space {
        Space::Plane(Plane::default())
    }
}

impl Space {
    /// Whether it is the earth on the globe.
    pub(crate) fn globe(&self) -> bool {
        matches!(self, Space::Earth(earth) if earth.projection == Projection::Globe)
    }
}

impl From<Earth> for Space {
    fn from(earth: Earth) -> Space {
        Space::Earth(earth)
    }
}

impl From<Plane> for Space {
    fn from(plane: Plane) -> Space {
        Space::Plane(plane)
    }
}

impl From<Plot> for Space {
    fn from(plot: Plot) -> Space {
        Space::Plot(plot)
    }
}

/// The earth: positions are longitude and latitude in degrees. The ground uses the theme's `earth`
/// colors.
///
/// A flat map shows the world once. Its ground ends at the antimeridian and at Web Mercator's
/// latitude limit, and the background shows past it. The camera's center stays on the world, so
/// the world's edge can come as far as the middle of the view. On a globe, longitude wraps.
/// Gestures zoom out until the world, or the globe, spans a third of the view's shorter side.
#[derive(Clone, PartialEq, Debug, Deserialize, JsonSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Earth {
    /// A flat web mercator map (`mercator`) or a globe (`globe`). Defaults to `mercator`.
    /// Switching it compiles, decodes, and fades nothing.
    pub projection: Projection,
    /// The grid of longitude and latitude on the ground. Defaults to lines.
    pub grid: Grid,
    /// Lights the earth by the sun's position this many seconds after the Unix epoch, plus the
    /// view's axis coordinate when it has one. The night side darkens the ground and everything on
    /// it, down to the theme's `earth.night` brightness. The sun moves in steps of 4 seconds, too
    /// small to see. When unset, the earth is lit evenly.
    pub daylight: Option<f64>,
    /// Whether air glows around the globe, in the theme's `earth.atmosphere` color, brighter on the
    /// day side. Defaults to `false`.
    pub atmosphere: bool,
}

/// How the earth is projected.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Projection {
    /// Web mercator.
    #[default]
    Mercator,
    /// A sphere.
    Globe,
}

impl Earth {
    /// Sets the projection: a flat map or a globe.
    #[must_use]
    pub fn projection(mut self, projection: Projection) -> Earth {
        self.projection = projection;
        self
    }

    /// Lights the earth by the sun's position `seconds` after the Unix epoch, plus the view's axis
    /// coordinate.
    #[must_use]
    pub fn daylight(mut self, seconds: f64) -> Earth {
        self.daylight = Some(seconds);
        self
    }

    /// Sets whether air glows around the globe.
    #[must_use]
    pub fn atmosphere(mut self, on: bool) -> Earth {
        self.atmosphere = on;
        self
    }

    /// Sets the grid of longitude and latitude on the ground.
    #[must_use]
    pub fn grid(mut self, grid: Grid) -> Earth {
        self.grid = grid;
        self
    }
}

/// The unit direction toward the sun `seconds` after the Unix epoch, in earth-fixed coordinates: x
/// toward 0° longitude on the equator, y toward 90° east, z toward the north pole. Uses the
/// low-precision formulas of the Astronomical Almanac, accurate to about a hundredth of a degree.
pub(crate) fn sun(seconds: f64) -> [f64; 3] {
    // Days since noon UTC, January 1, 2000.
    let n = seconds / 86_400.0 - 10_957.5;
    let mean = (280.460 + 0.985_647_4 * n).rem_euclid(360.0);
    let anomaly = (357.528 + 0.985_600_3 * n).rem_euclid(360.0).to_radians();
    let ecliptic = (mean + 1.915 * anomaly.sin() + 0.020 * (2.0 * anomaly).sin()).to_radians();
    let tilt = (23.439 - 0.000_000_4 * n).to_radians();
    let ascension = (tilt.cos() * ecliptic.sin()).atan2(ecliptic.cos());
    let declination = (tilt.sin() * ecliptic.sin()).asin();
    let sidereal = (280.460_618_37 + 360.985_647_366_29 * n).rem_euclid(360.0).to_radians();
    let longitude = ascension - sidereal;
    [declination.cos() * longitude.cos(), declination.cos() * longitude.sin(), declination.sin()]
}

impl Default for Earth {
    /// A web mercator map with a grid of lines, lit evenly, without atmosphere.
    fn default() -> Earth {
        Earth { projection: Projection::Mercator, grid: Grid::lines(), daylight: None, atmosphere: false }
    }
}

/// A plane: positions are in plane units.
#[derive(Clone, PartialEq, Debug, Deserialize, JsonSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Plane {
    /// The grid on the ground under the marks. Defaults to lines.
    pub grid: Grid,
    /// Which way y grows on screen with the camera's bearing at 0. Defaults to `up`. `down` suits
    /// positions drafted on a screen or a page, which then need no flipping.
    pub y: Vertical,
}

impl Default for Plane {
    fn default() -> Plane {
        Plane { grid: Grid::lines(), y: Vertical::Up }
    }
}

/// Which way a plane's y grows on screen.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Vertical {
    /// Toward the top, as on a graph.
    #[default]
    Up,
    /// Toward the bottom, as on a screen or a page.
    Down,
}

/// The grid on the ground of a plane or the earth, under the marks: `"off"`, `"lines"`, `"dots"`,
/// or `{ lines | dots: { step } }`. It draws in the theme's `grid` look.
///
/// Lines lie at multiples of a step, in position units (degrees of longitude and latitude on the
/// earth). The camera's zoom alone picks the step: the finest that keeps lines the theme's
/// `grid.spacing` apart on screen, of `step` doubled, or on the earth of 90° halved, none finer
/// than `step`. Each step is twice the one before, so a finer step fades in between the lines of
/// the coarser. Turning or tilting the view moves no line, and lines run on to the horizon.
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
#[schemars(transform = preset_schema::<Grid>)]
pub enum Grid {
    /// No grid.
    Off,
    /// Lines along both axes.
    Lines {
        /// No step between lines is finer. Defaults to 10 on a plane and to 0.01° on the earth.
        step: Option<f64>,
    },
    /// Dots where lines would cross.
    Dots {
        /// No step between dots is finer. Defaults to 10 on a plane and to 0.01° on the earth.
        step: Option<f64>,
    },
}

presets!(Grid { "off" => Grid::Off, "lines" => Grid::lines(), "dots" => Grid::dots() });

impl Grid {
    /// Lines at the space's own finest step.
    pub fn lines() -> Grid {
        Grid::Lines { step: None }
    }

    /// Dots at the space's own finest step.
    pub fn dots() -> Grid {
        Grid::Dots { step: None }
    }

    /// This grid with no step finer than `step`, in position units.
    #[must_use]
    pub fn step(self, step: f64) -> Grid {
        match self {
            Grid::Off => Grid::Off,
            Grid::Lines { .. } => Grid::Lines { step: Some(step) },
            Grid::Dots { .. } => Grid::Dots { step: Some(step) },
        }
    }
}

/// A plot: x is the data's axis, y the values.
#[derive(Clone, PartialEq, Debug, Deserialize, JsonSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Plot {
    /// The horizontal axis.
    pub x: Axis,
    /// The vertical axis.
    pub y: Axis,
    /// Whether marks draw ahead of the view's axis coordinate, to its right. Defaults to `true`.
    /// With `false` they draw only up to it, so a playhead that moves across the plot draws them in
    /// from the left. Lines that trace `[x, y]` draw only their samples up to it.
    pub ahead: bool,
}

impl Default for Plot {
    fn default() -> Plot {
        Plot { x: Axis::default(), y: Axis::default(), ahead: true }
    }
}

/// A plot axis.
#[derive(Clone, PartialEq, Debug, Deserialize, JsonSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Axis {
    /// The axis title.
    pub label: Option<String>,
    /// Whether grid lines cross the plot at the ticks. Defaults to `true`.
    pub grid: bool,
    /// Whether the axis is hidden. Defaults to `false`.
    pub hidden: bool,
    /// Tick positions, each a value or `[value, label]`. A tick without a label shows its value.
    /// When unset, ticks fall at round values.
    #[serde(deserialize_with = "ticks")]
    #[schemars(with = "Option<Vec<Tick>>")]
    pub ticks: Ticks,
    /// How tick values are formatted. Defaults to `auto`.
    pub format: Format,
    /// Decimal places of fixed values, or of the significand in scientific and engineering formats.
    /// At most 15. When unset, as many as the tick step needs.
    #[schemars(range(max = 15))]
    pub precision: Option<u8>,
    /// Text written after the last tick's value, such as `" s"` or `"%"`, so the axis needs no
    /// title.
    pub unit: Option<String>,
    /// The least range a fit shows on the axis, centered on what it fits, so a steady signal draws
    /// flat instead of filling the plot with its noise: `0.1` shows a steady `1.0` as `0.95` to
    /// `1.05`. When unset, a fit shows what it fits.
    #[schemars(range(min = 0))]
    pub min_span: Option<f64>,
}

/// A tick in JSON: a value, or `[value, label]`.
#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
enum Tick {
    At(f64),
    Labeled(f64, Option<String>),
}

/// An axis's ticks: each a value and an optional label, which replaces the value as the tick's
/// text.
type Ticks = Option<Vec<(f64, Option<String>)>>;

fn ticks<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Ticks, D::Error> {
    let ticks = Option::<Vec<Tick>>::deserialize(deserializer)?;
    Ok(ticks.map(|ticks| {
        ticks
            .into_iter()
            .map(|tick| match tick {
                Tick::At(v) => (v, None),
                Tick::Labeled(v, label) => (v, label),
            })
            .collect()
    }))
}

impl Default for Axis {
    fn default() -> Axis {
        Axis {
            label: None,
            grid: true,
            hidden: false,
            ticks: None,
            format: Format::Auto,
            precision: None,
            unit: None,
            min_span: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::sun;

    #[test]
    fn sun_position_matches_the_almanac() {
        // Noon UTC at the 2026 June solstice: the sun is over the Tropic of Cancer, near the prime
        // meridian.
        let [x, y, z] = sun(1_782_043_200.0);
        let (declination, longitude) = (z.asin().to_degrees(), y.atan2(x).to_degrees());
        assert!((declination - 23.44).abs() < 0.05, "{declination}");
        assert!(longitude.abs() < 1.0, "{longitude}");
        // Six hours later, it is a quarter turn west.
        let [x, y, _] = sun(1_782_043_200.0 + 6.0 * 3600.0);
        assert!((y.atan2(x).to_degrees() + 90.0).abs() < 1.5);
    }
}
