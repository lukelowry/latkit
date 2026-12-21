//! The view. Draws a scene from its sources into any wgpu frame and handles input.

mod axes;
mod camera;
mod clock;
mod columns;
mod drawing;
mod ends;
mod event;
mod fit;
mod focus;
mod frame;
mod gestures;
mod graph;
mod guides;
mod input;
mod kept;
mod labels;
mod lists;
mod marks;
mod pages;
mod passes;
mod pending;
mod plan;
mod probe;
mod program;
mod query;
mod quiet;
mod resources;
mod rig;
mod slate;
mod staged;
mod state;
mod still;
mod sync;
mod timer;
mod trace;
mod trace_fit;
mod transition;
mod uniforms;
mod variants;
mod wake;
pub(crate) mod words;

use std::sync::Arc;
use std::task::Waker;
use std::time::Duration;

pub(crate) use camera::Projected;
pub use camera::{Camera, Follow};
pub use event::{Arrange, Cursor, End, Event, Fit, Hit, Phase, Sample, Stats, Trigger, Waiting};
pub use input::{Button, Device, Input, Key, Modifiers};
pub(crate) use resources::DEPTH;
pub(crate) use wake::Signal;

use camera::Area;
use clock::Clock;
use event::Events;
use fit::Fitting;
use focus::Focus;
use gestures::Gestures;
use marks::Shown;
use probe::Probing;
use program::Regions;
use resources::Resources;
use rig::Rig;
use variants::{Stage, StageSet};

use crate::gpu::pipelines::Urgency;

use crate::derive::Derivations;
use crate::expr::compile::Deps;
use crate::{Error, Gpu, Name, Patch, Pending, Result, Row, Rows, Scene, Snapshot, Source, Space};

/// A frame to draw: the target texture view, its format and size, the pixel ratio, and the time.
#[derive(Clone, Copy, Debug)]
pub struct Frame<'a> {
    /// The texture view to draw into.
    pub target: &'a wgpu::TextureView,
    /// The target's format. Both sRGB and non-sRGB formats work.
    pub format: wgpu::TextureFormat,
    /// The target's width and height in physical pixels.
    pub size: [u32; 2],
    /// Physical pixels per CSS pixel.
    pub pixel_ratio: f32,
    /// Seconds on the caller's clock: an animation frame's timestamp, a video frame's time, or a
    /// test's step. Motion advances by the time since the previous frame, clamped to between 0 and
    /// 0.25 seconds, so it never jumps or runs backward.
    pub time: f64,
}

/// Draws a scene from its sources (named datasets) and handles input.
///
/// The application owns the data and the scene. The view owns the camera, the axis coordinate, the
/// selection, and the GPU state for drawing. It has no loop of its own:
/// [`render`](View::render) records a frame into an encoder the application submits, and
/// [`input`](View::input) takes the platform's pointer and key events.
///
/// ```no_run
/// # async fn example() -> latkit::Result<()> {
/// use latkit::{Data, Gpu, Ids, Plane, Scene, Table, Vertices, View, field};
/// let gpu = Gpu::new().await?;
/// let graph = Data::new("graph");
/// graph.apply(Table::new("Node", Ids::count(3)).field("x", vec![0.0, 1.0, 2.0]).field("y", vec![0.0, 1.0, 0.0]))?;
/// let nodes = Vertices::of("graph", "Node").position(field("x"), field("y"));
/// let mut view = View::new(&gpu, Scene::new(Plane::default()).draw(nodes));
/// view.set_sources([&graph])?;
/// view.fit(latkit::Fit::All);
/// // The next frame draws this change: a view draws the latest version of each Data it is given.
/// graph.apply(Table::new("Node", [1_u64]).field("y", vec![2.0]))?;
/// # Ok(()) }
/// ```
pub struct View {
    gpu: Gpu,
    /// This view's id among the GPU's views. The GPU's ledger keys budget shares by it.
    id: u64,
    /// The scene the view draws.
    scene: Scene,
    /// A scene set since, compiled and waiting for the pipelines its first frame draws with. The view
    /// draws `scene` until they land.
    incoming: Option<Incoming>,
    /// Incremented whenever the scene the view draws changes.
    scene_version: u64,
    /// Why options of the scene draw as if unset: those its JSON left out, and those it can't use.
    scene_failures: Vec<Error>,
    /// Whether the scene's failures changed since the last frame reported failures.
    scene_failures_due: bool,
    /// The failures the last `Failures` event reported.
    told_failures: Vec<Error>,
    /// The area the last `Area` event reported.
    told_area: [f32; 4],
    /// The domains the last `Domains` event reported.
    told_domains: Vec<Option<[f64; 2]>>,
    /// The sources the application gave, each a named dataset.
    sources: Vec<Source>,
    /// Sources given since, while the tiles among them that the view does not draw yet load. The
    /// view draws `sources` until each of those can draw.
    incoming_sources: Option<Vec<Source>>,
    /// The version of each dataset the view draws, sorted by name: a given snapshot, the latest
    /// version of a `Data` as of the last refresh, or the tiles loaded so far.
    snapshots: Vec<Snapshot>,
    /// The parts of each paged table the camera chose to draw this frame.
    choices: crate::derive::tiled::Choices,
    /// Each paged table's drawing, by dataset and table.
    drawings: crate::data::Keyed<(Name, Name), drawing::Drawn>,
    /// The marks' rebuilt tables, per dataset. They replace the current tables once their pages
    /// arrive.
    staged: crate::data::Keyed<Name, staged::Staged>,
    /// Whether this frame's pages fit in the arena, and if not, how the next frame makes space.
    room: frame::Room,
    /// Set once the view has reported that its data exceeds the GPU budget. Until a new data
    /// version publishes, a full arena and a due fit (with nothing drawn to measure) stop
    /// requesting frames.
    limited: bool,
    /// Tables derived from the data and the scene, row for row with the drawn tables. Marks read
    /// them like data.
    derived: Derivations,
    marks: Vec<Shown>,
    camera: Camera,
    /// Whether a fit, a camera set, or a flight has placed the camera since the view started with
    /// its space's default camera.
    placed: bool,
    rig: Rig,
    /// CSS pixels kept clear at the top, right, bottom, and left.
    insets: [f32; 4],
    /// The title, legends, and a plot's axes, laid out around the marks.
    guides: guides::Guides,
    /// How many times fonts had loaded at the last frame. Text sets again after another loads.
    fonts: u64,
    fitting: Fitting,
    /// The value range fitted to the traces, shown when the plot camera sets none.
    plot_y: Option<[f64; 2]>,
    at: f64,
    clock: Clock,
    effect_time: f64,
    /// How far comets show, from 0 while the camera moves to 1 once it rests (see
    /// `View::comets_travel`).
    comets_shown: f64,
    /// What the still holds, and whether this frame starts from it (see `View::choose_still`).
    still: still::Still,
    /// Counts frames that planned slates, so each starts at another mark.
    slate_turn: usize,
    events: Events,
    /// The signal that finished work wakes, and a waker for it. Readbacks, jobs, and fetches keep
    /// clones of the waker.
    signal: Arc<wake::Signal>,
    waker: Waker,
    compile_waker: Waker,
    resources: Option<Resources>,
    /// Each mark's word range in the program buffer.
    regions: Regions,
    /// Something visible changed since the last frame.
    changed: bool,
    /// The axis coordinate shown moved since the last frame, as a playhead playing moves it. Like
    /// the motion the view makes on its own, it draws at most `controls.fps` times a second.
    played: bool,
    /// Whether the device loss has been reported, and the number of the next error the device
    /// raises that this view has not reported.
    told_lost: bool,
    /// Why the browser refused to build a pipeline the view needs, once it did. The view then draws
    /// nothing, and [`done`](View::done) fails with it.
    refused: Option<crate::Error>,
    raised_seen: u64,
    /// Failures of the host jobs and fetches this view started, reported with its next frame.
    job_errors: Arc<std::sync::Mutex<Vec<crate::Error>>>,
    /// The pending work the last frame showed placeholders for.
    waiting: Waiting,
    /// The pipelines requested for each target the frames draw into.
    asked: Vec<variants::Asking>,
    /// The stages whose pipelines had not all landed at the last check. Frames do without them, and
    /// draw nothing new without the draw stage.
    unready: StageSet,
    /// While a stage the view asked for compiles, how many compiles had finished at the last check.
    /// The view sleeps until the next one finishes.
    compiling: Option<u64>,
    /// Callers waiting for the arrangement in progress.
    arranging: Vec<crate::Resolver<Vec<Patch>>>,
    /// Callers waiting for a complete frame.
    completing: Vec<crate::Resolver<()>>,
    /// Whether the platform requests reduced motion, which `Motion::System` follows.
    reduced_motion: bool,
    /// Measures the GPU time of frames, where the device supports it.
    timer: Option<timer::Timer>,
    focus: Focus,
    probing: Probing,
    queries: query::Queries,
    /// The number of words the marks' segment lists use at the start of the lists buffer.
    list_words: u32,
    /// The height order sorting in the background, and its scratch (see `lists::Sort`).
    sort: Option<lists::Sort>,
    background: Option<crate::gpu::listing::Background>,
    labels: labels::Labels,
    gestures: Gestures,
    /// The pointer over the view: its point, pressed modifier keys, and device. `None` once it
    /// leaves.
    pointer: Option<Trigger>,
    /// The size of the last frame in CSS pixels, and its pixel ratio.
    size: [f64; 2],
    pixel_ratio: f32,
    /// How each table draws within the view's budget share, and the costs the plan used.
    planning: plan::Planning,
    /// The most entries a trace may hold, set by the plan.
    trace_entries: u64,
    /// Whether a trace reads other frames than the tiles last updated for. The next frame updates
    /// them.
    trace_tiles_changed: bool,
    /// The camera the tiles last updated for, and whether it waited for a fit to place it.
    sighted: Option<(Camera, bool)>,
    stats: Stats,
}

/// A scene set while the view draws another: the scene, why its options draw as if unset, each mark
/// compiled for it (`None` where a drawn mark carries over), and a camera set for it.
struct Incoming {
    scene: Scene,
    failures: Vec<Error>,
    fresh: Vec<Option<Shown>>,
    camera: Option<Camera>,
}

/// The datasets a pending scene compiles against. External-only scenes borrow the current slice.
fn scene_snapshots<'a>(current: &'a [Snapshot], drawn: &Scene, next: &Scene) -> std::borrow::Cow<'a, [Snapshot]> {
    if drawn.local == next.local {
        return current.into();
    }
    current
        .iter()
        .filter(|s| Some(*s) != drawn.local.as_ref())
        .chain(next.local.iter())
        .cloned()
        .collect::<Vec<_>>()
        .into()
}

impl Incoming {
    /// Releases what its compiled marks hold, as when a newer scene replaces it.
    fn release(self, inner: &mut crate::gpu::Inner) {
        for mut shown in self.fresh.into_iter().flatten() {
            shown.release(inner);
        }
    }
}

/// The number of views created, used to give each view its id.
static VIEWS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// What makes a view the same view on any device: its id, the signal that wakes it (which also
/// holds a lend to a picture or video in progress), and where its jobs report their failures.
struct Identity {
    id: u64,
    signal: Arc<wake::Signal>,
    job_errors: Arc<std::sync::Mutex<Vec<crate::Error>>>,
}

impl View {
    /// Creates a view that draws `scene` with `gpu`. Scene-local tables are ready to draw.
    /// Supply external datasets with [`set_sources`](View::set_sources).
    pub fn new(gpu: &Gpu, scene: Scene) -> View {
        let id = VIEWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        View::made(gpu, scene, Identity { id, signal: Arc::default(), job_errors: Arc::default() })
    }

    /// A view of `scene` on `gpu` with `identity`, so the jobs it starts while it is made already
    /// wake the view they belong to.
    fn made(gpu: &Gpu, scene: Scene, Identity { id, signal, job_errors }: Identity) -> View {
        let camera = Camera::default_for(&scene.space);
        let mut view = View {
            gpu: gpu.clone(),
            id,
            scene: Scene::new(scene.space.clone()),
            incoming: None,
            scene_version: 0,
            scene_failures: Vec::new(),
            scene_failures_due: false,
            told_failures: Vec::new(),
            told_area: [0.0; 4],
            told_domains: Vec::new(),
            sources: Vec::new(),
            incoming_sources: None,
            snapshots: Vec::new(),
            choices: crate::derive::tiled::Choices::default(),
            drawings: crate::data::Keyed::default(),
            staged: crate::data::Keyed::default(),
            room: frame::Room::Found,
            limited: false,
            derived: Derivations::default(),
            marks: Vec::new(),
            camera,
            placed: false,
            rig: Rig::default(),
            insets: [0.0; 4],
            guides: guides::Guides::default(),
            fonts: 0,
            fitting: Fitting::default(),
            plot_y: None,
            at: f64::INFINITY,
            clock: Clock::default(),
            effect_time: f64::NAN,
            comets_shown: 1.0,
            still: still::Still::default(),
            slate_turn: 0,
            events: Events::default(),
            waker: Waker::from(signal.clone()),
            compile_waker: signal.compilation(),
            signal,
            resources: None,
            regions: Regions::default(),
            changed: true,
            played: false,
            told_lost: false,
            refused: None,
            // Errors raised before the view existed are not its to report.
            raised_seen: gpu.0.raised.lock().unwrap_or_else(std::sync::PoisonError::into_inner).next(),
            job_errors,
            waiting: Waiting::default(),
            asked: Vec::new(),
            unready: StageSet::default(),
            compiling: None,
            arranging: Vec::new(),
            completing: Vec::new(),
            reduced_motion: false,
            timer: timer::Timer::new(&gpu.0.device, &gpu.0.queue),
            focus: Focus::default(),
            probing: Probing::default(),
            queries: query::Queries::default(),
            list_words: 0,
            sort: None,
            background: None,
            labels: labels::Labels::default(),
            gestures: Gestures::default(),
            pointer: None,
            size: [0.0; 2],
            pixel_ratio: 1.0,
            planning: plan::Planning::default(),
            trace_entries: u64::MAX,
            trace_tiles_changed: false,
            sighted: None,
            stats: Stats::default(),
        };
        view.set_scene(scene);
        // Until its first frame, the view reports all the work that frame would wait on, including
        // its pipelines, which only a frame checks.
        view.waiting = Waiting { compiling: true, ..view.under_way() };
        view
    }

    /// Moves the view to `gpu`, as when its device is lost. It stays the same view. Its scene,
    /// sources, camera or the fit not yet applied, coordinate, insets, orbit, selection, hover, and
    /// laid-out places carry over, and so does everything waiting on it: fits,
    /// [`done`](View::done), arrangements, picks and other queries, events still to be read, and a
    /// picture or video it is lent to. Only its GPU state is made again on `gpu`, where its data
    /// uploads again.
    pub fn move_to(&mut self, gpu: &Gpu) {
        let identity = Identity { id: self.id, signal: self.signal.clone(), job_errors: self.job_errors.clone() };
        let mut moved = View::made(gpu, self.scene().clone(), identity);
        moved.rebind_local(&self.sources);
        moved.use_sources(self.sources.clone(), &mut gpu.0.lock());
        // The same scene and data, so what was derived from them alone still holds, layouts too.
        moved.scene_version = self.scene_version;
        moved.derived.carry(&mut self.derived);
        moved.scene_failures = std::mem::take(&mut self.scene_failures);
        // Failures already told are told again only when they change.
        moved.told_failures = std::mem::take(&mut self.told_failures);
        moved.told_area = self.told_area;
        moved.told_domains = std::mem::take(&mut self.told_domains);
        // The camera where it was placed, and the fit not yet applied, which keeps its pitch and
        // bearing.
        if self.placed {
            moved.set_camera(self.camera);
        }
        if let Some(fit) = self.fitting.asked() {
            moved.fit(fit.clone());
        }
        // Its size, so it answers where things are on screen before it draws again, and its clock
        // and counters, so effects and the frames counted go on.
        (moved.size, moved.pixel_ratio) = (self.size, self.pixel_ratio);
        moved.clock = std::mem::take(&mut self.clock);
        moved.effect_time = self.effect_time;
        moved.stats = std::mem::take(&mut self.stats);
        // Sources given since load again on `gpu`, while the moved view draws those it drew.
        if let Some(sources) = self.incoming_sources.take() {
            moved.rebind_local(&sources);
            moved.give_sources(sources);
        }
        moved.set_at(self.at);
        moved.set_insets(self.insets);
        moved.set_orbit(self.orbit());
        moved.set_selection(self.selection());
        moved.set_hovered(self.focus.hovered.take());
        moved.reduced_motion = self.reduced_motion;
        moved.plot_y = self.plot_y;
        moved.pointer = self.pointer.take();
        // Whatever waited on the old device waits on the new one. Queries in flight there run again.
        moved.fitting.adopt(&mut self.fitting);
        moved.queries.adopt(&mut self.queries);
        moved.events.adopt(&mut self.events);
        moved.completing = std::mem::take(&mut self.completing);
        moved.arranging = std::mem::take(&mut self.arranging);
        // The moved view watches the sources under the same id, so the old one leaves them alone as
        // it drops, with its GPU state, on the old device.
        self.sources.clear();
        *self = moved;
    }

    /// The scene last set. Until its pipelines compile, the view draws the one before.
    pub fn scene(&self) -> &Scene {
        self.incoming.as_ref().map_or(&self.scene, |incoming| &incoming.scene)
    }

    /// Replaces the scene, compiling its marks against the latest version of each
    /// [`Data`](crate::Data) source. A mark that matches a current mark by kind, data, table, and
    /// name keeps its state and eases to its new options. An option that can't be read, that the
    /// scene can't use, or that doesn't fit the data draws as if unset, and a mark that doesn't fit
    /// draws nothing. Each is listed in [`failures`](View::failures), those of the data until it
    /// fits.
    ///
    /// The view goes on drawing, and answering for, the scene before until the pipelines this
    /// scene's frames draw with have compiled, and the tiles of sources given since can draw (see
    /// [`set_sources`](View::set_sources)), then draws it from the next frame. They compile after
    /// those of the scene before, so a scene set before the view's first frame draws second. Fits and
    /// cameras asked for meanwhile apply to this scene. A view's first scene draws at once. On a
    /// plot, a trace that replaces another shows the traces before it until its own draw whole.
    ///
    /// Like every setter, given the scene it already has, with the same failures, it changes
    /// nothing: no swap, no wait, no event, and no frame.
    pub fn set_scene(&mut self, mut scene: Scene) {
        let mut failures = std::mem::take(&mut scene.unread);
        scene.reuse_tables(self.scene());
        if let Err(error) = scene.bind_tables(&self.sources, self.incoming_sources.as_deref().unwrap_or_default()) {
            failures.push(error);
        }
        failures.extend(scene.sanitize());
        let last = self.incoming.as_ref().map_or(&self.scene_failures, |incoming| &incoming.failures);
        if scene == *self.scene() && failures == *last {
            return;
        }
        let gpu = self.gpu.clone();
        let mut inner = gpu.0.lock();
        self.refresh(&mut inner);
        let fresh = self.compile_marks(&scene, &mut inner);
        if let Some(replaced) = self.incoming.replace(Incoming { scene, failures, fresh, camera: None }) {
            replaced.release(&mut inner);
        }
        drop(inner);
        // Until it draws, the view waits on its pipelines, so `done` waits for it. A scene ready to
        // draw waits only for the next frame, which takes it with any sources given since.
        if self.swap_when_ready(false) && !self.waiting.compiling {
            self.waiting.compiling = true;
            self.events.tell(Event::Waiting(self.waiting));
        }
        self.wake();
    }

    /// Compiles each mark of `scene` that is new or changed from the marks drawn, or `None` where a
    /// drawn mark draws alike and carries over. Every mark recompiles if the theme, the kind of
    /// space, or the presence of a layout changed. A twin of an earlier mark draws nothing and takes
    /// over no state.
    fn compile_marks(&self, scene: &Scene, inner: &mut crate::gpu::Inner) -> Vec<Option<Shown>> {
        let local_changed = scene.local != self.scene.local;
        let snapshots = scene_snapshots(&self.snapshots, &self.scene, scene);
        let kind_changed = std::mem::discriminant(&scene.space) != std::mem::discriminant(&self.scene.space);
        let context_changed = scene.theme != self.scene.theme
            || kind_changed
            || matches!(scene.layout, crate::Layout::None) != matches!(self.scene.layout, crate::Layout::None);
        let context = scene.mark_context();
        let mut fresh = Vec::with_capacity(scene.marks.len());
        for (i, mark) in scene.marks.iter().enumerate() {
            if scene.twin(i) {
                fresh.push(Some(Shown::twin(mark.clone())));
                continue;
            }
            let kept = !(context_changed || local_changed && mark.style().local)
                && self.marks.iter().any(|s| !s.twin && s.mark.draws_like(mark));
            if kept {
                fresh.push(None);
                continue;
            }
            let mut shown = Shown::new(mark.clone());
            shown.compile(&snapshots, context, inner);
            fresh.push(Some(shown));
        }
        fresh
    }

    /// The incoming scene's marks: each compiled one, or the drawn mark that carries over.
    fn incoming_marks<'a>(&'a self, incoming: &'a Incoming) -> impl Iterator<Item = &'a Shown> + Clone {
        incoming.scene.marks.iter().zip(&incoming.fresh).filter_map(|(mark, fresh)| {
            fresh.as_ref().or_else(|| self.marks.iter().find(|s| !s.twin && s.mark.draws_like(mark)))
        })
    }

    /// Draws the incoming scene and sources once they can, together, as a frame starts
    /// (`starting`). So a scene and the sources given with it between two frames swap on one
    /// frame, whichever was set first. Sources can once the tiles among them that the view did not
    /// draw can draw (see [`set_sources`](View::set_sources)). A scene can once the pipelines its
    /// frames draw with have landed, or the browser refused one, which the view then reports. It
    /// asks for them first, after those of the scene drawn, for each target its frames draw into.
    /// A view's first scene, or one set before any frame on the GPU, swaps in at once. Returns
    /// whether the scene waits on its pipelines or sources.
    fn swap_when_ready(&mut self, starting: bool) -> bool {
        if starting && self.incoming_sources.is_some() && self.derived.tiles.loaded() {
            let sources = self.incoming_sources.take().expect("checked");
            let gpu = self.gpu.clone();
            self.use_sources(sources, &mut gpu.0.lock());
        }
        let Some(incoming) = &self.incoming else { return false };
        let gpu = self.gpu.clone();
        // While it waits, the compiles that had landed when it last checked.
        let waiting = if let Some(most) = gpu.samples().filter(|_| self.scene_version > 0) {
            let mut needs = variants::channels(self.incoming_marks(incoming));
            let samples = variants::samples(&incoming.scene, most);
            for format in self.formats() {
                needs.extend(variants::draws(&incoming.scene, format, samples));
            }
            let mut inner = gpu.0.lock();
            let urgency = if self.stats.frames > 0 { Urgency::Draw } else { Urgency::Text };
            inner.pipelines.ask(&gpu.0.device, &needs, urgency, &self.compile_waker);
            let ready = inner.pipelines.ready(&needs) || inner.pipelines.refused(&needs).is_some();
            (!ready).then(|| inner.pipelines.landed())
        } else {
            None
        };
        if let Some(landed) = waiting {
            self.compiling = Some(landed);
            return true;
        }
        if self.incoming_sources.is_some() {
            return true;
        }
        if starting || self.stats.frames == 0 {
            let incoming = self.incoming.take().expect("checked");
            self.swap(incoming);
        }
        false
    }

    /// Draws `incoming`'s scene from the next frame. Each changed mark takes over the rows of the
    /// drawn mark with its key, and eases from them.
    fn swap(&mut self, incoming: Incoming) {
        let Incoming { scene, failures, fresh, camera } = incoming;
        self.scene_failures = failures;
        self.scene_failures_due = true;
        let kind_changed = std::mem::discriminant(&scene.space) != std::mem::discriminant(&self.scene.space);
        let gpu = self.gpu.clone();
        let mut inner = gpu.0.lock();
        if scene.local != self.scene.local {
            if let Some(previous) = self.scene.local.as_ref().map(|s| s.name().clone()) {
                self.forget(&previous, &mut inner);
            }
            if let Some(local) = &scene.local {
                let i = self.snapshots.partition_point(|s| s.name() < local.name());
                self.snapshots.insert(i, local.clone());
            }
        }
        let mut old: Vec<Option<Shown>> = std::mem::take(&mut self.marks).into_iter().map(Some).collect();
        let easing = !scene.ease.is_zero() && self.moves_with(&scene.controls);
        // Each new mark's index before, for a mark that keeps its state or takes over another's.
        let mut came_from: rustc_hash::FxHashMap<usize, usize> = rustc_hash::FxHashMap::default();
        self.marks = scene
            .marks
            .iter()
            .zip(fresh)
            .enumerate()
            .map(|(i, (mark, fresh))| {
                let Some(mut shown) = fresh else {
                    let at = old
                        .iter()
                        .position(|s| s.as_ref().is_some_and(|s| !s.twin && s.mark.draws_like(mark)))
                        .expect("the unchanged mark's previous state");
                    let mut kept = old[at].take().expect("taken once");
                    came_from.insert(at, i);
                    kept.mark = mark.clone();
                    return kept;
                };
                if shown.twin {
                    return shown;
                }
                // A changed mark takes over the rows of the old mark with its key, and eases from
                // them.
                let before = old.iter().position(|s| s.as_ref().is_some_and(|s| !s.twin && s.key == shown.key));
                if let Some(at) = before {
                    let mut before = old[at].take().expect("taken once");
                    before.tables.release(&mut inner);
                    shown.inherit(&mut before);
                    if slate::slated(&shown.mark, &scene.space) {
                        shown.take_slate(&mut before);
                    }
                    came_from.insert(at, i);
                    if easing && shown.compiled.is_some() {
                        shown.begin(None, None);
                    }
                }
                shown
            })
            .collect();
        // A trace new to a plot takes the slate of one that left it, in their order.
        let mut left = old.iter_mut().flatten().filter(|dropped| dropped.slate.is_some());
        let new = self.marks.iter_mut().enumerate().filter(|(i, shown)| {
            !shown.twin && slate::slated(&shown.mark, &scene.space) && !came_from.values().any(|to| to == i)
        });
        for ((_, shown), dropped) in new.zip(&mut left) {
            shown.take_slate(dropped);
        }
        for mut dropped in old.into_iter().flatten() {
            dropped.release(&mut inner);
        }
        // Mark indices may have changed, so staged tables are dropped and rebuilt.
        for (_, staged) in std::mem::take(&mut self.staged) {
            staged.release(&mut inner);
        }
        for shown in self.marks.iter_mut().filter(|s| s.failures.is_empty()) {
            shown.failures.extend(absent(shown, &self.snapshots, &self.derived.tiles));
        }
        // State kept by mark index follows the new marks at once: the label slots, so texts read
        // back for the old marks are dropped, and the focus words, whose pages moved with them.
        self.lay_out_labels(&mut inner);
        self.focus.renumber(&came_from);
        drop(inner);
        if !self.camera.fits(&scene.space) {
            self.camera = Camera::default_for(&scene.space);
            self.placed = false;
            self.plot_y = None;
        }
        // Fit bounds and running motion refer to the old space's positions, so they do not carry
        // over to another kind of space.
        if kind_changed {
            self.rig.bounds = None;
            self.rig.hold();
        }
        self.scene = scene;
        self.scene_version += 1;
        // Request the new scene's pipelines again. They compile while its data syncs and its layout
        // places its rows. Pipelines shared with the old scene are already compiled.
        self.asked.clear();
        self.unready = StageSet::default();
        self.compiling = None;
        // If the GPU's sample count is known, start compiling now. Otherwise the first frame asks.
        if let Some(most) = gpu.samples() {
            let samples = variants::samples(&self.scene, most);
            let needs = self.draw_work().all();
            self.ask(&mut gpu.0.lock(), (crate::gpu::FORMAT, samples), true, &needs);
        }
        self.focus.dirty = true;
        if let Some(camera) = camera {
            self.set_camera(camera);
        }
        self.invalidate();
    }

    /// Replaces the view's sources, each a named dataset. A [`Data`](crate::Data) draws its latest
    /// version, starting the frame after each patch applies. A [`Snapshot`] draws as given.
    /// [`Tiles`](crate::Tiles) loads the pieces in view.
    ///
    /// This is cheap: unchanged pages are shared and only changed fields evaluate again. A mark
    /// whose dataset no longer fits it draws nothing, and the next frame reports why unless a new
    /// scene replaces that mark first. So the sources and the scene can be set in either order.
    /// Errors if two sources share a name.
    ///
    /// Tiles the view does not draw yet load while it goes on drawing the sources before, as a
    /// scene waits for its pipelines. Once each can draw (its base landed, and every piece in view
    /// draws at least a placeholder, or failed), all the sources swap in on one frame, with a scene
    /// set since. A plot's traces then show what they did until the new source's draw whole. A view
    /// that has not drawn yet takes them at once.
    pub fn set_sources<S: Into<Source>>(&mut self, sources: impl IntoIterator<Item = S>) -> Result<()> {
        let sources: Vec<Source> = sources.into_iter().map(Into::into).collect();
        Source::check_names(&sources)?;
        self.rebind_local(&sources);
        self.give_sources(sources);
        Ok(())
    }

    /// An external source can use any name, even one previously assigned to local tables.
    /// Move the local snapshot and its marks together before installing such a source.
    fn rebind_local(&mut self, sources: &[Source]) {
        let collides =
            |scene: &Scene| scene.local.as_ref().is_some_and(|s| sources.iter().any(|x| x.name() == s.name()));
        if !collides(&self.scene) && !self.incoming.as_ref().is_some_and(|p| collides(&p.scene)) {
            return;
        }
        let pending = self.incoming.take();
        let gpu = self.gpu.clone();
        if collides(&self.scene) {
            let mut scene = self.scene.clone();
            let _ = scene.bind_tables(&self.sources, sources);
            let fresh = self.compile_marks(&scene, &mut gpu.0.lock());
            self.swap(Incoming { scene, fresh, failures: self.scene_failures.clone(), camera: None });
        }
        if let Some(mut pending) = pending {
            let _ = pending.scene.bind_tables(&self.sources, sources);
            let mut inner = gpu.0.lock();
            for mark in pending.fresh.iter_mut().flatten() {
                mark.release(&mut inner);
            }
            pending.fresh = self.compile_marks(&pending.scene, &mut inner);
            self.incoming = Some(pending);
        }
    }

    /// Takes `sources`, whose names differ: at once, or once the tiles among them that the view
    /// does not draw yet can draw.
    fn give_sources(&mut self, sources: Vec<Source>) {
        let gpu = self.gpu.clone();
        let mut inner = gpu.0.lock();
        let tiles = sources.iter().filter_map(|source| if let Source::Tiles(t) = source { Some(t) } else { None });
        if self.stats.frames > 0 && self.derived.tiles.load(tiles, &mut inner.tiles) {
            self.incoming_sources = Some(sources);
            self.wake();
        } else {
            self.incoming_sources = None;
            self.use_sources(sources, &mut inner);
        }
    }

    /// Replaces the view's sources with `sources`, whose names differ.
    fn use_sources(&mut self, sources: Vec<Source>, inner: &mut crate::gpu::Inner) {
        // Forget datasets no source provides any more, and those whose source switched to or from
        // tiles: the view draws the new source from scratch.
        let tiled = |source: &Source| matches!(source, Source::Tiles(_));
        let gone: Vec<Name> = self
            .sources
            .iter()
            .filter(|old| !sources.iter().any(|new| new.name() == old.name() && tiled(new) == tiled(old)))
            .map(|old| old.name().clone())
            .collect();
        let forgot = !gone.is_empty();
        for name in gone {
            self.forget(&name, inner);
        }
        for old in &self.sources {
            if let Source::Data(data) = old {
                data.watchers().unwatch(self.id);
            }
        }
        for source in &sources {
            match source {
                Source::Data(data) => {
                    data.watchers().watch(self.id, &self.waker);
                    self.take_newer(data.snapshot(), inner);
                }
                Source::Snapshot(snapshot) => self.take_newer(snapshot.clone(), inner),
                Source::Tiles(tiles) => self.derived.tiles.set(tiles.clone(), &mut inner.tiles),
            }
        }
        self.sources = sources;
        // Marks that lost their tables need the program laid out again.
        if forgot {
            self.invalidate();
        } else {
            self.wake();
        }
    }

    /// The sources last given. Until the tiles among them that the view did not draw can draw, the
    /// view draws the sources before.
    pub fn sources(&self) -> &[Source] {
        self.incoming_sources.as_deref().unwrap_or(&self.sources)
    }

    /// The version of dataset `name` the view draws: the latest version it took of a
    /// [`Data`](crate::Data), a given snapshot, or the pieces of [`Tiles`](crate::Tiles) loaded for
    /// its camera. `None` if the view has no such dataset.
    pub fn snapshot(&self, name: &str) -> Option<&Snapshot> {
        let i = self.snapshots.binary_search_by(|s| s.name().as_str().cmp(name)).ok()?;
        Some(&self.snapshots[i])
    }

    /// Updates every source before the frame reads it: the tiles the camera and the plot window
    /// need, the pieces that arrived for them, and the latest version of each changed `Data`. A
    /// frame compiles marks, requests pipelines, derives, and draws from one version of each
    /// dataset, so no pipeline reads a field added after the pipeline was requested. While a shot
    /// keeps the view's data unchanged, `Data` sources stay at the versions taken when it began,
    /// but tiles still arrive.
    fn refresh(&mut self, inner: &mut crate::gpu::Inner) {
        self.trace_tiles_changed = false;
        self.update_tiles(inner);
        let mut compiled = false;
        for data in self.derived.tiles.take_changed() {
            compiled |= self.take_data(data, inner);
        }
        // Marks compiled against the tiles' data may read fields the tiles did not know of, so the
        // tiles update again for them: what they fetch, and whether they are complete, follows the
        // marks the frame draws.
        if compiled {
            self.update_tiles(inner);
            for data in self.derived.tiles.take_changed() {
                self.take_data(data, inner);
            }
        }
        if self.signal.holding() {
            return;
        }
        for i in 0..self.sources.len() {
            let Source::Data(data) = &self.sources[i] else { continue };
            let now = data.snapshot();
            self.take_newer(now, inner);
        }
    }

    /// Takes `snapshot` unless the view draws that version already.
    fn take_newer(&mut self, snapshot: Snapshot, inner: &mut crate::gpu::Inner) {
        if self.snapshot(snapshot.name()).is_none_or(|drawn| drawn.version() != snapshot.version()) {
            self.take_data(snapshot, inner);
        }
    }

    /// Takes a new version of a dataset, with the GPU's state locked. Marks whose schema it changed
    /// recompile, as do failed marks that read it. Failures stay until the data fits again, and the
    /// next frame reports them. A caller outside a frame requests a frame to draw the data. Returns
    /// whether a mark compiled.
    fn take_data(&mut self, data: Snapshot, inner: &mut crate::gpu::Inner) -> bool {
        let at = match self.snapshots.binary_search_by(|d| d.name().cmp(data.name())) {
            Ok(i) => {
                self.snapshots[i] = data;
                i
            }
            Err(i) => {
                self.snapshots.insert(i, data);
                i
            }
        };
        let context = self.scene.mark_context();
        let mut compiled = false;
        for (i, shown) in self.marks.iter_mut().enumerate() {
            if shown.stale(&self.snapshots[at]) {
                compiled = true;
                if let Some(staged) = self.staged.get_mut(&shown.mark.style().data) {
                    staged.forget(i, inner);
                }
                shown.compile(&self.snapshots, context, inner);
                if shown.failures.is_empty() {
                    shown.failures.extend(absent(shown, &self.snapshots, &self.derived.tiles));
                }
            }
        }
        // An incoming scene's marks compiled against the version before.
        if let Some(incoming) = &mut self.incoming {
            let scene = &incoming.scene;
            let snapshots = scene_snapshots(&self.snapshots, &self.scene, scene);
            let context = scene.mark_context();
            for shown in incoming.fresh.iter_mut().flatten() {
                if shown.stale(&self.snapshots[at]) {
                    compiled = true;
                    shown.compile(&snapshots, context, inner);
                }
            }
        }
        // Rows may have moved under the focus.
        self.focus.dirty = true;
        self.fitting.plot_due = true;
        compiled
    }

    /// Stops drawing dataset `name` until a source provides it again, and releases the GPU tables
    /// its marks use.
    fn forget(&mut self, name: &str, inner: &mut crate::gpu::Inner) {
        self.derived.tiles.remove(name, &mut inner.tiles);
        self.snapshots.retain(|d| d.name() != name);
        self.drawings.retain(|key, _| key.0 != name);
        for (i, shown) in self.marks.iter_mut().enumerate() {
            // A twin keeps its failure, since no data changes it.
            if shown.mark.style().data == *name && !shown.twin {
                shown.failures.clear();
            }
            if shown.compiled.as_ref().is_some_and(|c| c.schemas.iter().any(|(n, _)| n == name)) {
                if let Some(staged) = self.staged.get_mut(&shown.mark.style().data) {
                    staged.forget(i, inner);
                }
                shown.tables.release(inner);
                shown.compiled = None;
                shown.trace_fit = None;
                shown.rows = 0;
                shown.exits = 0;
                shown.holding = None;
            }
        }
        // An incoming scene's marks recompile when a source provides the dataset again.
        for shown in self.incoming.iter_mut().flat_map(|incoming| incoming.fresh.iter_mut().flatten()) {
            if shown.compiled.as_ref().is_some_and(|c| c.schemas.iter().any(|(n, _)| n == name)) {
                shown.compiled = None;
                shown.trace_fit = None;
            }
        }
    }

    /// The current axis coordinate. Marks interpolate between samples unless the expression uses [`step`](crate::Expr::step).
    pub fn at(&self) -> f64 {
        self.at
    }

    /// Sets the axis coordinate. Only options that read sampled fields are reevaluated.
    /// During playback, [`Controls::fps`](crate::Controls) limits the canvas frame rate.
    pub fn set_at(&mut self, at: f64) {
        if at.to_bits() != self.at.to_bits() {
            self.at = at;
            self.played = true;
            self.signal.ask();
            // A plot's range that follows the coordinate moves with it, and that is no event.
            self.place_camera(self.camera);
        }
    }

    /// The view's camera.
    pub fn camera(&self) -> &Camera {
        &self.camera
    }

    /// Moves to `camera` at once, stopping any flight or coasting and replacing a fit not yet
    /// applied. Like every setter, it emits no event. Ignored unless `camera`
    /// [fits](Camera::fits) the scene's space.
    ///
    /// The camera goes where it is told. The zoom and pan limits of the scene's
    /// [`reach`](crate::Controls::reach) bind only gestures, which slow into them, and a camera
    /// they do not hold stays where it is until a gesture moves it.
    ///
    /// Given the camera already placed, while no flight or fit moves it, it changes nothing: a plot
    /// camera that fits its values keeps fitting them as before.
    pub fn set_camera(&mut self, camera: Camera) {
        if let Some(incoming) = &mut self.incoming {
            if camera.fits(&incoming.scene.space) {
                incoming.camera = Some(camera);
            }
            return;
        }
        // A reveal waits only behind an asked fit, so none waits either.
        let still = self.placed && !self.rig.easing() && self.fitting.asked().is_none();
        if still && camera == self.camera {
            return;
        }
        if camera.fits(&self.scene.space) {
            self.cancel_fit();
            self.rig.hold();
            self.placed = true;
            self.place_camera(camera);
        }
    }

    /// Turns the camera to `pitch` and `bearing` at once, keeping its center and zoom, and any fit
    /// not yet applied, which then frames at them. Ignored on a plot.
    pub fn turn(&mut self, pitch: f64, bearing: f64) {
        let Camera::Map { center, zoom, .. } = self.camera else { return };
        self.placed |= self.fitting.asked().is_none();
        self.rig.hold();
        self.place_camera(Camera::Map { center, zoom, pitch, bearing });
    }

    /// Sets whether the platform requests reduced motion, like a browser's
    /// `prefers-reduced-motion`. `Motion::System` follows it. A canvas sets it automatically.
    pub fn set_reduced_motion(&mut self, reduced: bool) {
        if reduced != self.reduced_motion {
            self.reduced_motion = reduced;
            self.wake();
        }
    }

    /// Whether motion is enabled, so the view animates on its own: eases, flights, coasting,
    /// orbits, comets, and expressions that read `elapsed()`.
    pub(super) fn moves(&self) -> bool {
        self.moves_with(&self.scene.controls)
    }

    fn moves_with(&self, controls: &crate::Controls) -> bool {
        match controls.motion {
            crate::Motion::Full => true,
            crate::Motion::Reduced => false,
            crate::Motion::System => !self.reduced_motion,
        }
    }

    /// How long changes ease: the scene's ease, or zero when motion is disabled.
    pub(super) fn ease(&self) -> Duration {
        if self.moves() { self.scene.ease } else { Duration::ZERO }
    }

    /// Eases to `camera` on the view's clock, over `seconds`, or over twice the scene's ease when
    /// `None`, replacing a fit not yet applied. Like [`set_camera`](View::set_camera), it goes
    /// where it is told. Ignored unless `camera` [fits](Camera::fits) the scene's space.
    pub fn fly(&mut self, camera: Camera, seconds: Option<Duration>) {
        if camera.fits(&self.scene.space) {
            self.cancel_fit();
            self.fly_to(camera, seconds);
        }
    }

    /// Eases to `camera` as [`fly`](View::fly) does, keeping any fit not yet applied.
    fn fly_to(&mut self, camera: Camera, seconds: Option<Duration>) {
        let least = Duration::from_millis(1);
        let seconds = seconds.unwrap_or_else(|| self.ease().max(least) * 2).max(least).as_secs_f64();
        let to = camera.valid(&self.scene.space);
        self.rig.fly(self.camera, to, self.clock.now(), seconds);
        self.placed = true;
        self.wake();
    }

    /// The screen point of `position` (x, y, and elevation), in CSS pixels from the top left.
    /// `None` behind the camera. Use it to anchor overlays to what the view draws.
    pub fn screen(&self, position: [f64; 3]) -> Option<[f32; 2]> {
        let view = self.projected();
        view.screen(view.world(position)).map(|s| [s[0] as f32, s[1] as f32])
    }

    /// The ground position under screen point `point` (CSS pixels from the top left). On a plane
    /// it is the point at elevation 0, on the earth the point on the map or globe, and on a plot
    /// the values there. `None` where the point misses the ground.
    pub fn position(&self, point: [f32; 2]) -> Option<[f64; 3]> {
        let view = self.projected();
        view.ground(point.map(f64::from)).map(|w| view.position(w))
    }

    /// Runs the scene's layout again on the vertex `rows` names: the points on a plane or the
    /// earth without a position, or all of them. Without this call, laid-out
    /// positions persist and rows added later are placed around them.
    ///
    /// Once the layout finishes, resolves to one patch per dataset. Each patch writes the laid-out
    /// positions into the mark's position fields (or its point `geometry`). Applying the patches
    /// makes the positions part of the data. Marks whose position is not a pair of fields are
    /// skipped.
    pub fn arrange(&mut self, rows: Arrange) -> Pending<Vec<Patch>> {
        let (pending, resolver) = Pending::new();
        self.arranging.push(resolver);
        self.derived.arrange(rows);
        self.wake();
        pending
    }

    /// Resolves the pending `arrange` calls once their layout has finished.
    fn answer_arranging(&mut self) {
        let Some(placed) = self.derived.take_arranged() else { return };
        let placed = placed.into_iter().map(|(row, [x, y])| (row, [Some(x), Some(y)])).collect();
        let patches = arranged(&self.scene, placed);
        for resolver in self.arranging.drain(..) {
            resolver.resolve(Ok(patches.clone()));
        }
    }

    /// CSS pixels kept clear at the top, right, bottom, and left, for panels that cover part of the
    /// view. The camera centers and fits within the rest.
    pub fn insets(&self) -> [f32; 4] {
        self.insets
    }

    /// Sets the [`insets`](View::insets).
    pub fn set_insets(&mut self, insets: [f32; 4]) {
        if insets != self.insets {
            self.insets = insets;
            self.wake();
        }
    }

    /// The orbit speed: degrees of bearing per second that a map or plane turns about its center.
    pub fn orbit(&self) -> f64 {
        self.rig.orbit
    }

    /// Turns the camera about its center at `degrees_per_second`. Zero stops it.
    pub fn set_orbit(&mut self, degrees_per_second: f64) {
        self.rig.orbit = if degrees_per_second.is_finite() { degrees_per_second } else { 0.0 };
        self.wake();
    }

    /// The selected rows, one set per table, in the order each table was first selected.
    pub fn selection(&self) -> Vec<Rows> {
        Rows::group(self.focus.selection.iter().cloned())
    }

    /// Selects exactly `rows`, without emitting an event. A row stays selected while the data
    /// holds it, whether or not a mark here draws it, so views can share a selection. Selected
    /// rows glow, and rows one reference from them stay bright while the rest dim. A row the data
    /// drops later leaves the selection with a [`Selection`](Event::Selection) event that has no
    /// trigger.
    pub fn set_selection(&mut self, rows: impl IntoIterator<Item = Rows>) {
        let rows = Rows::flatten(rows);
        if rows != self.focus.selection {
            self.focus.selection = rows;
            self.focus.dirty = true;
            self.wake();
        }
    }

    /// The hovered row: the row under the pointer, the row the keyboard stepped to, or the row
    /// [`set_hovered`](View::set_hovered) gave. The [`Hovered`](Event::Hovered) event tells where
    /// the pointer hit it.
    pub fn hovered(&self) -> Option<&Row> {
        self.focus.hovered.as_ref()
    }

    /// Hovers `row`, whether or not a mark here draws it, without emitting an event, until what
    /// the pointer or keyboard hovers changes. `None` clears it. The row glows when hover glows,
    /// and rows one reference from it draw on top, where [`related`](crate::related) reads them, so
    /// views can share a hover.
    pub fn set_hovered(&mut self, row: Option<Row>) {
        // The pointer's spot stays, so a pointer resting on a row keeps the row set here until the
        // spot changes.
        if row != self.focus.hovered {
            self.focus.hovered = row;
            self.hover_changed();
        }
    }

    /// An error for every option that draws as if unset, and every mark that draws nothing,
    /// because the scene's JSON can't be read there, the scene can't use it, or the data doesn't
    /// fit it. Each error's path names the option, such as `marks[2].color`. Then an error for each
    /// tile source drawn that could not be fetched, or whose piece the view wants could not be,
    /// named by the tiles' dataset. It lasts until the fetch succeeds, after its retry or a
    /// [`Tiles::refresh`](crate::Tiles::refresh).
    pub fn failures(&self) -> impl Iterator<Item = crate::Error> + '_ {
        let marks = self
            .marks
            .iter()
            .enumerate()
            .flat_map(|(i, shown)| shown.failures.iter().map(move |error| error.clone().at(i).at("marks")));
        self.scene_failures.iter().cloned().chain(marks).chain(self.derived.tiles.failures())
    }

    /// The cursor the view requests for what is under the pointer.
    pub fn cursor(&self) -> Cursor {
        let on_line = self.pointer.is_some_and(|pointer| self.on_playhead(pointer.point));
        self.gestures.cursor(self.probing.hovered(), &self.scene, on_line)
    }

    /// Counters of the view's work and its last frame.
    pub fn stats(&self) -> Stats {
        let rows = |m: &Shown| {
            let style = m.mark.style();
            self.snapshot(&style.data).and_then(|d| d.table(&style.table)).map_or(0, |t| t.len() as u64)
        };
        let [tiles, tiles_loading] = self.derived.tiles.counts(&self.gpu.0.lock().tiles);
        Stats {
            rows: self.marks.iter().map(rows).sum(),
            drawn: self.marks.iter().map(|m| u64::from(m.steady_rows())).sum(),
            tiles,
            tiles_loading,
            ..self.stats
        }
    }

    /// Whether the last frame drew everything the data, scene, and camera describe, with no
    /// placeholder for pending work. A frame is incomplete while a pipeline it draws with compiles,
    /// a changed page waits to upload, a tile shows its ancestor, a large table shows an even
    /// sample of its rows, a row keeps its old position until a layout arrives, an area shows its
    /// previous triangles, a label shows its
    /// estimated size, or a fit is due. Shots and videos wait until it is true.
    /// [`waiting`](View::waiting) lists what is pending.
    pub fn complete(&self) -> bool {
        self.waiting.is_empty()
    }

    /// The kinds of pending work the last frame showed placeholders for. Empty once the view is
    /// [complete](View::complete). [`Waiting`](Event::Waiting) events report changes to it.
    pub fn waiting(&self) -> Waiting {
        self.waiting
    }

    /// Resolves once a frame draws the view [complete](View::complete), at once if the last frame
    /// did and nothing has changed since. Fails if the browser refuses to build a pipeline the
    /// view needs.
    pub fn done(&mut self) -> Pending<()> {
        let (pending, resolver) = Pending::new();
        if let Some(error) = &self.refused {
            resolver.resolve(Err(error.clone()));
        } else if self.complete() && !self.needs_render() {
            resolver.resolve(Ok(()));
        } else {
            self.completing.push(resolver);
        }
        pending
    }

    /// The events since the last call, in order. See [`Event`]. An intent that needs a pick result
    /// waits until the pick finishes, and later intents wait behind it.
    pub fn events(&mut self) -> impl Iterator<Item = Event> + use<> {
        self.events.drain()
    }

    /// Sets the waker called when the view needs a frame on its own: when pending work arrives, or
    /// the data or the camera changes.
    pub fn set_waker(&mut self, waker: Waker) {
        self.signal.set_waker(waker);
    }

    /// The view's wake signal. A shot drawing the view waits on it.
    pub(crate) fn signal(&self) -> &Arc<wake::Signal> {
        &self.signal
    }

    /// Whether a [`Shot`](crate::Shot) or a [`Video`](crate::Video) is drawing the view. Nothing
    /// else should draw it meanwhile, since a view draws at one size at a time. A canvas or window
    /// keeps showing its last frame.
    pub fn lent(&self) -> bool {
        self.signal.lent()
    }

    /// The GPU the view draws with.
    pub(crate) fn gpu(&self) -> &Gpu {
        &self.gpu
    }

    /// The error a shot or video fails with: the first error not yet taken from the events. It
    /// stays queued for the view's owner.
    pub(crate) fn shot_error(&mut self) -> Option<crate::Error> {
        self.tell_device();
        self.events.error().cloned()
    }

    /// Why the browser refused to build a pipeline the view needs, if it did. The view draws
    /// nothing meanwhile.
    pub(crate) fn refused(&self) -> Option<&crate::Error> {
        self.refused.as_ref()
    }

    /// Whether the view can draw frames into `format` at `pixel_ratio` now, because the scene's
    /// draw pipelines for that target are compiled.
    ///
    /// Requests the pipelines this target needs: first the backdrop's and the guides', then the
    /// marks'. Browser views with animated flows start compiling text and interaction after
    /// recording their first frame. Each completed pipeline wakes the view. Until the backdrop and
    /// the guides can draw, the view draws nothing new, so a canvas keeps showing the last frame.
    /// Each mark joins the frames, whole, once its own pipelines land, and one that joined holds
    /// back new frames while a pipeline it now needs compiles. Until each other stage is ready,
    /// frames do without it: text, easing, the glow of lit rows, and layers where depth varies.
    /// Probes and queries wait for theirs.
    /// Natively the view can always draw. [`render`](View::render) checks this
    /// itself and records nothing until it is true.
    pub fn ready(&mut self, format: wgpu::TextureFormat, pixel_ratio: f32) -> bool {
        self.ready_for(format, pixel_ratio, true)
    }

    /// Like [`ready`](View::ready), for frames that take `input` or not. It refreshes the sources
    /// first, so the pipelines a newly added field needs are requested before a frame reads it.
    pub(crate) fn ready_for(&mut self, format: wgpu::TextureFormat, pixel_ratio: f32, input: bool) -> bool {
        let gpu = self.gpu.clone();
        let mut inner = gpu.0.lock();
        self.refresh(&mut inner);
        let budget = inner.budget.bytes;
        self.update_plan(&mut inner.ledger, budget);
        let work = self.draw_work();
        let needs = work.all();
        let at = self.ask(&mut inner, (format, self.samples(pixel_ratio)), input, &needs);
        let (unready, asked, ready) = self.unready(&inner, at, &work);
        let landed = inner.pipelines.landed();
        let refused = if inner.pipelines.refusing() { self.refusal(&inner, &needs) } else { None };
        drop(inner);
        if let Some(error) = refused {
            // The view can't draw what its scene describes, so it draws nothing, which also keeps
            // the frame it shares with other views valid. It waits for another compile to land.
            if self.refused.as_ref() != Some(&error) {
                self.events.tell(Event::Error(error.clone()));
                for done in self.completing.drain(..) {
                    done.resolve(Err(error.clone()));
                }
            }
            self.refused = Some(error);
            self.unready = unready.with(Stage::Draw);
            self.compiling = Some(landed);
            return false;
        }
        self.refused = None;
        self.unready = unready;
        // Each mark joins the frames once its own pipelines land, and stays.
        for (shown, ready) in self.marks.iter_mut().zip(ready) {
            shown.joined |= ready;
        }
        let joining = self.marks.iter().any(|shown| !shown.joined);
        // A compile landing wakes the view while it asked for a stage that compiles, a mark waits to
        // join, or a scene set since waits for its pipelines.
        self.compiling = (asked != StageSet::default() || joining || self.incoming.is_some()).then_some(landed);
        let compiling = self.awaits_pipelines();
        if self.waiting.compiling != compiling {
            self.waiting.compiling = compiling;
            self.events.tell(Event::Waiting(self.waiting));
        }
        !unready.has(Stage::Draw)
    }

    /// Whether frames wait for pipelines: a stage they draw with compiles, a mark waits to join
    /// them, or a scene set since waits for its own.
    fn awaits_pipelines(&self) -> bool {
        self.unready.meets(self.used()) || self.marks.iter().any(|shown| !shown.joined) || self.incoming.is_some()
    }

    /// Whether frames can use `stage`: its pipelines had all landed at the last check.
    fn can_use(&self, stage: Stage) -> bool {
        !self.unready.has(stage)
    }

    /// The stages frames draw with now: the marks and any text, transitions while rows ease, the
    /// glow while a row is lit, layers while depth varies, and a fit's passes while it will measure
    /// rows. Never input: probes and queries draw nothing, so a view is complete without them.
    fn used(&self) -> StageSet {
        let mut used = StageSet::default().with(Stage::Draw).with(Stage::Text);
        if self.marks.iter().any(|m| m.begin.is_some() || m.transition.is_some()) {
            used = used.with(Stage::Changes);
        }
        if self.marks.iter().any(|m| m.lit.rows > 0) {
            used = used.with(Stage::Lit);
        }
        if self.deep() {
            used = used.with(Stage::Layers);
        }
        if self.measures() {
            used = used.with(Stage::Fit);
        }
        used
    }

    /// Whether the draw pipelines are still compiling. The view draws nothing new until they have
    /// all finished.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn compiling(&self) -> bool {
        !self.can_use(Stage::Draw)
    }

    /// Whether a new frame would differ from the last one: something changed, animates, or streams
    /// in, or pending work arrived. While the view only waits, it needs no frame. The work it waits
    /// on wakes it.
    pub fn needs_render(&self) -> bool {
        let (comets, other) = self.own_motion();
        self.trace_tiles_changed || self.changes() || self.played || comets || other
    }

    /// Whether the only difference a new frame would show is motion: what the view makes on its
    /// own, which never settles (comets, an orbit, and what reads `elapsed()`), and the shown
    /// coordinate moving as a playhead plays. A canvas draws such frames at most
    /// [`Controls::fps`](crate::Controls) times a second.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn paced(&self) -> bool {
        let (comets, other) = self.own_motion();
        (comets || other || self.played) && !self.changes()
    }

    /// The motion the view makes on its own, once it draws and while motion is enabled: whether
    /// comets travel, and whether anything else moves: an orbit, or options that read
    /// `elapsed()`. Under reduced motion, all of them hold still.
    fn own_motion(&self) -> (bool, bool) {
        if !self.can_use(Stage::Draw) || !self.moves() {
            return (false, false);
        }
        let timed =
            self.marks.iter().any(|m| m.compiled.as_ref().is_some_and(|c| c.program.reads().intersects(Deps::TIME)));
        (self.flowing(), self.rig.orbit != 0.0 || timed)
    }

    /// Whether a new frame would differ from the last one other than by the motion the view makes
    /// on its own (see `own_motion`).
    fn changes(&self) -> bool {
        let compiled = || {
            self.compiling.is_some_and(|seen| {
                let inner = self.gpu.0.lock();
                inner.pipelines.landed() != seen
                    && (self.awaits_pipelines()
                        || self.probing.due()
                        || self.queries.due()
                        || inner.pipelines.refusing())
            })
        };
        // While draw pipelines compile, the view draws nothing new. Each finished compile wakes it,
        // and so it does while a mark waits to join frames that already draw.
        if !self.can_use(Stage::Draw) {
            return compiled();
        }
        self.changed
            || self.focus.hovering
            || self.fonts != crate::host::fonts()
            || self.signal.landed()
            // Sources given since swap in on the next frame once their tiles can draw.
            || (self.incoming_sources.is_some() && self.derived.tiles.loaded())
            || self.rig.easing()
            || compiled()
            || self.fading()
            // A mark evaluates once its columns are synced. Until then, the pages they wait for
            // wake the view.
            || self.marks.iter().any(|m| (m.drawable() && m.pending.evaluates()) || m.transition.is_some())
            // Heights that changed sort in later frames, a few passes each.
            || self.marks.iter().any(|m| m.height_order.stale())
            || self.sorting()
            // Probes and queries wait for their pipelines, and each finished compile wakes the
            // view while a stage it asked for compiles.
            || self.due(true)
    }

    /// Whether the view wants a frame: one that would differ
    /// ([`needs_render`](View::needs_render)), or one that only checks whether a touch has been
    /// pressed long enough to open a menu. A loop that draws on demand, like a canvas, draws while
    /// this is true. A video repeats its last frame rather than draw frames that only check.
    pub fn wants_frame(&self) -> bool {
        self.needs_render() || (self.can_use(Stage::Draw) && self.holding())
    }

    /// Whether comets travel along some mark's rows: a flowing mark is drawable and its comets show.
    fn flowing(&self) -> bool {
        let projected = self.projected();
        self.marks.iter().any(|m| m.drawable() && m.mark.flows() && !unseen(&m.mark, &self.scene, &projected))
    }

    /// Rests the comets of each mark that shows none, and says whether every flowing mark's rest.
    /// A mark's resting comets draw and cost nothing, and once every mark's rest, the view asks for
    /// no frames on their account.
    pub(super) fn rest_unseen_comets(&mut self) -> bool {
        let projected = self.projected();
        let mut all = true;
        for shown in &mut self.marks {
            shown.comets_rest = unseen(&shown.mark, &self.scene, &projected);
            all &= !shown.drawable() || !shown.mark.flows() || shown.comets_rest;
        }
        all
    }

    /// Whether this frame left work for the next one (taking `input` or not): pages over the
    /// frame's upload budget, a staged table to rebuild, pages that did not fit in the arena, a due
    /// fit, probe, or query, tile pieces to take, a transition to begin, a title or legend to
    /// measure again, or a slate with columns still to draw, or edge pages whose endpoints are still
    /// to place. Nothing else would wake the view for these. Jobs, texts, fetches, and readbacks
    /// wake it themselves when they arrive.
    fn due(&self, input: bool) -> bool {
        self.gpu.0.lock().arena.uploading()
            || self.drawings.values().any(drawing::Drawn::placing)
            || self.staged.values().any(staged::Staged::discarded)
            || self.room != frame::Room::Found
            || self.measure_due()
            || (input && self.can_use(Stage::Input) && (self.probing.due() || self.queries.due()))
            || self.derived.tiles.pending()
            || self.marks.iter().any(|m| m.begin.is_some())
            || self.guides.retry
            || self.slates_building()
    }

    // A glow alone does not move the hit under a stationary pointer. Expressions
    // that read focus may change geometry or visibility, so probe those again.
    fn hover_changed(&mut self) {
        self.focus.hovering = true;
        self.changed |=
            self.marks.iter().any(|m| m.compiled.as_ref().is_some_and(|c| c.program.reads().intersects(Deps::FOCUS)));
        self.signal.ask();
    }

    fn wake(&mut self) {
        self.changed = true;
        self.signal.ask();
    }

    /// The pending work a frame drawn now would show placeholders for. See
    /// [`complete`](View::complete). A mark waits for its dataset until a source provides it. A
    /// mark that failed, or whose dataset comes from tiles (which may never contain its table),
    /// waits for nothing.
    fn under_way(&self) -> Waiting {
        let marks = || self.marks.iter().filter(|m| m.compiled.is_some());
        let given = |m: &Shown| {
            let data = &m.mark.style().data;
            m.compiled.is_some() || m.failed() || self.snapshot(data).is_some() || self.derived.tiles.owns(data)
        };
        Waiting {
            // A scene set since draws once its pipelines compile.
            compiling: self.asked.is_empty() || self.awaits_pipelines(),
            data: !self.marks.iter().all(given)
                || marks().any(|m| !m.tables.synced())
                || self.staged.values().any(|s| !s.is_empty())
                || self.drawings.values().any(drawing::Drawn::placing),
            derived: self.trace_tiles_changed || !self.derived.complete(),
            labels: !self.labels.complete(),
            fit: self.fitting.due() || self.fitting.reading(),
            marks: marks().any(|m| m.counting() || m.begin.is_some()) || self.slates_building(),
        }
    }

    /// Whether something is easing to rest: a transition, a flight, coasting, or a tile fade.
    /// Orbits, comets, and other continuous motion never settle and do not count.
    pub(crate) fn easing(&self) -> bool {
        self.rig.easing() || self.fading() || self.marks.iter().any(|m| m.begin.is_some() || m.transition.is_some())
    }

    /// Whether tiles of a paged table are fading in or out.
    fn fading(&self) -> bool {
        self.drawings.values().any(|d| d.current.as_ref().is_some_and(|c| c.fades))
    }

    fn invalidate(&mut self) {
        self.regions.relayout = true;
        self.fitting.plot_due = true;
        self.wake();
    }

    /// Where marks draw, in CSS pixels from the view's top left: `[x, y, width, height]`, inside
    /// the insets and the room the guides on its sides take, a plot's axes among them. The camera
    /// frames it, and a page lines up what it shows over the data with it. It changes with the
    /// view's size, its insets, and its guides, and an [`Area`](Event::Area) event reports each
    /// change. Zero until the first frame gives the view a size.
    pub fn area(&self) -> [f32; 4] {
        if !self.sized() {
            return [0.0; 4];
        }
        let [left, top, right, bottom] = self.edges();
        [left, top, right - left, bottom - top].map(|v| v as f32)
    }

    /// The values at the ends of the domain each mark's color maps through, by the mark's place in
    /// the scene: a fixed domain, a categorical map's `[0, categories]`, every value its input
    /// takes (`'all'`), or the values a line on a plot draws. `None` for a mark whose color maps
    /// through no colormap, and for a domain fitted to a mark's rows, which the GPU fits as it
    /// draws. A [`Domains`](Event::Domains) event reports each change.
    ///
    /// Marks whose colors map the same input through the same colormap over every value share
    /// these ends, from the least to the greatest each spans.
    pub fn domains(&self) -> Vec<Option<[f64; 2]>> {
        (0..self.scene.marks.len()).map(|i| self.color_domain(i, false)).collect()
    }

    /// The edges of the [`area`](View::area): left, top, right, and bottom. At least one pixel
    /// apart each way.
    fn edges(&self) -> Area {
        let [w, h] = self.size;
        let [top, right, bottom, left]: [f64; 4] =
            std::array::from_fn(|i| f64::from(self.insets[i]) + self.guides.room[i]);
        [left, top, (w - right).max(left + 1.0), (h - bottom).max(top + 1.0)]
    }

    /// Whether marks show at `point`, CSS pixels from the top left. Under a title or legend on a
    /// side, or a plot's axes, they are clipped away, and a corner's backdrop covers them, so
    /// nothing there can be hovered or picked.
    pub(super) fn marks_show_at(&self, point: [f32; 2]) -> bool {
        let [x, y] = point.map(f64::from);
        self.drawn_area().is_none_or(|a| x >= a[0] && x <= a[2] && y >= a[1] && y <= a[3])
            && self.drawn_to().is_none_or(|across| x <= across)
            && !self.guides.covers([x, y])
    }

    /// How far across a plot that draws nothing ahead draws its marks, in CSS pixels from the left:
    /// where the shown coordinate lies. `None` on any other plot, or while the view shows no
    /// coordinate, and then marks draw wherever they lie. A plot whose lines trace a field across
    /// it leaves out the samples ahead instead (see `View::trace_window`).
    pub(super) fn drawn_to(&self) -> Option<f64> {
        let Space::Plot(plot) = &self.scene.space else { return None };
        let Camera::Plot { x, .. } = self.camera else { return None };
        if plot.ahead || !self.at.is_finite() || self.scene.traces_x() {
            return None;
        }
        let [left, _, right, _] = self.edges();
        Some(left + (self.at - x[0]) / (x[1] - x[0]) * (right - left))
    }

    /// Where the playhead line lies, in CSS pixels from the left: on a plot whose x axis is the axis
    /// coordinate, at the coordinate shown. `None` on any other plot, on one whose lines trace
    /// `[x, y]`, and while the coordinate shown lies outside its range.
    pub(super) fn playhead_line(&self) -> Option<f64> {
        if !self.seeks() {
            return None;
        }
        let (Camera::Plot { x: [from, to], .. }, Camera::Plot { x, .. }) = (self.camera, self.drawn_camera()) else {
            return None;
        };
        let [left, _, right, _] = self.edges();
        (from..=to).contains(&self.at).then(|| left + (self.at - x[0]) / (x[1] - x[0]) * (right - left))
    }

    /// Whether a click moves the coordinate shown: on a plot whose x axis is the axis coordinate,
    /// while it shows one.
    pub(super) fn seeks(&self) -> bool {
        matches!(self.scene.space, Space::Plot(_)) && !self.scene.traces_x() && self.at.is_finite()
    }

    /// Where marks draw, in CSS pixels: the area on sides where guides take room, and the view's
    /// edge on the others, so marks still pass under panels that insets keep clear. `None` when
    /// that is the whole view.
    pub(super) fn drawn_area(&self) -> Option<Area> {
        let room = self.guides.room;
        if room.iter().all(|&r| r <= 0.0) {
            return None;
        }
        let area = self.edges();
        let [w, h] = self.size;
        Some([
            if room[3] > 0.0 { area[0] } else { 0.0 },
            if room[0] > 0.0 { area[1] } else { 0.0 },
            if room[1] > 0.0 { area[2] } else { w },
            if room[2] > 0.0 { area[3] } else { h },
        ])
    }

    /// The camera the frame draws through. A plot without a value range shows the fitted one, and
    /// its range starts on a whole target pixel column of its slates (see `view/slate.rs`), so
    /// its traces, its grid, and what the pointer finds line up. That is up to half a pixel from
    /// where the camera's range starts, so the camera says whether a tick or the playhead on its
    /// edge is in range, and this one where it lies.
    fn drawn_camera(&self) -> Camera {
        match (self.camera, self.look()) {
            (Camera::Plot { x, follow, .. }, Some(look)) => match look.camera(look.first(x[0])) {
                Camera::Plot { x, y, .. } => Camera::Plot { x, y, follow },
                camera @ Camera::Map { .. } => camera,
            },
            (Camera::Plot { x, y: None, follow }, None) => {
                Camera::Plot { x, y: Some(self.plot_y.unwrap_or([0.0, 1.0])), follow }
            }
            (camera, _) => camera,
        }
    }

    fn projected(&self) -> Projected {
        self.projected_with(&self.drawn_camera())
    }

    /// Whether depth varies across the view, so marks hide one another by depth instead of by the
    /// order they draw in: on a plane or the earth, the camera is tilted, the globe shows, or a
    /// vertex mark raises its rows.
    pub(super) fn deep(&self) -> bool {
        let space = &self.scene.space;
        let tilted = matches!(self.camera, Camera::Map { pitch, .. } if pitch > 0.0);
        let raised = || self.scene.marks.iter().any(lists::raised);
        matches!(space, Space::Plane(_) | Space::Earth(_)) && (tilted || Projected::globe_of(space) > 0.0 || raised())
    }

    /// The projection through `camera`. A plot camera without a value range uses the fitted one,
    /// as the frame does.
    fn projected_with(&self, camera: &Camera) -> Projected {
        let camera = match *camera {
            Camera::Plot { x, y: None, follow } => {
                Camera::Plot { x, y: Some(self.plot_y.unwrap_or([0.0, 1.0])), follow }
            }
            camera => camera,
        };
        let space = &self.scene.space;
        Projected::new(space, &camera, self.size, self.edges(), Projected::globe_of(space))
    }
}

impl Drop for View {
    fn drop(&mut self) {
        let gpu = self.gpu.clone();
        let mut inner = gpu.0.lock();
        for shown in &mut self.marks {
            shown.release(&mut inner);
        }
        for (_, staged) in std::mem::take(&mut self.staged) {
            staged.release(&mut inner);
        }
        self.derived.tiles.release(&mut inner.tiles);
        inner.ledger.leave(self.id);
        drop(inner);
        for source in &self.sources {
            if let Source::Data(data) = source {
                data.watchers().unwatch(self.id);
            }
        }
        // Its buffers and textures are retired as its resources drop. In a page, the next animation
        // frame destroys them, even when no view draws then.
        self.gpu.wake();
    }
}

impl std::fmt::Debug for View {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("View")
            .field("scene", &self.scene)
            .field("camera", &self.camera)
            .field("at", &self.at)
            .finish_non_exhaustive()
    }
}

/// One patch per dataset that writes each row's position into the position fields of the vertex
/// mark drawing its table, or into its point geometry. A position's missing x or y is written as
/// missing, and a point missing either is written as no point.
fn arranged(scene: &Scene, placed: Vec<(Row, [Option<f64>; 2])>) -> Vec<Patch> {
    /// A table's rows: its dataset and table names, the row ids, and their positions.
    type Laid = ((Name, Name), Vec<crate::Id>, Vec<[Option<f64>; 2]>);
    let mut tables: Vec<Laid> = Vec::new();
    for (row, place) in placed {
        let key = (row.data, row.table);
        match tables.iter_mut().find(|(k, ..)| *k == key) {
            Some((_, ids, places)) => {
                ids.push(row.id);
                places.push(place);
            }
            None => tables.push((key, vec![row.id], vec![place])),
        }
    }
    let mut patches: Vec<Patch> = Vec::new();
    for ((data, table), ids, places) in tables {
        let mark = scene.marks.iter().find_map(|m| match m {
            crate::Mark::Vertices(v) if v.style.data == data && v.style.table == table => Some(v),
            _ => None,
        });
        let Some(mark) = mark else { continue };
        let written = crate::Table::new(table, ids);
        let written = match &mark.position {
            None => {
                let points: Vec<Option<[f64; 2]>> =
                    places.iter().map(|[x, y]| x.zip(*y).map(|(x, y)| [x, y])).collect();
                written.field(mark.point_field(), points)
            }
            Some([x, y]) => match (x.field_name(), y.field_name()) {
                (Some(x), Some(y)) => written
                    .field(x, places.iter().map(|p| p[0]).collect::<Vec<_>>())
                    .field(y, places.iter().map(|p| p[1]).collect::<Vec<_>>()),
                _ => continue,
            },
        };
        match patches.iter_mut().find(|patch| patch.data() == Some(&data)) {
            Some(patch) => *patch = std::mem::take(patch).set(written),
            None => patches.push(Patch::to(data).set(written)),
        }
    }
    patches
}

/// The error for a mark `shown` whose dataset is present but lacks the table it names. A dataset
/// from tiles gains tables as pieces arrive, so a table it lacks is not an error.
fn absent(shown: &Shown, snapshots: &[Snapshot], tiles: &crate::tiles::TileSets) -> Option<crate::Error> {
    let style = shown.mark.style();
    let data = snapshots.iter().find(|d| *d.name() == style.data)?;
    (shown.compiled.is_none() && !tiles.owns(&style.data)).then(|| shown.mark.absent_from(data)).flatten()
}

/// Whether `mark`'s comets show nothing at `projected`'s zoom in `scene`: they are transparent, or
/// sized in position units, which shrink with the drawing as the view zooms out, with tails under
/// two CSS pixels. A mark that gives its rows their own tail lengths counts the longest its
/// expression can give, and always shows comets when its form does not say.
fn unseen(mark: &crate::Mark, scene: &Scene, projected: &camera::Projected) -> bool {
    let flow = &mark.theme_or(&scene.theme).flow;
    let crate::Length::Units(units) = flow.length else { return flow.color.a <= 0.0 };
    let own = mark.stroke().and_then(|stroke| stroke.flow.length.as_ref());
    let longest = own.map_or(Some(units), |length| length.most().map(|most| most as f32));
    flow.color.a <= 0.0
        || longest.is_some_and(|units| uniforms::px(crate::Length::Units(units), scene, projected) < 2.0)
}
