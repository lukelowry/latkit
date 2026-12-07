//! Tiles: data fetched in pieces, by key, as views need them. Each key is covered by its parent,
//! up to a root. An earth tile's parent is the tile one zoom out. A span of a sampled field's
//! history has the span one level of detail up. Until a piece is fetched, its nearest fetched
//! ancestor is drawn as a placeholder, and so are the finer pieces drawn before within it.
//!
//! A GPU fetches and decodes each source's pieces once for all the views drawing them (`cache`,
//! `tiling`). Each view draws the pieces its camera needs as a dataset of its own (`sets`).

mod cache;
mod frames;
mod index;
mod retry;
mod sets;
mod tiling;
mod vector;

use std::collections::VecDeque;
use std::fmt::Debug;
use std::hash::Hash;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

pub(crate) use cache::Cache;
pub use index::{LayerDescription, TilesDescription};
pub(crate) use sets::{Asked, FieldReads, Reading, TileSets};

use crate::Pending;
use crate::data::Name;
use crate::host::Request;
use crate::pending::Watchers;

/// A dataset fetched in pieces as views need them. Each view draws this
/// [`Source`](crate::Source) as a dataset of its own, holding the pieces its camera needs. Views on
/// one GPU that draw tiles from the same URL share what is fetched. The source's first bytes
/// determine the kind of tiles.
///
/// A GPU keeps what it fetched and decoded for as long as the `Tiles`, or any clone of it, lives:
/// a view that stops drawing the tiles and starts again fetches nothing twice. Every tile source
/// of the GPU shares its [`Budget::tiles`](crate::Budget) bytes. Past them, the pieces no view
/// draws are dropped, least recently drawn first.
///
/// **Time tiles**: a `frames.json` manifest, as
/// [`Snapshot::to_tiles`](crate::Snapshot::to_tiles) writes it. The history of each sampled field
/// is fetched in spans. A line tracing a field fetches the level of detail the plot window draws
/// at. A mark showing a field fetches the frames around the view's coordinate, and shows the frames
/// it showed until they arrive. While a span loads, the finer spans drawn before within it are
/// drawn, or else the coarser span above it. The base dataset needs at least the axis and the
/// tables' rows. A span holds every row of its table. [`Tiles::live`] draws a
/// [`Recording`](crate::Recording) as it grows.
///
/// **Vector tiles**: a PMTiles archive, a TileJSON document, or a URL template with `{z}`, `{x}`,
/// and `{y}`. Tiles are fetched as the camera needs them. Each layer becomes a table of the
/// layer's features that have the geometry type its marks draw: polygons for
/// [`Areas`](crate::Areas), lines for [`Lines`](crate::Lines), and points for
/// [`Vertices`](crate::Vertices). When marks of several kinds draw one layer, polygons come first.
/// A table named `layer:polygons`, `layer:lines`, or `layer:points` holds that geometry type
/// whatever its marks. Each feature's properties become fields. Row ids are stable, derived from
/// the tile and the feature's index in it, so a refetched tile keeps its rows' selection. An
/// arriving tile appends its rows to the view's dataset. The dataset keeps the rows of tiles it no
/// longer draws until they outnumber the rows it draws.
///
/// A file that fails to fetch draws nothing and is fetched again on its own: a second later, then
/// twice as long after each further failure, at most a minute. Each view drawing the tiles lists
/// the failure in its [`failures`](crate::View::failures) until the file arrives, so a
/// [`Failures`](crate::Event::Failures) event tells both when it fails and when it recovers. A
/// fetch that fails with [`Error::Cancelled`](crate::Error::Cancelled), as when the page's own
/// fetch is aborted, is no failure: the file is fetched again when next needed.
///
/// ```
/// # use latkit::Tiles;
/// let base = Tiles::new("base", "https://tiles.openfreemap.org/planet");
/// let history = Tiles::new("grid", "history/frames.json");
/// ```
#[derive(Clone)]
pub struct Tiles {
    pub(crate) name: Name,
    pub(crate) url: Arc<str>,
    pub(crate) fetch: Option<Fetch>,
    pub(crate) refreshes: Arc<Refreshes>,
    pub(crate) live: Option<Arc<Mutex<Live>>>,
}

/// The most handoffs a live recording keeps for its sets. A set that draws no frames while more
/// publications land fetches what the oldest released, as it fetches any archived span.
const HANDOFFS: usize = 4;

/// A live recording's tiles: the recording, its span template, and the handoff of each publication
/// that released entries, oldest first, with the sets yet to take it. A view drawing those entries
/// finds them even when publications came before its frame.
pub(crate) struct Live {
    pub(crate) recording: crate::RecordingHead,
    handoffs: VecDeque<(Arc<Handoff>, Vec<u64>)>,
    /// How many publications released entries.
    published: u64,
    pub(crate) template: String,
}

impl Live {
    /// The handoffs some set has yet to take, oldest first.
    pub(crate) fn handoffs(&self) -> Vec<Arc<Handoff>> {
        self.handoffs.iter().map(|(handoff, _)| handoff.clone()).collect()
    }

    /// Notes that set `set` took `handoffs`, once it drew what their publications released, or
    /// with `None`, stopped drawing. Once every set that drew the recording when a publication
    /// landed has taken its handoff, the head before it is dropped, freeing the entries the
    /// publication released.
    pub(crate) fn took(&mut self, set: u64, handoffs: Option<&[Arc<Handoff>]>) {
        for (handoff, waiting) in &mut self.handoffs {
            if handoffs.is_none_or(|taken| taken.iter().any(|taken| Arc::ptr_eq(taken, handoff))) {
                waiting.retain(|&id| id != set);
            }
        }
        self.handoffs.retain(|(_, waiting)| !waiting.is_empty());
    }
}

/// A recording's head before a publication, which publication it was, counted from 1, and the
/// entries it archived: for each field, by file, and level, from `before` up to `after`.
pub(crate) struct Handoff {
    seq: u64,
    head: crate::Snapshot,
    before: Vec<(u32, Vec<u64>)>,
    after: Vec<(u32, Vec<u64>)>,
}

/// Fetches a tile source's files in place of the host.
pub(crate) type Fetch = Arc<dyn Fn(&Request) -> Pending<Vec<u8>> + Send + Sync>;

/// What tiles views share a source by: the URL, the fetch (0 for the host's), and the recording
/// (0 for tiles of files).
pub(crate) type Shared = (Arc<str>, usize, usize);

/// What a `Tiles` and its clones share: how many times they were refreshed, and the views drawing
/// them, which each refresh wakes. A GPU's cache keeps their source while this lives.
#[derive(Default)]
pub(crate) struct Refreshes {
    count: AtomicU64,
    pub(crate) views: Watchers,
}

impl Tiles {
    /// The tiles at `url`, drawn as dataset `name`.
    pub fn new(name: impl Into<Name>, url: impl Into<Arc<str>>) -> Tiles {
        Tiles { name: name.into(), url: url.into(), fetch: None, refreshes: Arc::default(), live: None }
    }

    /// The tiles of `recording`, drawn as dataset `name`. Every view shares its pages, and fetches
    /// the archived spans it needs at `template`, resolved against `url`, which names `{field}`,
    /// `{level}`, and `{index}` as a manifest's does. A field draws from the batch it joins the
    /// recording with.
    pub fn live(
        name: impl Into<Name>,
        url: impl Into<Arc<str>>,
        recording: crate::RecordingHead,
        template: String,
    ) -> Self {
        let mut tiles = Self::new(name, url);
        let live = Live { recording, handoffs: VecDeque::new(), published: 0, template };
        tiles.live = Some(Arc::new(Mutex::new(live)));
        tiles
    }

    /// The live recording these tiles draw, locked, or an error for tiles of files.
    fn recording_state(&self) -> crate::Result<MutexGuard<'_, Live>> {
        self.live
            .as_ref()
            .map(|s| s.lock().unwrap_or_else(PoisonError::into_inner))
            .ok_or_else(|| crate::Error::invalid("expected a live recording"))
    }

    /// Shares accepted pages directly with native views of the same recording.
    pub fn advance(&self, batch: &crate::Appended<'_>) -> crate::Result<()> {
        self.recording_state()?.recording.advance(batch)?;
        self.refreshes.views.wake_all();
        Ok(())
    }

    /// Installs one prepared batch, validating a publication that arrived ahead of it.
    pub fn install(&self, seq: u64, bytes: &[u8], published: Option<(&[Vec<u64>], bool)>) -> crate::Result<bool> {
        let taken = self.recording_state()?.recording.install(seq, bytes, published)?;
        if taken {
            self.refreshes.views.wake_all();
        }
        Ok(taken)
    }

    /// Releases the entries a publication archived, and wakes every view drawing it. A view
    /// showing them keeps drawing them. Returns whether the publication was taken whole (see
    /// [`RecordingHead::publish`](crate::RecordingHead::publish)).
    pub fn publish(&self, seq: u64, ends: &[Vec<u64>], terminal: bool) -> crate::Result<bool> {
        let mut state = self.recording_state()?;
        let head = state.recording.snapshot();
        let before = state.recording.coverage();
        let taken = state.recording.publish(seq, ends, terminal)?;
        // Only the sets drawing the recording now may hold none of what it released.
        let waiting = self.refreshes.views.ids();
        if head != state.recording.snapshot() && !waiting.is_empty() {
            state.published += 1;
            let after = state.recording.coverage();
            if state.handoffs.len() == HANDOFFS {
                state.handoffs.pop_front();
            }
            let handoff = Handoff { seq: state.published, head, before, after };
            state.handoffs.push_back((Arc::new(handoff), waiting));
        }
        drop(state);
        self.refreshes.views.wake_all();
        Ok(taken)
    }

    /// The same tiles, with their files fetched by `fetch` instead of the host: the index at
    /// `url`, then the pieces at URLs resolved against it, and byte ranges of an archive. Tiles at
    /// one URL with different fetches share nothing.
    #[must_use]
    pub fn fetch(mut self, fetch: impl Fn(&Request) -> Pending<Vec<u8>> + Send + Sync + 'static) -> Tiles {
        self.fetch = Some(Arc::new(fetch));
        self
    }

    /// Fetches the index again, and every file that failed, without waiting for its retry. An index
    /// that changed starts over, and views draw what they drew until it can draw. Vector tiles
    /// always start over. A refresh during the index fetch fetches it once more after it lands.
    /// Live tiles fetch again only the archived spans that failed: new frames arrive by appends.
    pub fn refresh(&self) {
        self.refreshes.count.fetch_add(1, Ordering::Relaxed);
        self.refreshes.views.wake_all();
    }

    /// How many times the tiles were refreshed.
    pub(crate) fn refreshed(&self) -> u64 {
        self.refreshes.count.load(Ordering::Relaxed)
    }

    /// What views on one GPU share: the tiles at one URL, fetched one way. Tiles that differ in
    /// either may fetch different bytes, so they share nothing.
    pub(crate) fn shared(&self) -> Shared {
        let fetch = self.fetch.as_ref().map_or(0, |fetch| Arc::as_ptr(fetch).cast::<()>().addr());
        (self.url.clone(), fetch, self.live.as_ref().map_or(0, |state| Arc::as_ptr(state).addr()))
    }

    /// The dataset the tiles are drawn as.
    pub fn name(&self) -> &Name {
        &self.name
    }

    /// Where the tiles come from.
    pub fn url(&self) -> &str {
        &self.url
    }
}

/// Tiles are equal when they draw the same URL as the same dataset, fetched the same way.
impl PartialEq for Tiles {
    fn eq(&self, other: &Tiles) -> bool {
        self.name == other.name && self.shared() == other.shared()
    }
}

impl Eq for Tiles {}

impl std::fmt::Debug for Tiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tiles").field("name", &self.name).field("url", &self.url).finish_non_exhaustive()
    }
}

/// A tiling key: one piece of a source, covered by its parent up to a root.
pub(crate) trait Key: Copy + Eq + Hash + Ord + Debug {
    /// The key covering this one, one level up, or `None` at the root.
    fn parent(self) -> Option<Self>;
}

/// `key`, then each key covering it, to the root.
pub(crate) fn ancestry<K: Key>(key: K) -> impl Iterator<Item = K> {
    std::iter::successors(Some(key), |k| k.parent())
}

impl Key for TileKey {
    fn parent(self) -> Option<TileKey> {
        (self.z > 0).then(|| self.ancestor(1))
    }
}

/// A span of a sampled field's history. At level 0 it is `chunk` frames starting at frame
/// `index × chunk`. At level `k` it is `chunk` buckets of `8^k` frames starting at bucket
/// `index × chunk`, each bucket holding every row's minimum and maximum over its frames. Eight
/// spans make the span one level up, as four tiles make the tile one zoom out.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub(crate) struct Span {
    pub(crate) level: u8,
    pub(crate) index: u64,
}

impl Key for Span {
    fn parent(self) -> Option<Span> {
        (u32::from(self.level) < crate::data::MAX_LEVEL).then(|| Span { level: self.level + 1, index: self.index / 8 })
    }
}

/// A web mercator tile: its zoom, column, and row, with rows counted from the north.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub(crate) struct TileKey {
    pub(crate) z: u8,
    pub(crate) x: u32,
    pub(crate) y: u32,
}

impl TileKey {
    /// West, south, east, and north, in degrees.
    pub(crate) fn bounds(self) -> [f64; 4] {
        let n = f64::from(1_u32 << self.z);
        let latitude = crate::geo::mercator::latitude_down;
        let (x, y) = (f64::from(self.x), f64::from(self.y));
        [x / n * 360.0 - 180.0, latitude((y + 1.0) / n), (x + 1.0) / n * 360.0 - 180.0, latitude(y / n)]
    }

    /// The tile `levels` zooms out that contains this one.
    pub(crate) fn ancestor(self, levels: u8) -> TileKey {
        TileKey { z: self.z - levels, x: self.x >> levels, y: self.y >> levels }
    }

    /// Its four children.
    pub(crate) fn children(self) -> [TileKey; 4] {
        let (z, x, y) = (self.z + 1, self.x * 2, self.y * 2);
        [TileKey { z, x, y }, TileKey { z, x: x + 1, y }, TileKey { z, x, y: y + 1 }, TileKey { z, x: x + 1, y: y + 1 }]
    }
}
