//! Jobs: work that scales with the data, handed to the host to run in the background. Jobs lay
//! out graphs (layered or stress), triangulate areas, assign edge lanes, group a large table's rows
//! into tiles, decode vector tiles and GeoJSON, and encode the pictures a host cannot write
//! exactly itself.
//!
//! A job is bytes in and bytes out, so a thread, or a worker with a module of its own, can run it
//! with nothing shared. It holds its bytes in pieces: what it wrote itself, and the arrays it
//! reads, shared as the data stores them. A large column is copied once, to where the job runs,
//! and what a job needs of each row, as a pyramid needs its place, is computed there, not on the
//! frame that asks. Only [`Job::run`] reaches the code that does a job's work, so a module
//! that never calls it, as the browser's drawing module does not, carries none of that code. A job
//! that fails says why: [`Job::run`] returns the error, and where the result crosses back as bytes,
//! [`Job::answer`] carries it and [`Job::answered`] reads it.
//! Layout and GeoJSON jobs return a [`Patch`] of rows by id, and tile jobs a patch per table. Other
//! jobs return their own format: lane words, shape columns, each table's pyramid (order and
//! tiles), or an image file.

use std::{ops::Range, sync::Arc};

use crate::data::{
    Buffer, GeometryBuilder, Id, Name, Patch, Reference, Table, UNWIRED, Value, Values, read_values, values_bytes,
    write_values,
};
use crate::derive::pyramid::{Places, Placing};
use crate::expr::Expr;
use crate::expr::cpu::Rows;
use crate::geo::mvt::Kind as Geometry;
use crate::geo::shapes::{earth_path, triangles};
use crate::geo::tiles::{Decoded, decode};
use crate::layout::{graph::Graph, layered::layered, stress::stress};
use crate::tiles::TileKey;
use crate::wire::{In, Out, codes};
use crate::{Direction, Error, Layered, Layout, Result};

/// Work latkit hands its [`Host`](super::Host) to run in the background: bytes in, bytes out.
///
/// A host that runs jobs elsewhere writes the job's [`pieces`](Job::pieces) there, one after
/// another, rebuilds it from those bytes with [`from_bytes`](Job::from_bytes), runs it with
/// [`answer`](Job::answer), sends those bytes back, and resolves the job with what
/// [`answered`](Job::answered) reads from them.
#[derive(Clone)]
pub struct Job(Vec<Piece>);

/// A run of a job's bytes: bytes written for it, bytes it shares with what fetched them, or a
/// page of numbers shared as the data stores it.
#[derive(Clone)]
enum Piece {
    Bytes(Vec<u8>),
    Shared(Arc<Vec<u8>>),
    Stored(Stored),
}

/// A page of numbers as the data stores it.
#[derive(Clone)]
enum Stored {
    F64(Buffer<f64>),
    F32(Buffer<f32>),
    I32(Buffer<i32>),
    U32(Buffer<u32>),
    U64(Buffer<u64>),
}

impl Stored {
    fn bytes(&self) -> &[u8] {
        match self {
            Stored::F64(values) => bytemuck::cast_slice(values),
            Stored::F32(values) => bytemuck::cast_slice(values),
            Stored::I32(values) => bytemuck::cast_slice(values),
            Stored::U32(values) => bytemuck::cast_slice(values),
            Stored::U64(values) => bytemuck::cast_slice(values),
        }
    }

    /// The code its storage is written as, and its value count.
    fn head(&self) -> (u32, usize) {
        match self {
            Stored::F64(values) => (0, values.len()),
            Stored::F32(values) => (1, values.len()),
            Stored::I32(values) => (2, values.len()),
            Stored::U32(values) => (3, values.len()),
            Stored::U64(values) => (4, values.len()),
        }
    }
}

/// A number per row for a job to read: each page's values as the data stores them.
pub(crate) struct Numbers(Vec<Stored>);

impl Numbers {
    /// `expr` for every row of `rows`. A plain numeric field shares its pages as stored, so
    /// nothing is computed here. Anything else is evaluated here, as `f32`.
    pub(crate) fn of(rows: &Rows<'_>, expr: &Expr) -> Numbers {
        let Some(column) = rows.stored(expr) else {
            return Numbers(vec![Stored::F32(rows.numbers(expr, |v| v as f32).into())]);
        };
        let stored = |values: &Values| {
            use crate::data::Array;
            match (&values.array, &values.valid) {
                (Array::F64(v), None) => Stored::F64(v.clone()),
                (Array::F32(v), None) => Stored::F32(v.clone()),
                (Array::I32(v), None) => Stored::I32(v.clone()),
                (Array::U32(v), None) => Stored::U32(v.clone()),
                (Array::U64(v), None) => Stored::U64(v.clone()),
                _ => {
                    let mut numbers = Vec::with_capacity(values.len());
                    values.extend_numbers(&mut numbers, |x| x.unwrap_or(f64::NAN) as f32);
                    Stored::F32(numbers.into())
                }
            }
        };
        Numbers(column.pages().iter().map(|page| stored(&page.values)).collect())
    }
}

/// Where a table's rows lie, for a pyramid job to read: nowhere, each row's x and y, or per row
/// the box its geometry spans (west, south, east, north as `f32`, NaN-free and inverted when the
/// row has no point).
pub(crate) enum Located {
    Nowhere,
    Points([Numbers; 2]),
    Boxes(Buffer<f32>),
}

/// One table for a pyramid job to place, with what places its rows as the data stores it. The
/// job reads it into a [`Placing`], so the frame that asks computes nothing per row.
pub(crate) struct PyramidTable<'a> {
    pub(crate) rows: u32,
    /// See [`Placing::leveled`].
    pub(crate) leveled: bool,
    /// See [`Placing::answered`].
    pub(crate) answered: bool,
    pub(crate) located: Located,
    /// Each row's priority, higher first. `None` when all rows are equal.
    pub(crate) priority: Option<Numbers>,
    /// For an edge table placed by its endpoints: the index of the table they reference, and each
    /// endpoint's reference.
    pub(crate) ends: Option<(u32, Vec<&'a Reference>)>,
}

/// A job being written: its bytes so far, and the arrays joined into them as the data stores them.
struct Writing {
    pieces: Vec<Piece>,
    out: Out,
}

impl Writing {
    /// A job of `kind`, with room for `rest` bytes of its own after it.
    fn new(kind: Kind, rest: usize) -> Writing {
        Writing { pieces: Vec::new(), out: job(kind, rest) }
    }

    /// Joins `piece` after everything written so far.
    fn join(&mut self, piece: Piece) {
        if !self.out.0.is_empty() {
            self.pieces.push(Piece::Bytes(std::mem::take(&mut self.out.0)));
        }
        self.pieces.push(piece);
    }

    /// Joins a number per row: each page's storage and length, then the pages. [`read_numbers`]
    /// reads them.
    fn numbers(&mut self, numbers: &Numbers) {
        self.out.len(numbers.0.len());
        for page in &numbers.0 {
            let (storage, len) = page.head();
            self.out.u32(storage);
            self.out.len(len);
        }
        numbers.0.iter().for_each(|page| self.join(Piece::Stored(page.clone())));
    }

    /// Joins exactly `rows` target rows of `reference`, unwired past a shorter reference's end.
    fn targets(&mut self, reference: &Reference, rows: usize) {
        let mut left = rows;
        for targets in reference.target_pages() {
            let n = targets.len().min(left);
            if n > 0 {
                self.join(Piece::Stored(Stored::U32(if n < targets.len() { targets.slice(0..n) } else { targets })));
            }
            left -= n;
        }
        if left > 0 {
            self.out.pod(&vec![UNWIRED; left]);
        }
    }

    fn finish(mut self) -> Job {
        if !self.out.0.is_empty() || self.pieces.is_empty() {
            self.pieces.push(Piece::Bytes(self.out.0));
        }
        Job(self.pieces)
    }
}

impl From<Out> for Job {
    fn from(out: Out) -> Job {
        Job(vec![Piece::Bytes(out.0)])
    }
}

impl PartialEq for Job {
    fn eq(&self, other: &Job) -> bool {
        self.pieces().flatten().eq(other.pieces().flatten())
    }
}

impl Eq for Job {}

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
        Job(vec![Piece::Bytes(bytes)])
    }

    /// The job's bytes, in order, in the pieces it holds them in. A host that runs jobs elsewhere
    /// writes each piece straight to where the job goes, so no piece is copied twice.
    pub fn pieces(&self) -> impl Iterator<Item = &[u8]> {
        self.0.iter().map(|piece| match piece {
            Piece::Bytes(bytes) => &bytes[..],
            Piece::Shared(bytes) => &bytes[..],
            Piece::Stored(stored) => stored.bytes(),
        })
    }

    /// The job as bytes: its [`pieces`](Job::pieces), one after another.
    pub fn into_bytes(mut self) -> Vec<u8> {
        if let [Piece::Bytes(bytes)] = &mut self.0[..] {
            return std::mem::take(bytes);
        }
        let mut bytes = Vec::with_capacity(self.pieces().map(<[u8]>::len).sum());
        self.pieces().for_each(|piece| bytes.extend_from_slice(piece));
        bytes
    }

    /// Runs the job and returns its result: a patch of rows by id, lane words, shape columns, a
    /// pyramid's order and tiles, or an image file. Errors if the job's input cannot be read, as
    /// GeoJSON or a tile that is not one, with where and why, or if its bytes are not a job.
    pub fn run(self) -> Result<Vec<u8>> {
        let bytes = self.into_bytes();
        let mut input = In::new(&bytes);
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
                let mut bytes = bytes;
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
        out.into()
    }

    /// A job computing `shaping` for every row of each geometry column in `parts`. Its result holds
    /// each part's shapes, read by [`shapes_answer`].
    pub(crate) fn shapes(shaping: Shaping, parts: &[Values]) -> Job {
        // A count, then each column as `write_column` writes it, its bytes joined without a copy.
        let mut job = Writing::new(Kind::Shapes, 8 + 4 * parts.len());
        job.out.u32(shaping.code());
        job.out.len(parts.len());
        for values in parts {
            let bytes = values_bytes(values);
            job.out.len(bytes.len());
            job.join(Piece::Bytes(bytes));
        }
        job.finish()
    }

    /// Checks that an archived field span contains exactly its manifest's occupied ranges.
    pub(crate) fn time_span(
        table: &str,
        field: &str,
        level: u32,
        expected: impl ExactSizeIterator<Item = Range<u64>>,
        rows: usize,
        bytes: &Arc<Vec<u8>>,
    ) -> Job {
        let mut job = Writing::new(Kind::TimeSpan, 64 + expected.len() * 16);
        job.out.str(table);
        job.out.str(field);
        job.out.u32(level);
        job.out.len(rows);
        job.out.len(expected.len());
        for range in expected {
            job.out.u64(range.start);
            job.out.u64(range.end);
        }
        job.join(Piece::Shared(bytes.clone()));
        job.finish()
    }

    /// A job decoding tile `key` from `bytes`, optionally gzip-compressed, into rows of `tables`
    /// with their derived shapes. Its result is a patch per table, which [`tile_answer`] reads.
    pub(crate) fn tile(key: TileKey, tables: &[Decoded], bytes: &Arc<Vec<u8>>) -> Job {
        let mut job = Writing::new(Kind::Tile, 64);
        let out = &mut job.out;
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
        job.join(Piece::Shared(bytes.clone()));
        job.finish()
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
        out.into()
    }

    /// A job that reads GeoJSON `bytes`, since GeoJSON can be large. Its result is the patch that
    /// builds the dataset's tables.
    pub(crate) fn geojson(bytes: &[u8]) -> Job {
        let mut out = job(Kind::GeoJson, bytes.len());
        out.bytes(bytes);
        out.into()
    }

    /// A job assigning each edge row a lane among the rows joining the same two vertices, from the
    /// target rows of the rows' endpoints `from` and `to`, references of `rows` rows each. Its
    /// result is every row's lane word as a little-endian `u32`, or no bytes when no two rows share
    /// endpoints.
    pub(crate) fn lanes(rows: usize, from: &Reference, to: &Reference) -> Job {
        let mut job = Writing::new(Kind::Lanes, 4);
        job.out.len(rows);
        job.targets(from, rows);
        job.targets(to, rows);
        job.finish()
    }

    /// A job grouping the rows of `tables` into tiles, all of one dataset's tables at once, in the
    /// earth's square if `earth`, else the plane square around their rows. A table that an edge
    /// table's endpoints reference comes before that edge table. Its result holds that square and
    /// each answered table's bounds and pyramid, read by
    /// [`Pyramid::read`](crate::derive::pyramid::Pyramid::read).
    pub(crate) fn pyramid(earth: bool, tables: &[PyramidTable<'_>]) -> Job {
        let mut job = Writing::new(Kind::Pyramid, 8 + 64 * tables.len());
        job.out.u32(u32::from(earth));
        job.out.len(tables.len());
        for table in tables {
            let located = match &table.located {
                Located::Nowhere => 0,
                Located::Points(_) => 1,
                Located::Boxes(_) => 2,
            };
            let flags = u32::from(table.leveled)
                | u32::from(table.answered) << 1
                | located << 2
                | u32::from(table.priority.is_some()) << 4
                | u32::from(table.ends.is_some()) << 5;
            job.out.u32(table.rows);
            job.out.u32(flags);
            match &table.located {
                Located::Nowhere => {}
                Located::Points([x, y]) => {
                    job.numbers(x);
                    job.numbers(y);
                }
                Located::Boxes(boxes) => job.join(Piece::Stored(Stored::F32(boxes.clone()))),
            }
            if let Some(priority) = &table.priority {
                job.numbers(priority);
            }
            if let Some((target, ends)) = &table.ends {
                job.out.u32(*target);
                job.out.len(ends.len());
                for end in ends {
                    job.targets(end, table.rows as usize);
                }
            }
        }
        job.finish()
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
        f.debug_tuple("Job").field(&self.pieces().map(<[u8]>::len).sum::<usize>()).finish()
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
/// It reads the last column first and frees each column's bytes once read, so the result and
/// the columns read from it are never both held whole.
pub(crate) fn shapes_answer(mut bytes: Vec<u8>) -> Option<Vec<Values>> {
    let mut input = In::new(&bytes);
    let mut spans = Vec::new();
    for _ in 0..input.u32()? {
        let len = input.u32()? as usize;
        let start = bytes.len() - input.rest().len();
        input.bytes(len)?;
        spans.push(start..start + len);
    }
    let mut columns = Vec::with_capacity(spans.len());
    for span in spans.into_iter().rev() {
        columns.push(read_values(&bytes[span.clone()]).ok()?);
        bytes.truncate(span.start);
        bytes.shrink_to_fit();
    }
    columns.reverse();
    Some(columns)
}

/// Shapes a part at a time into the result, so the job holds one part's shapes beside it.
fn run_shapes(input: &mut In<'_>) -> Option<Vec<u8>> {
    let shaping = Shaping::from_code(input.u32()?)?;
    let parts = read_columns(input)?;
    let mut out = Out::default();
    out.len(parts.len());
    for part in parts {
        write_column(&mut out, &shaping.shapes_of(&part));
    }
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

/// Reads the number of each of `rows` rows that [`Writing::numbers`] joined, as `f32`. Each goes
/// through `f64`, as a number evaluated on the frame does, so both round alike.
fn read_numbers(input: &mut In<'_>, rows: usize) -> Option<Vec<f32>> {
    let pages = input.u32()? as usize;
    let heads = (0..pages).map(|_| Some((input.u32()?, input.u32()? as usize))).collect::<Option<Vec<_>>>()?;
    let mut out = Vec::with_capacity(rows);
    for (storage, len) in heads {
        macro_rules! each {
            ($number:ty, $wide:expr) => {{
                let bytes = input.bytes(len.checked_mul(size_of::<$number>())?)?;
                let (values, _) = bytes.as_chunks::<{ size_of::<$number>() }>();
                out.extend(values.iter().map(|value| $wide(<$number>::from_le_bytes(*value)) as f32));
            }};
        }
        match storage {
            0 => each!(f64, |x: f64| x),
            1 => each!(f32, f64::from),
            2 => each!(i32, f64::from),
            3 => each!(u32, f64::from),
            4 => each!(u64, |x: u64| x as f64),
            _ => return None,
        }
    }
    (out.len() == rows).then_some(out)
}

fn run_pyramid(input: &mut In<'_>) -> Option<Vec<u8>> {
    let earth = input.u32()? != 0;
    let count = input.u32()?;
    let mut tables = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let rows = input.u32()?;
        let flags = input.u32()?;
        let n = rows as usize;
        let has = |bit: u32| flags & 1 << bit != 0;
        let places = match flags >> 2 & 3 {
            1 => {
                let (x, y) = (read_numbers(input, n)?, read_numbers(input, n)?);
                Places::Points(x.into_iter().zip(y).map(|(x, y)| [x, y]).collect())
            }
            2 => Places::Boxes(input.pod::<[f32; 4]>(n)?.into()),
            _ => Places::None,
        };
        let priority = if has(4) { read_numbers(input, n)?.into() } else { Arc::from([]) };
        let ends = if has(5) {
            let target = input.u32()?;
            let count = input.u32()?;
            Some((target, (0..count).map(|_| input.pod::<u32>(n)).collect::<Option<Vec<_>>>()?))
        } else {
            None
        };
        tables.push(Placing { rows, leveled: has(0), answered: has(1), places, priority, ends });
    }
    Some(crate::derive::pyramid::answered(earth, tables))
}

fn run_lanes(input: &mut In<'_>) -> Option<Vec<u8>> {
    let rows = input.u32()? as usize;
    let (from, to) = (input.pod::<u32>(rows)?, input.pod::<u32>(rows)?);
    // No two rows share endpoints: no lanes, which is a result, not a failure.
    let mut out = Out::default();
    out.pod(&crate::derive::lane_words(&from, &to).unwrap_or_default());
    Some(out.0)
}

/// Writes a column: its byte length, then its values' bytes, written where they go.
fn write_column(out: &mut Out, values: &Values) {
    let at = out.0.len();
    out.len(0);
    write_values(out, values);
    let len = u32::try_from(out.0.len() - at - 4).expect("counts fit in u32");
    out.0[at..at + 4].copy_from_slice(&len.to_le_bytes());
}

/// Reads a count, then that many columns written by [`write_column`].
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
    fn a_pyramid_job_reads_each_rows_place_as_the_data_stores_it() {
        use crate::derive::pyramid::Pyramid;
        use crate::derive::sight::Domain;
        let data = crate::Data::new("g");
        let vertices =
            Table::new("V", crate::Ids::count(3)).field("x", vec![0.0, 4.0, 2.0]).field("y", vec![1.0, 2.0, 3.0]);
        let edges = Table::new("E", crate::Ids::count(2)).reference("a", "V", vec![0_u64, 2]).reference(
            "b",
            "V",
            vec![2_u64, 0],
        );
        data.apply(Patch::new().set(vertices).set(edges)).expect("valid");
        let data = data.snapshot();
        let (vertices, edges) = (data.table("V").expect("set"), data.table("E").expect("set"));
        let rows = Rows::new(vertices, std::slice::from_ref(&data));
        let end = |name: &str| match edges.field_named(name) {
            Some(crate::data::Field::Reference(reference)) => reference,
            _ => panic!("a reference"),
        };
        // x crosses as stored, y is more than a field and is evaluated here, and the edges' ends
        // cross as their references store them.
        let located =
            Located::Points([Numbers::of(&rows, &crate::field("x")), Numbers::of(&rows, &(crate::field("y") * 2.0))]);
        let tables = [
            PyramidTable { rows: 3, leveled: true, answered: true, located, priority: None, ends: None },
            PyramidTable {
                rows: 2,
                leveled: true,
                answered: true,
                located: Located::Nowhere,
                priority: None,
                ends: Some((0, vec![end("a"), end("b")])),
            },
        ];
        let job = Job::pyramid(false, &tables);
        assert!(job.pieces().count() > 4, "each stored page is a piece of its own");
        let answer = Job::from_bytes(job.into_bytes()).run().expect("pyramids");
        let (domain, pyramids) = Pyramid::read(&answer);
        let around = [0.0, 2.0, 4.0, 6.0];
        assert_eq!(domain, Domain::plane(around), "the job finds the square its rows tile");
        let read: Vec<_> = pyramids.iter().map(|(table, bounds, pyramid)| (*table, *bounds, pyramid.rows())).collect();
        assert_eq!(read, [(0, Some(around), 3), (1, None, 2)]);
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
        let tile = Job::tile(TileKey { z: 3, x: 1, y: 2 }, &[], &Arc::new(vec![0xff; 9])).run().unwrap_err();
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
        assert_eq!(Job::answered(Job::from(no_rows).answer()), Ok(Vec::new()));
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
