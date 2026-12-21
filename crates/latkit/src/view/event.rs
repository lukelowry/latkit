//! Events a view reports to the application.
//!
//! An intent asks the application to act: a click, open, menu, drag, connection, or deletion. Each
//! is reported once, in the order the user acted. A change reports that view state changed and is
//! named after that state: `hovered`, `selection`, `camera`, `at`, `area`, `domains`, `waiting`,
//! `failures`. Only the latest change of each is reported, and the state can always be read, so a
//! late listener can catch up. A view reports only what the application did not do itself. Its
//! setters change state silently. An error reports that the view can't draw.

use std::collections::VecDeque;

use super::Camera;
use super::input::{Device, Modifiers};
use crate::{Error, Name, Patch, Pending, Row, Rows};

/// Something that happened in a view, as [`View::events`](crate::View::events) reports it.
#[derive(Clone, PartialEq, Debug, serde::Serialize, schemars::JsonSchema)]
#[serde(tag = "type", content = "detail", rename_all = "lowercase")]
#[schemars(rename = "ViewEvent")]
#[non_exhaustive]
pub enum Event {
    /// A row was clicked.
    Click {
        /// The row.
        hit: Hit,
        /// How the user clicked it.
        trigger: Trigger,
    },
    /// A row was double-clicked, or Enter was pressed on the row the keyboard points at.
    Open {
        /// The row.
        hit: Hit,
        /// How the user opened it.
        trigger: Trigger,
    },
    /// A context menu was requested: by a secondary click (or a Control-click on Apple platforms),
    /// the menu key or Shift+F10, or a touch or pen held still. Lists the rows under the pointer,
    /// for a menu of actions on them. The keys list the row they point at, or no row, when the
    /// menu is for the selection or the view.
    Menu {
        /// The rows under the pointer, nearest first, or the row the keys point at.
        hits: Vec<Hit>,
        /// How the user asked.
        trigger: Trigger,
    },
    /// A row of a draggable mark is dragged. The drag starts once the pointer moves more than 4 CSS
    /// pixels from where it pressed the row.
    Drag {
        /// Whether the drag starts, moves, or ends.
        phase: Phase,
        /// The row dragged, as it was hit.
        hit: Hit,
        /// The row's new position in the space's coordinates. It is the hit point moved with the
        /// pointer since the press, at the depth where the drag started, so a vertex keeps its
        /// offset from the pointer.
        position: [f64; 3],
        /// The patch that moves the row there, by writing its mark's position fields or point
        /// geometry. `None` when its position is not a pair of fields.
        #[schemars(with = "Option<Vec<u8>>", extend("tsType" = "Patch"))]
        patch: Option<Patch>,
        /// The pointer.
        trigger: Trigger,
    },
    /// A connection was drawn where an input in [`Controls::gestures`](crate::Controls) connects:
    /// from a vertex with that input, or by dragging an edge's end off it.
    Connect {
        /// The end it was drawn from. For a dragged edge end, the edge's other end.
        from: End,
        /// The vertex it was released over, if any.
        to: Option<End>,
        /// The edge whose end was dragged off. `to` replaces that end.
        edge: Option<Row>,
        /// Where it was released.
        trigger: Trigger,
    },
    /// Delete or Backspace was pressed with rows selected and [`Controls::delete`](crate::Controls)
    /// on.
    Delete {
        /// The rows selected.
        rows: Vec<Rows>,
        /// The key.
        trigger: Trigger,
    },
    /// The hovered row changed, or the sample hovered on a line tracing a sampled field:
    /// [`View::hovered`](crate::View::hovered).
    Hovered {
        /// The row now hovered, or `None` if no row is.
        hit: Option<Hit>,
        /// The pointer, or the keys.
        trigger: Trigger,
    },
    /// The selection changed: [`View::selection`](crate::View::selection).
    Selection {
        /// The rows selected now.
        rows: Vec<Rows>,
        /// How the user changed it, or `None` when the data dropped rows from it.
        trigger: Option<Trigger>,
    },
    /// The camera moved: [`View::camera`](crate::View::camera). A gesture, fit, flight, coast, or
    /// orbit moved it, or it moved back within its zoom and pan limits after the view's size,
    /// insets, or space changed.
    Camera(Camera),
    /// The axis coordinate shown changed: [`View::at`](crate::View::at). A drag of a plot's playhead
    /// line, or a click elsewhere on the plot, moved it (see [`Controls::gestures`](crate::Controls)).
    At(f64),
    /// Where marks draw changed: [`View::area`](crate::View::area), `[x, y, width, height]` in CSS
    /// pixels. The view's size, its insets, or its guides changed it.
    Area([f32; 4]),
    /// The domain a mark's color maps through changed: [`View::domains`](crate::View::domains), one
    /// per mark.
    Domains(Vec<Option<[f64; 2]>>),
    /// The work the last frame waited on changed: [`View::waiting`](crate::View::waiting). Empty
    /// once frames are complete.
    Waiting(Waiting),
    /// The failures changed: [`View::failures`](crate::View::failures). Each option that draws as
    /// if unset, each mark that draws nothing, and each tile source that could not be fetched, with
    /// why. Empty once everything draws.
    Failures(Vec<Error>),
    /// The view can't draw: the device was lost, a limit was reached, latkit stopped, a fetch or
    /// text failed. Reported once. Shots and videos fail with it.
    Error(Error),
}

/// Where the user acted, with which modifier keys and device. For keyboard input, the point is
/// where the row the keys point at lies, or else the view's middle.
#[derive(Clone, Copy, PartialEq, Debug, Default, serde::Serialize, schemars::JsonSchema)]
pub struct Trigger {
    /// CSS pixels from the top left.
    pub point: [f32; 2],
    /// The modifier keys held.
    pub modifiers: Modifiers,
    /// The device used.
    pub device: Device,
}

impl Event {
    /// Whether it is an intent, which keeps its order among intents.
    fn intent(&self) -> bool {
        matches!(
            self,
            Event::Click { .. }
                | Event::Open { .. }
                | Event::Menu { .. }
                | Event::Drag { .. }
                | Event::Connect { .. }
                | Event::Delete { .. }
        )
    }

    /// Whether it makes the unreported `older` redundant: a change replaces an earlier change of
    /// the same state, a drag move the previous move, and an error an identical error.
    fn replaces(&self, older: &Event) -> bool {
        match (self, older) {
            (Event::Drag { phase: Phase::Move, .. }, Event::Drag { phase: Phase::Move, .. }) => true,
            (Event::Error(error), Event::Error(old)) => error == old,
            (
                Event::Hovered { .. }
                | Event::Selection { .. }
                | Event::Camera(_)
                | Event::At(_)
                | Event::Area(_)
                | Event::Domains(_)
                | Event::Waiting(_)
                | Event::Failures(_),
                _,
            ) => std::mem::discriminant(self) == std::mem::discriminant(older),
            _ => false,
        }
    }
}

/// The events a view has yet to report, in order. An intent waiting on a pick keeps its place, and
/// later intents wait behind it. Changes and errors never wait.
#[derive(Default)]
pub(crate) struct Events(VecDeque<Slot>);

enum Slot {
    Ready(Event),
    Picking(Pending<Vec<Hit>>, Awaited),
    /// A pick that produced no event, removed once settled.
    Gone,
}

/// An intent waiting for its pick's hits.
#[derive(Clone)]
pub(crate) enum Awaited {
    Menu(Trigger),
    Connect {
        from: End,
        edge: Option<Row>,
        trigger: Trigger,
    },
    /// A repeated click where nothing moved: the selection moves to the next row under the point
    /// after `after`.
    Cycle {
        after: Option<Row>,
        trigger: Trigger,
    },
}

impl Events {
    /// Queues `event`, dropping the unreported events it makes redundant.
    pub(crate) fn tell(&mut self, event: Event) {
        self.0.retain(|slot| !matches!(slot, Slot::Ready(older) if event.replaces(older)));
        self.0.push_back(Slot::Ready(event));
    }

    /// Puts `old`'s events still to be read before this view's, as when the view moves to a new
    /// device. Intents waiting on a pick keep waiting: the pick moves with the view. The device's
    /// loss is not carried, since the move answers it.
    pub(crate) fn adopt(&mut self, old: &mut Events) {
        let mut all = std::mem::take(&mut old.0);
        all.retain(|slot| !matches!(slot, Slot::Ready(Event::Error(Error::DeviceLost))));
        all.append(&mut self.0);
        self.0 = all;
    }

    /// Queues the intent `awaited` produces once `hits` resolves.
    pub(crate) fn tell_after(&mut self, hits: Pending<Vec<Hit>>, awaited: Awaited) {
        self.0.push_back(Slot::Picking(hits, awaited));
    }

    /// Turns each intent whose pick resolved into its event, in place. One that produces no event
    /// is removed.
    pub(crate) fn settle(&mut self, mut make: impl FnMut(Vec<Hit>, Awaited) -> Option<Event>) {
        let mut made = false;
        for slot in &mut self.0 {
            if let Slot::Picking(hits, awaited) = slot
                && let Some(hits) = hits.take()
            {
                *slot = match make(hits.unwrap_or_default(), awaited.clone()) {
                    Some(event) => Slot::Ready(event),
                    None => Slot::Gone,
                };
                made = true;
            }
        }
        if made {
            self.0.retain(|slot| !matches!(slot, Slot::Gone));
        }
    }

    /// The first unreported error. A shot fails on it and leaves it queued for the view's owner.
    pub(crate) fn error(&self) -> Option<&Error> {
        self.0.iter().find_map(|slot| match slot {
            Slot::Ready(Event::Error(error)) => Some(error),
            _ => None,
        })
    }

    /// Takes every event ready to report, except intents queued behind one still waiting on its
    /// pick.
    pub(crate) fn drain(&mut self) -> std::vec::IntoIter<Event> {
        let (mut told, mut held) = (Vec::new(), VecDeque::new());
        for slot in self.0.drain(..) {
            match slot {
                Slot::Ready(event) if held.is_empty() || !event.intent() => told.push(event),
                slot => held.push_back(slot),
            }
        }
        self.0 = held;
        told.into_iter()
    }
}

impl Extend<Event> for Events {
    fn extend<I: IntoIterator<Item = Event>>(&mut self, events: I) {
        events.into_iter().for_each(|event| self.tell(event));
    }
}

/// A vertex a connection ends at.
#[derive(Clone, PartialEq, Debug, serde::Serialize, schemars::JsonSchema)]
pub struct End {
    /// The vertex.
    pub row: Row,
}

/// A row under a point, as the frame drew it.
#[derive(Clone, PartialEq, Debug, serde::Serialize, schemars::JsonSchema)]
pub struct Hit {
    /// The row.
    pub row: Row,
    /// The name of the mark that drew it, if the mark has one. It tells apart two marks of one
    /// table.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mark: Option<Name>,
    /// The index of the mark in the scene the frame drew.
    #[serde(skip)]
    pub(crate) index: usize,
    /// The row's point nearest the probe, in CSS pixels from the top left: a vertex's middle, or
    /// the nearest point of a stroke or triangle.
    pub point: [f32; 2],
    /// That point in the space's coordinates: x, y, and elevation.
    pub position: [f64; 3],
    /// CSS pixels from the probe to the row.
    pub distance: f32,
    /// The sample hit, if the hit is on a line tracing a sampled field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample: Option<Sample>,
}

/// Where a hit lies on a line tracing a sampled field: the frames it stands for, and the axis
/// coordinate and values the line draws at the hit itself.
#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, schemars::JsonSchema)]
pub struct Sample {
    /// The frame hit, numbered from the first ever recorded, or the first of the frames hit where
    /// the line draws a bucket of them. JSON uses a decimal string above 2^53 - 1.
    #[serde(serialize_with = "sample_index")]
    #[schemars(with = "crate::Id")]
    pub frame: u64,
    /// How many frames the hit stands for: 1 on a frame. On more, `value` is the least or the
    /// greatest among them. JSON uses a decimal string above 2^53 - 1.
    #[serde(serialize_with = "sample_index")]
    #[schemars(with = "crate::Id")]
    pub frames: u64,
    /// The axis coordinate at the hit, between those of the samples on either side. Where a line of
    /// `[x, y]` crosses itself, each branch gives its own.
    pub at: f64,
    /// The value the line draws up the plot at the hit, at the trace's scale.
    pub value: f64,
    /// For a line of `[x, y]`, the value it draws across the plot at the hit. Every hit on such a
    /// line has it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub across: Option<f64>,
}

/// The phase of a [`Drag`](Event::Drag).
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// The pointer moved far enough to drag.
    Start,
    /// The pointer moved.
    Move,
    /// The pointer was released.
    End,
    /// The drag was cancelled: the platform took the pointer, or the view lost focus. Its
    /// `position` and `patch` put the row back where the drag started.
    Cancel,
}

/// What [`View::fit`](crate::View::fit) frames.
#[derive(Clone, PartialEq, Debug, serde::Deserialize, schemars::JsonSchema)]
#[schemars(description = "The target of a view's fit.")]
#[serde(rename_all = "camelCase")]
pub enum Fit {
    /// Everything drawn.
    All,
    /// These rows.
    Rows(Vec<Rows>),
    /// Every row of these tables, each `[data, table]`.
    Tables(#[schemars(extend("tsType" = "TableInput[]"))] Vec<(Name, Name)>),
    /// Brings this row into view, keeping the zoom. Asked for while another fit is due, it follows
    /// that fit.
    Reveal(Row),
    /// The box from `min` to `max`: x, y, and elevation.
    Bounds {
        /// The minimum corner.
        min: [f64; 3],
        /// The maximum corner.
        max: [f64; 3],
    },
}

/// Which vertex rows [`View::arrange`](crate::View::arrange) lays out.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Arrange {
    /// The rows without a position.
    #[default]
    Unplaced,
    /// Every row, positions given or not.
    All,
}

/// The cursor a view wants shown over it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Cursor {
    /// The platform's default.
    #[default]
    Default,
    /// Over a row a click selects.
    Pointer,
    /// Over a draggable row.
    Grab,
    /// While dragging a row or the camera.
    Grabbing,
    /// While selecting a box or drawing a connection.
    Crosshair,
    /// Over or dragging a plot's playhead line, which moves across.
    Across,
}

/// Counters describing a view's frames.
#[derive(Clone, Copy, PartialEq, Debug, Default, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    /// Frames rendered.
    pub frames: u64,
    /// Rows of every mark's table.
    pub rows: u64,
    /// Rows the marks draw: every row of a fully drawn table, and the rows in the tiles in view of
    /// a paged table.
    pub drawn: u64,
    /// Draw calls the last frame recorded, label draws included.
    pub draws: u64,
    /// Instances the last frame's draws drew: points, segments, triangles, and glyphs. An upper
    /// bound for segments, which the GPU may cull.
    pub instances: u64,
    /// Fetched tiles the view draws, across all tile sources.
    pub tiles: u64,
    /// Tiles being fetched or decoded, across all tile sources.
    pub tiles_loading: u64,
    /// Milliseconds the last frame took to record on the CPU.
    pub cpu_ms: f32,
    /// Milliseconds the GPU works on each frame, without the time it waits between the frame's
    /// commands: the median of recently measured frames. 0 if the device cannot measure GPU time.
    pub gpu_ms: f32,
}

/// The work a frame was still waiting on, by kind. Empty when the frame was complete.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Waiting {
    /// Pipelines the view's frames draw with are still compiling: those of its marks and text,
    /// transitions while rows ease, the glow while a row is lit, and layers where depth varies.
    /// Until its draw pipelines finish, the view draws nothing new. The pipelines that answer the
    /// pointer, picks, and queries draw nothing, so they don't count.
    pub compiling: bool,
    /// Pages its marks draw are still uploading, or tables are not yet built from them.
    pub data: bool,
    /// Layouts, lanes, shapes, tiles, or pyramids in progress.
    pub derived: bool,
    /// The label texts in view being read back, or texts requested and not yet set.
    pub labels: bool,
    /// A fit due or being measured.
    pub fit: bool,
    /// Segment counts being read back, a transition beginning, or a plot's traces still drawing
    /// within the frame's draw budget.
    pub marks: bool,
}

impl Waiting {
    /// Whether it waits on nothing: the frame was complete.
    pub fn is_empty(&self) -> bool {
        *self == Waiting::default()
    }

    /// The names of the fields that are set.
    pub fn names(&self) -> impl Iterator<Item = &'static str> {
        let Waiting { compiling, data, derived, labels, fit, marks } = *self;
        [
            ("compiling", compiling),
            ("data", data),
            ("derived", derived),
            ("labels", labels),
            ("fit", fit),
            ("marks", marks),
        ]
        .into_iter()
        .filter_map(|(name, waiting)| waiting.then_some(name))
    }
}

impl std::fmt::Display for Waiting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.names().collect::<Vec<_>>().join(", "))
    }
}

/// Serializes as the list of names [`Waiting::names`] gives.
impl serde::Serialize for Waiting {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.names())
    }
}

impl schemars::JsonSchema for Waiting {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Waiting".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "What a frame still waits on: pipelines the scene draws with, which compile before the view draws anything new (`compiling`); pages uploading, or tables not yet built from them (`data`); layouts, lanes, shapes, tiles, or pyramids (`derived`); label texts being read back, or not yet set (`labels`); a fit due or being measured (`fit`); segment counts, or a transition starting (`marks`). Empty once the frame is complete.",
            "type": "array",
            "items": { "enum": ["compiling", "data", "derived", "labels", "fit", "marks"] },
        })
    }
}

#[allow(clippy::trivially_copy_pass_by_ref, reason = "serde serialize_with takes a reference")]
fn sample_index<S: serde::Serializer>(index: &u64, serializer: S) -> Result<S::Ok, S::Error> {
    serde::Serialize::serialize(&crate::Id::Number(*index), serializer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click(id: u64) -> Event {
        let hit = Hit {
            row: Row::new("d", "t", id),
            mark: None,
            index: 0,
            point: [0.0; 2],
            position: [0.0; 3],
            distance: 0.0,
            sample: None,
        };
        Event::Click { hit, trigger: Trigger::default() }
    }

    fn told(events: &mut Events) -> Vec<Event> {
        events.drain().collect()
    }

    #[test]
    fn intents_wait_behind_a_pick_while_changes_pass() {
        let mut events = Events::default();
        let (hits, reply) = Pending::new();
        events.tell_after(hits, Awaited::Menu(Trigger::default()));
        events.tell(click(1));
        events.tell(Event::Waiting(Waiting::default()));
        assert_eq!(told(&mut events), vec![Event::Waiting(Waiting::default())], "the click waits for the menu");
        reply.resolve(Ok(Vec::new()));
        events.settle(|hits, awaited| match awaited {
            Awaited::Menu(trigger) => Some(Event::Menu { hits, trigger }),
            Awaited::Connect { .. } | Awaited::Cycle { .. } => unreachable!("only a menu waits"),
        });
        let after = told(&mut events);
        assert!(matches!(after.as_slice(), [Event::Menu { .. }, Event::Click { .. }]), "in the order asked: {after:?}");
    }

    #[test]
    fn a_change_replaces_the_undelivered_one() {
        let mut events = Events::default();
        let mut waiting = Waiting { data: true, ..Waiting::default() };
        events.tell(Event::Waiting(waiting));
        events.tell(click(1));
        waiting.data = false;
        events.tell(Event::Waiting(waiting));
        events.tell(Event::Error(Error::Timeout));
        events.tell(Event::Error(Error::Timeout));
        assert_eq!(told(&mut events), vec![click(1), Event::Waiting(waiting), Event::Error(Error::Timeout)]);
    }
}
