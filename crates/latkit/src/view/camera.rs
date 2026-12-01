use std::f64::consts::{PI, TAU};

use glam::{DMat3, DMat4, DVec3, DVec4};

use crate::geo::mercator::{self, MAX_LATITUDE, latitude};
use crate::gpu::shaders as wgsl;
use crate::{Reach, Space};

/// Where a view looks.
#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum Camera {
    /// A camera over the earth or a plane: the point it looks at and turns about, its zoom, its
    /// tilt, and its rotation.
    Map {
        /// On the earth, longitude, latitude, and elevation, all in degrees (a degree of elevation is
        /// a degree of arc, about 111 km). On a plane, x, y, and elevation. In JSON,
        /// `[x, y]` is shorthand for elevation 0.
        #[serde(with = "center")]
        #[schemars(with = "center::Center")]
        center: [f64; 3],
        /// The web mercator zoom level on the earth. Elsewhere, log₂ of CSS pixels per unit.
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
        /// x stops it.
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

mod center {
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

    /// The JSON forms of a center: `[x, y]` at elevation 0, or `[x, y, elevation]`.
    #[derive(schemars::JsonSchema)]
    #[serde(untagged)]
    #[schemars(inline)]
    #[allow(dead_code, reason = "its schema only")]
    pub(super) enum Center {
        Ground([f64; 2]),
        Point([f64; 3]),
    }

    pub(super) fn serialize<S: Serializer>(center: &[f64; 3], serializer: S) -> Result<S::Ok, S::Error> {
        if center[2] == 0.0 { [center[0], center[1]].serialize(serializer) } else { center.serialize(serializer) }
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<[f64; 3], D::Error> {
        match Vec::<f64>::deserialize(deserializer)?[..] {
            [x, y] => Ok([x, y, 0.0]),
            [x, y, z] => Ok([x, y, z]),
            _ => Err(de::Error::custom("a center is [x, y] or [x, y, elevation]")),
        }
    }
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

/// A map camera's zoom and pan limits: the zoom range, and the box the center stays in at each
/// zoom. The space sets the limits and fits narrow them.
///
/// A flat map is one world. The camera zooms out until the whole world just fits the area it
/// frames. Its center stays where, seen from above, the world's edges stay outside that area.
/// Along an axis where the world is no wider than the area, the center stays on the world's middle.
/// The globe zooms out until it spans a third of the area's shorter side, and its longitude wraps.
/// A plane and a plot set no limits. Fits narrow the limits as far as the scene's
/// [`Reach`] says: the zoom to so many levels out past the widest fit and in past the closest,
/// and the center to so many box sizes from the framed box, or as many half views at the widest
/// fit's zoom for a smaller box, with its elevation within the box's. Where the space and the fits
/// disagree, the space wins.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Limits {
    /// The lowest and highest zoom.
    pub(crate) zoom: [f64; 2],
    /// The box fits have framed, and how far from it the center may stray, in units of position.
    /// `None` when no fit framed a box, or the reach lets the center go anywhere.
    near: Option<(Bounds, f64)>,
    /// On a flat map, the size in CSS pixels of the area the camera frames. The world's edges stay
    /// outside it.
    world: Option<[f64; 2]>,
}

impl Limits {
    /// The limits of a camera looking at `space` that frames an area of `room` CSS pixels, narrowed
    /// by the box fits `framed` as far as `reach` says. Without `room`, as before a view's first
    /// frame, the space sets no limits.
    pub(crate) fn new(space: &Space, room: Option<[f64; 2]>, framed: Option<Bounds>, reach: Reach) -> Limits {
        let projection = match space {
            Space::Earth(earth) => Some(earth.projection),
            _ => None,
        };
        // The world is 256 * 2^zoom CSS pixels across, and the globe 1/π of that.
        let least = match (projection, room) {
            (Some(crate::Projection::Mercator), Some([w, h])) => (w.min(h) / 256.0).log2(),
            (Some(crate::Projection::Globe), Some([w, h])) => (w.min(h) / 3.0 * PI / 256.0).log2(),
            _ => -MAX_ZOOM,
        };
        let (mut low, mut high) = (least.max(-MAX_ZOOM), MAX_ZOOM);
        if let Some(framed) = framed {
            low = reach.zoom_out.map_or(low, |levels| low.max(framed.zoom[0] - levels.max(0.0)));
            high = reach.zoom_in.map_or(high, |levels| high.min(framed.zoom[1] + levels.max(0.0)));
        }
        // The center strays the larger of the box's size and half the view's span at the widest
        // fit's zoom, as many times over as the reach says.
        let near = framed.zip(reach.pan).map(|(framed, pan)| {
            let view = room.map_or(0.0, |[w, h]| 0.5 * w.max(h) / pixels_per_unit(space, framed.zoom[0]));
            let size = (0..2).map(|k| framed.max[k] - framed.min[k]).fold(view, f64::max).max(1e-9);
            (framed, pan.max(0.0) * size)
        });
        Limits {
            zoom: [low, high.max(low)],
            near,
            world: room.filter(|_| projection == Some(crate::Projection::Mercator)),
        }
    }
}

impl Camera {
    /// The camera a view of `space` starts with.
    pub(crate) fn default_for(space: &Space) -> Camera {
        match space {
            Space::Earth(_) => Camera::Map { center: [0.0, 20.0, 0.0], zoom: 1.5, pitch: 0.0, bearing: 0.0 },
            Space::Plane(_) => Camera::Map { center: [0.0; 3], zoom: 0.0, pitch: 0.0, bearing: 0.0 },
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
                center: [
                    if globe { turn(c0[0], c1[0], 360.0) } else { lerp(c0[0], c1[0]) },
                    lerp(c0[1], c1[1]),
                    lerp(c0[2], c1[2]),
                ],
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

    /// The camera moved so `anchor` moves `delta` CSS pixels on screen. A map slides along the
    /// horizontal plane through where the anchor appears. Where that plane runs off toward the
    /// horizon, it uses the point at the anchor's screen depth instead, still moving level. On a
    /// globe, the center moves so the anchor appears at the new point.
    pub(crate) fn panned(&self, view: &Projected, anchor: [f64; 3], delta: [f64; 2]) -> Camera {
        match *self {
            Camera::Plot { x, y, follow } => {
                let dx = delta[0] / view.px_per_unit[0];
                let dy = delta[1] / view.px_per_unit[1];
                // A range moved along x by hand stays where it is put.
                let follow = follow.filter(|_| dx == 0.0);
                Camera::Plot { x: [x[0] - dx, x[1] - dx], y: y.map(|y| [y[0] + dy, y[1] + dy]), follow }
            }
            Camera::Map { center, zoom, pitch, bearing } => {
                let a = view.apparent(anchor);
                let Some(s) = view.screen(a) else { return *self };
                let to = [s[0] + delta[0], s[1] + delta[1]];
                if view.globe >= 0.5 {
                    // Off the globe there is nothing to pin the anchor to.
                    if view.ground(to).is_none() {
                        return *self;
                    }
                    return view.keeping(*self, anchor, to);
                }
                let reach = 50.0 * (view.eye - a).length();
                let level = view.on_plane(to, a.z).filter(|p| (*p - view.eye).length() < reach);
                let p = match level {
                    Some(p) if view.grazing(to) > 0.1 => p,
                    _ => view.unproject(to, s[2]),
                };
                Camera::Map { center: view.shifted(center, a - p, 0.0), zoom, pitch, bearing }
            }
        }
    }

    /// The camera turned by `degrees` of bearing and pitch about `anchor`, which keeps its screen
    /// position. Pitch stays within `0..=MAX_PITCH`.
    pub(crate) fn turned(&self, view: &Projected, anchor: [f64; 3], degrees: [f64; 2]) -> Camera {
        let Camera::Map { center, zoom, pitch, bearing } = *self else { return *self };
        let to_pitch = (pitch + degrees[1]).clamp(0.0, MAX_PITCH);
        let to_bearing = (bearing + degrees[0]).rem_euclid(360.0);
        if view.globe >= 0.5 {
            let turned = Camera::Map { center, zoom, pitch: to_pitch, bearing: to_bearing };
            return match view.screen(view.apparent(anchor)) {
                Some(s) => view.keeping(turned, anchor, [s[0], s[1]]),
                None => turned,
            };
        }
        // Rotate the camera rigidly about where the anchor will appear. Tilting changes how raised
        // it appears, so the camera first slides to put that point where the anchor appears now.
        let rig = |p: f64, b: f64| DMat3::from_rotation_z(-b.to_radians()) * DMat3::from_rotation_x(p.to_radians());
        let r = rig(to_pitch, to_bearing) * rig(pitch, bearing).transpose();
        let a = view.apparent(anchor);
        let pivot = view.surface([anchor[0], anchor[1], anchor[2] * parallax(to_pitch)]);
        let slide = if pivot == a {
            DVec3::ZERO
        } else {
            view.screen(a).and_then(|s| view.on_plane([s[0], s[1]], pivot.z)).map_or(DVec3::ZERO, |q| pivot - q)
        };
        let c = DVec3::new(0.0, 0.0, view.height(center[2]));
        let moved = pivot + r * (c + slide - pivot);
        let d = moved - c;
        Camera::Map { center: view.shifted(center, d, d.z), zoom, pitch: to_pitch, bearing: to_bearing }
    }

    /// The camera zoomed in by `levels` (out when negative) toward `anchor`, which keeps its screen
    /// position. A map's zoom is clamped to the zoom range of `limits` before the center moves, so a
    /// zoom at its limit moves nothing.
    pub(crate) fn zoomed(&self, view: &Projected, anchor: [f64; 3], levels: f64, limits: &Limits) -> Camera {
        match *self {
            Camera::Plot { x, y, follow } => {
                let scale = (-levels).exp2();
                let about = |range: [f64; 2], pivot: f64| {
                    [pivot + (range[0] - pivot) * scale, pivot + (range[1] - pivot) * scale]
                };
                Camera::Plot { x: about(x, anchor[0]), y: y.map(|y| about(y, anchor[1])), follow }
            }
            Camera::Map { center, zoom, pitch, bearing } => {
                let [least, most] = limits.zoom;
                // A zoom already past a limit stays put rather than snapping back to it.
                let to = (zoom + levels).clamp(least.min(zoom), most.max(zoom));
                if to == zoom {
                    return *self;
                }
                if view.globe >= 0.5 {
                    let zoomed = Camera::Map { center, zoom: to, pitch, bearing };
                    return match view.screen(view.apparent(anchor)) {
                        Some(s) => view.keeping(zoomed, anchor, [s[0], s[1]]),
                        None => zoomed,
                    };
                }
                let a = view.apparent(anchor);
                let c = DVec3::new(0.0, 0.0, view.height(center[2]));
                let d = (a + (c - a) * (zoom - to).exp2()) - c;
                Camera::Map { center: view.shifted(center, d, d.z), zoom: to, pitch, bearing }
            }
        }
    }

    /// The camera clamped to `limits`. Clamps the zoom first, then the center to the fits' box and
    /// to a flat map's world at that zoom, and pitch to `0..=MAX_PITCH`. A camera already within
    /// the limits comes back unchanged.
    pub(crate) fn within(&self, limits: &Limits) -> Camera {
        let Camera::Map { mut center, zoom, pitch, bearing } = *self else { return *self };
        let zoom = zoom.clamp(limits.zoom[0], limits.zoom[1]);
        if let Some((framed, stray)) = limits.near {
            let across = |k: usize| center[k].clamp(framed.min[k] - stray, framed.max[k] + stray);
            center = [across(0), across(1), center[2].clamp(framed.min[2], framed.max[2])];
        }
        if let Some([w, h]) = limits.world {
            // The world is 256 * 2^zoom CSS pixels across. Its edges stay outside the framed area
            // while the center stays half the area's width and height from them.
            let world = 256.0 * zoom.exp2();
            let east = 180.0 * (1.0 - w / world).max(0.0);
            let north = latitude(PI * (1.0 - h / world).max(0.0));
            center[0] = center[0].clamp(-east, east);
            center[1] = center[1].clamp(-north, north);
        }
        Camera::Map { center, zoom, pitch: pitch.clamp(0.0, MAX_PITCH), bearing }
    }

    /// The camera framing the box `min..max` of positions inside `area` with 24 CSS pixels of
    /// padding beyond a `margin` of CSS pixels, looking at the box's middle and keeping pitch and
    /// bearing.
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
        let height = min[2].midpoint(max[2]);
        let closest = closest_fit(space);
        // A box with no extent, such as one point's, has no zoom of its own. It frames at the
        // closest zoom a fit frames, or on a plane, which has no natural scale, at the camera's zoom.
        if let Camera::Map { zoom, .. } = *self
            && !matches!(space, Space::Plot(_))
            && max[0] - min[0] <= 1e-9
            && max[1] - min[1] <= 1e-9
        {
            return Camera::Map { center: [min[0], min[1], height], zoom: closest.unwrap_or(zoom), pitch, bearing };
        }
        let capped = |camera: Camera| match (camera, closest) {
            (Camera::Map { center, zoom, pitch, bearing }, Some(most)) => {
                Camera::Map { center, zoom: zoom.min(most), pitch, bearing }
            }
            (camera, _) => camera,
        };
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
                let center = [min[0].midpoint(max[0]), latitude(y0.midpoint(y1)), height];
                capped(Camera::Map { center, zoom, pitch, bearing }.framed(space, min, max, size, area, room))
            }
            Space::Plane(_) => {
                let dx = (max[0] - min[0]).max(1e-9);
                let dy = (max[1] - min[1]).max(1e-9);
                let zoom = (room[0] / dx).min(room[1] / dy).log2().clamp(-MAX_ZOOM, MAX_ZOOM);
                let center = [min[0].midpoint(max[0]), min[1].midpoint(max[1]), height];
                capped(Camera::Map { center, zoom, pitch, bearing }.framed(space, min, max, size, area, room))
            }
        }
    }

    /// Refines a map camera's zoom, still looking at the box's middle, until the box's eight
    /// corners fit within `room` around the middle of `area`. Perspective changes with zoom, so
    /// this iterates, up to 12 rounds.
    fn framed(self, space: &Space, min: [f64; 3], max: [f64; 3], size: [f64; 2], area: Area, room: [f64; 2]) -> Camera {
        let middle = [area[0].midpoint(area[2]), area[1].midpoint(area[3])];
        let mut camera = self;
        for _ in 0..12 {
            let Camera::Map { center, zoom, pitch, bearing } = camera else { break };
            let view = Projected::new(space, &camera, size, area, 0.0);
            let mut reach = [1e-9_f64; 2];
            for i in 0..8 {
                let corner = [[min, max][i & 1][0], [min, max][(i >> 1) & 1][1], [min, max][i >> 2][2]];
                let Some(s) = view.screen(view.world(corner)) else { continue };
                reach = [reach[0].max((s[0] - middle[0]).abs()), reach[1].max((s[1] - middle[1]).abs())];
            }
            let scale = (0.5 * room[0] / reach[0]).min(0.5 * room[1] / reach[1]);
            camera = Camera::Map { center, zoom: (zoom + scale.log2()).clamp(-MAX_ZOOM, MAX_ZOOM), pitch, bearing };
            if (scale - 1.0).abs() < 1e-4 {
                break;
            }
        }
        camera
    }

    /// The camera looking at `position`, otherwise unchanged. A plot centers only x, keeping its
    /// x span.
    pub(crate) fn centered(&self, position: [f64; 3]) -> Camera {
        match *self {
            Camera::Map { zoom, pitch, bearing, .. } => Camera::Map { center: position, zoom, pitch, bearing },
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
/// Elevation is up.
#[derive(Clone)]
pub(crate) struct Projected {
    pub(crate) clip_from_world: DMat4,
    pub(crate) world_from_clip: DMat4,
    /// The camera's position.
    pub(crate) eye: DVec3,
    pub(crate) center: [f64; 3],
    pub(crate) px_per_unit: [f64; 2],
    /// The camera's zoom: the web mercator level on the earth, log₂ pixels per unit elsewhere.
    pub(crate) zoom: f64,
    pub(crate) mercator_y: f64,
    pub(crate) globe: f64,
    /// How much of its elevation a row appears raised by. See [`parallax`].
    pub(crate) parallax: f64,
    pub(crate) space: u32,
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
        let (w, h) = (size[0].max(1.0), size[1].max(1.0));
        let room = [(area[2] - area[0]).max(1.0), (area[3] - area[1]).max(1.0)];
        let (center, px_per_unit, pitch, bearing, space_code) = match (space, camera) {
            (Space::Earth(_), Camera::Map { center, zoom, pitch, bearing }) => {
                let px = 256.0 * zoom.exp2() / TAU;
                (center, [px, px], pitch, bearing, wgsl::SPACE_EARTH)
            }
            (Space::Plane(_), Camera::Map { center, zoom, pitch, bearing }) => {
                let px = zoom.exp2();
                (center, [px, px], pitch, bearing, wgsl::SPACE_PLANE)
            }
            (_, Camera::Plot { x, y, .. }) => {
                let y = y.unwrap_or([0.0, 1.0]);
                let px = [room[0] / (x[1] - x[0]).abs().max(1e-12), room[1] / (y[1] - y[0]).abs().max(1e-12)];
                ([x[0].midpoint(x[1]), y[0].midpoint(y[1]), 0.0], px, 0.0, 0.0, wgsl::SPACE_PLOT)
            }
            _ => unreachable!("the camera matches the space"),
        };
        // A plane whose y grows down mirrors its positions about the camera's center. World
        // coordinates stay position units, so everything that reads this projection follows.
        let down = matches!(space, Space::Plane(plane) if plane.y == crate::Vertical::Down);
        let mirror = if down { -1.0 } else { 1.0 };
        let distance = 0.5 * h / (0.5 * FOV).tan();
        let pitch = pitch.clamp(0.0, MAX_PITCH);
        // Reversed depth: the near plane maps to 1 and the far plane to 0.
        let projection = perspective(FOV, w / h, distance * 100.0, distance * 0.01);
        let view = DMat4::from_translation(DVec3::new(0.0, 0.0, -distance))
            * DMat4::from_rotation_x(-pitch.to_radians())
            * DMat4::from_rotation_z(bearing.to_radians())
            * DMat4::from_scale(DVec3::new(px_per_unit[0], mirror * px_per_unit[1], px_per_unit[0]))
            * DMat4::from_translation(DVec3::new(0.0, 0.0, -height(space_code, center[2])));
        let middle = [area[0].midpoint(area[2]) / w * 2.0 - 1.0, 1.0 - area[1].midpoint(area[3]) / h * 2.0];
        let offset = DMat4::from_cols(DVec4::X, DVec4::Y, DVec4::Z, DVec4::new(middle[0], middle[1], 0.0, 1.0));
        let clip_from_world = offset * projection * view;
        let world_from_view = view.inverse();
        let eye = world_from_view.transform_point3(DVec3::ZERO);
        let mercator = if space_code == wgsl::SPACE_EARTH { mercator::y(center[1]) } else { 0.0 };
        Projected {
            clip_from_world,
            world_from_clip: clip_from_world.inverse(),
            eye,
            center,
            px_per_unit,
            zoom: px_per_unit[0].max(1e-300).log2()
                - if space_code == wgsl::SPACE_EARTH { (256.0 / TAU).log2() } else { 0.0 },
            mercator_y: mercator,
            globe: if space_code == wgsl::SPACE_EARTH { globe } else { 0.0 },
            parallax: parallax(pitch),
            space: space_code,
            size: [w, h],
            area,
        }
    }

    /// `camera` with its center moved on the globe so that `anchor` appears at screen point `to`,
    /// found by Newton's method on the center's longitude and latitude. Returns `camera` unchanged
    /// if no center puts the anchor there on the globe's front side.
    pub(crate) fn keeping(&self, camera: Camera, anchor: [f64; 3], to: [f64; 2]) -> Camera {
        let Camera::Map { center, zoom, pitch, bearing } = camera else { return camera };
        let earth = Space::Earth(crate::Earth::default().projection(crate::Projection::Globe));
        let at = |center: [f64; 3]| {
            let camera = Camera::Map { center, zoom, pitch, bearing };
            let view = Projected::new(&earth, &camera, self.size, self.area, self.globe);
            let w = view.apparent(anchor);
            let radius = 1.0 / center[1].to_radians().cos();
            let front = (w - DVec3::new(0.0, 0.0, -radius)).dot(view.eye - w) > 0.0;
            view.screen(w).filter(|_| front).map(|s| [s[0], s[1]])
        };
        // A step of about 4 pixels measures how the anchor moves with the center.
        let step = 4.0 * 360.0 / (256.0 * zoom.exp2());
        let mut c = center;
        for _ in 0..8 {
            let Some(s) = at(c) else { return camera };
            let miss = [to[0] - s[0], to[1] - s[1]];
            if miss[0].hypot(miss[1]) < 0.01 {
                break;
            }
            let moved = |dc: [f64; 2]| {
                at([c[0] + dc[0], c[1] + dc[1], c[2]]).map(|m| [(m[0] - s[0]) / step, (m[1] - s[1]) / step])
            };
            let (Some(dx), Some(dy)) = (moved([step, 0.0]), moved([0.0, step])) else { return camera };
            let det = dx[0] * dy[1] - dy[0] * dx[1];
            if det.abs() < 1e-12 {
                return camera;
            }
            let along = [(miss[0] * dy[1] - dy[0] * miss[1]) / det, (dx[0] * miss[1] - miss[0] * dx[1]) / det];
            let scale = (30.0 / along[0].hypot(along[1]).max(1e-12)).min(1.0);
            c = [wrap(c[0] + along[0] * scale), (c[1] + along[1] * scale).clamp(-MAX_LATITUDE, MAX_LATITUDE), c[2]];
        }
        match at(c) {
            Some(s) if (s[0] - to[0]).hypot(s[1] - to[1]) < 0.5 => Camera::Map { center: c, zoom, pitch, bearing },
            _ => camera,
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

    /// Where a row at `position` appears: raised by `parallax` of its elevation. The point holds
    /// still as the camera moves at one pitch, so gestures pivot on it.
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
        let center = DVec3::new(0.0, 0.0, -1.0 / self.center[1].to_radians().cos());
        (w - center).dot(self.eye - w) > 0.0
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

    /// The world point drawn at screen point `p` at `depth`.
    pub(crate) fn unproject(&self, p: [f64; 2], depth: f64) -> DVec3 {
        let ndc = DVec4::new(p[0] / self.size[0] * 2.0 - 1.0, 1.0 - p[1] / self.size[1] * 2.0, depth, 1.0);
        let w = self.world_from_clip * ndc;
        w.truncate() / w.w
    }

    /// The ray under screen point `p`: where it leaves the near plane, and its direction.
    fn ray(&self, p: [f64; 2]) -> (DVec3, DVec3) {
        let near = self.unproject(p, 1.0);
        (near, (self.unproject(p, 0.0) - near).normalize_or_zero())
    }

    /// How steeply the ray under `p` meets a horizontal plane: 1 looking straight down, 0 along the
    /// horizon.
    pub(crate) fn grazing(&self, p: [f64; 2]) -> f64 {
        self.ray(p).1.z.abs()
    }

    /// Where the ray under `p` meets the horizontal plane at elevation `z`, in front of the camera.
    pub(crate) fn on_plane(&self, p: [f64; 2], z: f64) -> Option<DVec3> {
        let (o, d) = self.ray(p);
        let t = (z - o.z) / d.z;
        (t.is_finite() && t >= 0.0).then(|| o + d * t)
    }

    /// Where the ray under `p` meets the ground: elevation 0 on a plane or flat map, or the globe's
    /// surface.
    pub(crate) fn ground(&self, p: [f64; 2]) -> Option<DVec3> {
        if self.globe < 0.5 {
            return self.on_plane(p, 0.0);
        }
        let radius = 1.0 / self.center[1].to_radians().cos();
        let (o, d) = self.ray(p);
        let to = DVec3::new(0.0, 0.0, -radius) - o;
        let along = to.dot(d);
        let miss = (to - d * along).length_squared();
        let half = (radius * radius - miss).sqrt();
        (half.is_finite() && along - half >= 0.0).then(|| o + d * (along - half))
    }

    /// `center` moved by world offset `d` across the ground, and up by `raise`. Longitude wraps on
    /// the globe. A flat map is one world, drawn once, so its longitude runs past the antimeridian
    /// and the camera's pan limits stop it.
    pub(crate) fn shifted(&self, center: [f64; 3], d: DVec3, raise: f64) -> [f64; 3] {
        if self.space != wgsl::SPACE_EARTH {
            return [center[0] + d.x, center[1] + d.y, center[2] + raise];
        }
        let lat = latitude(self.mercator_y + d.y).clamp(-MAX_LATITUDE, MAX_LATITUDE);
        let lon = center[0] + d.x.to_degrees();
        [if self.globe >= 0.5 { wrap(lon) } else { lon }, lat, center[2] + raise.to_degrees()]
    }
}

/// A right-handed perspective projection onto wgpu's clip space, depth `0..=1` from `near` to
/// `far`. Passing the far distance as `near` reverses depth.
fn perspective(fov: f64, aspect: f64, near: f64, far: f64) -> DMat4 {
    let f = 1.0 / (0.5 * fov).tan();
    DMat4::from_cols_array(&[
        f / aspect,
        0.0,
        0.0,
        0.0,
        0.0,
        f,
        0.0,
        0.0,
        0.0,
        0.0,
        far / (near - far),
        -1.0,
        0.0,
        0.0,
        near * far / (near - far),
        0.0,
    ])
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

    fn flat() -> Space {
        Space::Earth(Earth::default())
    }

    fn globe() -> Space {
        Space::Earth(Earth::default().projection(Projection::Globe))
    }

    fn to_screen(view: &Projected, p: [f64; 3]) -> [f64; 2] {
        let s = view.screen(view.world(p)).expect("in front");
        [s[0], s[1]]
    }

    fn near(a: [f64; 2], b: [f64; 2]) -> bool {
        (a[0] - b[0]).hypot(a[1] - b[1]) < 1e-6
    }

    #[test]
    fn plane_centers_and_scales() {
        let camera = Camera::Map { center: [10.0, 20.0, 0.0], zoom: 1.0, pitch: 0.0, bearing: 0.0 };
        let view = Projected::new(&plane(), &camera, SIZE, AREA, 0.0);
        assert!(near(to_screen(&view, [10.0, 20.0, 0.0]), [400.0, 300.0]));
        assert!(near(to_screen(&view, [11.0, 21.0, 0.0]), [402.0, 298.0]), "two pixels per unit, y up");
    }

    #[test]
    fn the_center_is_a_point_in_space() {
        let camera = Camera::Map { center: [1.0, 2.0, 5.0], zoom: 3.0, pitch: 60.0, bearing: 40.0 };
        let view = Projected::new(&plane(), &camera, SIZE, AREA, 0.0);
        assert!(near(to_screen(&view, [1.0, 2.0, 5.0]), [400.0, 300.0]), "the center is in the middle");
    }

    #[test]
    fn depth_is_reversed_and_unprojects() {
        let camera = Camera::Map { center: [0.0; 3], zoom: 2.0, pitch: 50.0, bearing: 30.0 };
        let view = Projected::new(&plane(), &camera, SIZE, AREA, 0.0);
        let low = view.screen(view.world([0.0, 0.0, 0.0])).expect("in front");
        let high = view.screen(view.world([0.0, 0.0, 30.0])).expect("in front");
        assert!(high[2] > low[2], "nearer points have greater depth: {low:?} {high:?}");
        let back = view.position(view.unproject([high[0], high[1]], high[2]));
        assert!((back[2] - 30.0).abs() < 1e-6 && back[0].abs() < 1e-6, "{back:?}");
        assert!(view.ground([low[0], low[1]]).expect("the ground").length() < 1e-6);
    }

    #[test]
    fn looking_straight_down_elevation_sets_only_depth() {
        let raised = [30.0, -20.0, 40.0];
        let ground = [30.0, -20.0, 0.0];
        for pitch in [0.0, 4.0, 10.0, 30.0] {
            let camera = Camera::Map { center: [5.0, 5.0, 0.0], zoom: 2.0, pitch, bearing: 25.0 };
            let view = Projected::new(&plane(), &camera, SIZE, AREA, 0.0);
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

    #[test]
    fn raised_anchors_keep_their_place_while_the_camera_tilts_into_view() {
        let anchor = [3.0, -2.0, 6.0];
        let camera = Camera::Map { center: [0.0; 3], zoom: 3.0, pitch: 2.0, bearing: 10.0 };
        let view = Projected::new(&plane(), &camera, SIZE, AREA, 0.0);
        let at = to_screen(&view, anchor);
        let limits = Limits::new(&plane(), Some(SIZE), None, Reach::default());
        let check = |moved: Camera, want: [f64; 2]| {
            let after = Projected::new(&plane(), &moved, SIZE, AREA, 0.0);
            let s = to_screen(&after, anchor);
            assert!((s[0] - want[0]).abs() < 1e-6 && (s[1] - want[1]).abs() < 1e-6, "{s:?} for {want:?}");
        };
        check(camera.panned(&view, anchor, [60.0, -30.0]), [at[0] + 60.0, at[1] - 30.0]);
        check(camera.turned(&view, anchor, [15.0, 5.0]), at);
        check(camera.turned(&view, anchor, [0.0, 20.0]), at);
        check(camera.zoomed(&view, anchor, 1.0, &limits), at);
        let globe = globe();
        let camera = Camera::Map { center: [-97.0, 31.0, 0.0], zoom: 4.0, pitch: 0.0, bearing: 0.0 };
        let view = Projected::new(&globe, &camera, SIZE, AREA, 1.0);
        let raised = [-95.5, 29.75, 0.4];
        let back = view.position(view.world(raised));
        assert!((0..3).all(|k| (back[k] - raised[k]).abs() < 1e-6), "on the globe: {back:?}");
    }

    #[test]
    fn framing_fits_a_tilted_box_and_looks_at_its_middle() {
        let camera = Camera::Map { center: [0.0; 3], zoom: 0.0, pitch: 58.0, bearing: 30.0 };
        let (min, max) = ([-4.0, -4.0, 0.0], [4.0, 4.0, 2.4]);
        let framed = camera.framing(&plane(), min, max, SIZE, AREA, 0.0);
        let Camera::Map { center, .. } = framed else { panic!("a map camera") };
        assert_eq!(center, [0.0, 0.0, 1.2], "turns about the box's middle");
        let view = Projected::new(&plane(), &framed, SIZE, AREA, 0.0);
        for i in 0..8 {
            let s = to_screen(&view, [[min, max][i & 1][0], [min, max][(i >> 1) & 1][1], [min, max][i >> 2][2]]);
            assert!((23.0..=777.0).contains(&s[0]) && (23.0..=577.0).contains(&s[1]), "corner {i}: {s:?}");
        }
    }

    #[test]
    fn panning_turning_and_zooming_keep_the_anchor_in_place() {
        let camera = Camera::Map { center: [0.0, 0.0, 1.0], zoom: 3.0, pitch: 40.0, bearing: 10.0 };
        let view = Projected::new(&plane(), &camera, SIZE, AREA, 0.0);
        let anchor = [3.0, -2.0, 1.5];
        let at = to_screen(&view, anchor);
        let check = |camera: Camera, want: [f64; 2]| {
            let after = Projected::new(&plane(), &camera, SIZE, AREA, 0.0);
            let s = to_screen(&after, anchor);
            assert!((s[0] - want[0]).abs() < 1e-6 && (s[1] - want[1]).abs() < 1e-6, "{s:?} for {want:?}");
        };
        let limits = Limits::new(&plane(), Some(SIZE), None, Reach::default());
        check(camera.panned(&view, anchor, [120.0, -50.0]), [at[0] + 120.0, at[1] - 50.0]);
        check(camera.turned(&view, anchor, [35.0, 12.0]), at);
        check(camera.zoomed(&view, anchor, 1.5, &limits), at);
        check(camera.zoomed(&view, anchor, -2.0, &limits), at);
    }

    #[test]
    fn panning_toward_the_horizon_does_not_jump_far() {
        let camera = Camera::Map { center: [0.0; 3], zoom: 4.0, pitch: 75.0, bearing: 0.0 };
        let view = Projected::new(&plane(), &camera, SIZE, AREA, 0.0);
        let anchor = view.position(view.ground([400.0, 200.0]).expect("ground"));
        let Camera::Map { center, .. } = camera.panned(&view, anchor, [0.0, -190.0]) else { panic!("a map") };
        assert!(center[1].abs() < 100.0, "a drag toward the horizon moves the center a short way: {center:?}");
    }

    #[test]
    fn earth_positions_round_trip() {
        for globe in [0.0, 1.0] {
            let space = Space::Earth(if globe > 0.0 {
                Earth::default().projection(Projection::Globe)
            } else {
                Earth::default()
            });
            let camera = Camera::Map { center: [-97.0, 31.0, 0.0], zoom: 4.0, pitch: 0.0, bearing: 0.0 };
            let view = Projected::new(&space, &camera, SIZE, AREA, globe);
            let p = [-95.5, 29.75, 0.0];
            let back = view.position(view.world(p));
            assert!((back[0] - p[0]).abs() < 1e-9 && (back[1] - p[1]).abs() < 1e-9, "globe {globe}: {back:?}");
            let s = to_screen(&view, p);
            let ground = view.position(view.ground(s).expect("the ground"));
            assert!((ground[0] - p[0]).abs() < 1e-6 && (ground[1] - p[1]).abs() < 1e-6, "globe {globe}: {ground:?}");
        }
    }

    #[test]
    fn globe_gestures_keep_the_anchor_under_the_pointer() {
        let space = Space::Earth(Earth::default().projection(Projection::Globe));
        let camera = Camera::Map { center: [-97.0, 31.0, 0.0], zoom: 3.0, pitch: 20.0, bearing: 15.0 };
        let view = Projected::new(&space, &camera, SIZE, AREA, 1.0);
        let anchor = view.position(view.ground([520.0, 260.0]).expect("the globe"));
        let at = to_screen(&view, anchor);
        let check = |moved: Camera, want: [f64; 2]| {
            let after = Projected::new(&space, &moved, SIZE, AREA, 1.0);
            let s = to_screen(&after, anchor);
            assert!((s[0] - want[0]).abs() < 0.5 && (s[1] - want[1]).abs() < 0.5, "{s:?} for {want:?}");
        };
        let limits = Limits::new(&space, Some(SIZE), None, Reach::default());
        check(camera.panned(&view, anchor, [-90.0, 40.0]), [at[0] - 90.0, at[1] + 40.0]);
        check(camera.zoomed(&view, anchor, 1.25, &limits), at);
        check(camera.zoomed(&view, anchor, -0.75, &limits), at);
        check(camera.turned(&view, anchor, [25.0, 10.0]), at);
    }

    #[test]
    fn longitude_eases_the_short_way_only_on_the_globe() {
        let a = Camera::Map { center: [170.0, 0.0, 0.0], zoom: 1.0, pitch: 0.0, bearing: 350.0 };
        let b = Camera::Map { center: [-170.0, 0.0, 0.0], zoom: 1.0, pitch: 0.0, bearing: 10.0 };
        let Camera::Map { center, bearing, .. } = a.ease(&b, 0.5, &globe()) else { panic!("a map camera") };
        assert!((center[0] - 180.0).abs() < 1e-9);
        assert!((bearing - 360.0).abs() < 1e-9);
        // A flat map is one world: its longitude eases across the middle of the world instead.
        let Camera::Map { center, bearing, .. } = a.ease(&b, 0.5, &flat()) else { panic!("a map camera") };
        assert!(center[0].abs() < 1e-9, "{center:?}");
        assert!((bearing - 360.0).abs() < 1e-9);
    }

    #[test]
    fn a_flat_map_zooms_out_until_the_whole_world_fits() {
        assert_eq!(
            Limits::new(&flat(), None, None, Reach::default()).zoom,
            [-MAX_ZOOM, MAX_ZOOM],
            "a view without a size"
        );
        let limits = Limits::new(&flat(), Some(SIZE), None, Reach::default());
        // The world is 256 * 2^zoom pixels across. All the way out, it fits the view's 600 pixels
        // of height, and the center sits on the world's middle.
        assert!((limits.zoom[0] - (600.0_f64 / 256.0).log2()).abs() < 1e-12, "{:?}", limits.zoom);
        let out = Camera::Map { center: [170.0, 80.0, 0.0], zoom: 0.0, pitch: 0.0, bearing: 0.0 };
        let fitted = out.within(&limits);
        let Camera::Map { center, zoom, .. } = fitted else { panic!("a map camera") };
        assert!((zoom - limits.zoom[0]).abs() < 1e-12, "{fitted:?}");
        assert!(center[0].abs() < 1e-9 && center[1].abs() < 1e-9, "the world's middle: {fitted:?}");
        assert_eq!(fitted.within(&limits), fitted, "a camera within limits stays put");
        // Stopped at its limit, a zoom out moves nothing, wherever it is anchored.
        let view = Projected::new(&flat(), &fitted, SIZE, AREA, 0.0);
        let anchor = view.position(view.ground([600.0, 200.0]).expect("the map"));
        assert_eq!(fitted.zoomed(&view, anchor, -1.0, &limits), fitted);
    }

    #[test]
    fn a_flat_map_keeps_the_world_s_edges_outside_the_view() {
        let limits = Limits::new(&flat(), Some(SIZE), None, Reach::default());
        let near = Camera::Map { center: [170.0, 80.0, 0.0], zoom: 3.0, pitch: 0.0, bearing: 0.0 };
        let kept = near.within(&limits);
        assert_eq!(kept.within(&limits), kept, "a camera within limits stays put");
        let view = Projected::new(&flat(), &kept, SIZE, AREA, 0.0);
        let [east, _] = to_screen(&view, [180.0, 0.0, 0.0]);
        let [_, north] = to_screen(&view, [0.0, MAX_LATITUDE, 0.0]);
        assert!((east - 800.0).abs() < 1e-6 && north.abs() < 1e-6, "the edges meet the view's: {east}, {north}");
    }

    #[test]
    fn a_flat_map_pans_up_to_the_antimeridian_without_wrapping() {
        let camera = Camera::Map { center: [170.0, 0.0, 0.0], zoom: 6.0, pitch: 0.0, bearing: 0.0 };
        let view = Projected::new(&flat(), &camera, SIZE, AREA, 0.0);
        let anchor = view.position(view.ground([400.0, 300.0]).expect("the map"));
        // Dragged 1000 pixels west, 22 degrees at zoom 6, the center runs on past 180° rather than
        // wrapping to the far side of the world, and the pan limit stops it where the world's east
        // edge meets the view's.
        let panned = camera.panned(&view, anchor, [-1000.0, 0.0]);
        let Camera::Map { center, .. } = panned else { panic!("a map camera") };
        assert!(center[0] > 180.0, "{center:?}");
        let limits = Limits::new(&flat(), Some(SIZE), None, Reach::default());
        let Camera::Map { center, .. } = panned.within(&limits) else { panic!("a map camera") };
        assert!((center[0] - 180.0 * (1.0 - 800.0 / (256.0 * 64.0))).abs() < 1e-9, "{center:?}");
    }

    #[test]
    fn the_globe_zooms_out_until_it_spans_a_third_of_the_view() {
        let limits = Limits::new(&globe(), Some(SIZE), None, Reach::default());
        // The globe is 256 * 2^zoom / π pixels across.
        let across = 256.0 * limits.zoom[0].exp2() / PI;
        assert!((across - 200.0).abs() < 1e-9, "{across}");
        // Its longitude wraps, so any center is within the limits.
        let far = Camera::Map { center: [179.0, 60.0, 0.0], zoom: 3.0, pitch: 0.0, bearing: 0.0 };
        assert_eq!(far.within(&limits), far);
    }

    #[test]
    fn fits_narrow_the_limits_as_the_reach_says_and_the_space_bounds_them() {
        let framed = Bounds { min: [170.0, -5.0, 0.0], max: [179.0, 5.0, 0.0], zoom: [5.0; 2] };
        let limits = Limits::new(&flat(), Some(SIZE), Some(framed), Reach::default());
        assert_eq!(limits.zoom, [2.0, MAX_ZOOM], "3 levels out from the framing, and in as far as the space allows");
        let close = Reach { zoom_in: Some(8.0), ..Reach::default() };
        assert_eq!(Limits::new(&flat(), Some(SIZE), Some(framed), close).zoom, [2.0, 13.0]);
        let free = Limits::new(&flat(), Some(SIZE), Some(framed), Reach::space());
        assert_eq!(free, Limits::new(&flat(), Some(SIZE), None, Reach::default()), "only the space limits it");
        // The fit lets the center go as far again as the box is wide, past the antimeridian, but
        // the world's edge stops it first.
        let east = Camera::Map { center: [200.0, 0.0, 0.0], zoom: 2.0, pitch: 0.0, bearing: 0.0 };
        let Camera::Map { center, .. } = east.within(&limits) else { panic!("a map camera") };
        assert!((center[0] - 180.0 * (1.0 - 800.0 / 1024.0)).abs() < 1e-9, "{center:?}");
        // A plane sets no limits, so only the fit limits its camera. At zoom 5 the view spans 25
        // units, so the center may stray half of that from a box only 10 units wide.
        let framed = Bounds { min: [0.0; 3], max: [10.0, 10.0, 0.0], zoom: [5.0; 2] };
        let far = Camera::Map { center: [100.0, -100.0, 5.0], zoom: -10.0, pitch: 90.0, bearing: 0.0 };
        let held = far.within(&Limits::new(&plane(), Some(SIZE), Some(framed), Reach::default()));
        assert_eq!(held, Camera::Map { center: [22.5, -12.5, 0.0], zoom: 2.0, pitch: MAX_PITCH, bearing: 0.0 });
        // A fit of one point still pans half a view from it.
        let point = Bounds { min: [3.0, 4.0, 0.0], max: [3.0, 4.0, 0.0], zoom: [0.0; 2] };
        let far = Camera::Map { center: [1000.0, 4.0, 0.0], zoom: 0.0, pitch: 0.0, bearing: 0.0 };
        let limits = Limits::new(&plane(), Some(SIZE), Some(point), Reach::default());
        let Camera::Map { center, .. } = far.within(&limits) else { panic!("a map camera") };
        assert_eq!(center, [403.0, 4.0, 0.0]);
    }

    #[test]
    fn a_fit_frames_a_point_at_its_space_scale() {
        let area = [0.0, 0.0, SIZE[0], SIZE[1]];
        let start = Camera::Map { center: [0.0; 3], zoom: 1.5, pitch: 0.0, bearing: 0.0 };
        let Camera::Map { zoom, center, .. } =
            start.framing(&flat(), [10.0, 20.0, 0.0], [10.0, 20.0, 0.0], SIZE, area, 0.0)
        else {
            panic!("a map camera")
        };
        assert_eq!((zoom, center), (16.0, [10.0, 20.0, 0.0]), "one point on the earth frames at street scale");
        let Camera::Map { zoom, .. } = start.framing(&plane(), [1.0; 3], [1.0; 3], SIZE, area, 0.0) else {
            panic!("a map camera")
        };
        assert_eq!(zoom, 1.5, "a plane has no natural scale, so a point keeps the zoom");
    }
}
