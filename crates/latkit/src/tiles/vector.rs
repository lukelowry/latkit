//! Vector tiles: the tiles the camera needs, fetched from a PMTiles archive or a URL template
//! (given directly or read from a TileJSON document). Jobs decode them, and their rows are
//! appended to the dataset a set draws. Near its focus, the camera picks tiles that draw no larger
//! than their own pixel size. It splits the tiles drawn largest first, and lists them nearest
//! first. Each table a set's marks draw is a layer of the tiles, decoded once per tile: a set whose
//! scene comes to draw other layers decodes only those, and one job decodes every layer a tile
//! lacks. The job also computes the rows' shapes for their marks, so a tile arrives with its
//! triangles and paths. A set holds the rows with their shapes, and draws a dataset of the rows as
//! the tiles wrote them.
//!
//! A set's tables hold the rows of the tiles it drew, in the order they arrived. A landing tile
//! appends its rows, and the pages earlier tiles filled stay as they are. Each table is paged in
//! table order, and its tiles are the vector tiles drawn, each the span of rows it wrote. A tile
//! that stops drawing keeps its rows, and draws them again if it returns. This lasts until the rows
//! that no drawn tile holds outnumber the rows drawn by at least a page. Then the table drops them
//! at once. Rows made for an earlier decoding or priority stay drawn until their replacement
//! lands, so no table empties and refills.

use std::collections::BinaryHeap;
use std::ops::Range;
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use super::TileKey;
use super::retry::Retry;
use super::sets::Updated;
use super::tiling::{Decoding, Drawn, Pieces, Requested, Tiling};
use crate::data::{Field, Id, Ids, Name, Named, Op, Patch, Snapshot, Table, Values};
use crate::derive::order::Order;
use crate::derive::shapes::shapings;
use crate::derive::sight::{Domain, SPLIT_PX, Sight, meets};
use crate::derive::tiled::Chosen;
use crate::derive::{Input, Jobs};
use crate::expr::cpu::Rows;
use crate::geo::mvt::Kind as Geometry;
use crate::geo::pmtiles::{self, Directory, Entry, Header};
use crate::geo::tiles::{Decoded, Template, shapes_field};
use crate::gpu::shaders::PAGE_ROWS;
use crate::host::{Job, Request};
use crate::stamp::stamp_of;
use crate::{Error, Expr, Kind, Mark, Pending, Scene};

/// The most tiles drawn at once. Past this, tiles stop splitting. A view 4K CSS pixels wide, seen
/// from above, draws at most about 100 tiles of 320 to 640 pixels.
const MAX_TILES: usize = 128;

/// The tiles to draw within `zooms` and `bounds`, nearest the camera's focus first. These are the
/// tiles that meet the camera's view, split from the root while they draw larger than their pixel
/// size. The tile drawn largest splits first, so once [`MAX_TILES`] is reached, the smaller tiles
/// left stay as they are. Tiles coarser than the first zoom hold nothing. They split before any
/// other, and draw nothing if they cannot.
fn wanted(sight: &Sight<'_>, zooms: [u8; 2], bounds: [f64; 4]) -> Vec<TileKey> {
    let region = sight.region();
    let focus = sight.focus();
    let within = |key: TileKey| {
        let b = key.bounds();
        b[0] <= bounds[2] && b[2] >= bounds[0] && b[1] <= bounds[3] && b[3] >= bounds[1] && meets(&region, b)
    };
    // Each tile met, with its size and distance from the view's center, and a heap of those not yet
    // split or drawn, largest on top.
    let mut met: Vec<(TileKey, f64, f64)> = Vec::new();
    let mut heap: BinaryHeap<(u64, u32)> = BinaryHeap::new();
    let meet = |key: TileKey, met: &mut Vec<(TileKey, f64, f64)>, heap: &mut BinaryHeap<(u64, u32)>| {
        let (size, distance) = sight.measure(&focus, &Domain::Earth, key);
        let rank = if key.z < zooms[0] { f64::INFINITY } else { size };
        heap.push((crate::order::number(rank), met.len() as u32));
        met.push((key, size, distance));
    };
    let root = TileKey { z: 0, x: 0, y: 0 };
    if within(root) {
        meet(root, &mut met, &mut heap);
    }
    let mut drawn: Vec<(TileKey, f64)> = Vec::new();
    while let Some((_, i)) = heap.pop() {
        let (key, size, distance) = met[i as usize];
        if key.z >= zooms[1] || (key.z >= zooms[0] && size <= SPLIT_PX) {
            drawn.push((key, distance));
            continue;
        }
        let children: Vec<TileKey> = key.children().into_iter().filter(|&child| within(child)).collect();
        if drawn.len() + heap.len() + children.len() > MAX_TILES {
            // This tile and every smaller one draw as they are.
            drawn.push((key, distance));
            drawn.extend(heap.drain().map(|(_, i)| (met[i as usize].0, met[i as usize].2)));
            break;
        }
        for child in children {
            meet(child, &mut met, &mut heap);
        }
    }
    drawn.retain(|(key, _)| key.z >= zooms[0]);
    crate::order::by_key(&mut drawn, |a| crate::order::number(a.1));
    drawn.into_iter().map(|(key, _)| key).collect()
}

/// Where a source's vector tiles come from once it opens.
enum Opened {
    /// An archive whose root directory lies past the first bytes and is being fetched, with the
    /// retry of its last fetch if that failed.
    Root(Header, Pending<Vec<u8>>, Option<Retry>),
    Template(Template),
    Archive(Header, Directory),
    /// The source could not be opened, with the reason. An archive whose root directory failed
    /// to fetch fetches it again after its retry. A corrupt one waits for a refresh.
    Failed(Error, Option<(Header, Retry)>),
}

/// One source's vector tiles, shared by every set drawing them: where they are, and what was
/// fetched and decoded.
pub(crate) struct Fetched {
    url: Arc<str>,
    opened: Opened,
    /// Leaf directories, those being fetched, and when those that failed are fetched again.
    leaves: FxHashMap<(u64, u64), Directory>,
    leaf_fetches: FxHashMap<(u64, u64), Pending<Vec<u8>>>,
    leaf_retries: FxHashMap<(u64, u64), (Retry, Error)>,
    pub(super) tiling: Tiling<TileKey>,
}

impl Fetched {
    /// Tiles from the source at `url`, at URL template `template`.
    pub(crate) fn template(url: &Arc<str>, template: Template) -> Fetched {
        Fetched::opened(url, Opened::Template(template))
    }

    /// Opens tiles from the PMTiles archive at `url` with `header`, whose first `bytes` were read.
    /// Its root directory is fetched if it lies past those bytes. Errors if the directory is
    /// corrupt.
    pub(crate) fn archive(url: &Arc<str>, header: Header, bytes: &[u8], jobs: &Jobs<'_>) -> Result<Fetched, String> {
        let (offset, length) = header.root;
        let opened = match bytes.get(offset as usize..(offset + length) as usize) {
            Some(root) => archive(header, root).ok_or_else(|| corrupt(url))?,
            None => root_fetch(url, header, None, jobs),
        };
        Ok(Fetched::opened(url, opened))
    }

    fn opened(url: &Arc<str>, opened: Opened) -> Fetched {
        Fetched {
            url: url.clone(),
            opened,
            leaves: FxHashMap::default(),
            leaf_fetches: FxHashMap::default(),
            leaf_retries: FxHashMap::default(),
            tiling: Tiling::default(),
        }
    }

    /// Fetches and decodes in progress.
    pub(crate) fn under_way(&self) -> usize {
        self.tiling.under_way()
    }

    /// The zooms and bounds of an open source.
    fn zooms(&self) -> Option<([u8; 2], [f64; 4])> {
        match &self.opened {
            Opened::Template(t) => Some(([t.min_zoom, t.max_zoom], t.bounds)),
            Opened::Archive(h, _) => Some(([h.min_zoom, h.max_zoom], h.bounds)),
            Opened::Root(..) | Opened::Failed(..) => None,
        }
    }

    /// Opens the archive once its root directory arrives, and takes leaf directories that arrived.
    /// A directory whose fetch failed is fetched again after its retry, and one cancelled at once.
    /// Returns the reason the source could not be opened, if it could not.
    fn settle(&mut self, jobs: &Jobs<'_>) -> Option<Error> {
        match &self.opened {
            Opened::Root(header, pending, last) => {
                let (header, last) = (*header, *last);
                if let Some(landed) = pending.take() {
                    self.opened = match landed {
                        Ok(bytes) => archive(header, &bytes)
                            .unwrap_or_else(|| Opened::Failed(Error::invalid(corrupt(&self.url)), None)),
                        Err(Error::Cancelled) => root_fetch(&self.url, header, last, jobs),
                        Err(error) => Opened::Failed(error, Some((header, Retry::after(last, jobs.waker())))),
                    };
                }
            }
            Opened::Failed(_, Some((header, retry))) if retry.due() => {
                self.opened = root_fetch(&self.url, *header, Some(*retry), jobs);
            }
            _ => {}
        }
        let landed: Vec<_> =
            self.leaf_fetches.iter().filter_map(|(at, pending)| pending.take().map(|r| (*at, r))).collect();
        for (at, bytes) in landed {
            self.leaf_fetches.remove(&at);
            let gzip = matches!(self.opened, Opened::Archive(h, _) if h.gzip_directories);
            let leaf = bytes.and_then(|b| {
                let stored = pmtiles::inflated(&b, gzip);
                stored.and_then(|b| Directory::decode(&b)).ok_or_else(|| Error::invalid(corrupt(&self.url)))
            });
            match leaf {
                Ok(leaf) => {
                    self.leaves.insert(at, leaf);
                    self.leaf_retries.remove(&at);
                }
                Err(Error::Cancelled) => {}
                Err(error) => {
                    let retry = Retry::after(self.leaf_retries.get(&at).map(|(r, _)| *r), jobs.waker());
                    self.leaf_retries.insert(at, (retry, error));
                }
            }
        }
        match &self.opened {
            Opened::Failed(error, _) => Some(error.clone()),
            _ => None,
        }
    }
}

/// What one set draws of one table: the span of rows each tile wrote in it, with the stamp of what
/// the rows were made from (their decoding and the table's priority), and the tiles drawn, nearest
/// the camera's focus first.
#[derive(Clone, Default)]
struct Layer {
    spans: FxHashMap<TileKey, (Range<u32>, u64)>,
    drawn: Vec<TileKey>,
}

/// What a layer changes at an update: the tiles it draws, the rows to write for tiles that lack
/// rows made for the current stamp, and whether to drop the rows of tiles not drawn.
struct Plan {
    showing: Vec<TileKey>,
    writes: Vec<(TileKey, Table)>,
    compact: bool,
}

impl Plan {
    fn changes(&self) -> bool {
        self.compact || !self.writes.is_empty()
    }
}

impl Layer {
    /// What the layer changes to draw tiles `drawn` with rows made for `made`. `decoded` gives
    /// a tile's rows once decoded, empty if it has none. A tile drawn before whose rows were made
    /// for an earlier stamp goes on drawing while the layer stands in, so it draws until what
    /// replaces it lands.
    fn plan(&self, drawn: &Drawn<TileKey>, made: u64, mut decoded: impl FnMut(&TileKey) -> Option<Table>) -> Plan {
        let stale = |key: &TileKey| self.spans.get(key).is_some_and(|(_, m)| *m != made);
        let mut showing = drawn.keys.clone();
        if drawn.standing_in {
            let kept: Vec<TileKey> = self.drawn.iter().filter(|k| !showing.contains(k) && stale(k)).copied().collect();
            showing.extend(kept);
        }
        let writes = (drawn.keys.iter())
            .filter(|key| self.spans.get(key).is_none_or(|(_, m)| *m != made))
            .filter_map(|&key| Some((key, decoded(&key)?)))
            .collect();
        let (mut shown, mut idle) = (0_usize, 0_usize);
        for (key, (span, _)) in &self.spans {
            if showing.contains(key) {
                shown += span.len();
            } else {
                idle += span.len();
            }
        }
        Plan { showing, writes, compact: idle > shown && idle >= PAGE_ROWS as usize }
    }

    /// Applies `plan` to table `name`, which `held` holds as it is, writing rows made for
    /// `made`, and adds the changes to `patch`. A tile new to the table appends its rows after
    /// every row the table holds. A tile written again writes over its rows where it has the same
    /// ids in the same order, and otherwise appends its rows and drops the old. With
    /// `plan.compact`, the rows of tiles not drawn go too. The table drops rows in one removal, so
    /// rows after the first removed row move only once, and the spans after them move down.
    fn apply(&mut self, name: &Name, plan: Plan, made: u64, held: Option<&Table>, patch: &mut Patch) {
        let Plan { showing, writes, compact } = plan;
        let id = |row: u32| held.and_then(|table| table.ids.id(row as usize));
        // A tile not drawn that wrote no rows has nothing to keep.
        self.spans.retain(|key, (span, _)| showing.contains(key) || !Range::is_empty(span));
        let mut gone: FxHashSet<TileKey> = FxHashSet::default();
        if compact {
            gone.extend(self.spans.keys().filter(|key| !showing.contains(key)));
        }
        let mut appends: Vec<(TileKey, Table)> = Vec::new();
        for (key, table) in writes {
            let over = self.spans.get_mut(&key).filter(|(span, _)| {
                span.len() == table.len() && span.clone().enumerate().all(|(i, row)| id(row) == table.ids.id(i))
            });
            if let Some((_, was)) = over {
                *was = made;
                if !table.is_empty() {
                    *patch = std::mem::take(patch).set(table);
                }
            } else {
                if self.spans.contains_key(&key) {
                    gone.insert(key);
                }
                appends.push((key, table));
            }
        }
        let ids: Vec<Id> = (gone.iter())
            .filter_map(|key| self.spans.get(key))
            .flat_map(|(span, _)| span.clone().filter_map(id))
            .collect();
        if !ids.is_empty() {
            *patch = std::mem::take(patch).remove(name.clone(), ids);
        }
        self.spans.retain(|key, _| !gone.contains(key));
        pack(&mut self.spans);
        let mut end = self.spans.values().map(|(span, _)| span.end).max().unwrap_or(0);
        for (key, table) in appends {
            let len = table.len() as u32;
            self.spans.insert(key, (end..end + len, made));
            end += len;
            if len > 0 {
                *patch = std::mem::take(patch).set(table);
            }
        }
        self.drawn = showing;
    }
}

/// What one set draws of vector tiles: a layer per table its marks draw, by table. `held` holds the
/// same rows as the dataset, including their derived shape fields.
pub(crate) struct Drawing {
    layers: Named<Layer>,
    held: Snapshot,
}

impl Drawing {
    pub(crate) fn new() -> Drawing {
        Drawing { layers: Named::default(), held: Snapshot::new("held") }
    }

    /// The rows the dataset holds, including their derived shape fields.
    pub(crate) fn held(&self) -> &Snapshot {
        &self.held
    }

    /// Tiles drawn in any layer.
    pub(crate) fn drawn(&self) -> usize {
        self.layers.values().flat_map(|layer| layer.drawn.iter().copied()).collect::<FxHashSet<TileKey>>().len()
    }

    /// What `table`, one of the dataset's tables, draws within `rows` rows. It draws the span of
    /// each tile drawn, as ranges of its table order, nearest the camera's focus first until the
    /// rows run out. The tile in which they run out draws its last rows, which have the highest
    /// priority. The ranges draw coarsest tile first, so finer tiles draw over the ancestors
    /// standing in for them. `capped` is set when the budget left out any rows.
    pub(crate) fn chosen(&self, table: &Table, rows: u32) -> Chosen {
        let len = table.len() as u32;
        let (mut left, mut capped) = (rows, false);
        let mut spans: Vec<(u8, Range<u32>)> = Vec::new();
        let layer = self.layers.get(&table.name);
        let drawn = layer
            .into_iter()
            .flat_map(|layer| layer.drawn.iter().filter_map(|key| Some((key, &layer.spans.get(key)?.0))));
        for (key, span) in drawn.filter(|(_, span)| !span.is_empty() && span.end <= len) {
            if left == 0 {
                capped = true;
                break;
            }
            let taken = (span.len() as u32).min(left);
            capped |= taken < span.len() as u32;
            spans.push((key.z, span.end - taken..span.end));
            left -= taken;
        }
        crate::order::by_key(&mut spans, |(z, span)| crate::order::pair(u32::from(*z), span.start));
        let ranges = spans.into_iter().map(|(_, span)| span).collect();
        Chosen { order: Order::Table { rows: len, order: table.order }, ranges, capped }
    }

    /// Updates `data` to what `sight` shows and set `set`'s scene draws of dataset `name`, from
    /// what `fetched` holds, and says what it found.
    #[expect(clippy::too_many_arguments, reason = "a set's update reads the view, the frame, and the source")]
    pub(crate) fn update(
        &mut self,
        set: u64,
        input: &Input<'_>,
        name: &Name,
        data: &mut Snapshot,
        sight: Option<&Sight<'_>>,
        fetched: &mut Fetched,
        jobs: &Jobs<'_>,
    ) -> Updated {
        let tables = decoded_tables(input.scene, name);
        if tables.is_empty() {
            return Updated::default();
        }
        let failure = fetched.settle(jobs);
        let Some((zooms, bounds)) = fetched.zooms() else {
            let opening = matches!(fetched.opened, Opened::Root(..));
            return Updated { standing_in: opening, bare: opening, failure, ..Updated::default() };
        };
        let layers: Vec<u64> = tables.iter().map(stamp_of).collect();
        let wanted = sight.map(|s| wanted(s, zooms, bounds)).unwrap_or_default();
        let Fetched { url, opened, leaves, leaf_fetches, leaf_retries, tiling } = fetched;
        let mut pieces = Find { url, opened, leaves, leaf_fetches, leaf_retries, tables: &tables, layers: &layers };
        tiling.claim(set, &layers);
        let mut updated = Updated { failure, ..Updated::default() };
        let drawn: Vec<Drawn<TileKey>> = (layers.iter())
            .map(|&layer| {
                let drawn = tiling.update(set, &wanted, layer, &mut pieces, jobs);
                updated.add(&drawn);
                drawn
            })
            .collect();
        updated.changed = self.draw(&tables, &layers, &drawn, tiling, input, data);
        updated
    }

    /// Draws each table of `tables` in the tiles `drawn` lists for it, from the patches decoded
    /// for the layer of the same index in `layers`, with its rows in its priority order (see
    /// [`Layer::apply`]). A table no layer draws any more empties. The rows go to `data`, and with
    /// their shapes to `held`. Returns whether `data` changed.
    fn draw(
        &mut self,
        tables: &[Decoded],
        layers: &[u64],
        drawn: &[Drawn<TileKey>],
        tiling: &Tiling<TileKey>,
        input: &Input<'_>,
        data: &mut Snapshot,
    ) -> bool {
        let priorities = priorities(input.scene, data.name());
        let gone: Vec<Name> =
            self.layers.keys().filter(|name| !tables.iter().any(|t| t.table == **name)).cloned().collect();
        let mut kinds = FxHashMap::default();
        let mut plans: Vec<(Name, u64, Plan)> = Vec::with_capacity(tables.len());
        let new = Layer::default();
        for ((decoded, &layer), drawn) in tables.iter().zip(layers).zip(drawn) {
            let priority = priorities.iter().find(|(name, _)| *name == decoded.table).map(|(_, p)| p);
            let made = stamp_of((layer, format!("{priority:?}")));
            let name = &decoded.table;
            let rows = |key: &TileKey| {
                let patch = tiling.decoded(key, layer)?;
                let set = patch.ops.iter().find_map(|op| if let Op::Set(table) = op { Some(table) } else { None });
                let table = set.map_or_else(
                    || Table::new(name.clone(), Ids::from(Vec::<u64>::new())),
                    |table| harmonized(&ranked(table, priority, input.data), &self.held, &mut kinds),
                );
                Some(table)
            };
            let plan = self.layers.get(name).unwrap_or(&new).plan(drawn, made, rows);
            plans.push((name.clone(), made, plan));
        }
        if gone.is_empty() && !plans.iter().any(|(_, _, plan)| plan.changes()) {
            for (name, _, plan) in plans {
                self.layers.entry(name).or_default().drawn = plan.showing;
            }
            return false;
        }
        let mut next = self.layers.clone();
        let mut patch = Patch::new();
        let mut changed: Vec<Name> = Vec::new();
        for name in gone {
            next.remove(&name);
            if self.held.table(&name).is_some() {
                patch = patch.replace(Table::new(name.clone(), Ids::from(Vec::<u64>::new())));
                changed.push(name);
            }
        }
        for (name, made, plan) in plans {
            if plan.changes() {
                changed.push(name.clone());
            }
            next.entry(name.clone()).or_default().apply(&name, plan, made, self.held.table(&name), &mut patch);
        }
        if patch.is_empty() {
            self.layers = next;
            return false;
        }
        let Ok(held) = self.held.applied(patch) else { return false };
        // The drawn dataset holds each changed table of `held` without its shape fields, sharing
        // everything else.
        let tables = changed.iter().filter_map(|name| held.table(name)).map(|table| {
            let mut table = table.clone();
            table.fields.retain(|(name, _)| !shapes_field(name));
            table
        });
        let Ok(next_data) = data.applied(tables.fold(Patch::new(), Patch::replace)) else { return false };
        (*data, self.held, self.layers) = (next_data, held, next);
        true
    }
}

/// The priority each table of dataset `name` draws its rows by. It is the priority of the first
/// mark drawing the table that sets one.
fn priorities(scene: &Scene, name: &Name) -> Vec<(Name, Expr)> {
    let mut out: Vec<(Name, Expr)> = Vec::new();
    for mark in &scene.marks {
        let style = mark.style();
        let Some(priority) = &style.priority else { continue };
        if style.data == *name && !out.iter().any(|(table, _)| *table == style.table) {
            out.push((style.table.clone(), priority.clone()));
        }
    }
    out
}

/// `table` with its rows in `priority` order, highest last, so they draw on top. Rows of equal
/// priority keep their order, and a missing or NaN priority is lowest. Without a priority, returns
/// `table` unchanged.
fn ranked(table: &Table, priority: Option<&Expr>, all: &[Snapshot]) -> Table {
    let Some(priority) = priority else { return table.clone() };
    let lowest = |p: f64| if p.is_nan() { f64::NEG_INFINITY } else { p };
    let ranks = Rows::new(table, all).numbers(priority, |p| crate::order::number(lowest(p)));
    let mut rows: Vec<usize> = (0..table.len()).collect();
    crate::order::by_key(&mut rows, |&row| ranks[row]);
    table.rows(&rows)
}

/// Moves the spans in `spans` down to close the gaps that removed rows left between them, keeping
/// their order and lengths.
fn pack(spans: &mut FxHashMap<TileKey, (Range<u32>, u64)>) {
    let mut table: Vec<&mut Range<u32>> = spans.values_mut().map(|(span, _)| span).collect();
    crate::order::by_key(&mut table, |span| u64::from(span.start));
    let mut at = 0;
    for span in table {
        let len = span.end - span.start;
        *span = at..at + len;
        at += len;
    }
}

/// Locates a source's tiles, with the tables a set's marks draw from them, which decoding writes,
/// and the stamp of each table's layer.
struct Find<'a> {
    url: &'a Arc<str>,
    opened: &'a Opened,
    leaves: &'a FxHashMap<(u64, u64), Directory>,
    leaf_fetches: &'a mut FxHashMap<(u64, u64), Pending<Vec<u8>>>,
    leaf_retries: &'a FxHashMap<(u64, u64), (Retry, Error)>,
    tables: &'a [Decoded],
    layers: &'a [u64],
}

impl Pieces<TileKey> for Find<'_> {
    fn request(&mut self, key: TileKey, jobs: &Jobs<'_>) -> Requested {
        match self.opened {
            Opened::Template(template) => Requested::Fetch(Request::new(template.url_of(key))),
            Opened::Archive(header, root) => {
                let id = pmtiles::tile_id(key);
                let mut directory = root;
                for _ in 0..pmtiles::DEPTH {
                    match directory.find(id) {
                        Some(Entry::Leaf(offset, length)) => {
                            let at = (header.leaves + offset, length);
                            let Some(leaf) = self.leaves.get(&at) else {
                                // Under a leaf that failed, the tile fails with it until the leaf's retry.
                                if let Some((retry, error)) = self.leaf_retries.get(&at)
                                    && !retry.due()
                                {
                                    return Requested::Failed(*retry, error.clone());
                                }
                                let url = self.url.clone();
                                self.leaf_fetches
                                    .entry(at)
                                    .or_insert_with(|| jobs.fetch(&Request::range(url, at.0..at.0 + at.1)));
                                return Requested::Wait;
                            };
                            directory = leaf;
                        }
                        Some(Entry::Tile(offset, length)) => {
                            let start = header.data + offset;
                            return Requested::Fetch(Request::range(self.url.clone(), start..start + length));
                        }
                        None => break,
                    }
                }
                // The archive has no such tile, so it draws nothing.
                Requested::Missing
            }
            Opened::Root(..) | Opened::Failed(..) => Requested::Wait,
        }
    }

    /// Decodes the tables of `layers`, each one of the set's layers.
    fn decode(&self, key: TileKey, layers: &[u64], bytes: &Arc<Vec<u8>>, jobs: &Jobs<'_>) -> Decoding {
        let tables: Vec<Decoded> = (layers.iter())
            .filter_map(|layer| Some(self.tables[self.layers.iter().position(|l| l == layer)?].clone()))
            .collect();
        Decoding::Patches(jobs.spawn(Job::tile(key, &tables, bytes)))
    }
}

/// The archive with `header` and root directory `bytes`, or `None` if the directory is corrupt.
fn archive(header: Header, bytes: &[u8]) -> Option<Opened> {
    let root = pmtiles::inflated(bytes, header.gzip_directories).and_then(|b| Directory::decode(&b))?;
    Some(Opened::Archive(header, root))
}

/// Fetches the root directory of the archive at `url` with `header`, after a fetch that failed
/// with retry `last` if any.
fn root_fetch(url: &Arc<str>, header: Header, last: Option<Retry>, jobs: &Jobs<'_>) -> Opened {
    let (offset, length) = header.root;
    Opened::Root(header, jobs.fetch(&Request::range(url.clone(), offset..offset + length)), last)
}

fn corrupt(url: &str) -> String {
    format!("the archive at {url} has a corrupt directory")
}

/// The tables marks draw from dataset `name`. A table named after a layer holds the geometry type
/// its marks draw, preferring polygons, then lines, then points. A table named `layer:kind` holds
/// that kind. Each table gets the shapes its marks derive from its geometry.
fn decoded_tables(scene: &Scene, name: &Name) -> Vec<Decoded> {
    let mut tables: Vec<Decoded> = Vec::new();
    for mark in &scene.marks {
        let style = mark.style();
        if style.data != *name {
            continue;
        }
        let drawn = match mark {
            Mark::Areas(_) => Geometry::Polygons,
            Mark::Lines(_) => Geometry::Lines,
            Mark::Vertices(_) => Geometry::Points,
            Mark::Edges(_) => continue,
        };
        let table = style.table.clone();
        let (layer, kind) = match table.split_once(':') {
            Some((layer, "polygons")) => (layer.to_owned(), Geometry::Polygons),
            Some((layer, "lines")) => (layer.to_owned(), Geometry::Lines),
            Some((layer, "points")) => (layer.to_owned(), Geometry::Points),
            _ => (table.to_string(), drawn),
        };
        let rank = |k: Geometry| match k {
            Geometry::Polygons => 0,
            Geometry::Lines => 1,
            Geometry::Points => 2,
        };
        match tables.iter_mut().find(|d| d.table == table) {
            Some(d) if rank(kind) < rank(d.kind) => d.kind = kind,
            Some(_) => {}
            None => {
                let shapes = shapings(scene, name, &table)
                    .into_iter()
                    .filter_map(|(field, shaping)| (field == "geometry").then_some(shaping))
                    .collect();
                tables.push(Decoded { layer, kind, table, shapes });
            }
        }
    }
    crate::order::by_name(&mut tables, |t| t.table.as_str());
    tables
}

/// Converts `table`'s fields to the kinds the same-named fields have, where they differ. Those
/// fields are in the same-named table of `data`, or else in a table set before it in the same
/// patch, as `kinds` records by table and field. For example, a field a tile reads as numbers but
/// the dataset holds as text is written as text. Records the kinds of fields new to both.
fn harmonized(table: &Table, data: &Snapshot, kinds: &mut FxHashMap<(Name, Name), Kind>) -> Table {
    let existing = data.table(&table.name);
    let mut out = table.clone();
    for (name, field) in &table.fields {
        let Field::Values(column, _) = field else { continue };
        let key = (table.name.clone(), name.clone());
        let Some(want) = existing.and_then(|t| t.kind(name)).or_else(|| kinds.get(&key).copied()) else {
            kinds.insert(key, column.kind());
            continue;
        };
        if column.kind() == want {
            continue;
        }
        let values: Vec<Option<crate::Value>> = (0..column.len()).map(|r| column.get(r)).collect();
        let converted: Option<Values> = match want {
            Kind::Text => Some(values.iter().map(|v| v.as_ref().map(text_of)).collect::<Vec<Option<String>>>().into()),
            Kind::Number => Some(values.iter().map(|v| v.as_ref().and_then(number_of)).collect::<Vec<_>>().into()),
            Kind::Bool => {
                Some(values.iter().map(|v| v.as_ref().and_then(number_of).map(|n| n != 0.0)).collect::<Vec<_>>().into())
            }
            _ => None,
        };
        if let Some(values) = converted {
            out = out.field(name.clone(), values);
        }
    }
    out
}

fn text_of(value: &crate::Value) -> String {
    match value {
        crate::Value::Text(t) => t.to_string(),
        crate::Value::Number(n) => n.to_string(),
        crate::Value::Bool(b) => b.to_string(),
        other => format!("{other:?}"),
    }
}

fn number_of(value: &crate::Value) -> Option<f64> {
    match value {
        crate::Value::Number(n) => Some(*n),
        crate::Value::Bool(b) => Some(f64::from(u8::from(*b))),
        crate::Value::Text(t) => t.parse().ok(),
        _ => None,
    }
}
