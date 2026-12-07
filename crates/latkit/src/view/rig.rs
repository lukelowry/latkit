//! Camera motion. A gesture moves the camera at once, about the point under the pointer. The wheel,
//! the keys, and a released drag add pending motion about such a point. The following frames apply
//! it with exponential decay, so a fling coasts and a wheel notch glides by the same rule. A flight
//! eases over a set time, and an orbit turns steadily. All of it runs on the view's clock.
//!
//! The camera stays within its zoom and pan limits (`Limits`): what the space allows for the area
//! the camera frames, narrowed by fits. Every move is clamped to these limits: gestures, pending
//! motion, flights, orbits, fits, and the setter. The limits change with the view's size and
//! insets, its space, and fits, so each frame clamps the camera again before it moves.

use super::camera::{Bounds, Camera, Limits};
use super::{Event, View};

/// Time constants, in seconds, for applying pending motion: a fling's pan and turn coast longer
/// than a zoom glides.
const COAST: f64 = 0.3;
const GLIDE: f64 = 0.1;

#[derive(Default)]
pub(crate) struct Rig {
    /// The point pending motion moves about.
    anchor: [f64; 3],
    /// Pending motion: CSS pixels of pan, degrees of bearing and pitch, and levels of zoom.
    pan: [f64; 2],
    turn: [f64; 2],
    zoom: f64,
    flight: Option<Flight>,
    /// Degrees of bearing per second.
    pub(crate) orbit: f64,
    /// The box fits have framed, which narrows the zoom and pan limits.
    pub(crate) bounds: Option<Bounds>,
    /// The camera as the last frame left it, and when on the view's clock it last moved by
    /// anything but an orbit: a gesture, pending motion, a flight, a fit, or the setter. The camera
    /// a view draws first is no move.
    rested: Option<Camera>,
    pub(crate) moved_at: Option<f64>,
}

/// A flight from one camera to another, started at `start` on the view's clock.
struct Flight {
    from: Camera,
    to: Camera,
    start: f64,
    seconds: f64,
}

impl Rig {
    /// Whether the camera is easing to rest: a flight or pending motion. An orbit never settles.
    pub(crate) fn easing(&self) -> bool {
        self.flight.is_some() || self.owed()
    }

    fn owed(&self) -> bool {
        self.pan != [0.0; 2] || self.turn != [0.0; 2] || self.zoom != 0.0
    }

    /// Drops pending motion and any flight, as when a gesture takes the camera.
    pub(crate) fn hold(&mut self) {
        self.pan = [0.0; 2];
        self.turn = [0.0; 2];
        self.zoom = 0.0;
        self.flight = None;
    }

    /// Adds `pan`, `turn`, and `zoom` to the pending motion, now about `anchor`, and cancels any
    /// flight.
    pub(crate) fn owe(&mut self, anchor: [f64; 3], pan: [f64; 2], turn: [f64; 2], zoom: f64) {
        self.flight = None;
        self.anchor = anchor;
        self.pan = [self.pan[0] + pan[0], self.pan[1] + pan[1]];
        self.turn = [self.turn[0] + turn[0], self.turn[1] + turn[1]];
        self.zoom += zoom;
    }

    /// Adds the coasting motion of a drag released with velocities `pan` and `turn`: each velocity
    /// times the coasting time constant.
    pub(crate) fn fling(&mut self, anchor: [f64; 3], pan: [f64; 2], turn: [f64; 2]) {
        self.owe(anchor, pan.map(|v| v * COAST), turn.map(|v| v * COAST), 0.0);
    }

    /// Flies from `from` to `to` over `seconds`, beginning at `start` on the view's clock.
    pub(crate) fn fly(&mut self, from: Camera, to: Camera, start: f64, seconds: f64) {
        self.hold();
        self.flight = Some(Flight { from, to, start, seconds });
    }

    /// Where the flight under way ends, if there is one.
    pub(crate) fn destination(&self) -> Option<Camera> {
        self.flight.as_ref().map(|flight| flight.to)
    }
}

impl View {
    /// The camera's zoom and pan limits: the space's limits for the area the camera frames,
    /// narrowed by the box fits have framed, as far as the scene's `controls.reach` says. Until a
    /// frame gives the view its size, only fits set limits.
    pub(super) fn limits(&self) -> Limits {
        let area = self.edges();
        let room = self.sized().then(|| [area[2] - area[0], area[3] - area[1]]);
        Limits::new(&self.scene.space, room, self.rig.bounds, self.scene.controls.reach)
    }

    /// Clamps the camera to its zoom and pan limits, which may have changed since the last frame.
    /// Then applies the share of pending motion due for the `dt` seconds the clock moved, advances
    /// a flight, and orbits. Notes when the camera last moved by anything but an orbit.
    pub(super) fn advance(&mut self, dt: f64) {
        self.move_camera(self.camera);
        if let Some(flight) = &self.rig.flight {
            let eased = self.clock.eased(flight.start, flight.seconds);
            let camera = flight.from.ease(&flight.to, eased, &self.scene.space);
            if self.clock.done(flight.start, flight.seconds) {
                self.rig.flight = None;
            }
            self.move_camera(camera);
        }
        if dt > 0.0 && self.rig.owed() {
            // When motion is disabled, pending motion applies at once.
            let moves = self.moves();
            let coast = if moves { 1.0 - (-dt / COAST).exp() } else { 1.0 };
            let glide = if moves { 1.0 - (-dt / GLIDE).exp() } else { 1.0 };
            let (pan, turn, zoom) =
                (self.rig.pan.map(|v| v * coast), self.rig.turn.map(|v| v * coast), self.rig.zoom * glide);
            let anchor = self.rig.anchor;
            let view = self.projected();
            let mut camera = self.camera.panned(&view, anchor, pan);
            camera = camera.turned(&self.projected_with(&camera), anchor, turn);
            camera = camera.zoomed(&self.projected_with(&camera), anchor, zoom, &self.limits());
            let settle = |v: f64, least: f64| if v.abs() < least { 0.0 } else { v };
            self.rig.pan = [settle(self.rig.pan[0] - pan[0], 0.05), settle(self.rig.pan[1] - pan[1], 0.05)];
            self.rig.turn = [settle(self.rig.turn[0] - turn[0], 0.01), settle(self.rig.turn[1] - turn[1], 0.01)];
            self.rig.zoom = settle(self.rig.zoom - zoom, 1e-4);
            self.move_camera(camera);
        }
        // An orbit is motion of the view's own, which comets ride through (see `View::comets_travel`).
        if self.rig.rested.is_some_and(|rested| rested != self.camera) {
            self.rig.moved_at = Some(self.clock.now());
        }
        if dt > 0.0
            && self.rig.orbit != 0.0
            && let Camera::Map { center, .. } = self.camera
            && self.moves()
        {
            let view = self.projected();
            let camera = self.camera.turned(&view, center, [self.rig.orbit * dt, 0.0]);
            self.move_camera(camera);
        }
        self.rig.rested = Some(self.camera);
    }

    /// Moves the camera for a gesture, a fit, or an animation, or back within limits that changed,
    /// and emits a `Camera` event if it moved.
    pub(super) fn move_camera(&mut self, camera: Camera) {
        if self.place_camera(camera) {
            self.events.tell(Event::Camera(self.camera));
        }
    }

    /// Moves the camera to `camera`, clamped to its zoom and pan limits, and dirties the channels
    /// that read the camera or the pointer. Returns whether it moved.
    pub(super) fn place_camera(&mut self, camera: Camera) -> bool {
        // A plot's range that follows the shown coordinate goes where that is, whatever placed it.
        let camera = camera.following(self.at).within(&self.limits());
        if camera == self.camera {
            return false;
        }
        // A plot that gives up its value range shows it until its traces are measured.
        if let (Camera::Plot { y: Some(shown), .. }, Camera::Plot { y: None, .. }) = (self.camera, camera) {
            self.plot_y = Some(shown);
            self.fitting.plot_fresh = true;
        }
        self.camera = camera;
        self.fitting.plot_due = true;
        for shown in &mut self.marks {
            let channels =
                shown.channels_reading(crate::expr::compile::Deps::CAMERA | crate::expr::compile::Deps::POINTER);
            shown.dirty_rows(channels, None);
        }
        self.wake();
        true
    }
}
