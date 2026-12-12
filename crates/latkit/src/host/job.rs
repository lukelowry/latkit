//! Jobs: work that scales with the data, handed to the host to run in the background. Jobs lay
//! out graphs (layered or stress), triangulate areas, assign edge lanes, group a large table's rows
//! into tiles, decode vector tiles and GeoJSON, and encode the pictures a host cannot write
//! exactly itself.
//!
//! A job is bytes in and bytes out, so a thread, or a worker with a module of its own, can run it
//! with nothing shared. Only [`Job::run`] reaches the code that does a job's work, so a module
//! that never calls it, as the browser's drawing module does not, carries none of that code. A job
//! that fails says why: [`Job::run`] returns the error, and where the result crosses back as bytes,
//! [`Job::answer`] carries it and [`Job::answered`] reads it.
//! Layout and GeoJSON jobs return a [`Patch`] of rows by id, and tile jobs a patch per table. Other
//! jobs return their own format: lane words, shape columns, each table's pyramid (order and
//! tiles), or an image file.

use std::{ops::Range, sync::Arc};

use crate::data::{
    GeometryBuilder, Id, Name, Patch, Reference, Table, UNWIRED, Value, Values, read_values, values_bytes,
};
use crate::derive::pyramid::{Leveling, Places, Placing};
use crate::derive::sight::Domain;
use crate::geo::mvt::Kind as Geometry;
use crate::geo::shapes::{earth_path, triangles};
use crate::geo::tiles::{Decoded, decode};
use crate::layout::{graph::Graph, layered::layered, stress::stress};
use crate::tiles::TileKey;
use crate::wire::{In, Out, codes};
use crate::{Direction, Error, Layered, Layout, Result};

/// Work latkit hands its [`Host`](super::Host) to run in the background: bytes in, bytes out.
///
/// A host that runs jobs elsewhere sends the job's [`into_bytes`](Job::into_bytes) there, rebuilds
/// it with [`from_bytes`](Job::from_bytes), runs it with [`answer`](Job::answer), sends those bytes
/// back, and resolves the job with what [`answered`](Job::answered) reads from them.
#[derive(Clone, PartialEq, Eq)]
pub struct Job(Vec<u8>);

/// A job's type, stored as its first word.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Layered,
    Stress,
    Shapes,
    Tile,
    GeoJson,
    TimeSpan,
    Lanes,
    Pyramid,
    Image,
}

codes!(Kind { Layered = 1, Stress = 2, Shapes = 3, Tile = 4, GeoJson = 5, Lanes = 6, Pyramid = 7, Image = 8, TimeSpan = 9 });

/// The shapes computed from each row's geometry, for the space they draw in. Earth shapes draw
/// under every projection, so a projection change shapes nothing again.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Shaping {
    /// An area's triangles, after its label anchor. On the earth, rings are unwrapped across the
    /// antimeridian and triangles are split along the earth grid.
    Triangles { earth: bool },
    /// An earth line's path, unwrapped across the antimeridian and given extra points to follow
    /// the globe's curve. Cheap enough to compute on the frame with [`earth_path`], so it never
    /// needs a shapes job.
    Path,
}

impl Shaping {
    fn code(self) -> u32 {
        match self {
            Shaping::Triangles { earth } => u32::from(earth),
            Shaping::Path => 2,
        }
    }

    fn from_code(code: u32) -> Option<Shaping> {
        match code {
            0 | 1 => Some(Shaping::Triangles { earth: code == 1 }),
            2 => Some(Shaping::Path),
            _ => None,
        }
    }

    /// The geometry depth of shapes made from geometry of `depth`.
    pub(crate) fn depth(self, depth: u8) -> u8 {
        match self {
            Shaping::Triangles { .. } => 1,
            Shaping::Path => depth,
        }
    }

    /// Whether geometry of `depth` gets this shaping. Triangles apply to parts or polygons, and
    /// paths to anything but points.
    pub(crate) fn takes(self, depth: u8) -> bool {
        match self {
            Shaping::Triangles { .. } => matches!(depth, 2 | 3),
            Shaping::Path => depth >= 1,
        }
    }

    /// Name of the derived field holding the shapes of geometry field `field`.
    pub(crate) fn field_of(self, field: &str) -> Name {
        match self {
            Shaping::Triangles { .. } => crate::scene::areas::triangles_of(field),
            Shaping::Path => crate::scene::lines::path_of(field),
        }
    }

    /// Computes the shapes of every row of geometry `values`, in order. A missing row gets an empty
    /// shape, and a path that needs no extra points is copied unchanged.
    pub(crate) fn shapes_of(self, values: &Values) -> Values {
        let depth = values.geometry().map_or(0, crate::data::Geometry::depth);
        let mut shapes = GeometryBuilder::new(self.depth(depth));
        for row in 0..values.len() {
            match values.get(row) {
                Some(value) => {
                    let shaped = self.shape(&value);
                    shapes.push_value(shaped.as_ref().unwrap_or(&value));
                }
                None => shapes.push_empty(),
            }
        }
        Values::of_geometry(shapes.finish())
    }

    /// The shape of `value`, or `None` if it is unchanged (a path that needs no extra points).
    pub(crate) fn shape(self, value: &Value) -> Option<Value> {
        match (self, value) {
            (Shaping::Triangles { earth }, Value::Polygons(polygons)) => Some(Value::Path(triangles(polygons, earth))),
            (Shaping::Triangles { earth }, Value::Parts(rings)) => {
                Some(Value::Path(triangles(std::slice::from_ref(rings), earth)))
            }
            (Shaping::Triangles { .. }, _) => Some(Value::Path(Vec::new())),
            (Shaping::Path, value) => earth_path(value),
        }
    }
}

/// A row in a job's result: its table and id.
pub(crate) type Key = (Name, Id);

/// Vertices to lay out: each one's pinned center if any, plus the links between vertices. `keys`
/// names the row that receives each vertex's center. Vertices without a key are laid out but not
/// written. Plane units, y up.
pub(crate) struct Placement<'a> {
    pub(crate) pinned: &'a [Option<[f64; 2]>],
    pub(crate) links: &'a [[u32; 2]],
    pub(crate) keys: &'a [Option<Key>],
}

impl Job {
    /// Rebuilds a job from its bytes.
    pub fn from_bytes(bytes: Vec<u8>) -> Job {
        Job(bytes)
    }

    /// The job as bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }

    /// Runs the job and returns its result: a patch of rows by id, lane words, shape columns, a
    /// pyramid's order and tiles, or an image file. Errors if the job's input cannot be read, as
    /// GeoJSON or a tile that is not one, with where and why, or if its bytes are not a job.
    pub fn run(self) -> Result<Vec<u8>> {
        let mut input = In::new(&self.0);
        let kind = input.u32().and_then(Kind::from_code).ok_or_else(unread)?;
        match kind {
            Kind::Image => run_image(&mut input),
            Kind::Lanes => run_lanes(&mut input).ok_or_else(unread),
            Kind::Pyramid => run_pyramid(&mut input).ok_or_else(unread),
            Kind::Shapes => run_shapes(&mut input).ok_or_else(unread),
            Kind::Layered | Kind::Stress => {
                run_layout(kind, &mut input).ok_or_else(unread).map(|patch| patch.to_bytes())
            }
            Kind::TimeSpan => {
                let table = input.str().ok_or_else(unread)?;
                let field = input.str().ok_or_else(unread)?;
                let level = input.u32().ok_or_else(unread)?;
                let rows = input.u32().ok_or_else(unread)? as usize;
                let count = input.u32().ok_or_else(unread)? as usize;
                let ranges = input.bytes(count.checked_mul(16).ok_or_else(unread)?).ok_or_else(unread)?;
                let expected = ranges.as_chunks::<16>().0.iter().map(|pair| {
                    let [start, end] = bytemuck::pod_read_unaligned::<[u64; 2]>(pair);
                    start..end
                });
                let payload = input.rest();
                crate::data::Samples::check_span(table, field, level, expected, rows, payload)?;
                let len = payload.len();
                let mut bytes = self.0;
                let start = bytes.len() - len;
                bytes.copy_within(start.., 0);
                bytes.truncate(len);
                Ok(bytes)
            }
            Kind::Tile => run_tile(&mut input).map(|patches| tile_bytes(&patches)),
            Kind::GeoJson => crate::geo::geojson_patch(input.rest()).map(|patch| patch.to_bytes()),
        }
    }

    /// Runs the job and returns its answer as bytes, for a host that runs jobs elsewhere, as in a
    /// worker. [`answered`](Job::answered) reads it.
    pub fn answer(self) -> Vec<u8> {
        let (mut answer, ended) = match self.run() {
            Ok(result) => (result, DONE),
            Err(error) => {
                let mut out = Out::default();
                error.write(&mut out);
                (out.0, FAILED)
            }
        };
        // The version and the ending come last, so `answered` shortens a large result in place.
        answer.extend_from_slice(VERSION.as_bytes());
        answer.extend_from_slice(&[VERSION.len() as u8, ended]);
        answer
    }

    /// Reads an [`answer`](Job::answer): the job's result, or the error that ended it. Errors as
    /// unsupported if another version of latkit ran the job.
    pub fn answered(mut answer: Vec<u8>) -> Result<Vec<u8>> {
        let (result, version, ended) = parts(&answer).ok_or_else(|| mismatched(None))?;
        if version != VERSION.as_bytes() {
            return Err(mismatched(std::str::from_utf8(version).ok()));
        }
        let result = result.len();
        answer.truncate(result);
        match ended {
            DONE => Ok(answer),
            _ => Err(Error::read(&mut In::new(&answer)).unwrap_or_else(|| mismatched(None))),
        }
    }

    /// A job laying out `placement` with `layout` (layered or stress). Its result sets each keyed
    /// vertex's center as fields `x` and `y`, y up.
    pub(crate) fn layout(layout: &Layout, placement: &Placement<'_>) -> Job {
        // Room for each vertex's pin and key, which a long table name or text id outgrows, and
        // each link's ends.
        let rest = 32 + 48 * placement.pinned.len() + 8 * placement.links.len();
        let mut out = match *layout {
            Layout::Stress(stress) => {
                let mut out = job(Kind::Stress, rest);
                out.f64(stress.gap);
                out
            }
            Layout::Layered(layered) => {
                let mut out = job(Kind::Layered, rest);
                out.u32(layered.direction.code());
                out.f64(layered.gap);
                out.f64(layered.rank_gap);
                out
            }
            Layout::None => unreachable!("places request a layout only when the scene has one"),
        };
        out.len(placement.pinned.len());
        for v in 0..placement.pinned.len() {
            out.u32(u32::from(placement.pinned[v].is_some()));
            out.pod(&placement.pinned[v].unwrap_or_default());
            out.u32(u32::from(placement.keys[v].is_some()));
            if let Some(key) = &placement.keys[v] {
                write_key(&mut out, key);
            }
        }
        out.len(placement.links.len());
        out.pod(placement.links);
        Job(out.0)
    }

    /// A job computing `shaping` for every row of each geometry column in `parts`. Its result holds
    /// each part's shapes, read by [`shapes_answer`].
    pub(crate) fn shapes(shaping: Shaping, parts: &[Values]) -> Job {
        let mut out = job(Kind::Shapes, 0);
        out.u32(shaping.code());
        write_columns(&mut out, parts);
        Job(out.0)
    }

    /// Checks that an archived field span contains exactly its manifest's occupied ranges.
    pub(crate) fn time_span(
        table: &str,
        field: &str,
        level: u32,
        expected: impl ExactSizeIterator<Item = Range<u64>>,
        rows: usize,
        bytes: &[u8],
    ) -> Job {
        let mut out = job(Kind::TimeSpan, 64 + bytes.len() + expected.len() * 16);
        out.str(table);
        out.str(field);
        out.u32(level);
        out.len(rows);
        out.len(expected.len());
        for range in expected {
            out.u64(range.start);
            out.u64(range.end);
        }
        out.bytes(bytes);
        Job(out.0)
    }

    /// A job decoding tile `key` from `bytes`, optionally gzip-compressed, into rows of `tables`
    /// with their derived shapes. Its result is a patch per table, which [`tile_answer`] reads.
    pub(crate) fn tile(key: TileKey, tables: &[Decoded], bytes: &[u8]) -> Job {
        let mut out = job(Kind::Tile, 64 + bytes.len());
        out.u32(u32::from(key.z));
        out.u32(key.x);
        out.u32(key.y);
        out.len(tables.len());
        for decoded in tables {
            out.str(&decoded.layer);
            out.u32(decoded.kind.code());
            out.str(&decoded.table);
            out.len(decoded.shapes.len());
            for shaping in &decoded.shapes {
                out.u32(shaping.code());
            }
        }
        out.bytes(bytes);
        Job(out.0)
    }

    /// A job encoding `image` as a PNG or lossless WebP file, for a host that cannot write that
    /// file exactly itself, as the browser's cannot. Its result is the file's bytes. No job writes
    /// JPEG, which a host's own encoder does.
    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn encode(image: &crate::Image, format: crate::ImageFormat) -> Job {
        let mut out = job(Kind::Image, 12 + image.rgba.len());
        out.u32(format.code());
        out.u32(image.size[0]);
        out.u32(image.size[1]);
        out.bytes(&image.rgba);
        Job(out.0)
    }

    /// A job that reads GeoJSON `bytes`, since GeoJSON can be large. Its result is the patch that
    /// builds the dataset's tables.
    pub(crate) fn geojson(bytes: &[u8]) -> Job {
        let mut out = job(Kind::GeoJson, bytes.len());
        out.bytes(bytes);
        Job(out.0)
    }

    /// A job assigning each edge row a lane among the rows joining the same two vertices, from the
    /// target rows of the rows' endpoints `from` and `to`, references of `rows` rows each. Its
    /// result is every row's lane word as a little-endian `u32`, or no bytes when no two rows share
    /// endpoints.
    pub(crate) fn lanes(rows: usize, from: &Reference, to: &Reference) -> Job {
        let mut out = job(Kind::Lanes, 4 + 8 * rows);
        out.len(rows);
        // Exactly `rows` targets of each end, unwired past a shorter reference's end.
        for end in [from, to] {
            let mut left = rows;
            end.each_targets(|targets| {
                let n = targets.len().min(left);
                out.pod(&targets[..n]);
                left -= n;
            });
            out.pod(&vec![UNWIRED; left]);
        }
        Job(out.0)
    }

    /// A job grouping the rows of `leveling`'s tables into tiles, all of one dataset's tables at
    /// once. Its result holds each table's pyramid, read by
    /// [`Pyramid::read`](crate::derive::pyramid::Pyramid::read).
    pub(crate) fn pyramid(leveling: &Leveling) -> Job {
        let size = |table: &Placing| {
            let places = match &table.places {
                Places::None => 0,
                Places::Points(points) => size_of_val(&points[..]),
                Places::Boxes(boxes) => size_of_val(&boxes[..]),
            };
            let ends = table.ends.as_ref().map_or(0, |(_, ends)| 8 + ends.iter().map(|e| 4 * e.len()).sum::<usize>());
            8 + places + size_of_val(&table.priority[..]) + ends
        };
        let mut out = job(Kind::Pyramid, 36 + leveling.tables.iter().map(size).sum::<usize>());
        out.pod(&leveling.domain.words());
        out.len(leveling.tables.len());
        for table in &leveling.tables {
            let places = match &table.places {
                Places::None => 0,
                Places::Points(_) => 1,
                Places::Boxes(_) => 2,
            };
            let flags = u32::from(table.leveled)
                | u32::from(table.answered) << 1
                | places << 2
                | u32::from(!table.priority.is_empty()) << 4
                | u32::from(table.ends.is_some()) << 5;
            out.u32(table.rows);
            out.u32(flags);
            match &table.places {
                Places::None => {}
                Places::Points(points) => out.pod(&points[..]),
                Places::Boxes(boxes) => out.pod(&boxes[..]),
            }
            out.pod(&table.priority[..]);
            if let Some((target, ends)) = &table.ends {
                out.u32(*target);
                out.len(ends.len());
                for end in ends {
                    out.pod(&end[..]);
                }
            }
        }
        Job(out.0)
    }
}

/// The version of latkit, which a job's two ends must share.
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// How an answer's job ended, as the answer's last byte.
const DONE: u8 = 0;
const FAILED: u8 = 1;

/// The parts of an [`answer`](Job::answer): its result or error, the version that wrote it, and
/// how the job ended. `None` if the bytes are too few to be one.
fn parts(answer: &[u8]) -> Option<(&[u8], &[u8], u8)> {
    let (&ended, rest) = answer.split_last()?;
    let (&version, rest) = rest.split_last()?;
    let (result, version) = rest.split_at_checked(rest.len().checked_sub(usize::from(version))?)?;
    Some((result, version, ended))
}

/// The error for an answer another version of latkit wrote, `theirs` if it says which.
#[cold]
fn mismatched(theirs: Option<&str>) -> Error {
    let theirs = theirs.filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_graphic()));
    let ran = theirs.map_or_else(|| "another version of latkit".to_owned(), |v| format!("latkit {v}"));
    Error::Unsupported(format!("{ran} ran a job of latkit {VERSION}: load latkit's jobs from the same version").into())
}

/// The error for bytes that are not a job. A job is made and run by the same version of latkit,
/// so its bytes are never read by code that did not write them.
#[cold]
fn unread() -> Error {
    Error::Io("a job's bytes could not be read".into())
}

/// A job's bytes so far: its kind, with room for the `rest` bytes after it. A large job's input
/// is written once into room made for all of it, never copied as it grows.
fn job(kind: Kind, rest: usize) -> Out {
    let mut out = Out(Vec::with_capacity(4 + rest));
    out.u32(kind.code());
    out
}

impl std::fmt::Debug for Job {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Job").field(&self.0.len()).finish()
    }
}

/// Builds a patch writing `values` for `keys`, grouped by table in order of first appearance.
fn keyed<T>(keys: &[Key], values: Vec<T>, write: impl Fn(Table, Vec<T>) -> Table) -> Patch {
    let mut tables: Vec<(Name, Vec<Id>, Vec<T>)> = Vec::new();
    for ((table, id), value) in keys.iter().zip(values) {
        match tables.iter_mut().find(|(name, ..)| name == table) {
            Some((_, ids, values)) => {
                ids.push(id.clone());
                values.push(value);
            }
            None => tables.push((table.clone(), vec![id.clone()], vec![value])),
        }
    }
    tables.into_iter().fold(Patch::new(), |patch, (name, ids, values)| patch.set(write(Table::new(name, ids), values)))
}

fn run_layout(kind: Kind, input: &mut In<'_>) -> Option<Patch> {
    let options = if kind == Kind::Stress {
        Layout::Stress(crate::Stress { gap: input.f64()? })
    } else {
        let direction = Direction::from_code(input.u32()?)?;
        Layout::Layered(Layered { direction, gap: input.f64()?, rank_gap: input.f64()? })
    };
    let count = input.u32()? as usize;
    let (mut pinned, mut keys) = (Vec::new(), Vec::new());
    for _ in 0..count {
        let pin = input.u32()? != 0;
        let at = [input.f64()?, input.f64()?];
        pinned.push(pin.then_some(at));
        let keyed = input.u32()? != 0;
        keys.push(if keyed { Some(read_key(input)?) } else { None });
    }
    let links = input.u32()?;
    let links = (0..links).map(|_| Some([input.u32()?, input.u32()?])).collect::<Option<Vec<_>>>()?;
    if links.iter().flatten().any(|&v| v as usize >= count) {
        return None;
    }
    let graph = Graph { pinned: &pinned, links: &links };
    let centers = match options {
        Layout::Stress(s) => stress(&graph, s.gap),
        Layout::Layered(l) => layered(&graph, &l),
        Layout::None => return None,
    };
    let placed: Vec<(Key, [f64; 2])> =
        keys.into_iter().zip(centers).filter_map(|(key, center)| Some((key?, center))).collect();
    let (keys, centers): (Vec<Key>, Vec<[f64; 2]>) = placed.into_iter().unzip();
    Some(keyed(&keys, centers, |table, centers| {
        let (x, y): (Vec<f64>, Vec<f64>) = centers.into_iter().map(|c| (c[0], c[1])).unzip();
        table.field("x", x).field("y", y)
    }))
}

/// Writes a tile job's result: each patch, after its length in bytes.
pub(crate) fn tile_bytes(patches: &[Patch]) -> Vec<u8> {
    let mut out = Out::default();
    for patch in patches.iter().map(Patch::to_bytes) {
        out.len(patch.len());
        out.bytes(&patch);
    }
    out.0
}

/// Reads a tile job's result: a patch per table in the job, each with the bytes it took. `None` if
/// `bytes` are malformed.
pub(crate) fn tile_answer(bytes: &[u8]) -> Option<Vec<(Patch, usize)>> {
    let mut input = In::new(bytes);
    let mut patches = Vec::new();
    while !input.is_empty() {
        let len = input.u32()? as usize;
        let patch = input.bytes(len)?;
        patches.push((Patch::from_bytes(patch).ok()?, patch.len()));
    }
    Some(patches)
}

/// Reads a shapes job's result: a column per part in the job. `None` if `bytes` are malformed.
pub(crate) fn shapes_answer(bytes: &[u8]) -> Option<Vec<Values>> {
    read_columns(&mut In::new(bytes))
}

fn run_shapes(input: &mut In<'_>) -> Option<Vec<u8>> {
    let shaping = Shaping::from_code(input.u32()?)?;
    let parts = read_columns(input)?;
    let mut out = Out::default();
    write_columns(&mut out, &parts.iter().map(|part| shaping.shapes_of(part)).collect::<Vec<_>>());
    Some(out.0)
}

fn run_tile(input: &mut In<'_>) -> Result<Vec<Patch>> {
    let mut asked = || {
        let key = TileKey { z: u8::try_from(input.u32()?).ok()?, x: input.u32()?, y: input.u32()? };
        let count = input.u32()?;
        let tables = (0..count).map(|_| {
            let layer = input.str()?.to_owned();
            let kind = Geometry::from_code(input.u32()?)?;
            let table = input.str()?.into();
            let shapes = (0..input.u32()?).map(|_| Shaping::from_code(input.u32()?)).collect::<Option<Vec<_>>>()?;
            Some(Decoded { layer, kind, table, shapes })
        });
        Some((key, tables.collect::<Option<Vec<_>>>()?))
    };
    let (key, tables) = asked().ok_or_else(unread)?;
    let TileKey { z, x, y } = key;
    decode(input.rest(), key, &tables)
        .ok_or_else(|| Error::invalid("not a vector tile").at(format!("{z}/{x}/{y}").as_str()))
}

fn run_image(input: &mut In<'_>) -> Result<Vec<u8>> {
    let mut asked = || Some((crate::ImageFormat::from_code(input.u32()?)?, [input.u32()?, input.u32()?]));
    let (format, size) = asked().ok_or_else(unread)?;
    let image = crate::Image::new(size, input.rest())?;
    let mut file = Vec::new();
    match format {
        crate::ImageFormat::Png => image.write_png(&mut file)?,
        crate::ImageFormat::WebP => image.write_webp(&mut file)?,
        crate::ImageFormat::Jpeg { .. } => return Err(Error::Unsupported("no job writes JPEG pictures".into())),
    }
    Ok(file)
}

fn run_pyramid(input: &mut In<'_>) -> Option<Vec<u8>> {
    let domain = Domain::from_words(input.pod::<f64>(4)?.try_into().ok()?);
    let count = input.u32()?;
    let mut tables = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let rows = input.u32()?;
        let flags = input.u32()?;
        let n = rows as usize;
        let has = |bit: u32| flags & 1 << bit != 0;
        let places = match flags >> 2 & 3 {
            1 => Places::Points(input.pod::<[f32; 2]>(n)?.into()),
            2 => Places::Boxes(input.pod::<[f32; 4]>(n)?.into()),
            _ => Places::None,
        };
        let priority = if has(4) { input.pod::<f32>(n)?.into() } else { Arc::from([]) };
        let ends = if has(5) {
            let target = input.u32()?;
            let count = input.u32()?;
            Some((target, (0..count).map(|_| input.pod::<u32>(n)).collect::<Option<Vec<_>>>()?))
        } else {
            None
        };
        tables.push(Placing { rows, leveled: has(0), answered: has(1), places, priority, ends });
    }
    Some(crate::derive::pyramid::encode(&crate::derive::pyramid::answer(&Leveling { domain, tables })))
}

fn run_lanes(input: &mut In<'_>) -> Option<Vec<u8>> {
    let rows = input.u32()? as usize;
    let (from, to) = (input.pod::<u32>(rows)?, input.pod::<u32>(rows)?);
    // No two rows share endpoints: no lanes, which is a result, not a failure.
    let mut out = Out::default();
    out.pod(&crate::derive::lane_words(&from, &to).unwrap_or_default());
    Some(out.0)
}

/// Writes columns, each as its byte length followed by its values' bytes.
fn write_columns(out: &mut Out, columns: &[Values]) {
    out.len(columns.len());
    for values in columns {
        let bytes = values_bytes(values);
        out.len(bytes.len());
        out.bytes(&bytes);
    }
}

/// Reads columns written by [`write_columns`].
fn read_columns(input: &mut In<'_>) -> Option<Vec<Values>> {
    let count = input.u32()?;
    (0..count)
        .map(|_| {
            let len = input.u32()? as usize;
            read_values(input.bytes(len)?).ok()
        })
        .collect()
}

/// Writes a key: 1 and a numeric id, or 2 and a text id, then the table name.
fn write_key(out: &mut Out, (table, id): &Key) {
    match id {
        Id::Number(n) => {
            out.u32(1);
            out.u64(*n);
        }
        Id::Text(text) => {
            out.u32(2);
            out.str(text);
        }
    }
    out.str(table);
}

/// Reads a key written by [`write_key`].
fn read_key(input: &mut In<'_>) -> Option<Key> {
    let id = match input.u32()? {
        1 => Id::Number(input.u64()?),
        2 => Id::from(input.str()?),
        _ => return None,
    };
    Some((input.str()?.into(), id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::Value;

    fn key(table: &str, id: u64) -> Key {
        (table.into(), Id::Number(id))
    }

    /// Field `field` of row `id` of `table` in a job's result.
    fn answered(answer: &[u8], table: &str, id: u64, field: &str) -> Option<Value> {
        let data = crate::Snapshot::new("d").applied(Patch::from_bytes(answer).ok()?).ok()?;
        data.get(table, id, field, None)
    }

    #[test]
    fn layout_jobs_return_the_rows_they_place() {
        let pinned = [None, Some([5.0, 5.0]), None];
        let keys = [Some(key("V", 7)), None, Some(key("V", 9))];
        let links = [[0, 1], [1, 2]];
        let placement = Placement { pinned: &pinned, links: &links, keys: &keys };
        let layered_job = Job::layout(&Layout::Layered(Layered::default()), &placement);
        let answer = Job::from_bytes(layered_job.into_bytes()).run().expect("a layout");
        let ranked = layered(&Graph { pinned: &pinned, links: &links }, &Layered::default());
        assert_eq!(answered(&answer, "V", 9, "x"), Some(Value::Number(ranked[2][0])));
        assert_eq!(answered(&answer, "V", 7, "y"), Some(Value::Number(ranked[0][1])));
        let stress = Job::layout(&Layout::Stress(crate::Stress::default()), &placement).run().expect("a layout");
        assert!(matches!(answered(&stress, "V", 7, "x"), Some(Value::Number(_))), "stress layouts return rows too");
    }

    #[test]
    fn an_image_job_writes_the_files_a_canvas_cannot_write_exactly() {
        let image = crate::Image::new([2, 1], vec![255, 0, 0, 128, 0, 0, 255, 255]).expect("an image");
        assert!(!image.opaque());
        let png = Job::from_bytes(Job::encode(&image, crate::ImageFormat::Png).into_bytes()).run().expect("a PNG");
        assert_eq!(crate::Image::from_png(&png).expect("a PNG"), image, "colors under alpha are kept");
        assert_eq!(&Job::encode(&image, crate::ImageFormat::WebP).run().expect("a WebP")[..4], b"RIFF");
        let jpeg = Job::encode(&image, crate::ImageFormat::Jpeg { quality: 90 }).run();
        assert_eq!(jpeg.unwrap_err().code(), "unsupported");
    }

    #[test]
    fn bytes_that_are_not_a_job_fail() {
        assert_eq!(Job::from_bytes(vec![1, 0, 0, 0, 9]).run(), Err(unread()));
        assert_eq!(Job::from_bytes(Vec::new()).run(), Err(unread()));
    }

    #[test]
    fn a_job_says_why_it_failed_wherever_it_ran() {
        let geojson = |text: &str| Job::geojson(text.as_bytes());
        let here = geojson("{\"type\": \"Feature\", \"geometry\": 3}").run().unwrap_err();
        assert_eq!(here.code(), "invalid");
        assert!(here.to_string().contains("not GeoJSON"), "{here}");
        // Run elsewhere, the same error crosses back in the answer.
        let elsewhere = Job::from_bytes(geojson("{\"type\": \"Feature\", \"geometry\": 3}").into_bytes()).answer();
        assert_eq!(Job::answered(elsewhere), Err(here));
        let tile = Job::tile(TileKey { z: 3, x: 1, y: 2 }, &[], &[0xff; 9]).run().unwrap_err();
        assert_eq!(tile.to_string(), "3/1/2: not a vector tile");
    }

    #[test]
    fn an_answer_reads_back_as_the_result_without_its_trailer() {
        let point = "{\"type\": \"Point\", \"coordinates\": [1, 2]}";
        let result = Job::geojson(point.as_bytes()).run().expect("a patch");
        let answer = Job::geojson(point.as_bytes()).answer();
        assert_eq!(answer.len(), result.len() + VERSION.len() + 2);
        assert_eq!(Job::answered(answer), Ok(result));
        // A job with nothing to say answers with a result of no bytes, which is no failure.
        let mut no_rows = job(Kind::Lanes, 4);
        no_rows.len(0);
        assert_eq!(Job::answered(Job(no_rows.0).answer()), Ok(Vec::new()));
    }

    #[test]
    fn an_answer_from_another_version_is_refused() {
        let mut other = Job::geojson(b"{\"type\": \"Point\", \"coordinates\": [1, 2]}").answer();
        let at = other.len() - 2 - VERSION.len();
        other.splice(at..other.len() - 2, *b"0.0.1");
        *other.iter_mut().nth_back(1).expect("a length") = 5;
        let refused = Job::answered(other).unwrap_err();
        assert_eq!(refused.code(), "unsupported");
        assert!(refused.to_string().contains("latkit 0.0.1 ran a job of latkit"), "{refused}");
        // Bytes with no trailer, as a module from before answers had one returns.
        for bytes in [Vec::new(), vec![7], vec![1, 2, 3, 250, 0]] {
            assert_eq!(Job::answered(bytes).unwrap_err().code(), "unsupported");
        }
    }
}
