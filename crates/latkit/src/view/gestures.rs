//! Gestures: how a view interprets pointer and key input.
//!
//! The controls' `gestures` say what each input does: a drag with each button and modifier keys,
//! the wheel, and two fingers that pinch, twist, or slide. A press decides once the pointer moves a
//! few pixels. A box, to select or to zoom, starts whatever lies under the press. A turn or tilt
//! turns a map or plane, and pans where the camera cannot turn. Otherwise, on an edge's end the
//! press connects when any input connects, on a row of a draggable mark it drags the row,
//! and elsewhere it does its input's action. A press that does not move clicks. With Shift,
//! Control, or Meta it toggles its row in the selection. With cycling on, clicking again where
//! nothing moved selects the next row under the point. On a plot that shows an axis coordinate, a
//! primary press on the playhead line drags it, and a click elsewhere moves it there, before it
//! clicks. A secondary press opens a menu when it does
//! not move, as does a touch or pen held still. A middle press only drags, and never clicks. Keys
//! step. Every camera move is about the point of the screen the pointer is on, and holds the ground
//! under it there (see `view/rig.rs`): a drag slides it, a turn and a zoom leave it in place, and
//! two fingers do all three at once. A released drag or pinch coasts, and a finger left down after
//! a pinch pans on.
//!
//! What a press lies on comes from the latest probe if it was taken where the press is, otherwise
//! from its own probe a frame or two later. A click waits for it, and so does a drag that a row
//! there could take, to move it or to connect from it, which then catches up. Any other drag
//! starts as soon as it moves. Menus and connections report the rows under their point once a pick
//! resolves, in their place among the intents.
//!
//! A cancelled pointer, or the view losing focus, stops what it was doing without acting: a drag
//! reports `cancel`, and nothing coasts, clicks, selects, connects, or opens a menu. Probes are
//! stamped with the session they were asked in. A cancel, or the pointer leaving, starts a new
//! session, so an answer asked for before it lands unused.
//!
//! Keys can point at rows too. Tab steps to the row nearest the view's middle, and the next Tab
//! or Shift+Tab lets focus leave the view. An arrow steps to the nearest row in its direction.
//! Enter opens the row and Space toggles it in the selection. The row the keys point at stays
//! hovered until the pointer acts.

use super::View;
use super::camera::Move;
use super::event::{Awaited, Cursor, End, Event, Fit, Hit, Phase, Trigger};
use super::input::{Button, Device, Input, Key, Modifiers};
use super::marks::Shown;
use super::probe::{Answer, Probed, Step, near};
use crate::gpu::shaders as wgsl;
use crate::scene::mark::MarkKind;
use crate::scene::{Action, Control, Gestures as Inputs};
use crate::{Camera, Pending, Row, Rows, Scene, Value};

/// CSS pixels a press moves before it drags or pans.
const SLOP: f32 = 4.0;
/// Clicks this close in seconds, and in CSS pixels, make a double click.
const DOUBLE: f64 = 0.4;
const DOUBLE_REACH: f32 = 6.0;
/// A drag released this many seconds after its last move does not coast.
const HELD: f64 = 0.06;
/// Degrees turned per CSS pixel of turning drag.
const TURN: f64 = 0.3;
/// How far one key step moves: CSS pixels of pan, degrees of turn, and zoom levels.
const STEP: f64 = 100.0;
const STEP_TURN: f64 = 15.0;
const STEP_ZOOM: f64 = 0.5;
/// CSS pixels of wheel per zoom level. A browser reports a trackpad pinch as the wheel with
/// Control held, 100 pixels for each factor of e the fingers spread, so with Control the wheel
/// zooms as far as the fingers spread.
const WHEEL: f64 = 400.0;
const WHEEL_PINCH: f64 = 100.0 * std::f64::consts::LN_2;

#[derive(Default)]
pub(crate) enum Gesture {
    #[default]
    Idle,
    /// A pointer pressed at `from`, now at `trigger`. `answer` is `None` while its probe is in
    /// flight. `earlier` is a previous press released here before its own answer arrived. It clicks
    /// first, using this press's answer.
    Press {
        pointer: u32,
        button: Button,
        from: [f32; 2],
        trigger: Trigger,
        answer: Option<Answer>,
        released: bool,
        earlier: Option<(Button, Trigger)>,
        /// When it began, on the view's clock.
        since: f64,
    },
    /// A touch or pen held still long enough to open a menu. Its release does nothing more.
    Held {
        pointer: u32,
    },
    /// A connection drawn from `from` toward the pointer at `to`. `anchor` is where it starts on
    /// screen, once known. `locating` finds it when the press did not give it.
    Connect {
        pointer: u32,
        from: End,
        edge: Option<Row>,
        anchor: Option<[f32; 2]>,
        locating: Option<Pending<Option<[f32; 2]>>>,
        to: [f32; 2],
    },
    /// A row dragged by `pointer`. `grab` is the hit point minus the press point, in CSS pixels, so
    /// the row keeps its offset from the pointer. `from` is what the row's position fields held
    /// when the drag began, a missing value as `None` (as for a row a layout places), which a
    /// cancel writes back exactly.
    Drag {
        pointer: u32,
        probed: Probed,
        grab: [f32; 2],
        from: Option<[Option<f64>; 2]>,
    },
    Pan {
        pointer: u32,
        last: [f32; 2],
    },
    /// A drag of the playhead line, which moves the coordinate shown with the pointer.
    Scrub {
        pointer: u32,
    },
    /// A drag turning a map or plane about the ground under `about`, where it was pressed, or with
    /// `tilt` only tilting it.
    Turn {
        pointer: u32,
        about: [f32; 2],
        last: [f32; 2],
        tilt: bool,
    },
    Pinch {
        pointers: [(u32, [f32; 2]); 2],
    },
    /// A box between the press and the pointer, selecting the rows inside it, or with `zooms`
    /// framing it.
    Box {
        pointer: u32,
        from: [f32; 2],
        to: [f32; 2],
        zooms: bool,
    },
}

impl Gesture {
    /// Whether `pointer` takes part in it.
    fn holds(&self, pointer: u32) -> bool {
        match self {
            Gesture::Idle => false,
            Gesture::Pinch { pointers } => pointers.iter().any(|(p, _)| *p == pointer),
            Gesture::Press { pointer: p, .. }
            | Gesture::Held { pointer: p }
            | Gesture::Connect { pointer: p, .. }
            | Gesture::Drag { pointer: p, .. }
            | Gesture::Pan { pointer: p, .. }
            | Gesture::Scrub { pointer: p }
            | Gesture::Turn { pointer: p, .. }
            | Gesture::Box { pointer: p, .. } => *p == pointer,
        }
    }
}

/// The input a drag with `button` is.
fn source(button: Button) -> Control {
    match button {
        Button::Primary => Control::Primary,
        Button::Secondary => Control::Secondary,
        Button::Middle => Control::Middle,
    }
}

/// The point between two fingers.
fn between(fingers: [(u32, [f32; 2]); 2]) -> [f32; 2] {
    [f32::midpoint(fingers[0].1[0], fingers[1].1[0]), f32::midpoint(fingers[0].1[1], fingers[1].1[1])]
}

/// Whether two fingers do anything with `modifiers` held.
fn two_fingers(inputs: &Inputs, modifiers: Modifiers) -> bool {
    [Control::Pinch, Control::Twist, Control::Slide].into_iter().any(|s| inputs.get(s, modifiers) != Action::None)
}

#[derive(Default)]
pub(crate) struct Gestures {
    pub(crate) now: Gesture,
    /// Counts cancels and the pointer leaving. A probe answers only the session it was asked in,
    /// so an answer asked for before one of these lands unused.
    pub(crate) session: u64,
    /// The rows the keys step through.
    pub(crate) keys: Stepping,
    /// The time of the input being handled, on the clock of whatever feeds the view its input.
    time: f64,
    /// The last click: when, where, on which row, and where the camera was.
    clicked: Option<(f64, [f32; 2], Option<Row>, Camera)>,
    /// How fast the current drag or pinch moves the camera, per second, and when it last moved.
    velocity: Move,
    moved: Option<f64>,
}

/// The keys' stepping: the row they point at, which keeps the hover until the pointer acts, the
/// step being found, and keys pressed while it is.
#[derive(Default)]
pub(crate) struct Stepping {
    pub(crate) at: Option<Hit>,
    finding: Option<Finding>,
    queued: Vec<(Key, Modifiers)>,
}

/// A step the GPU is finding: the key that asked for it, and the modifiers held.
struct Finding {
    key: Key,
    modifiers: Modifiers,
}

impl Gestures {
    /// The cursor for the gesture under way, or for what lies under the pointer: the playhead line
    /// when `on_line`, or else the row `hovered`.
    pub(crate) fn cursor(&self, hovered: Option<&Probed>, scene: &Scene, on_line: bool) -> Cursor {
        match &self.now {
            Gesture::Drag { .. } | Gesture::Pan { .. } | Gesture::Turn { .. } | Gesture::Pinch { .. } => {
                Cursor::Grabbing
            }
            Gesture::Box { .. } | Gesture::Connect { .. } => Cursor::Crosshair,
            Gesture::Scrub { .. } => Cursor::Across,
            _ if on_line => Cursor::Across,
            _ => match hovered.and_then(|p| scene.marks.get(p.hit.index)) {
                Some(mark) if mark.style().interaction.drag => Cursor::Grab,
                Some(mark) if mark.style().interaction.select => Cursor::Pointer,
                _ => Cursor::Default,
            },
        }
    }

    /// Blends a move of `by` into the velocity, smoothed over about 50 ms of input time.
    fn track(&mut self, by: Move) {
        let dt = self.moved.map_or(0.0, |at| self.time - at);
        self.moved = Some(self.time);
        if dt > 0.0 {
            let k = (dt / 0.05).min(1.0);
            let blend = |v: f64, moved: f64| v + (moved / dt - v) * k;
            let Move { pan, turn, zoom } = self.velocity;
            self.velocity = Move {
                pan: [blend(pan[0], by.pan[0]), blend(pan[1], by.pan[1])],
                turn: [blend(turn[0], by.turn[0]), blend(turn[1], by.turn[1])],
                zoom: blend(zoom, by.zoom),
            };
        }
    }

    /// The velocity a release coasts with: none if the pointer never moved, or stopped for over
    /// `HELD` before the release.
    fn release(&mut self) -> Move {
        let held = self.moved.is_none_or(|at| self.time - at > HELD);
        let velocity = std::mem::take(&mut self.velocity);
        self.moved = None;
        if held { Move::default() } else { velocity }
    }
}

impl View {
    /// Handles one pointer, wheel, or key input at `time`, in seconds on the same clock as frame
    /// times. Events it causes queue for [`events`](View::events). Double clicks and flings measure
    /// the time between inputs. Returns whether the view used the input, so the platform can skip
    /// its default handling: scrolling the page, its context menu, or moving focus.
    pub fn input(&mut self, input: &Input, time: f64) -> bool {
        if !self.sized() {
            return false;
        }
        if time.is_finite() {
            self.gestures.time = time;
        }
        let device = self.pointing().device;
        let used = match *input {
            Input::Down { pointer, point, button, modifiers, device } => {
                self.follow_pointer(Trigger { point, modifiers, device });
                self.down(pointer, button)
            }
            Input::Move { pointer, point, modifiers, device } => {
                self.follow_pointer(Trigger { point, modifiers, device });
                self.moved(pointer, point);
                true
            }
            Input::Up { pointer, point, modifiers } => {
                self.follow_pointer(Trigger { point, modifiers, device });
                self.up(pointer, point)
            }
            Input::Cancel { pointer } => self.cancel(Some(pointer)),
            Input::Blur => {
                // Losing focus stops everything: every pointer and the keys are cancelled, then the
                // pointer leaves, so what was asked for before lands unused and the hover clears
                // until the pointer moves again.
                self.cancel(None);
                self.left();
                false
            }
            Input::Wheel { point, delta, modifiers } => self.wheel(point, delta, modifiers),
            Input::Key { key, down: true, modifiers } => self.key(key, modifiers),
            Input::Key { .. } => false,
            Input::Leave => {
                self.left();
                false
            }
        };
        self.wake();
        used
    }

    /// Records the pointer at `trigger`: channels reading the pointer evaluate again, and the
    /// pointer takes the hover back from the keys.
    fn follow_pointer(&mut self, trigger: Trigger) {
        self.set_pointer(Some(trigger));
        self.gestures.keys.at = None;
    }

    fn set_pointer(&mut self, trigger: Option<Trigger>) {
        self.pointer = trigger;
        for shown in &mut self.marks {
            shown.dirty_rows(shown.channels_reading(crate::expr::compile::Deps::POINTER), None);
        }
    }

    /// Where the pointer last acted, the modifier keys held, and its device. The default once it
    /// leaves.
    fn pointing(&self) -> Trigger {
        self.pointer.unwrap_or_default()
    }

    /// Handles the pointer leaving. If no gesture is in progress, its probes are dropped, including
    /// one being read back, and the hover clears unless the keys point at a row.
    fn left(&mut self) {
        let trigger = self.pointing();
        self.set_pointer(None);
        if matches!(self.gestures.now, Gesture::Idle) {
            self.gestures.session += 1;
            self.probing.wanted = None;
            self.probing.latest = None;
            if self.gestures.keys.at.is_none() {
                self.hover(None, trigger);
            }
        }
    }

    fn down(&mut self, pointer: u32, button: Button) -> bool {
        let trigger = self.pointing();
        let point = trigger.point;
        let inputs = self.scene.controls.gestures;
        let earlier = match self.gestures.now {
            Gesture::Press { pointer: first, trigger: Trigger { point: at, .. }, .. }
            | Gesture::Pan { pointer: first, last: at, .. }
                if first != pointer && two_fingers(&inputs, trigger.modifiers) =>
            {
                self.rig.hold();
                self.gestures.release();
                self.gestures.now = Gesture::Pinch { pointers: [(first, at), (pointer, point)] };
                return true;
            }
            Gesture::Press { button, trigger: before, answer: None, released: true, .. } => {
                near(before.point, point, DOUBLE_REACH).then_some((button, before))
            }
            Gesture::Idle => None,
            _ => return true,
        };
        self.rig.hold();
        // Every button presses alike, and `pressed` decides what its input does.
        let answer = self.probing.at(point);
        if answer.is_none() {
            self.probing.wanted = Some(point);
        }
        let since = self.clock.now();
        self.gestures.now =
            Gesture::Press { pointer, button, from: point, trigger, answer, released: false, earlier, since };
        true
    }

    fn moved(&mut self, pointer: u32, point: [f32; 2]) {
        let pointing = self.pointing();
        match &mut self.gestures.now {
            Gesture::Idle => self.probing.wanted = Some(point),
            Gesture::Press { pointer: p, trigger, .. } if *p == pointer => {
                *trigger = pointing;
                self.pressed();
            }
            Gesture::Drag { pointer: p, .. } if *p == pointer => self.drag(Phase::Move, pointing),
            Gesture::Scrub { pointer: p } if *p == pointer => self.seek(point),
            Gesture::Box { pointer: p, to, .. } if *p == pointer => *to = point,
            Gesture::Connect { pointer: p, to, .. } if *p == pointer => {
                *to = point;
                self.probing.wanted = Some(point);
            }
            Gesture::Pan { pointer: p, last } if *p == pointer => {
                let from = std::mem::replace(last, point);
                self.drive(
                    from,
                    Move { pan: [point[0] - from[0], point[1] - from[1]].map(f64::from), ..Move::default() },
                );
            }
            Gesture::Turn { pointer: p, about, last, tilt } if *p == pointer => {
                let (about, from, tilt) = (*about, std::mem::replace(last, point), *tilt);
                let across = if tilt { 0.0 } else { f64::from(point[0] - from[0]) * TURN };
                self.drive(about, Move { turn: [across, -f64::from(point[1] - from[1]) * TURN], ..Move::default() });
            }
            Gesture::Pinch { pointers } => {
                let Some(i) = pointers.iter().position(|(p, _)| *p == pointer) else { return };
                let before = *pointers;
                pointers[i].1 = point;
                let after = *pointers;
                self.pinched(before, after);
            }
            _ => {}
        }
    }

    /// Moves the camera by `by` about screen point `about`, as a drag or a pinch does, and notes
    /// how fast for when it is released.
    fn drive(&mut self, about: [f32; 2], by: Move) {
        self.gestures.track(by);
        self.steer(about.map(f64::from), by);
    }

    /// Ends a drag or pinch: the camera coasts on about screen point `about` at the speed it left
    /// the hand with.
    fn coast(&mut self, about: [f32; 2]) {
        let velocity = self.gestures.release();
        if self.moves() {
            self.rig.fling(about.map(f64::from), velocity);
        }
        self.gestures.now = Gesture::Idle;
    }

    /// Moves the camera as two fingers moved from `before` to `after`, as the gestures say: sliding
    /// together pans or tilts, twisting turns, and pinching zooms, all in one move about the point
    /// between where the fingers were.
    fn pinched(&mut self, before: [(u32, [f32; 2]); 2], after: [(u32, [f32; 2]); 2]) {
        let spread = |p: [(u32, [f32; 2]); 2]| (p[0].1[0] - p[1].1[0]).hypot(p[0].1[1] - p[1].1[1]).max(1.0);
        let angle = |p: [(u32, [f32; 2]); 2]| f64::from(p[1].1[1] - p[0].1[1]).atan2(f64::from(p[1].1[0] - p[0].1[0]));
        let (from, to) = (between(before), between(after));
        let slide = [to[0] - from[0], to[1] - from[1]].map(f64::from);
        let (inputs, modifiers, turns) = (self.scene.controls.gestures, self.pointing().modifiers, self.turns());
        let mut by = Move::default();
        match inputs.get(Control::Slide, modifiers) {
            Action::Pan => by.pan = slide,
            Action::Tilt if turns => by.turn[1] = -slide[1] * TURN,
            _ => {}
        }
        if inputs.get(Control::Twist, modifiers) == Action::Turn && turns {
            // Fingers turning clockwise turn the ground with them, so the bearing turns the other way.
            by.turn[0] = -(((angle(after) - angle(before)).to_degrees() + 540.0).rem_euclid(360.0) - 180.0);
        }
        if inputs.get(Control::Pinch, modifiers) == Action::Zoom {
            by.zoom = f64::from(spread(after) / spread(before)).log2();
        }
        self.drive(from, by);
    }

    fn up(&mut self, pointer: u32, point: [f32; 2]) -> bool {
        let pointing = self.pointing();
        match &mut self.gestures.now {
            Gesture::Press { pointer: p, released, trigger, .. } if *p == pointer => {
                *trigger = pointing;
                *released = true;
                self.pressed();
            }
            Gesture::Drag { pointer: p, .. } if *p == pointer => {
                self.drag(Phase::End, pointing);
                self.gestures.now = Gesture::Idle;
            }
            Gesture::Pan { pointer: p, last: about } | Gesture::Turn { pointer: p, about, .. } if *p == pointer => {
                let about = *about;
                self.coast(about);
            }
            Gesture::Held { pointer: p } | Gesture::Scrub { pointer: p } if *p == pointer => {
                self.gestures.now = Gesture::Idle;
            }
            Gesture::Pinch { pointers } if pointers.iter().any(|(p, _)| *p == pointer) => {
                // The motion coasts on from between the fingers. Where one finger pans, the finger
                // still down pans on instead, at the speed the two were sliding.
                let (about, [first, second]) = (between(*pointers), *pointers);
                let (rest, last) = if first.0 == pointer { second } else { first };
                let inputs = self.scene.controls.gestures;
                let pans = inputs.get(source(Button::Primary), pointing.modifiers) == Action::Pan;
                let slid = self.gestures.velocity.pan;
                if pans {
                    self.gestures.velocity.pan = [0.0; 2];
                }
                self.coast(about);
                if pans {
                    self.gestures.velocity.pan = slid;
                    self.gestures.moved = Some(self.gestures.time);
                    self.gestures.now = Gesture::Pan { pointer: rest, last };
                }
            }
            Gesture::Box { pointer: p, from, zooms, .. } if *p == pointer => {
                let (corners, zooms) = ([*from, point], *zooms);
                self.gestures.now = Gesture::Idle;
                if !near(corners[0], corners[1], SLOP) {
                    self.boxed(corners, zooms, pointing);
                }
            }
            Gesture::Connect { pointer: p, .. } if *p == pointer => {
                let Gesture::Connect { from, edge, .. } = std::mem::take(&mut self.gestures.now) else { return true };
                let hits = self.pick(point, self.scene.controls.pick_radius);
                self.events.tell_after(hits, Awaited::Connect { from, edge, trigger: pointing });
            }
            _ => return false,
        }
        true
    }

    /// Stops what `pointer` is doing, or with `None` what every pointer and the keys are doing,
    /// without acting on it: a drag reports [`Phase::Cancel`] with the row back where it started,
    /// and nothing coasts, clicks, selects, connects, or opens a menu. A new session starts, so
    /// probes asked for before land unused. Returns whether it stopped anything.
    fn cancel(&mut self, pointer: Option<u32>) -> bool {
        let pointers =
            pointer.is_none_or(|p| self.gestures.now.holds(p)) && !matches!(self.gestures.now, Gesture::Idle);
        let keys = &self.gestures.keys;
        let keys = pointer.is_none() && (keys.at.is_some() || keys.finding.is_some() || !keys.queued.is_empty());
        if !pointers && !keys {
            return false;
        }
        if pointers {
            if matches!(self.gestures.now, Gesture::Drag { .. }) {
                self.drag(Phase::Cancel, self.pointing());
            }
            self.gestures.now = Gesture::Idle;
            self.gestures.release();
        }
        if keys {
            let pointed = self.gestures.keys.at.is_some();
            // A step not yet probed is dropped, and the answer of one in flight goes unused.
            self.gestures.keys = Stepping::default();
            self.probing.step = None;
            if pointed {
                self.hover(None, Trigger { point: self.middle(), device: Device::Keyboard, ..Trigger::default() });
            }
        }
        self.gestures.session += 1;
        self.probing.wanted = None;
        true
    }

    /// Acts on a box dragged between screen points `corners`: selects the rows inside it, or with
    /// `zooms` frames it.
    fn boxed(&mut self, corners: [[f32; 2]; 2], zooms: bool, trigger: Trigger) {
        if !zooms {
            self.select_box(corners, trigger);
            return;
        }
        // The box frames the ground under its four corners.
        let [a, b] = corners;
        let view = self.projected();
        let under = [a, [a[0], b[1]], b, [b[0], a[1]]].map(|p| view.position(view.under(p.map(f64::from), 0.0)));
        let min = std::array::from_fn(|k| under.iter().map(|p| p[k]).fold(f64::INFINITY, f64::min));
        let max = std::array::from_fn(|k| under.iter().map(|p| p[k]).fold(f64::NEG_INFINITY, f64::max));
        self.fit(Fit::Bounds { min, max });
    }

    /// Handles a probe's answer at `point`. A press waiting for it decides what to do. Otherwise
    /// the answer sets the hover, unless the keys point at a row.
    pub(super) fn landed(&mut self, point: [f32; 2], answer: Answer) {
        if let Gesture::Press { from, answer: waiting @ None, .. } = &mut self.gestures.now
            && near(*from, point, 0.5)
        {
            *waiting = Some(answer.clone());
            self.probing.latest = Some((point, answer));
            self.pressed();
            return;
        }
        let hit = answer.hit.as_ref().map(|probed| probed.hit.clone());
        self.probing.latest = Some((point, answer));
        if self.gestures.keys.at.is_none() {
            self.hover(hit, Trigger { point, ..self.pointing() });
        }
    }

    /// Hovers `hit`, reporting a change when the row or the traced sample differs, as its frame,
    /// where it lies, or what the line draws there. A row the application hovered stays until the
    /// pointer or keys hover a row, or leave one.
    fn hover(&mut self, hit: Option<Hit>, trigger: Trigger) {
        let spot = hit.as_ref().map(|h| (h.row.clone(), h.sample));
        if spot == self.focus.spot {
            return;
        }
        self.focus.spot = spot;
        let row = hit.as_ref().map(|h| h.row.clone());
        if row != self.focus.hovered {
            self.focus.hovered = row;
            self.hover_changed();
        }
        self.events.tell(Event::Hovered { hit, trigger });
    }

    /// Decides what a press does, by what its input does. A box starts regardless of what lies
    /// under the press, and a primary press on the playhead line drags the line. Otherwise a
    /// release clicks or opens a menu, and a move turns, connects, drags the row, or does its
    /// input's action. A click, and a drag that a row under the press could take, wait for the
    /// probe's answer to say what lies there. A turn takes no row.
    fn pressed(&mut self) {
        let Gesture::Press { pointer, button, from, trigger, answer, released, earlier, .. } = &self.gestures.now
        else {
            return;
        };
        let (pointer, button, from, trigger, released) = (*pointer, *button, *from, *trigger, *released);
        let (answer, clicked) = (answer.clone(), earlier.is_some());
        let action = self.scene.controls.gestures.get(source(button), trigger.modifiers);
        let to = trigger.point;
        if matches!(action, Action::Box | Action::ZoomBox) && !near(from, to, SLOP) {
            let zooms = action == Action::ZoomBox;
            if released {
                self.gestures.now = Gesture::Idle;
                self.boxed([from, to], zooms, trigger);
            } else {
                self.gestures.now = Gesture::Box { pointer, from, to, zooms };
            }
            return;
        }
        // Whatever lies under it, a press on the playhead line drags the line once it moves.
        if button == Button::Primary && !released && self.on_playhead(from) {
            if !near(from, to, SLOP) {
                self.gestures.now = Gesture::Scrub { pointer };
                self.seek(to);
            }
            return;
        }
        let turns = matches!(action, Action::Turn | Action::Tilt) && self.turns();
        let takes = !turns && (self.connects() || self.scene.marks.iter().any(|m| m.style().interaction.drag));
        let hit = match answer {
            Some(answer) => answer.hit,
            None if released || clicked || takes => return,
            None => None,
        };
        let earlier = match &mut self.gestures.now {
            Gesture::Press { earlier, .. } => earlier.take(),
            _ => None,
        };
        if let Some((button, trigger)) = earlier {
            self.tap(button, hit.clone(), trigger);
        }
        if released {
            self.gestures.now = Gesture::Idle;
            self.tap(button, hit, trigger);
            return;
        }
        if near(from, to, SLOP) {
            return;
        }
        if turns {
            self.gestures.now = Gesture::Turn { pointer, about: from, last: from, tilt: action == Action::Tilt };
            self.moved(pointer, to);
            return;
        }
        if self.connects()
            && let Some((from, edge, anchor)) =
                hit.as_ref().and_then(|probed| self.connect_from(probed, action == Action::Connect))
        {
            let locating = anchor.is_none().then(|| self.screen_of(&from.row));
            self.gestures.now = Gesture::Connect { pointer, from, edge, anchor, locating, to };
            return;
        }
        let drags =
            |probed: &Probed| self.scene.marks.get(probed.hit.index).is_some_and(|m| m.style().interaction.drag);
        match hit {
            Some(probed) if drags(&probed) => {
                let grab = [probed.hit.point[0] - from[0], probed.hit.point[1] - from[1]];
                let held = self.held(&probed.hit);
                self.gestures.now = Gesture::Drag { pointer, probed, grab, from: held };
                self.drag(Phase::Start, trigger);
            }
            // Every other action pans here: a turn where the camera cannot turn, and a connection
            // from nothing that connects.
            _ if action != Action::None => {
                self.gestures.now = Gesture::Pan { pointer, last: from };
                self.moved(pointer, to);
            }
            _ => self.gestures.now = Gesture::Idle,
        }
    }

    /// A press released where it began: a click, a menu for the secondary button, and nothing for
    /// the middle button, which only drags. On a plot that shows an axis coordinate, a click on the
    /// plot first moves it there.
    fn tap(&mut self, button: Button, hit: Option<Probed>, trigger: Trigger) {
        match button {
            Button::Secondary => self.menu(trigger),
            Button::Middle => {}
            Button::Primary => {
                if self.seeks() && self.on_plot(trigger.point) {
                    self.seek(trigger.point);
                }
                self.click(hit, trigger);
            }
        }
    }

    fn click(&mut self, hit: Option<Probed>, trigger: Trigger) {
        let now = self.gestures.time;
        let row = hit.as_ref().map(|p| p.hit.row.clone());
        let last = self.gestures.clicked.take();
        let again = last
            .as_ref()
            .is_some_and(|(_, p, _, camera)| near(*p, trigger.point, DOUBLE_REACH) && *camera == self.camera);
        let double = again && last.as_ref().is_some_and(|(at, _, r, _)| now - at < DOUBLE && *r == row);
        if !double {
            self.gestures.clicked = Some((now, trigger.point, row, self.camera));
        }
        let toggle = trigger.modifiers.toggles();
        match hit {
            Some(Probed { hit, .. }) => {
                self.events.tell(Event::Click { hit: hit.clone(), trigger });
                if double {
                    self.events.tell(Event::Open { hit: hit.clone(), trigger });
                }
                if again && !double && !toggle && self.scene.controls.cycle {
                    // Select the next row under the point once a pick lists them, nearest first.
                    let hits = self.pick(trigger.point, self.scene.controls.pick_radius);
                    let after = self.focus.selection.last().cloned();
                    self.events.tell_after(hits, Awaited::Cycle { after, trigger });
                } else if self.selects(hit.index) {
                    self.select_row(hit.row, toggle, trigger);
                }
            }
            None if double => self.fit(Fit::All),
            None if !toggle => self.reselect(Vec::new(), Some(trigger)),
            None => {}
        }
    }

    /// Selects `row` alone, or with `toggle` toggles it in the selection.
    fn select_row(&mut self, row: Row, toggle: bool, trigger: Trigger) {
        let mut selection = if toggle { self.focus.selection.clone() } else { Vec::new() };
        match selection.iter().position(|r| *r == row) {
            Some(i) if toggle => {
                selection.remove(i);
            }
            Some(_) => {}
            None => selection.push(row),
        }
        self.reselect(selection, Some(trigger));
    }

    /// Sets the selection, reporting a change if it differs. `trigger` is `None` when the data,
    /// not the user, changed it.
    pub(super) fn reselect(&mut self, selection: Vec<Row>, trigger: Option<Trigger>) {
        if selection != self.focus.selection {
            self.focus.selection.clone_from(&selection);
            self.focus.dirty = true;
            self.events.tell(Event::Selection { rows: Rows::group(selection), trigger });
        }
    }

    /// Reports where the dragged row goes. With the pointer at `trigger`, the hit point moves with
    /// it from the press, at the depth where the drag started. A cancel writes back what the row's position fields held, missing
    /// values included, however the camera has moved since. It reports the row where those
    /// fields placed it, or where it was drawn when they held nothing.
    fn drag(&mut self, phase: Phase, trigger: Trigger) {
        let Gesture::Drag { probed, grab, from, .. } = &self.gestures.now else { return };
        let (position, place) = match (phase, *from) {
            (Phase::Cancel, Some(held)) => match held {
                [Some(x), Some(y)] => ([x, y, probed.hit.position[2]], Some(held)),
                _ => (probed.hit.position, Some(held)),
            },
            (Phase::Cancel, None) => (probed.hit.position, None),
            _ => {
                let view = self.projected();
                let at = [trigger.point[0] + grab[0], trigger.point[1] + grab[1]];
                let position = view.position(view.unproject(at.map(f64::from), f64::from(probed.depth)));
                (position, Some([Some(position[0]), Some(position[1])]))
            }
        };
        let row = probed.hit.row.clone();
        let patch = place.and_then(|place| super::arranged(&self.scene, vec![(row, place)]).into_iter().next());
        self.events.tell(Event::Drag { phase, hit: probed.hit.clone(), position, patch, trigger });
    }

    /// What `hit`'s row's position fields hold in the table its frame drew: its mark's x and y
    /// fields, or its point, each missing value as `None`. `None` when its mark places it by an
    /// expression, or the table no longer holds the row.
    fn held(&self, hit: &Hit) -> Option<[Option<f64>; 2]> {
        let crate::Mark::Vertices(mark) = self.scene.marks.get(hit.index)? else { return None };
        let table = &self.marks.get(hit.index)?.holding.as_ref()?.table;
        table.row(hit.row.id.as_ref())?;
        let value = |field: &str| table.get(hit.row.id.clone(), field);
        let number = |field: &str| match value(field) {
            Some(Value::Number(v)) => Some(v),
            _ => None,
        };
        Some(match &mark.position {
            None => match value(mark.point_field()) {
                Some(Value::Point([x, y])) => [Some(x), Some(y)],
                _ => [None, None],
            },
            Some([x, y]) => [number(x.field_name()?), number(y.field_name()?)],
        })
    }

    /// Shows the axis coordinate under `point` on a plot, reporting it when it changes.
    fn seek(&mut self, point: [f32; 2]) {
        if let Some([at, ..]) = self.position(point)
            && at != self.at
        {
            self.set_at(at);
            self.events.tell(Event::At(at));
        }
    }

    /// The touch input the view takes from the page, as CSS `touch-action` names it: `none` when a
    /// finger dragging does something here (an input, a draggable mark, or a connection),
    /// `pan-x pan-y` when only two fingers do, so one finger scrolls the page, and otherwise
    /// `manipulation`, so the page pans and zooms.
    #[cfg_attr(not(target_arch = "wasm32"), expect(dead_code, reason = "only a page hands touch input to the view"))]
    pub(crate) fn touch_action(&self) -> &'static str {
        let inputs = &self.scene.controls.gestures;
        let still = Modifiers::default();
        let drags = self.scene.marks.iter().any(|m| m.style().interaction.drag);
        if inputs.get(Control::Primary, still) != Action::None || drags || self.connects() {
            "none"
        } else if two_fingers(inputs, still) {
            "pan-x pan-y"
        } else {
            "manipulation"
        }
    }

    /// Whether `point`, in CSS pixels, lies on the playhead line: within the probe radius across
    /// it, on the plot.
    pub(super) fn on_playhead(&self, point: [f32; 2]) -> bool {
        let x = f64::from(point[0]);
        self.on_plot(point) && self.playhead_line().is_some_and(|at| (x - at).abs() <= f64::from(self.probe_radius()))
    }

    /// Whether `point`, in CSS pixels, lies on the plot, inside its axes.
    fn on_plot(&self, point: [f32; 2]) -> bool {
        let [left, top, right, bottom] = self.edges();
        let [x, y] = point.map(f64::from);
        (left..=right).contains(&x) && (top..=bottom).contains(&y)
    }

    /// Whether any input connects, so a press on an edge's end connects too.
    fn connects(&self) -> bool {
        self.scene.controls.gestures.any(Action::Connect)
    }

    /// Whether a row is being dragged. Rows it moves then update without easing.
    pub(super) fn dragging(&self) -> bool {
        matches!(self.gestures.now, Gesture::Drag { .. })
    }

    /// Whether the camera can turn: a map camera.
    fn turns(&self) -> bool {
        matches!(self.camera, Camera::Map { .. })
    }

    /// Whether clicking a row of mark `mark` selects it.
    fn selects(&self, mark: usize) -> bool {
        self.scene.marks.get(mark).is_some_and(|m| m.style().interaction.select)
    }

    /// Where a connection starts from what a press hit: at a vertex when the press's input
    /// `connects`, or, for an edge with ends, at the end that stays (the end pressed nearer
    /// detaches). Also returns the edge, and the start's screen point when known.
    fn connect_from(&self, probed: &Probed, connects: bool) -> Option<(End, Option<Row>, Option<[f32; 2]>)> {
        let hit = &probed.hit;
        let shown = self.marks.get(hit.index)?;
        match shown.kind() {
            MarkKind::Vertices if connects => Some((End { row: hit.row.clone() }, None, Some(hit.point))),
            MarkKind::Edges => {
                let crate::Mark::Edges(edges) = &shown.mark else { return None };
                let (first, second) = edges.ends.as_ref()?;
                let stays = if probed.end == 0 { second } else { first };
                let row = self.referenced(&hit.row, stays)?;
                Some((End { row }, Some(hit.row.clone()), None))
            }
            _ => None,
        }
    }

    /// Picks what lies under the trigger's point, for a menu reported in order once the pick
    /// resolves.
    fn menu(&mut self, trigger: Trigger) {
        let hits = self.pick(trigger.point, self.scene.controls.pick_radius);
        self.events.tell_after(hits, Awaited::Menu(trigger));
    }

    /// Turns intents whose picks resolved into events, in order. Also takes the keys' rows once
    /// picked, anchors a connection being drawn at its start once located, and opens a menu for a
    /// long press.
    pub(super) fn settle_gestures(&mut self) {
        if let Gesture::Connect { anchor, locating: Some(locating), .. } = &mut self.gestures.now
            && let Some(found) = locating.take()
        {
            *anchor = found.ok().flatten();
            if let Gesture::Connect { locating, .. } = &mut self.gestures.now {
                *locating = None;
            }
        }
        let mut events = std::mem::take(&mut self.events);
        events.settle(|hits, awaited| self.finish(hits, awaited));
        self.events = events;
        self.held_long();
    }

    /// The event `awaited` produces from its pick's hits, if any: an intent, or the selection
    /// change of a cycling click.
    fn finish(&mut self, hits: Vec<Hit>, awaited: Awaited) -> Option<Event> {
        Some(match awaited {
            Awaited::Menu(trigger) => Event::Menu { hits, trigger },
            Awaited::Connect { from, edge, trigger } => {
                let vertex = |hit: &&Hit| {
                    self.marks.get(hit.index).is_some_and(|m| m.kind() == MarkKind::Vertices) && hit.row != from.row
                };
                let to = hits.iter().find(vertex).map(|hit| End { row: hit.row.clone() });
                Event::Connect { from, to, edge, trigger }
            }
            Awaited::Cycle { after, trigger } => {
                let mut rows: Vec<Row> = Vec::new();
                for hit in hits.into_iter().filter(|hit| self.selects(hit.index)) {
                    if !rows.contains(&hit.row) {
                        rows.push(hit.row);
                    }
                }
                let next = after.and_then(|row| rows.iter().position(|r| *r == row)).map_or(0, |i| i + 1);
                let selection = vec![rows.get(next % rows.len().max(1))?.clone()];
                if selection == self.focus.selection {
                    return None;
                }
                self.focus.selection.clone_from(&selection);
                self.focus.dirty = true;
                Event::Selection { rows: Rows::group(selection), trigger: Some(trigger) }
            }
        })
    }

    /// Opens a menu where a touch or pen has been held still for the controls' `press` duration.
    fn held_long(&mut self) {
        let press = self.scene.controls.press.as_secs_f64();
        let Gesture::Press { pointer, from, trigger, released: false, since, .. } = self.gestures.now else { return };
        let still = near(from, trigger.point, SLOP) && matches!(trigger.device, Device::Touch | Device::Pen);
        if still && press > 0.0 && self.clock.now() - since >= press {
            self.gestures.now = Gesture::Held { pointer };
            self.menu(trigger);
        }
    }

    /// Whether a touch or pen is pressed while long presses open menus, so frames keep running to
    /// detect a long press.
    pub(crate) fn holding(&self) -> bool {
        matches!(self.gestures.now, Gesture::Press { released: false, trigger, .. }
            if matches!(trigger.device, Device::Touch | Device::Pen))
            && !self.scene.controls.press.is_zero()
    }

    /// Zooms, pans, turns, or tilts about the point under the wheel, as the wheel's input says.
    /// Otherwise leaves the wheel to the page. The wheel scrolls the view as it would a page, so it
    /// pans and turns the opposite way to a drag. One event zooms a level at most.
    fn wheel(&mut self, point: [f32; 2], delta: [f32; 2], modifiers: Modifiers) -> bool {
        let [dx, dy] = delta.map(f64::from);
        let by = match self.scene.controls.gestures.get(Control::Wheel, modifiers) {
            Action::Zoom => {
                let per_level = if modifiers.control { WHEEL_PINCH } else { WHEEL };
                Move { zoom: (-dy / per_level).clamp(-1.0, 1.0), ..Move::default() }
            }
            Action::Turn if self.turns() => Move { turn: [-dx * TURN, dy * TURN], ..Move::default() },
            Action::Tilt if self.turns() => Move { turn: [0.0, dy * TURN], ..Move::default() },
            Action::Pan | Action::Turn | Action::Tilt => Move { pan: [-dx, -dy], ..Move::default() },
            _ => return false,
        };
        self.rig.owe(point.map(f64::from), by);
        true
    }

    /// The row the keys point at, as a hit at the point where the row lies now.
    fn pointed(&self) -> Option<Hit> {
        let mut hit = self.gestures.keys.at.clone()?;
        let view = self.projected();
        if let Some(screen) = view.screen(view.world(hit.position)) {
            hit.point = [screen[0] as f32, screen[1] as f32];
        }
        Some(hit)
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) -> bool {
        let controls = self.scene.controls;
        // The keys act on the row they point at, wherever the pointer is.
        let stepped = self.pointed();
        let point = stepped.as_ref().map_or_else(|| self.middle(), |hit| hit.point);
        let trigger = Trigger { point, modifiers, device: Device::Keyboard };
        if controls.keyboard {
            match (key, &stepped) {
                (Key::Tab, _) => return self.step(key, modifiers),
                (Key::Left | Key::Right | Key::Up | Key::Down, Some(_)) => {
                    if self.step(key, modifiers) {
                        return true;
                    }
                }
                (Key::Enter, Some(hit)) => {
                    self.events.tell(Event::Open { hit: hit.clone(), trigger });
                    return true;
                }
                (Key::Space, Some(hit)) if self.selects(hit.index) => {
                    self.select_row(hit.row.clone(), true, trigger);
                    return true;
                }
                (Key::Escape, Some(_)) => {
                    self.gestures.keys.at = None;
                    self.hover(None, trigger);
                    return true;
                }
                _ => {}
            }
        }
        match key {
            Key::Delete | Key::Backspace if controls.delete && !self.focus.selection.is_empty() => {
                self.events.tell(Event::Delete { rows: Rows::group(self.focus.selection.iter().cloned()), trigger });
                return true;
            }
            Key::Menu => {
                // The keys' menu is for the row they point at. Without one it lists no row, so the
                // page offers what it does for the selection or the view.
                self.events.tell(Event::Menu { hits: stepped.into_iter().collect(), trigger });
                return true;
            }
            _ => {}
        }
        controls.keyboard && self.camera_by_key(key, trigger)
    }

    /// Moves the camera as `key` does, in the ways some input does: an arrow pans, or with Shift
    /// turns, plus and minus zoom, and Home frames everything. Escape clears the selection. Returns
    /// whether the key was used.
    fn camera_by_key(&mut self, key: Key, trigger: Trigger) -> bool {
        let (controls, modifiers) = (self.scene.controls, trigger.modifiers);
        let about = self.middle().map(f64::from);
        let arrow = match key {
            Key::Left => Some([1.0, 0.0]),
            Key::Right => Some([-1.0, 0.0]),
            Key::Up => Some([0.0, 1.0]),
            Key::Down => Some([0.0, -1.0]),
            _ => None,
        };
        // The keys move the camera only in the ways some input does.
        let inputs = controls.gestures;
        let turns = self.turns() && (inputs.any(Action::Turn) || inputs.any(Action::Tilt));
        match (key, arrow) {
            (_, Some([dx, dy])) if modifiers.shift && turns => {
                self.rig.owe(about, Move { turn: [-dx * STEP_TURN, dy * STEP_TURN], ..Move::default() });
            }
            (_, Some([dx, dy])) if inputs.any(Action::Pan) => {
                self.rig.owe(about, Move { pan: [dx * STEP, dy * STEP], ..Move::default() });
            }
            (Key::Plus, _) if inputs.any(Action::Zoom) => {
                self.rig.owe(about, Move { zoom: STEP_ZOOM, ..Move::default() });
            }
            (Key::Minus, _) if inputs.any(Action::Zoom) => {
                self.rig.owe(about, Move { zoom: -STEP_ZOOM, ..Move::default() });
            }
            (Key::Home, _) => self.fit(Fit::All),
            (Key::Escape, _) => self.reselect(Vec::new(), Some(trigger)),
            _ => return false,
        }
        true
    }

    /// Steps the row the keys point at: Tab to the row nearest the view's middle, an arrow to the
    /// nearest row within 45° of its direction from where the row they point at lies now. The GPU
    /// finds the row over the next frames, reading back only that row however many are in view.
    /// Keys pressed meanwhile wait, then step from it. The view is one stop in the page's tab
    /// order: Tab steps to a row once, and the next Tab or any Shift+Tab is not used, so focus
    /// leaves the view. Returns whether the key was used.
    fn step(&mut self, key: Key, modifiers: Modifiers) -> bool {
        let keys = &self.gestures.keys;
        let tab = key == Key::Tab;
        let entering = keys.finding.as_ref().is_some_and(|f| f.key == Key::Tab);
        if tab && (modifiers.shift || entering || keys.at.is_some()) {
            if self.gestures.keys.at.take().is_some() {
                self.hover(None, Trigger { point: self.middle(), modifiers, device: Device::Keyboard });
            }
            return false;
        }
        if keys.finding.is_some() {
            self.gestures.keys.queued.push((key, modifiers));
            return true;
        }
        let way = match key {
            Key::Tab => None,
            Key::Left => Some([-1.0, 0.0]),
            Key::Right => Some([1.0, 0.0]),
            Key::Up => Some([0.0, -1.0]),
            Key::Down => Some([0.0, 1.0]),
            _ => return false,
        };
        if !self.marks.iter().any(Shown::probed) || (way.is_some() && keys.at.is_none()) {
            return false;
        }
        // An arrow starts where the row the keys point at lies now, which its position gives, and
        // passes over it. Tab starts from the middle of the view.
        let step = match self.pointed() {
            Some(hit) => {
                let held = self.held_of(hit.index, &hit.row);
                let skip = held.map_or([wgsl::NONE; 2], |held| [hit.index as u32, held]);
                Step { start: hit.point, way: way.unwrap_or_default(), skip }
            }
            None => Step { start: self.middle(), way: [0.0; 2], skip: [wgsl::NONE; 2] },
        };
        self.probing.step = Some(step);
        self.gestures.keys.finding = Some(Finding { key, modifiers });
        self.wake();
        true
    }

    /// Hovers `hit`, the row a keys' step found, then steps the keys pressed meanwhile. An arrow
    /// that finds no row that way moves the camera instead, as it does with no row pointed at.
    pub(super) fn stepped(&mut self, hit: Option<Hit>) {
        let Some(Finding { key, modifiers }) = self.gestures.keys.finding.take() else { return };
        match hit {
            Some(hit) => {
                self.gestures.keys.at = Some(hit.clone());
                self.hover(Some(hit.clone()), Trigger { point: hit.point, modifiers, device: Device::Keyboard });
            }
            None if key != Key::Tab => {
                let point = self.pointed().map_or_else(|| self.middle(), |hit| hit.point);
                self.camera_by_key(key, Trigger { point, modifiers, device: Device::Keyboard });
            }
            None => {}
        }
        for (key, modifiers) in std::mem::take(&mut self.gestures.keys.queued) {
            self.step(key, modifiers);
        }
    }

    /// The middle of the part of the view the camera frames, CSS pixels from the top left.
    fn middle(&self) -> [f32; 2] {
        let [left, top, right, bottom] = self.edges();
        [left.midpoint(right) as f32, top.midpoint(bottom) as f32]
    }
}
