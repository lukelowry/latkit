//! Camera motion. Every gesture moves the camera about a point on screen: the ground under that
//! point goes where the gesture's pan takes it, and turns and zooms in place (see
//! [`Camera::moved`]). A drag and a pinch move it at once. The wheel, the keys, and a released drag
//! or pinch add pending motion about such a point, and the following frames apply it with
//! exponential decay, so a fling coasts and a wheel notch glides by the same rule. A flight eases
//! over a set time, and an orbit turns steadily. All of it runs on the view's clock.
//!
//! Gestures stay within the camera's zoom and pan limits (`Limits`): what the space allows for the
//! area the camera frames, narrowed by fits. They slow into a limit instead of stopping at it. The
//! limits bind nothing else: a camera that is set, flown, or fitted goes where it is told, and one
//! the limits no longer hold, as after the view changes size, stays where it is.

use super::camera::{Bounds, Camera, Limits, Move};
use super::{Event, View};

/// Time constants, in seconds, for applying pending motion: a fling's pan and turn coast longer
/// than a zoom glides.
const COAST: f64 = 0.3;
const GLIDE: f64 = 0.1;

#[derive(Default)]
pub(crate) struct Rig {
    /// The screen point pending motion moves about, in CSS pixels from the top left.
    about: [f64; 2],
    /// Pending motion.
    owed: Move,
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
        self.flight.is_some() || self.owed != Move::default()
    }

    /// Drops pending motion and any flight, as when a gesture takes the camera.
    pub(crate) fn hold(&mut self) {
        self.owed = Move::default();
        self.flight = None;
    }

    /// Adds `by` to the pending motion, now about screen point `about`, and cancels any flight.
    pub(crate) fn owe(&mut self, about: [f64; 2], by: Move) {
        self.flight = None;
        self.about = about;
        let Move { pan, turn, zoom } = &mut self.owed;
        *pan = [pan[0] + by.pan[0], pan[1] + by.pan[1]];
        *turn = [turn[0] + by.turn[0], turn[1] + by.turn[1]];
        *zoom += by.zoom;
    }

    /// Adds the coasting motion of a drag or pinch released while moving at `per_second`: what
    /// each part would cover in its time constant, so the camera leaves the hand at the speed it had.
    pub(crate) fn fling(&mut self, about: [f64; 2], per_second: Move) {
        let Move { pan, turn, zoom } = per_second;
        self.owe(about, Move { pan: pan.map(|v| v * COAST), turn: turn.map(|v| v * COAST), zoom: zoom * GLIDE });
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
    /// The zoom and pan limits gestures keep the camera within: the space's limits for the area the
    /// camera frames, narrowed by the box fits have framed, as far as the scene's `controls.reach`
    /// says. Until a frame gives the view its size, only fits set limits.
    fn limits(&self) -> Limits {
        let area = self.edges();
        let room = self.sized().then(|| [area[2] - area[0], area[3] - area[1]]);
        Limits::new(&self.scene.space, room, self.rig.bounds, self.scene.controls.reach)
    }

    /// Moves the camera as a gesture does: by `by` about screen point `about`, within its limits.
    pub(super) fn steer(&mut self, about: [f64; 2], by: Move) {
        if by != Move::default() {
            let camera = self.camera.moved(&self.projected(), about, by, &self.limits());
            self.move_camera(camera);
        }
    }

    /// Advances a flight, applies the share of pending motion due for the `dt` seconds the clock
    /// moved, and orbits. Notes when the camera last moved by anything but an orbit.
    pub(super) fn advance(&mut self, dt: f64) {
        if let Some(flight) = &self.rig.flight {
            let eased = self.clock.eased(flight.start, flight.seconds);
            let camera = flight.from.ease(&flight.to, eased, &self.scene.space);
            if self.clock.done(flight.start, flight.seconds) {
                self.rig.flight = None;
            }
            self.move_camera(camera);
        }
        if dt > 0.0 && self.rig.owed != Move::default() {
            // When motion is disabled, pending motion applies at once.
            let moves = self.moves();
            let coast = if moves { 1.0 - (-dt / COAST).exp() } else { 1.0 };
            let glide = if moves { 1.0 - (-dt / GLIDE).exp() } else { 1.0 };
            let Move { pan, turn, zoom } = self.rig.owed;
            let due = Move { pan: pan.map(|v| v * coast), turn: turn.map(|v| v * coast), zoom: zoom * glide };
            // What is left settles to nothing once too small to see.
            let left = |owed: f64, due: f64, least: f64| Some(owed - due).filter(|v| v.abs() >= least).unwrap_or(0.0);
            self.rig.owed = Move {
                pan: [left(pan[0], due.pan[0], 0.05), left(pan[1], due.pan[1], 0.05)],
                turn: [left(turn[0], due.turn[0], 0.01), left(turn[1], due.turn[1], 0.01)],
                zoom: left(zoom, due.zoom, 1e-4),
            };
            self.steer(self.rig.about, due);
        }
        // An orbit is motion of the view's own, which comets ride through (see `View::comets_travel`).
        if self.rig.rested.is_some_and(|rested| rested != self.camera) {
            self.rig.moved_at = Some(self.clock.now());
        }
        if dt > 0.0
            && self.rig.orbit != 0.0
            && let Camera::Map { center, zoom, pitch, bearing } = self.camera
            && self.moves()
        {
            let bearing = (bearing + self.rig.orbit * dt).rem_euclid(360.0);
            self.move_camera(Camera::Map { center, zoom, pitch, bearing });
        }
        self.rig.rested = Some(self.camera);
    }

    /// Moves the camera for a gesture, a fit, or an animation, and emits a `Camera` event if it
    /// moved.
    pub(super) fn move_camera(&mut self, camera: Camera) {
        if self.place_camera(camera) {
            self.events.tell(Event::Camera(self.camera));
        }
    }

    /// Moves the camera to `camera`, as near as the view can show it, and dirties the channels
    /// that read the camera or the pointer. Returns whether it moved.
    pub(super) fn place_camera(&mut self, camera: Camera) -> bool {
        // A plot's range that follows the shown coordinate goes where that is, whatever placed it,
        // unless its x axis shows a field's values instead.
        let camera = if self.scene.traces_x() { camera } else { camera.following(self.at) };
        let camera = camera.valid(&self.scene.space);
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
