use std::f64::consts::{PI, TAU};

use glam::{DMat4, DVec3, DVec4};

use crate::geo::mercator::{self, MAX_LATITUDE, latitude};
use crate::gpu::shaders as wgsl;
use crate::{Reach, Space};

/// Where a view looks.
#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum Camera {
    /// A camera over the earth or a plane: the point on the ground it looks at and turns about, its
    /// zoom, its tilt, and its rotation.
    Map {
        /// The point on the ground in the middle of the view: longitude and latitude in degrees on
        /// the earth, x and y on a plane.
        center: [f64; 2],
        /// How large the ground at the center draws: the web mercator zoom level on the earth, and
        /// elsewhere log₂ of CSS pixels per unit.
        zoom: f64,
        /// Tilt in degrees from looking straight down, up to 75. Looking
        /// straight down, elevation only decides which rows show on top, and each row draws over
        /// its ground position. Rows rise into view over the first 10° of tilt.
        pitch: f64,
        /// Degrees clockwise from north, or from up on a plane.
        bearing: f64,
    },
    /// A plot camera: the x range shown, the value range, or `None` to fit the values in view, and
    /// how the x range follows the view's axis coordinate.
    Plot {
        /// The x-axis range shown.
        x: [f64; 2],
        /// The value range shown, or `None` to fit the values in view.
        y: Option<[f64; 2]>,
        /// How the x range follows the view's axis coordinate, as a playhead moves it. `None`
        /// leaves the range where it is. Zooming keeps following, at the new width. Panning along
        /// x stops it. A plot whose lines trace `[x, y]` shows a field across it, so its range
        /// stays where it is.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        follow: Option<Follow>,
    },
}

/// How a plot's x range follows the view's axis coordinate.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Follow {
    /// The range keeps its width and ends at the coordinate: the last of a recording, as it grows.
    Trail,
    /// The range keeps its start and ends at the coordinate, so it holds ever more.
    Grow,
    /// The range keeps its width and moves a whole width at a time, to the page that holds the
    /// coordinate.
    Page,
    /// The range keeps its width, centered on the coordinate.
    Center,
}

/// Vertical field of view in radians, chosen so the camera stands 1.5 view heights from its center.
const FOV: f64 = 0.643_501_108_793_284_4;
pub(crate) const MAX_PITCH: f64 = 75.0;
/// Degrees of pitch over which rows rise into view. Looking straight down, elevation sets only
/// depth.
const PARALLAX_PITCH: f64 = 10.0;

/// How much of its elevation a row appears raised by at `pitch`: 0 looking straight down, easing to
/// 1 at [`PARALLAX_PITCH`].
fn parallax(pitch: f64) -> f64 {
    let t = (pitch / PARALLAX_PITCH).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
const MAX_ZOOM: f64 = 24.0;
/// The least a ray under a screen point dips toward the ground, as the sine of its angle below
/// level. A ray that runs flatter, toward the horizon or above it, meets the ground as one dipping
/// this much would, so no drag reaches for ground far out of sight.
const DIP: f64 = 0.1;
/// How far before a limit a gesture starts to slow: zoom levels, and CSS pixels of pan.
const SLOW_ZOOM: f64 = 0.5;
const SLOW_PAN: f64 = 64.0;

/// The closest zoom a fit frames in `space`: the earth at a neighborhood's scale. A plane has no
/// natural scale.
fn closest_fit(space: &Space) -> Option<f64> {
    match space {
        Space::Earth(_) => Some(16.0),
        Space::Plane(_) | Space::Plot(_) => None,
    }
}

/// CSS pixels per unit of position at `zoom`: per degree of longitude on the earth, otherwise per
/// unit.
fn pixels_per_unit(space: &Space, zoom: f64) -> f64 {
    match space {
        Space::Earth(_) => 256.0 * zoom.exp2() / 360.0,
        _ => zoom.exp2(),
    }
}

/// A rectangle of the view in CSS pixels: left, top, right, bottom.
pub(crate) type Area = [f64; 4];

/// The box fits have framed: the last fit to everything, grown by any rows fitted since. It
/// narrows the camera's [`Limits`].
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Bounds {
    pub(crate) min: [f64; 3],
    pub(crate) max: [f64; 3],
    /// The lowest and highest zoom of those fits.
    pub(crate) zoom: [f64; 2],
}

impl Bounds {
    /// The union of both bounds.
    pub(crate) fn with(self, other: Bounds) -> Bounds {
        Bounds {
            min: std::array::from_fn(|k| self.min[k].min(other.min[k])),
            max: std::array::from_fn(|k| self.max[k].max(other.max[k])),
            zoom: [self.zoom[0].min(other.zoom[0]), self.zoom[1].max(other.zoom[1])],
        }
    }
}

/// What a gesture moves a camera by, about a point on screen: CSS pixels of pan, degrees of bearing
/// and pitch, and levels of zoom.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(crate) struct Move {
    pub(crate) pan: [f64; 2],
    pub(crate) turn: [f64; 2],
    pub(crate) zoom: f64,
}

/// How far gestures take a map camera: its zoom range, and the range its center stays in along x
/// and y. The space sets the limits and fits narrow them. A camera that is set, flown, or fitted
/// goes where it is told.
///
/// The earth zooms out until it spans a third of the shorter side of the area the camera frames:
/// the world's width on a flat map, and the globe's on a globe. A flat map is one world, so its
/// center stays on it, and the world's edge can come as far as the middle of the view. A globe's
/// longitude wraps. A plane and a plot set no limits. Fits narrow the limits as far as the scene's
/// [`Reach`] says: the zoom to so many levels out past the widest fit and in past the closest, and
/// the center to so many box sizes from the framed box, or as many half views at the widest fit's
/// zoom for a smaller box.
///
/// A gesture slows into a limit and never passes it. A camera already past one moves back freely
/// and no farther out, so a view that changes size, or a camera set past a limit, stays where it is.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Limits {
    /// The lowest and highest zoom.
    pub(crate) zoom: [f64; 2],
    /// The least and greatest center along x and y, infinite where nothing bounds it.
    center: [[f64; 2]; 2],
}

impl Limits {
    /// No limits but the zoom levels a camera can hold.
    pub(crate) const NONE: Limits =
        Limits { zoom: [-MAX_ZOOM, MAX_ZOOM], center: [[f64::NEG_INFINITY, f64::INFINITY]; 2] };

    /// The limits of a camera looking at `space` that frames an area of `room` CSS pixels, narrowed
    /// by the box fits `framed` as far as `reach` says. Without `room`, as before a view's first
    /// frame, the earth zooms out as far as any camera.
    pub(crate) fn new(space: &Space, room: Option<[f64; 2]>, framed: Option<Bounds>, reach: Reach) -> Limits {
        let projection = match space {
            Space::Earth(earth) => Some(earth.projection),
            _ => None,
        };
        // The world is 256 * 2^zoom CSS pixels across, and the globe 1/π of that.
        let across = projection.map(|projection| if projection == crate::Projection::Globe { PI } else { 1.0 });
        let least = across.zip(room).map_or(-MAX_ZOOM, |(across, [w, h])| (w.min(h) / 3.0 * across / 256.0).log2());
        let (mut low, mut high) = (least.max(-MAX_ZOOM), MAX_ZOOM);
        let mut center = Limits::NONE.center;
        if projection == Some(crate::Projection::Mercator) {
            center = [[-180.0, 180.0], [-MAX_LATITUDE, MAX_LATITUDE]];
        }
        if let Some(framed) = framed {
            low = reach.zoom_out.map_or(low, |levels| low.max(framed.zoom[0] - levels.max(0.0)));
            high = reach.zoom_in.map_or(high, |levels| high.min(framed.zoom[1] + levels.max(0.0)));
            // The center strays the larger of the box's size and half the view's span at the widest
            // fit's zoom, as many times over as the reach says.
            if let Some(pan) = reach.pan {
                let view = room.map_or(0.0, |[w, h]| 0.5 * w.max(h) / pixels_per_unit(space, framed.zoom[0]));
                let size = (0..2).map(|k| framed.max[k] - framed.min[k]).fold(view, f64::max).max(1e-9);
                let stray = pan.max(0.0) * size;
                for (k, [lo, hi]) in center.iter_mut().enumerate() {
                    *hi = hi.min(framed.max[k] + stray);
                    *lo = lo.max(framed.min[k] - stray).min(*hi);
                }
            }
        }
        Limits { zoom: [low, high.max(low)], center }
    }

    /// The zoom `levels` in from `zoom`, slowed into the zoom range.
    fn zoomed(&self, zoom: f64, levels: f64) -> f64 {
        slowed(zoom, zoom + levels, self.zoom, SLOW_ZOOM)
    }

    /// The center a move from `from` to `to` reaches, slowed into its range over the last `margin`
    /// units of position.
    fn centered(&self, from: [f64; 2], to: [f64; 2], margin: f64) -> [f64; 2] {
        std::array::from_fn(|k| slowed(from[k], to[k], self.center[k], margin))
    }
}

/// Where a move from `from` toward `to` ends within `lo..hi`. Over the last `margin` before an end
/// it covers ever less ground: each step takes the share of the margin still ahead, so it nears the
/// end and never passes it. Starting past an end, it moves back freely and no farther out.
fn slowed(from: f64, to: f64, [lo, hi]: [f64; 2], margin: f64) -> f64 {
    let (end, way) = if to > from { (hi, 1.0) } else { (lo, -1.0) };
    let (left, step) = ((end - from) * way, (to - from) * way);
    let free = (left - margin).max(0.0);
    if step <= free {
        to
    } else if left <= 0.0 {
        from
    } else {
        end - way * left.min(margin) * (-(step - free) / margin.max(f64::MIN_POSITIVE)).exp()
    }
}

impl Camera {
    /// The camera a view of `space` starts with.
    pub(crate) fn default_for(space: &Space) -> Camera {
        match space {
            Space::Earth(_) => Camera::Map { center: [0.0, 20.0], zoom: 1.5, pitch: 0.0, bearing: 0.0 },
            Space::Plane(_) => Camera::Map { center: [0.0; 2], zoom: 0.0, pitch: 0.0, bearing: 0.0 },
            Space::Plot(_) => Camera::Plot { x: [0.0, 1.0], y: None, follow: None },
        }
    }

    /// Whether this camera can look at `space`.
    pub fn fits(&self, space: &Space) -> bool {
        matches!(
            (self, space),
            (Camera::Map { .. }, Space::Earth(_) | Space::Plane(_)) | (Camera::Plot { .. }, Space::Plot(_))
        )
    }

    /// The camera a fraction `t` (0 to 1) of the way from `self` to `to`, as a view of `space`
    /// flies between them. Bearing, and longitude on the globe, turn the short way. A flat map is
    /// one world, so its longitude never crosses the antimeridian. Returns `to` if the cameras are
    /// of different kinds. Use it in scripts that move the camera over time.
    #[must_use]
    pub fn ease(&self, to: &Camera, t: f64, space: &Space) -> Camera {
        let globe = matches!(space, Space::Earth(earth) if earth.projection == crate::Projection::Globe);
        let lerp = |a: f64, b: f64| a + (b - a) * t;
        let turn = |a: f64, b: f64, full: f64| a + ((b - a + full * 1.5).rem_euclid(full) - full * 0.5) * t;
        match (self, to) {
            (
                Camera::Map { center: c0, zoom: z0, pitch: p0, bearing: b0 },
                Camera::Map { center: c1, zoom: z1, pitch: p1, bearing: b1 },
            ) => Camera::Map {
                center: [if globe { turn(c0[0], c1[0], 360.0) } else { lerp(c0[0], c1[0]) }, lerp(c0[1], c1[1])],
                zoom: lerp(*z0, *z1),
                pitch: lerp(*p0, *p1),
                bearing: turn(*b0, *b1, 360.0),
            },
            (Camera::Plot { x: x0, y: y0, .. }, Camera::Plot { x: x1, y: y1, follow }) => Camera::Plot {
                x: [lerp(x0[0], x1[0]), lerp(x0[1], x1[1])],
                y: match (y0, y1) {
                    (Some(a), Some(b)) => Some([lerp(a[0], b[0]), lerp(a[1], b[1])]),
                    _ => *y1,
                },
                follow: *follow,
            },
            _ => *to,
        }
    }

    /// This camera with its x range where it [follows](Follow) axis coordinate `at` to. A camera
    /// that follows nothing is returned as it is, as is any camera while `at` is not finite.
    #[must_use]
    pub fn following(self, at: f64) -> Camera {
        let Camera::Plot { x, y, follow: Some(follow) } = self else { return self };
        let width = x[1] - x[0];
        if !at.is_finite() || width.is_nan() || width <= 0.0 {
            return self;
        }
        let x = match follow {
            Follow::Trail => [at - width, at],
            // Before its start there is nothing to hold yet.
            Follow::Grow if at > x[0] => [x[0], at],
            Follow::Grow => x,
            Follow::Page => {
                let start = x[0] + ((at - x[0]) / width).floor() * width;
                [start, start + width]
            }
            Follow::Center => [at - width / 2.0, at + width / 2.0],
        };
        Camera::Plot { x, y, follow: Some(follow) }
    }

    /// The camera as a view of `space` can show it: a map's zoom within 24 levels of 0, its pitch
    /// within `0..=MAX_PITCH`, and on the earth its center on the world, with its latitude within
    /// Web Mercator's and its longitude on the flat map's one world or wrapped around the globe.
    pub(crate) fn valid(self, space: &Space) -> Camera {
        let Camera::Map { center: [x, y], zoom, pitch, bearing } = self else { return self };
        let center = match space {
            Space::Earth(earth) if earth.projection == crate::Projection::Globe => {
                [wrap(x), y.clamp(-MAX_LATITUDE, MAX_LATITUDE)]
            }
            Space::Earth(_) => [x.clamp(-180.0, 180.0), y.clamp(-MAX_LATITUDE, MAX_LATITUDE)],
            _ => [x, y],
        };
        Camera::Map { center, zoom: zoom.clamp(-MAX_ZOOM, MAX_ZOOM), pitch: pitch.clamp(0.0, MAX_PITCH), bearing }
    }

    /// The camera a gesture moves to: `by`, about screen point `at` of `view`, which projects this
    /// camera. The ground under `at` goes where the pan takes it, and turns and zooms in place, so
    /// it stays under the pointer whatever the move. `limits` slow the zoom into its range before
    /// the center moves, then the center into its own.
    pub(crate) fn moved(&self, view: &Projected, at: [f64; 2], by: Move, limits: &Limits) -> Camera {
        let held = view.position(view.under(at, 0.0));
        let to = [at[0] + by.pan[0], at[1] + by.pan[1]];
        match *self {
            Camera::Plot { x, y, follow } => {
                let scale = (-by.zoom).exp2();
                let about = |range: [f64; 2], k: usize, way: f64| {
                    let slide = way * by.pan[k] / view.px_per_unit[k];
                    range.map(|v| held[k] + (v - held[k] + slide) * scale)
                };
                // A range moved along x by hand stays where it is put.
                let follow = follow.filter(|_| by.pan[0] == 0.0);
                Camera::Plot { x: about(x, 0, -1.0), y: y.map(|y| about(y, 1, 1.0)), follow }
            }
            Camera::Map { center, zoom, pitch, bearing } => {
                let zoom = limits.zoomed(zoom, by.zoom);
                let pitch = (pitch + by.turn[1]).clamp(0.0, MAX_PITCH);
                let bearing = if by.turn[0] == 0.0 { bearing } else { (bearing + by.turn[0]).rem_euclid(360.0) };
                let turned = view.through(center, zoom, pitch, bearing);
                let center = limits.centered(center, turned.holding(held, to), turned.span(SLOW_PAN));
                Camera::Map { center, zoom, pitch, bearing }
            }
        }
    }

    /// The camera framing the box `min..max` of positions inside `area` with 24 CSS pixels of
    /// padding beyond a `margin` of CSS pixels, keeping pitch and bearing. Its center is the ground
    /// that puts the box in the middle of `area`.
    pub(crate) fn framing(
        &self,
        space: &Space,
        min: [f64; 3],
        max: [f64; 3],
        size: [f64; 2],
        area: Area,
        margin: f64,
    ) -> Camera {
        let padding = 24.0 + margin;
        let room = [(area[2] - area[0] - 2.0 * padding).max(1.0), (area[3] - area[1] - 2.0 * padding).max(1.0)];
        let (pitch, bearing) = match *self {
            Camera::Map { pitch, bearing, .. } => (pitch.clamp(0.0, MAX_PITCH), bearing),
            Camera::Plot { .. } => (0.0, 0.0),
        };
        let closest = closest_fit(space);
        let most = closest.unwrap_or(MAX_ZOOM);
        // A box with no extent, such as one point's, has no zoom of its own. It frames at the
        // closest zoom a fit frames, or on a plane, which has no natural scale, at the camera's zoom.
        if let Camera::Map { zoom, .. } = *self
            && !matches!(space, Space::Plot(_))
            && max[0] - min[0] <= 1e-9
            && max[1] - min[1] <= 1e-9
        {
            let camera = Camera::Map { center: [min[0], min[1]], zoom: closest.unwrap_or(zoom), pitch, bearing };
            let middle = [min[0], min[1], min[2].midpoint(max[2])];
            return camera.centered(&Projected::new(space, &camera, size, area, 0.0), middle);
        }
        match space {
            Space::Plot(_) => {
                let pad = |lo: f64, hi: f64, px: f64| {
                    let span = (hi - lo).max(1e-9);
                    let extra = span * padding / px.max(1.0);
                    [lo - extra, hi + extra]
                };
                let x = if max[0] > min[0] { [min[0], max[0]] } else { [min[0] - 0.5, min[0] + 0.5] };
                Camera::Plot { x, y: Some(pad(min[1], max[1], room[1])), follow: None }
            }
            Space::Earth(_) => {
                let (y0, y1) = (mercator::y(min[1]), mercator::y(max[1]));
                let dx = (max[0] - min[0]).to_radians().max(1e-9);
                let dy = (y1 - y0).max(1e-9);
                let px_per_radian = (room[0] / dx).min(room[1] / dy);
                let zoom = (px_per_radian * TAU / 256.0).log2().clamp(0.0, 22.0);
                let center = [min[0].midpoint(max[0]), latitude(y0.midpoint(y1))];
                Camera::Map { center, zoom, pitch, bearing }.framed(space, [min, max], size, area, room, most)
            }
            Space::Plane(_) => {
                let dx = (max[0] - min[0]).max(1e-9);
                let dy = (max[1] - min[1]).max(1e-9);
                let zoom = (room[0] / dx).min(room[1] / dy).log2().clamp(-MAX_ZOOM, MAX_ZOOM);
                let center = [min[0].midpoint(max[0]), min[1].midpoint(max[1])];
                Camera::Map { center, zoom, pitch, bearing }.framed(space, [min, max], size, area, room, most)
            }
        }
    }

    /// Refines a map camera until the eight corners of `corners`' box fill `room` around the middle
    /// of `area`, zooming no closer than `most`: it zooms about the middle of where they show and
    /// brings that to the middle of the area. Perspective changes with both, so this iterates, up
    /// to 24 rounds.
    fn framed(
        self,
        space: &Space,
        corners: [[f64; 3]; 2],
        size: [f64; 2],
        area: Area,
        room: [f64; 2],
        most: f64,
    ) -> Camera {
        let middle = [area[0].midpoint(area[2]), area[1].midpoint(area[3])];
        let mut camera = self;
        for _ in 0..24 {
            let Camera::Map { zoom, .. } = camera else { break };
            let view = Projected::new(space, &camera, size, area, 0.0);
            let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
            for i in 0..8 {
                let corner = [corners[i & 1][0], corners[(i >> 1) & 1][1], corners[i >> 2][2]];
                let Some(s) = view.screen(view.world(corner)) else { continue };
                (lo, hi) = ([lo[0].min(s[0]), lo[1].min(s[1])], [hi[0].max(s[0]), hi[1].max(s[1])]);
            }
            if lo[0] > hi[0] {
                break;
            }
            let scale = (room[0] / (hi[0] - lo[0]).max(1e-9)).min(room[1] / (hi[1] - lo[1]).max(1e-9));
            let levels = scale.log2().min(most - zoom);
            let shown = [lo[0].midpoint(hi[0]), lo[1].midpoint(hi[1])];
            let pan = [middle[0] - shown[0], middle[1] - shown[1]];
            camera = camera.moved(&view, shown, Move { pan, zoom: levels, ..Move::default() }, &Limits::NONE);
            if levels.abs() < 1e-4 && pan[0].hypot(pan[1]) < 1e-2 {
                break;
            }
        }
        camera
    }

    /// The camera that shows the row at `position` in the middle of the area `view` frames, where
    /// `view` projects this camera. A plot centers only x, keeping its x span.
    pub(crate) fn centered(&self, view: &Projected, position: [f64; 3]) -> Camera {
        match *self {
            Camera::Map { zoom, pitch, bearing, .. } => {
                Camera::Map { center: view.holding(position, view.middle()), zoom, pitch, bearing }
            }
            Camera::Plot { x, y, .. } => {
                let half = (x[1] - x[0]) / 2.0;
                Camera::Plot { x: [position[0] - half, position[0] + half], y, follow: None }
            }
        }
    }
}

/// Longitude in `-180..180`.
fn wrap(lon: f64) -> f64 {
    (lon + 180.0).rem_euclid(360.0) - 180.0
}

/// A camera's projection of a space into a view of a given size. Frames and gestures use it to
/// convert between positions, world coordinates, and the screen.
///
/// World coordinates are what the shaders project. On a plane or plot they are position units
/// relative to the camera's center. On the earth they are mercator radians (or the globe).
/// Elevation is up, from the ground at 0.
#[derive(Clone)]
pub(crate) struct Projected {
    pub(crate) clip_from_world: DMat4,
    pub(crate) world_from_clip: DMat4,
    /// The camera's position.
    pub(crate) eye: DVec3,
    pub(crate) center: [f64; 2],
    pub(crate) px_per_unit: [f64; 2],
    /// The camera's zoom: the web mercator level on the earth, log₂ pixels per unit elsewhere.
    pub(crate) zoom: f64,
    pub(crate) mercator_y: f64,
    pub(crate) globe: f64,
    /// How much of its elevation a row appears raised by. See [`parallax`].
    pub(crate) parallax: f64,
    pub(crate) space: u32,
    pitch: f64,
    bearing: f64,
    /// -1 on a plane whose y grows down, which mirrors its positions about the center.
    mirror: f64,
    size: [f64; 2],
    area: Area,
}

impl Projected {
    /// How far the earth is morphed onto the globe: 1 for the globe projection, otherwise 0.
    pub(crate) fn globe_of(space: &Space) -> f64 {
        match space {
            Space::Earth(earth) => f64::from(u8::from(earth.projection == crate::Projection::Globe)),
            _ => 0.0,
        }
    }

    /// The projection of `camera` looking at `space` in a view of `size` CSS pixels, with its
    /// center in the middle of `area`. A plot's camera spans `area`, and one without a value range
    /// shows `0..1`. A camera that does not fit `space` is replaced by that space's default.
    pub(crate) fn new(space: &Space, camera: &Camera, size: [f64; 2], area: Area, globe: f64) -> Projected {
        let camera = if camera.fits(space) { *camera } else { Camera::default_for(space) };
        let room = [(area[2] - area[0]).max(1.0), (area[3] - area[1]).max(1.0)];
        let (center, px_per_unit, pitch, bearing, code) = match (space, camera) {
            (Space::Earth(_), Camera::Map { center, zoom, pitch, bearing }) => {
                (center, [scale(wgsl::SPACE_EARTH, zoom); 2], pitch, bearing, wgsl::SPACE_EARTH)
            }
            (Space::Plane(_), Camera::Map { center, zoom, pitch, bearing }) => {
                (center, [scale(wgsl::SPACE_PLANE, zoom); 2], pitch, bearing, wgsl::SPACE_PLANE)
            }
            (_, Camera::Plot { x, y, .. }) => {
                let y = y.unwrap_or([0.0, 1.0]);
                let px = [room[0] / (x[1] - x[0]).abs().max(1e-12), room[1] / (y[1] - y[0]).abs().max(1e-12)];
                ([x[0].midpoint(x[1]), y[0].midpoint(y[1])], px, 0.0, 0.0, wgsl::SPACE_PLOT)
            }
            _ => unreachable!("the camera matches the space"),
        };
        // A plane whose y grows down mirrors its positions about the camera's center. World
        // coordinates stay position units, so everything that reads this projection follows.
        let down = matches!(space, Space::Plane(plane) if plane.y == crate::Vertical::Down);
        let frame = Frame {
            space: code,
            globe: if code == wgsl::SPACE_EARTH { globe } else { 0.0 },
            mirror: if down { -1.0 } else { 1.0 },
            size: [size[0].max(1.0), size[1].max(1.0)],
            area,
        };
        frame.project(center, px_per_unit, pitch, bearing)
    }

    /// This projection through another map camera: the same space, view, and area.
    fn through(&self, center: [f64; 2], zoom: f64, pitch: f64, bearing: f64) -> Projected {
        let frame =
            Frame { space: self.space, globe: self.globe, mirror: self.mirror, size: self.size, area: self.area };
        frame.project(center, [scale(self.space, zoom); 2], pitch, bearing)
    }

    /// The middle of the area the camera frames, CSS pixels from the top left.
    fn middle(&self) -> [f64; 2] {
        [self.area[0].midpoint(self.area[2]), self.area[1].midpoint(self.area[3])]
    }

    /// How many units of position `px` CSS pixels span at the center.
    fn span(&self, px: f64) -> f64 {
        let units = px / self.px_per_unit[0];
        if self.space == wgsl::SPACE_EARTH { units.to_degrees() } else { units }
    }

    /// The center, with this projection's zoom, pitch, and bearing, that shows the row at
    /// `position` at screen point `to`. The camera slides across the ground until the level the
    /// row appears on meets the ray under `to` there. On a globe it turns the globe instead, as
    /// far as the edge nearest `to` when the point lies off it.
    pub(crate) fn holding(&self, position: [f64; 3], to: [f64; 2]) -> [f64; 2] {
        let shown = self.apparent(position);
        // The eye looks down on no level above it, so a row standing that high goes by its ground.
        let shown = if shown.z < 0.5 * self.eye.z { shown } else { self.surface([position[0], position[1], 0.0]) };
        let under = self.under(to, shown.z);
        if self.globe >= 0.5 {
            return self.turned_to(position, self.screen(under).map_or(to, |s| [s[0], s[1]]));
        }
        self.shifted(self.center, shown - under)
    }

    /// The center on the globe that shows the row at `position` at screen point `to`, found by
    /// Newton's method on its longitude and latitude. This projection's center if none puts the
    /// row there on the globe's front side.
    fn turned_to(&self, position: [f64; 3], to: [f64; 2]) -> [f64; 2] {
        let at = |center: [f64; 2]| {
            let view = self.through(center, self.zoom, self.pitch, self.bearing);
            let w = view.apparent(position);
            view.screen(w).filter(|_| view.shows(w)).map(|s| [s[0], s[1]])
        };
        // A step of about 4 pixels measures how the row moves with the center.
        let step = self.span(4.0);
        let mut c = self.center;
        for _ in 0..8 {
            let Some(s) = at(c) else { return self.center };
            let miss = [to[0] - s[0], to[1] - s[1]];
            if miss[0].hypot(miss[1]) < 0.01 {
                break;
            }
            let moved =
                |dc: [f64; 2]| at([c[0] + dc[0], c[1] + dc[1]]).map(|m| [(m[0] - s[0]) / step, (m[1] - s[1]) / step]);
            let (Some(dx), Some(dy)) = (moved([step, 0.0]), moved([0.0, step])) else { return self.center };
            let det = dx[0] * dy[1] - dy[0] * dx[1];
            if det.abs() < 1e-12 {
                return self.center;
            }
            let along = [(miss[0] * dy[1] - dy[0] * miss[1]) / det, (dx[0] * miss[1] - miss[0] * dx[1]) / det];
            let scale = (30.0 / along[0].hypot(along[1]).max(1e-12)).min(1.0);
            c = [wrap(c[0] + along[0] * scale), (c[1] + along[1] * scale).clamp(-MAX_LATITUDE, MAX_LATITUDE)];
        }
        match at(c) {
            Some(s) if (s[0] - to[0]).hypot(s[1] - to[1]) < 0.5 => c,
            _ => self.center,
        }
    }

    /// The world height of elevation `z`. See [`height`].
    pub(crate) fn height(&self, z: f64) -> f64 {
        height(self.space, z)
    }

    /// The world point a row at `position` draws at, as `world` in lib/project.wesl does. A row
    /// appears raised by `parallax` of its elevation and lies as deep as raised by all of it: on the
    /// eye's ray through where it appears. Looking straight down, elevation so sets only depth.
    pub(crate) fn world(&self, position: [f64; 3]) -> DVec3 {
        let raised = self.surface(position);
        if self.parallax >= 1.0 || position[2] == 0.0 {
            return raised;
        }
        let apparent = self.apparent(position);
        let depth = self.view_depth(apparent);
        if depth.is_nan() || depth <= 0.0 {
            return raised;
        }
        // Past the globe's edge, a row hides where it appears.
        if !self.shows(apparent) {
            return apparent;
        }
        self.eye + (apparent - self.eye) * (self.view_depth(raised) / depth)
    }

    /// Where a row at `position` appears: raised by `parallax` of its elevation.
    pub(crate) fn apparent(&self, position: [f64; 3]) -> DVec3 {
        self.surface([position[0], position[1], position[2] * self.parallax])
    }

    /// The distance from the eye along its view to world point `w`.
    fn view_depth(&self, w: DVec3) -> f64 {
        (self.clip_from_world * w.extend(1.0)).w
    }

    /// Whether world point `w` lies on the globe's visible side, as `shows` in lib/project.wesl
    /// tests it. On the map, or while the globe morphs, everything shows.
    fn shows(&self, w: DVec3) -> bool {
        if self.space != wgsl::SPACE_EARTH || self.globe < 1.0 {
            return true;
        }
        (w - self.globe_center()).dot(self.eye - w) > 0.0
    }

    /// The middle of the globe, which the center's latitude scales as it scales the map.
    fn globe_center(&self) -> DVec3 {
        DVec3::new(0.0, 0.0, -1.0 / self.center[1].to_radians().cos())
    }

    /// The world coordinates of `position` raised by its elevation.
    fn surface(&self, position: [f64; 3]) -> DVec3 {
        let [x, y, z] = position;
        let z = self.height(z);
        if self.space != wgsl::SPACE_EARTH {
            return DVec3::new(x - self.center[0], y - self.center[1], z);
        }
        let flat = DVec3::new((x - self.center[0]).to_radians(), mercator::y(y) - self.mercator_y, z);
        if self.globe <= 0.0 {
            return flat;
        }
        let lon = (x - self.center[0]).to_radians();
        let (lat, lat0) = (y.clamp(-90.0, 90.0).to_radians(), self.center[1].to_radians());
        let v = DVec3::new(lat.cos() * lon.sin(), lat.sin(), lat.cos() * lon.cos());
        let s = DVec3::new(v.x, v.y * lat0.cos() - v.z * lat0.sin(), v.y * lat0.sin() + v.z * lat0.cos()) * (1.0 + z);
        let round = DVec3::new(s.x, s.y, s.z - 1.0) / lat0.cos();
        flat.lerp(round, self.globe)
    }

    /// The position of a row drawn at world point `w`: the inverse of [`Projected::world`]. Below
    /// full parallax, a row draws off its raised point by at most its elevation's share of its
    /// distance from the eye, so each correction shrinks the miss by about that share.
    pub(crate) fn position(&self, w: DVec3) -> [f64; 3] {
        let want = self.on_surface(w);
        if self.parallax >= 1.0 {
            return want;
        }
        let mut p = want;
        for _ in 0..32 {
            let got = self.on_surface(self.world(p));
            let mut miss = [want[0] - got[0], want[1] - got[1], want[2] - got[2]];
            if self.space == wgsl::SPACE_EARTH {
                miss[0] = wrap(miss[0]);
            }
            p = std::array::from_fn(|k| p[k] + miss[k]);
            if (0..3).all(|k| miss[k].abs() <= 1e-12 * (1.0 + p[k].abs())) {
                break;
            }
        }
        p
    }

    /// The position whose raised point is world point `w`.
    fn on_surface(&self, w: DVec3) -> [f64; 3] {
        if self.space != wgsl::SPACE_EARTH {
            return [w.x + self.center[0], w.y + self.center[1], w.z];
        }
        if self.globe < 0.5 {
            return [self.center[0] + w.x.to_degrees(), latitude(w.y + self.mercator_y), w.z.to_degrees()];
        }
        let lat0 = self.center[1].to_radians();
        let s = DVec3::new(w.x * lat0.cos(), w.y * lat0.cos(), w.z * lat0.cos() + 1.0);
        let r = s.length().max(1e-12);
        let u = s / r;
        let v = DVec3::new(u.x, u.y * lat0.cos() + u.z * lat0.sin(), -u.y * lat0.sin() + u.z * lat0.cos());
        let elevation = (r - 1.0).to_degrees();
        [wrap(self.center[0] + v.x.atan2(v.z).to_degrees()), v.y.clamp(-1.0, 1.0).asin().to_degrees(), elevation]
    }

    /// Where world point `w` appears: CSS pixels from the top left, and its depth. `None` behind
    /// the camera.
    pub(crate) fn screen(&self, w: DVec3) -> Option<[f64; 3]> {
        let clip = self.clip_from_world * w.extend(1.0);
        (clip.w > 0.0).then(|| {
            let ndc = clip.truncate() / clip.w;
            [(ndc.x * 0.5 + 0.5) * self.size[0], (0.5 - ndc.y * 0.5) * self.size[1], ndc.z]
        })
    }

    /// The world point drawn at screen point `p` at `depth`, which is above 0: depth 0 lies
    /// infinitely far away.
    pub(crate) fn unproject(&self, p: [f64; 2], depth: f64) -> DVec3 {
        let ndc = DVec4::new(p[0] / self.size[0] * 2.0 - 1.0, 1.0 - p[1] / self.size[1] * 2.0, depth, 1.0);
        let w = self.world_from_clip * ndc;
        w.truncate() / w.w
    }

    /// The ray under screen point `p`: the eye, and its direction.
    fn ray(&self, p: [f64; 2]) -> (DVec3, DVec3) {
        (self.eye, (self.unproject(p, 1.0) - self.eye).normalize_or_zero())
    }

    /// Where the ray under `p` meets the ground: elevation 0 on a plane or flat map, or the globe's
    /// surface. `None` where it misses.
    pub(crate) fn ground(&self, p: [f64; 2]) -> Option<DVec3> {
        let (o, d) = self.ray(p);
        if self.globe < 0.5 {
            let t = -o.z / d.z;
            return (t.is_finite() && t >= 0.0).then(|| o + d * t);
        }
        let center = self.globe_center();
        let to = center - o;
        let along = to.dot(d);
        let half = (center.z * center.z - (to - d * along).length_squared()).sqrt();
        (half.is_finite() && along - half >= 0.0).then(|| o + d * (along - half))
    }

    /// The point a gesture holds under screen point `p`, on the level at world height `z`, which
    /// lies below the eye: where the ray under `p` meets it. Every screen point has one. A ray
    /// that runs toward the horizon or above it meets the level as one dipping [`DIP`] would, and
    /// on a globe, whose surface is its only level, a ray that misses meets the edge nearest it.
    pub(crate) fn under(&self, p: [f64; 2], z: f64) -> DVec3 {
        let (o, d) = self.ray(p);
        if self.globe >= 0.5 {
            if let Some(ground) = self.ground(p) {
                return ground;
            }
            // The globe's edge is where the eye's rays touch it. Just short of the edge, on the side
            // the ray passes, the ground still shows.
            let center = self.globe_center();
            let to_eye = o - center;
            let out = to_eye.normalize();
            let side = (d - out * d.dot(out)).normalize_or_zero();
            let edge = 0.98 * (-center.z / to_eye.length()).min(1.0).acos();
            return center + (out * edge.cos() + side * edge.sin()) * -center.z;
        }
        let d =
            if -d.z >= DIP { d } else { (d.truncate().normalize_or_zero() * (1.0 - DIP * DIP).sqrt()).extend(-DIP) };
        o + d * ((z - o.z) / d.z)
    }

    /// `center` moved by world offset `d` across the ground. Longitude wraps on the globe. A flat
    /// map is one world, drawn once, so its longitude runs on past the antimeridian.
    fn shifted(&self, center: [f64; 2], d: DVec3) -> [f64; 2] {
        if self.space != wgsl::SPACE_EARTH {
            return [center[0] + d.x, center[1] + d.y];
        }
        let lat = latitude(self.mercator_y + d.y).clamp(-MAX_LATITUDE, MAX_LATITUDE);
        let lon = center[0] + d.x.to_degrees();
        [if self.globe >= 0.5 { wrap(lon) } else { lon }, lat]
    }
}

/// What a projection keeps whatever camera looks through it: the space, the view's size, and the
/// area the camera frames.
struct Frame {
    space: u32,
    globe: f64,
    mirror: f64,
    size: [f64; 2],
    area: Area,
}

impl Frame {
    /// The projection of a camera looking at `center`, drawing `px_per_unit` CSS pixels to a world
    /// unit across and up, tilted by `pitch` and turned by `bearing`.
    fn project(self, center: [f64; 2], px_per_unit: [f64; 2], pitch: f64, bearing: f64) -> Projected {
        let Frame { space, globe, mirror, size: [w, h], area } = self;
        let distance = 0.5 * h / (0.5 * FOV).tan();
        let pitch = pitch.clamp(0.0, MAX_PITCH);
        let view = DMat4::from_translation(DVec3::new(0.0, 0.0, -distance))
            * DMat4::from_rotation_x(-pitch.to_radians())
            * DMat4::from_rotation_z(bearing.to_radians())
            * DMat4::from_scale(DVec3::new(px_per_unit[0], mirror * px_per_unit[1], px_per_unit[0]));
        let middle = [area[0].midpoint(area[2]) / w * 2.0 - 1.0, 1.0 - area[1].midpoint(area[3]) / h * 2.0];
        let offset = DMat4::from_cols(DVec4::X, DVec4::Y, DVec4::Z, DVec4::new(middle[0], middle[1], 0.0, 1.0));
        let clip_from_world = offset * perspective(FOV, w / h, distance * 0.01) * view;
        let earth = space == wgsl::SPACE_EARTH;
        Projected {
            clip_from_world,
            world_from_clip: clip_from_world.inverse(),
            eye: view.inverse().transform_point3(DVec3::ZERO),
            center,
            px_per_unit,
            zoom: px_per_unit[0].max(1e-300).log2() - if earth { (256.0 / TAU).log2() } else { 0.0 },
            mercator_y: if earth { mercator::y(center[1]) } else { 0.0 },
            globe,
            parallax: parallax(pitch),
            space,
            pitch,
            bearing,
            mirror,
            size: [w, h],
            area,
        }
    }
}

/// CSS pixels per world unit at `zoom` in space `space` (a `SPACE_` code): per mercator radian on
/// the earth, otherwise per unit of position.
fn scale(space: u32, zoom: f64) -> f64 {
    if space == wgsl::SPACE_EARTH { 256.0 * zoom.exp2() / TAU } else { zoom.exp2() }
}

/// A right-handed perspective projection onto wgpu's clip space with depth reversed: 1 at `near`,
/// falling toward 0 with distance and never reaching it, so nothing lies too far to draw.
fn perspective(fov: f64, aspect: f64, near: f64) -> DMat4 {
    let f = 1.0 / (0.5 * fov).tan();
    DMat4::from_cols_array(&[f / aspect, 0.0, 0.0, 0.0, 0.0, f, 0.0, 0.0, 0.0, 0.0, 0.0, -1.0, 0.0, 0.0, near, 0.0])
}

/// The world height of elevation `z` in space `space` (a `SPACE_` code). On the earth, elevation is
/// in degrees of arc, like every length there, and the world is in earth radii. Elsewhere they are
/// the same.
fn height(space: u32, z: f64) -> f64 {
    if space == wgsl::SPACE_EARTH { z.to_radians() } else { z }
}

/// `x` split into its nearest `f32` and the `f32` remainder.
pub(crate) fn split(x: f64) -> (f32, f32) {
    let hi = x as f32;
    (hi, (x - f64::from(hi)) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Earth, Plane, Projection};

    const SIZE: [f64; 2] = [800.0, 600.0];
    const AREA: Area = [0.0, 0.0, 800.0, 600.0];

    fn plane() -> Space {
        Space::Plane(Plane::default())
    }

    fn flat() -> Space {
        Space::Earth(Earth::default())
    }

    fn globe() -> Space {
        Space::Earth(Earth::default().projection(Projection::Globe))
    }

    fn map(center: [f64; 2], zoom: f64, pitch: f64, bearing: f64) -> Camera {
        Camera::Map { center, zoom, pitch, bearing }
    }

    fn project(space: &Space, camera: &Camera) -> Projected {
        Projected::new(space, camera, SIZE, AREA, Projected::globe_of(space))
    }

    fn to_screen(view: &Projected, p: [f64; 3]) -> [f64; 2] {
        let s = view.screen(view.world(p)).expect("in front");
        [s[0], s[1]]
    }

    fn near(a: [f64; 2], b: [f64; 2]) -> bool {
        (a[0] - b[0]).hypot(a[1] - b[1]) < 1e-6
    }

    #[test]
    fn a_plot_range_follows_the_coordinate_each_way_and_stays_put_without_one() {
        let plot = |x: [f64; 2], follow| Camera::Plot { x, y: None, follow };
        let moved = |follow, at: f64| match plot([10.0, 30.0], Some(follow)).following(at) {
            Camera::Plot { x, .. } => x,
            Camera::Map { .. } => unreachable!(),
        };
        assert_eq!(moved(Follow::Trail, 45.0), [25.0, 45.0]);
        assert_eq!(moved(Follow::Center, 45.0), [35.0, 55.0]);
        assert_eq!((moved(Follow::Grow, 45.0), moved(Follow::Grow, 5.0)), ([10.0, 45.0], [10.0, 30.0]));
        // Pages are a width apart from where the range was given, before it as well as after.
        assert_eq!((moved(Follow::Page, 45.0), moved(Follow::Page, 50.0)), ([30.0, 50.0], [50.0, 70.0]));
        assert_eq!(moved(Follow::Page, 5.0), [-10.0, 10.0]);
        assert_eq!(plot([10.0, 30.0], None).following(45.0), plot([10.0, 30.0], None));
        assert_eq!(moved(Follow::Trail, f64::NAN), [10.0, 30.0]);
        let read: Camera = serde_json::from_str(r#"{"x": [0, 20], "follow": "trail"}"#).unwrap();
        assert_eq!(read, plot([0.0, 20.0], Some(Follow::Trail)));
        assert_eq!(serde_json::to_string(&plot([0.0, 1.0], None)).unwrap(), r#"{"x":[0.0,1.0],"y":null}"#);
    }

    #[test]
    fn a_map_camera_looks_at_a_point_on_the_ground() {
        let camera = map([10.0, 20.0], 1.0, 0.0, 0.0);
        let view = project(&plane(), &camera);
        assert!(near(to_screen(&view, [10.0, 20.0, 0.0]), [400.0, 300.0]));
        assert!(near(to_screen(&view, [11.0, 21.0, 0.0]), [402.0, 298.0]), "two pixels per unit, y up");
        let tilted = project(&plane(), &map([1.0, 2.0], 3.0, 60.0, 40.0));
        assert!(near(to_screen(&tilted, [1.0, 2.0, 0.0]), [400.0, 300.0]), "tilted and turned, still in the middle");
        let read: Camera =
            serde_json::from_str(r#"{"center": [1, 2], "zoom": 3, "pitch": 60, "bearing": 40}"#).unwrap();
        assert_eq!(read, map([1.0, 2.0], 3.0, 60.0, 40.0));
        let raised = r#"{"center": [1, 2, 5], "zoom": 3, "pitch": 60, "bearing": 40}"#;
        assert!(serde_json::from_str::<Camera>(raised).is_err(), "a center has no elevation");
    }

    #[test]
    fn depth_is_reversed_and_unprojects_however_far() {
        let camera = map([0.0; 2], 2.0, 50.0, 30.0);
        let view = project(&plane(), &camera);
        let low = view.screen(view.world([0.0, 0.0, 0.0])).expect("in front");
        let high = view.screen(view.world([0.0, 0.0, 30.0])).expect("in front");
        assert!(high[2] > low[2], "nearer points have greater depth: {low:?} {high:?}");
        let back = view.position(view.unproject([high[0], high[1]], high[2]));
        assert!((back[2] - 30.0).abs() < 1e-6 && back[0].abs() < 1e-6, "{back:?}");
        assert!(view.ground([low[0], low[1]]).expect("the ground").length() < 1e-6);
        // A row a million view heights below the ground still has a depth, and comes back from it.
        let deep = view.screen(view.world([0.0, 0.0, -1e8])).expect("in front");
        assert!(deep[2] > 0.0 && deep[2] < low[2], "{deep:?}");
        let back = view.position(view.unproject([deep[0], deep[1]], deep[2]));
        assert!((back[2] + 1e8).abs() < 1.0, "{back:?}");
    }

    #[test]
    fn looking_straight_down_elevation_sets_only_depth() {
        let raised = [30.0, -20.0, 40.0];
        let ground = [30.0, -20.0, 0.0];
        for pitch in [0.0, 4.0, 10.0, 30.0] {
            let view = project(&plane(), &map([5.0, 5.0], 2.0, pitch, 25.0));
            let drawn = view.screen(view.world(raised)).expect("in front");
            let lifted = view.screen(view.surface(raised)).expect("in front");
            let on_ground = to_screen(&view, ground);
            assert!((drawn[2] - lifted[2]).abs() < 1e-12, "pitch {pitch}: as deep as raised");
            let shift = |s: [f64; 3]| (s[0] - on_ground[0]).hypot(s[1] - on_ground[1]);
            if pitch == 0.0 {
                assert!(shift(drawn) < 1e-6, "straight down, over its ground position: {drawn:?}");
            } else if pitch < PARALLAX_PITCH {
                assert!(shift(drawn) > 1e-3 && shift(drawn) < shift(lifted), "pitch {pitch}: rising into view");
            } else {
                let off = (drawn[0] - lifted[0]).hypot(drawn[1] - lifted[1]);
                assert!(off < 1e-6, "pitch {pitch}: tilted, where it stands");
            }
            let back = view.position(view.unproject([drawn[0], drawn[1]], drawn[2]));
            assert!((0..3).all(|k| (back[k] - raised[k]).abs() < 1e-6), "pitch {pitch}: {back:?}");
        }
    }

    /// Every move holds the ground under its point: it goes where the pan takes it, and a turn, a
    /// tilt, and a zoom leave it there, each alone and all at once, whatever stands on it.
    #[test]
    fn a_move_holds_the_ground_under_its_point() {
        let moves = [
            Move { pan: [120.0, -50.0], ..Move::default() },
            Move { turn: [35.0, 12.0], ..Move::default() },
            Move { turn: [0.0, -30.0], ..Move::default() },
            Move { zoom: 1.5, ..Move::default() },
            Move { zoom: -1.0, ..Move::default() },
            Move { pan: [-90.0, 40.0], turn: [-20.0, 8.0], zoom: 0.75 },
        ];
        let cases = [
            (plane(), map([3.0, -2.0], 3.0, 40.0, 10.0), 1e-6),
            (plane(), map([0.0; 2], 3.0, 2.0, 10.0), 1e-6),
            (
                Space::Plane(Plane { y: crate::Vertical::Down, ..Plane::default() }),
                map([3.0, -2.0], 3.0, 40.0, 10.0),
                1e-6,
            ),
            (flat(), map([-97.0, 31.0], 4.0, 45.0, 15.0), 1e-6),
            (globe(), map([-97.0, 31.0], 4.0, 20.0, 15.0), 0.5),
        ];
        for (space, camera, slack) in cases {
            let view = project(&space, &camera);
            let at = [520.0, 260.0];
            let held = view.position(view.ground(at).expect("the ground"));
            for by in moves {
                let moved = camera.moved(&view, at, by, &Limits::NONE);
                let s = to_screen(&project(&space, &moved), held);
                let want = [at[0] + by.pan[0], at[1] + by.pan[1]];
                assert!((s[0] - want[0]).hypot(s[1] - want[1]) < slack, "{space:?} {by:?}: {s:?} for {want:?}");
            }
        }
    }

    /// A zoom in over a tilted map draws the ground twice as large each level, whatever it starts
    /// over: the camera's center never leaves the ground, so no zoom stalls short of it.
    #[test]
    fn each_level_in_doubles_the_ground_however_far_in() {
        let space = flat();
        let mut camera = map([-76.7, 40.2], 5.0, 45.0, 0.0);
        let spread = |camera: &Camera| {
            let Camera::Map { center: [x, y], zoom, .. } = *camera else { unreachable!() };
            let view = project(&space, camera);
            let step = 50.0 * 360.0 / (256.0 * zoom.exp2());
            let (a, b) = (to_screen(&view, [x, y, 0.0]), to_screen(&view, [x + step, y, 0.0]));
            (a[0] - b[0]).hypot(a[1] - b[1])
        };
        for level in 0..18 {
            camera = camera.moved(
                &project(&space, &camera),
                [430.0, 280.0],
                Move { zoom: 1.0, ..Move::default() },
                &Limits::NONE,
            );
            let Camera::Map { zoom, .. } = camera else { unreachable!() };
            assert!((zoom - 6.0 - f64::from(level)).abs() < 1e-9, "{camera:?}");
            assert!(
                (spread(&camera) - 50.0).abs() < 1e-3,
                "level {zoom}: 50 pixels of ground span {}",
                spread(&camera)
            );
        }
    }

    #[test]
    fn a_drag_toward_the_horizon_or_off_the_globe_moves_the_camera_a_short_way() {
        let camera = map([0.0; 2], 4.0, 75.0, 0.0);
        let view = project(&plane(), &camera);
        // 600 pixels up from near the bottom, across the horizon and into the sky.
        let by = Move { pan: [0.0, -600.0], ..Move::default() };
        let Camera::Map { center, .. } = camera.moved(&view, [400.0, 590.0], by, &Limits::NONE) else { panic!() };
        assert!(center[1] < 0.0 && center[1] > -400.0, "{center:?}");
        // And back down again, it returns.
        let up = map(center, 4.0, 75.0, 0.0);
        let by = Move { pan: [0.0, 600.0], ..Move::default() };
        let Camera::Map { center, .. } = up.moved(&project(&plane(), &up), [400.0, -10.0], by, &Limits::NONE) else {
            panic!()
        };
        assert!(center[0].abs() < 1e-9 && center[1].abs() < 1e-6, "{center:?}");
        // A drag from the globe out past its edge turns it until that point reaches where the edge
        // was, still in view.
        let camera = map([-97.0, 31.0], 1.0, 0.0, 0.0);
        let view = project(&globe(), &camera);
        let edge = (0..1600).map(|i| 400.0 + f64::from(i) * 0.25).find(|&x| view.ground([x, 300.0]).is_none());
        let edge = edge.expect("the globe's edge");
        let held = view.position(view.ground([400.0, 300.0]).expect("the globe"));
        let by = Move { pan: [390.0, 0.0], ..Move::default() };
        let moved = camera.moved(&view, [400.0, 300.0], by, &Limits::NONE);
        assert_ne!(moved, camera);
        let after = project(&globe(), &moved);
        let s = to_screen(&after, held);
        assert!((s[0] - edge).abs() < 1.0 && (s[1] - 300.0).abs() < 1.0, "at the globe's edge, {edge}: {s:?}");
        assert!(after.ground(s).is_some(), "{s:?}");
    }

    #[test]
    fn framing_fits_a_tilted_box_in_the_middle_from_the_ground() {
        let camera = map([0.0; 2], 0.0, 58.0, 30.0);
        let (min, max) = ([-4.0, -4.0, 0.0], [4.0, 4.0, 2.4]);
        let framed = camera.framing(&plane(), min, max, SIZE, AREA, 0.0);
        let view = project(&plane(), &framed);
        let corners: Vec<[f64; 2]> = (0..8)
            .map(|i| to_screen(&view, [[min, max][i & 1][0], [min, max][(i >> 1) & 1][1], [min, max][i >> 2][2]]))
            .collect();
        let span = |k: usize| {
            let at = corners.iter().map(|s| s[k]);
            (at.clone().fold(f64::INFINITY, f64::min), at.fold(f64::NEG_INFINITY, f64::max))
        };
        let ((left, right), (top, bottom)) = (span(0), span(1));
        assert!((left + right - 800.0).abs() < 0.1 && (top + bottom - 600.0).abs() < 0.1, "in the middle: {corners:?}");
        assert!(left >= 23.9 && bottom <= 576.1, "inside its padding: {corners:?}");
        assert!((left - 24.0).abs() < 0.1 || (top - 24.0).abs() < 0.1, "and as large as fits: {corners:?}");
    }

    #[test]
    fn earth_positions_round_trip() {
        for space in [flat(), globe()] {
            let view = project(&space, &map([-97.0, 31.0], 4.0, 0.0, 0.0));
            let p = [-95.5, 29.75, 0.0];
            let back = view.position(view.world(p));
            assert!((back[0] - p[0]).abs() < 1e-9 && (back[1] - p[1]).abs() < 1e-9, "{space:?}: {back:?}");
            let s = to_screen(&view, p);
            let ground = view.position(view.ground(s).expect("the ground"));
            assert!((ground[0] - p[0]).abs() < 1e-6 && (ground[1] - p[1]).abs() < 1e-6, "{space:?}: {ground:?}");
            let raised = [-95.5, 29.75, 0.4];
            let back = view.position(view.world(raised));
            assert!((0..3).all(|k| (back[k] - raised[k]).abs() < 1e-6), "{space:?}, raised: {back:?}");
        }
    }

    #[test]
    fn longitude_eases_the_short_way_only_on_the_globe() {
        let a = map([170.0, 0.0], 1.0, 0.0, 350.0);
        let b = map([-170.0, 0.0], 1.0, 0.0, 10.0);
        let Camera::Map { center, bearing, .. } = a.ease(&b, 0.5, &globe()) else { panic!("a map camera") };
        assert!((center[0] - 180.0).abs() < 1e-9);
        assert!((bearing - 360.0).abs() < 1e-9);
        // A flat map is one world: its longitude eases across the middle of the world instead.
        let Camera::Map { center, bearing, .. } = a.ease(&b, 0.5, &flat()) else { panic!("a map camera") };
        assert!(center[0].abs() < 1e-9, "{center:?}");
        assert!((bearing - 360.0).abs() < 1e-9);
    }

    #[test]
    fn the_earth_zooms_out_until_it_spans_a_third_of_the_view() {
        for space in [flat(), globe()] {
            let limits_without_size = Limits::new(&space, None, None, Reach::default());
            assert_eq!(limits_without_size.zoom, [-MAX_ZOOM, MAX_ZOOM], "a view without a size");
            let limits = Limits::new(&space, Some(SIZE), None, Reach::default());
            // The world is 256 * 2^zoom pixels across, and the globe 1/π of that.
            let across = 256.0 * limits.zoom[0].exp2() / if space == globe() { PI } else { 1.0 };
            assert!((across - 200.0).abs() < 1e-9, "{space:?}: {across}");
        }
        assert_eq!(Limits::new(&plane(), Some(SIZE), None, Reach::default()), Limits::NONE, "a plane sets none");
    }

    #[test]
    fn a_flat_map_s_center_stays_on_the_world_and_its_edge_comes_into_view() {
        let limits = Limits::new(&flat(), Some(SIZE), None, Reach::default());
        let mut camera = map([170.0, 0.0], 6.0, 0.0, 0.0);
        // Dragged 400 pixels west twenty times over, 8.8 degrees each at zoom 6.
        for _ in 0..20 {
            let by = Move { pan: [-400.0, 0.0], ..Move::default() };
            camera = camera.moved(&project(&flat(), &camera), [400.0, 300.0], by, &limits);
        }
        let Camera::Map { center, .. } = camera else { panic!("a map camera") };
        assert!(center[0] <= 180.0 && center[0] > 179.999, "up to the antimeridian, and no farther: {center:?}");
        let edge = to_screen(&project(&flat(), &camera), [180.0, 0.0, 0.0]);
        assert!((edge[0] - 400.0).abs() < 0.1, "the world's edge reaches the middle of the view: {edge:?}");
        // A globe's longitude wraps instead.
        let limits = Limits::new(&globe(), Some(SIZE), None, Reach::default());
        let camera = map([170.0, 0.0], 6.0, 0.0, 0.0);
        let by = Move { pan: [-1000.0, 0.0], ..Move::default() };
        let Camera::Map { center, .. } = camera.moved(&project(&globe(), &camera), [400.0, 300.0], by, &limits) else {
            panic!("a map camera")
        };
        assert!(center[0] < -140.0 && center[0] > -180.0, "past the antimeridian: {center:?}");
    }

    #[test]
    fn a_move_slows_into_a_limit_and_never_passes_it() {
        let range = [0.0, 10.0];
        assert_eq!(slowed(2.0, 7.0, range, 2.0), 7.0, "free until the margin");
        assert_eq!(slowed(7.0, 2.0, range, 2.0), 2.0);
        // One step into the margin and many small ones end at the same place.
        let once = slowed(7.0, 9.5, range, 2.0);
        let stepped = (0..25).fold(7.0, |at, _| slowed(at, at + 0.1, range, 2.0));
        assert!((once - stepped).abs() < 1e-12 && once > 8.0 && once < 9.5, "{once} {stepped}");
        let far = slowed(7.0, 1e9, range, 2.0);
        assert!(far > once && far <= 10.0, "{far}");
        assert_eq!(slowed(far, 3.0, range, 2.0), 3.0, "and back out at once");
        // Past an end, as after a view changes size, it stays put and comes back freely.
        assert_eq!(slowed(12.0, 13.0, range, 2.0), 12.0);
        assert_eq!(slowed(12.0, 11.0, range, 2.0), 11.0);
        assert_eq!(slowed(-3.0, -4.0, range, 2.0), -3.0);
        // A zoom slows over its last half level.
        let limits = Limits::new(&flat(), Some(SIZE), None, Reach::default());
        assert_eq!(limits.zoomed(10.0, -2.0), 8.0);
        let out = limits.zoomed(limits.zoom[0] + 0.25, -1.0);
        assert!(out > limits.zoom[0] && out < limits.zoom[0] + 0.25, "{out}");
        assert!(limits.zoomed(23.9, 5.0) < MAX_ZOOM);
    }

    #[test]
    fn fits_narrow_the_limits_as_the_reach_says() {
        let framed = Bounds { min: [170.0, -5.0, 0.0], max: [179.0, 5.0, 0.0], zoom: [7.0; 2] };
        let limits = Limits::new(&flat(), Some(SIZE), Some(framed), Reach::default());
        assert_eq!(limits.zoom, [4.0, MAX_ZOOM], "3 levels out from the framing, and in as far as the space allows");
        let close = Reach { zoom_in: Some(8.0), ..Reach::default() };
        assert_eq!(Limits::new(&flat(), Some(SIZE), Some(framed), close).zoom, [4.0, 15.0]);
        let free = Limits::new(&flat(), Some(SIZE), Some(framed), Reach::space());
        assert_eq!(free, Limits::new(&flat(), Some(SIZE), None, Reach::default()), "only the space limits it");
        // The fit lets the center go as far again as the box is tall, but the world ends first.
        assert_eq!(limits.center, [[160.0, 180.0], [-15.0, 15.0]]);
        // A plane sets no limits, so only the fit limits its camera. At zoom 5 the view spans 25
        // units, so the center may stray half of that from a box only 10 units wide.
        let framed = Bounds { min: [0.0; 3], max: [10.0, 10.0, 0.0], zoom: [5.0; 2] };
        let limits = Limits::new(&plane(), Some(SIZE), Some(framed), Reach::default());
        assert_eq!((limits.zoom, limits.center), ([2.0, MAX_ZOOM], [[-12.5, 22.5]; 2]));
        // A fit of one point still pans half a view from it.
        let point = Bounds { min: [3.0, 4.0, 0.0], max: [3.0, 4.0, 0.0], zoom: [0.0; 2] };
        let limits = Limits::new(&plane(), Some(SIZE), Some(point), Reach::default());
        assert_eq!(limits.center, [[-397.0, 403.0], [-396.0, 404.0]]);
    }

    #[test]
    fn a_fit_frames_a_point_at_its_space_scale_in_the_middle() {
        let start = map([0.0; 2], 1.5, 0.0, 0.0);
        let framed = start.framing(&flat(), [10.0, 20.0, 0.0], [10.0, 20.0, 0.0], SIZE, AREA, 0.0);
        let Camera::Map { zoom, center, .. } = framed else { panic!("a map camera") };
        assert!(zoom == 16.0 && near(center, [10.0, 20.0]), "one point on the earth frames at street scale");
        let Camera::Map { zoom, .. } = start.framing(&plane(), [1.0; 3], [1.0; 3], SIZE, AREA, 0.0) else {
            panic!("a map camera")
        };
        assert_eq!(zoom, 1.5, "a plane has no natural scale, so a point keeps the zoom");
        // A raised point shows in the middle too, from ground short of it.
        let tilted = map([0.0; 2], 2.0, 50.0, 0.0);
        let framed = tilted.framing(&plane(), [5.0, 5.0, 30.0], [5.0, 5.0, 30.0], SIZE, AREA, 0.0);
        assert!(near(to_screen(&project(&plane(), &framed), [5.0, 5.0, 30.0]), [400.0, 300.0]), "{framed:?}");
        let Camera::Map { center, .. } = framed else { panic!("a map camera") };
        assert!(center[0] == 5.0 && center[1] > 5.0, "{center:?}");
        assert_eq!(
            map([0.0, 89.0], 30.0, 90.0, 5.0).valid(&flat()),
            map([0.0, MAX_LATITUDE], MAX_ZOOM, MAX_PITCH, 5.0),
            "a camera a view can show"
        );
    }
}
