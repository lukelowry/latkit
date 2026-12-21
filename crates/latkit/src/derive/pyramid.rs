//! Pyramids: a table's rows grouped into quadtree tiles by the coarsest level at which each shows.
//!
//! A dataset's pyramids are computed together, in one job unless cheap enough for the frame.
//! Each level splits the tiles above it four ways, and each tile has a grid of cells, one row per
//! cell. Rows are assigned by priority, each to the coarsest level where its cell is still free,
//! so more important rows show from farther out. Rows crowding one cell wait for a finer level,
//! where they spread over separate cells. A row is never assigned finer than its size allows: its
//! tile, grown by half a tile on each side, contains it.
//!
//! An edge is assigned by its own priority, in the cell of its midpoint, and edges joining the
//! same two vertices are assigned together. A vertex is assigned no finer than the coarsest edge
//! ending at it, so the endpoints of every drawn edge show from as far out as the edge. A table
//! drawn whole by priority is one tile, its rows in priority order.
//!
//! A pyramid is an order: rows by tile, coarsest level first, each tile's rows contiguous, plus
//! each row's place in it. The camera chooses tiles, each a range of the order.

use std::ops::Range;
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use super::sight::{Domain, Region, SPLIT_PX, Sight, meets};
use crate::data::{UNWIRED, Version};
use crate::shader::PAGE_ROWS;
use crate::tiles::TileKey;

/// Log2 of the cells across a tile's grid. A tile holds at most `4^GRID_BITS` rows of its level,
/// except rows forced to that level, such as the endpoints of its edges.
pub(crate) const GRID_BITS: u32 = 7;
/// The finest level.
pub(crate) const MAX_LEVEL: u8 = 24;
/// Marks a row not yet assigned a level.
const NEVER: u8 = u8::MAX;
/// The most tiles a camera request splits into per level. Past it, the tiles drawn largest split
/// and the rest stop splitting.
const MAX_TILES: usize = 1024;
/// Log2 of the sub-cells across a large tile. Each sub-cell is a range of the order that the camera
/// can request separately, so only the visible part of a large tile draws.
const SUB_BITS: u32 = 3;
/// Tiles with more rows than this are split into sub-cells.
const SUB_ROWS: usize = 256;

/// A pyramid job's input: tables of rows in one square of their space.
#[derive(Clone, Debug)]
pub(crate) struct Leveling {
    pub(crate) domain: Domain,
    /// The tables. A table that an edge table's endpoints reference comes before that edge table.
    pub(crate) tables: Vec<Placing>,
}

/// Where a table's rows lie, in position units: nowhere, a point per row, or per row the box its
/// geometry spans (west, south, east, north). NaN marks an unplaced row. `f32` keeps positions on
/// the earth to within about a meter at worst (near ±180°), coarser than the finest levels' cells.
#[derive(Clone, Debug, Default)]
pub(crate) enum Places {
    #[default]
    None,
    Points(Arc<[[f32; 2]]>),
    Boxes(Arc<[[f32; 4]]>),
}

/// One table a pyramid job places.
#[derive(Clone, Debug, Default)]
pub(crate) struct Placing {
    pub(crate) rows: u32,
    /// Whether its rows are assigned to tiles by level. If not, they form one tile in priority
    /// order.
    pub(crate) leveled: bool,
    /// Whether the answer includes its pyramid. A table placed only to anchor the edges ending at
    /// it is not answered.
    pub(crate) answered: bool,
    pub(crate) places: Places,
    /// Each row's priority, higher first. Empty when all rows are equal.
    pub(crate) priority: Arc<[f32]>,
    /// For an edge table placed by its endpoints: the index of the table they reference, and each
    /// endpoint reference's target rows.
    pub(crate) ends: Option<(u32, Vec<Vec<u32>>)>,
}

/// Each row's anchor in `domain`'s square in `u32` fixed point (the full `u32` range spans the
/// square, from the west and from the north), and for boxes, half the box's larger side in the same
/// units. Unplaced rows anchor at the origin with no extent. `Places::None` gives nothing.
fn anchored(places: &Places, domain: &Domain) -> (Vec<[u32; 2]>, Vec<u32>) {
    let fixed = |u: f64| (u.clamp(0.0, 1.0) * 4_294_967_295.0) as u32;
    match places {
        Places::None => (Vec::new(), Vec::new()),
        Places::Points(points) => {
            let anchors = points
                .iter()
                .map(|p| p.map(f64::from))
                .map(|p| if p.iter().all(|v| v.is_finite()) { domain.unit(p).map(fixed) } else { [0, 0] })
                .collect();
            (anchors, Vec::new())
        }
        Places::Boxes(boxes) => boxes
            .iter()
            .map(|b| {
                let b = b.map(f64::from);
                if b.iter().any(|v| !v.is_finite()) || b[0] > b[2] {
                    return ([0, 0], 0);
                }
                let (lo, hi) = (domain.unit([b[0], b[1]]), domain.unit([b[2], b[3]]));
                let center = [lo[0].midpoint(hi[0]), lo[1].midpoint(hi[1])];
                (center.map(fixed), fixed((hi[0] - lo[0]).abs().max((hi[1] - lo[1]).abs()) / 2.0))
            })
            .unzip(),
    }
}

/// One table's rows in the square: anchors, extents (half sizes), the coarsest level each may be
/// assigned (0, or `NEVER` to wait for the finest).
struct Anchored {
    anchors: Vec<[u32; 2]>,
    extents: Vec<u32>,
    floor: Vec<u8>,
}

/// The box (west, south, east, north) around every placed row of `places`. Inverted when no row
/// is placed.
fn bounds_of(places: &Places) -> [f64; 4] {
    let mut b = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let mut take = |r: [f64; 4]| {
        if r.iter().all(|v| v.is_finite()) {
            b = [b[0].min(r[0]), b[1].min(r[1]), b[2].max(r[2]), b[3].max(r[3])];
        }
    };
    match places {
        Places::None => {}
        Places::Points(points) => points.iter().for_each(|p| take([p[0], p[1], p[0], p[1]].map(f64::from))),
        Places::Boxes(boxes) => boxes.iter().for_each(|r| take(r.map(f64::from))),
    }
    b
}

/// A pyramid as a job answered it: its table's index among those asked, the bounds of the table's
/// rows in position units (west, south, east, north) if any is placed, and the pyramid.
pub(crate) type Answered = (u32, Option<[f64; 4]>, Pyramid);

/// A pyramid job's answer for `tables`, as [`encode`] writes it: the square they tile, the
/// earth's if `earth`, else the plane square around every placed row, then each answered table's
/// bounds and pyramid.
pub(crate) fn answered(earth: bool, tables: Vec<Placing>) -> Vec<u8> {
    let bounds: Vec<[f64; 4]> = tables.iter().map(|table| bounds_of(&table.places)).collect();
    let mut all = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for b in bounds.iter().filter(|b| b[0] <= b[2]) {
        all = [all[0].min(b[0]), all[1].min(b[1]), all[2].max(b[2]), all[3].max(b[3])];
    }
    let domain = if earth { Domain::Earth } else { Domain::plane(all) };
    encode(&domain, &bounds, &answer(&Leveling { domain, tables }))
}

/// Computes the pyramid of each answered table, with the table's index in `leveling`.
pub(crate) fn answer(leveling: &Leveling) -> Vec<(u32, Pyramid)> {
    let wraps = leveling.domain == Domain::Earth;
    let tables = &leveling.tables;
    let mut placed: Vec<Anchored> = Vec::with_capacity(tables.len());
    for table in tables {
        let n = table.rows as usize;
        let anchoring = if let Some((target, ends)) = &table.ends {
            let Some(at) = placed.get(*target as usize).map(|a| &a.anchors) else { return Vec::new() };
            let (anchors, extents) = by_ends(ends, at, wraps, n);
            // A row with an unset endpoint draws nothing, so it goes only to the finest level.
            let floor = (0..n)
                .map(|r| {
                    let wired = ends.iter().all(|end| end.get(r).is_some_and(|&t| (t as usize) < at.len()));
                    if wired { 0 } else { NEVER }
                })
                .collect();
            Anchored { anchors, extents, floor }
        } else {
            let (anchors, extents) = anchored(&table.places, &leveling.domain);
            Anchored { anchors, extents, floor: vec![0; n] }
        };
        placed.push(anchoring);
    }
    let leveled = |i: usize| tables[i].leveled && placed[i].anchors.len() == tables[i].rows as usize;
    let sorted: Vec<Vec<(u64, u32)>> =
        (0..tables.len()).map(|i| if leveled(i) { along(&placed[i].anchors) } else { Vec::new() }).collect();
    let keyed: Vec<Vec<u32>> = tables.iter().map(|table| keys(&table.priority)).collect();
    let level_of = |i: usize, ceiling: &[u8]| -> Vec<u8> {
        if !leveled(i) {
            return vec![0; tables[i].rows as usize];
        }
        let a = &placed[i];
        let ends = tables[i].ends.as_ref().and_then(|(_, ends)| match &ends[..] {
            [from, to] => Some((from.as_slice(), to.as_slice())),
            _ => None,
        });
        place(&sorted[i], &a.extents, &keyed[i], &a.floor, ends, ceiling)
    };
    // Level edges first: a vertex is assigned no finer than the coarsest edge ending at it.
    let mut levels: Vec<Option<Vec<u8>>> = vec![None; tables.len()];
    let mut ceilings: Vec<Vec<u8>> = vec![Vec::new(); tables.len()];
    for (i, table) in tables.iter().enumerate() {
        let Some((target, ends)) = &table.ends else { continue };
        let level = level_of(i, &[]);
        let target = *target as usize;
        if leveled(i) && leveled(target) {
            let ceiling = &mut ceilings[target];
            ceiling.resize(tables[target].rows as usize, MAX_LEVEL);
            for end in ends {
                for (r, &t) in end.iter().enumerate() {
                    if let Some(c) = ceiling.get_mut(t as usize).filter(|_| t != UNWIRED) {
                        *c = (*c).min(level[r]);
                    }
                }
            }
        }
        levels[i] = Some(level);
    }
    let mut out = Vec::new();
    for (i, table) in tables.iter().enumerate() {
        let level = levels[i].take().unwrap_or_else(|| level_of(i, &ceilings[i]));
        if !table.answered {
            continue;
        }
        let (order, tiles) = if leveled(i) {
            tiled(&sorted[i], &placed[i].anchors, &placed[i].extents, &keyed[i], &level)
        } else {
            let mut order: Vec<u32> = (0..table.rows).collect();
            crate::order::by_key(&mut order, |&r| rank(&keyed[i], r));
            let whole = Tile { key: TileKey { z: 0, x: 0, y: 0 }, rows: 0..table.rows, reach: 1.0, cells: Vec::new() };
            (order, vec![whole])
        };
        out.push((i as u32, Pyramid::new(order, tiles)));
    }
    out
}

/// Anchors and extents for `n` rows placed by `ends`, among target rows anchored at `at`: the
/// middle of the box the endpoints span, and half its larger side. A row with an unset endpoint
/// gets the origin and no extent.
fn by_ends(ends: &[Vec<u32>], at: &[[u32; 2]], wraps: bool, n: usize) -> (Vec<[u32; 2]>, Vec<u32>) {
    let mut anchors = Vec::with_capacity(n);
    let mut extents = Vec::with_capacity(n);
    for r in 0..n {
        let wired = !ends.is_empty() && ends.iter().all(|end| end.get(r).is_some_and(|&t| (t as usize) < at.len()));
        if !wired {
            anchors.push([0, 0]);
            extents.push(0);
            continue;
        }
        // The box of offsets from the endpoint with the lowest row index, going the short way
        // around where the square wraps, so the result does not depend on the edge's direction.
        let first = at[ends.iter().map(|end| end[r]).min().unwrap_or(0) as usize];
        let (mut lo, mut hi) = ([0_i64; 2], [0_i64; 2]);
        for end in ends {
            let t = at[end[r] as usize];
            let du = if wraps {
                i64::from(t[0].wrapping_sub(first[0]) as i32)
            } else {
                i64::from(t[0]) - i64::from(first[0])
            };
            let dv = i64::from(t[1]) - i64::from(first[1]);
            lo = [lo[0].min(du), lo[1].min(dv)];
            hi = [hi[0].max(du), hi[1].max(dv)];
        }
        let mid = [lo[0].midpoint(hi[0]), lo[1].midpoint(hi[1])];
        let u = if wraps {
            first[0].wrapping_add(mid[0] as i32 as u32)
        } else {
            (i64::from(first[0]) + mid[0]).clamp(0, i64::from(u32::MAX)) as u32
        };
        let v = (i64::from(first[1]) + mid[1]).clamp(0, i64::from(u32::MAX)) as u32;
        anchors.push([u, v]);
        extents.push(((hi[0] - lo[0]).max(hi[1] - lo[1]) / 2).min(i64::from(u32::MAX)) as u32);
    }
    (anchors, extents)
}

/// For each row, the next row joining the same two vertices, so each pair forms one cycle. A row
/// with no parallel rows maps to itself. Parallel rows share an anchor, so they are adjacent in
/// curve order.
fn mates(sorted: &[(u64, u32)], from: &[u32], to: &[u32]) -> Vec<u32> {
    let pair = |row: u32| {
        let (a, b) = (from[row as usize], to[row as usize]);
        crate::order::pair(a.min(b), a.max(b))
    };
    // Only coincident anchors need endpoint keys. Allocate the links only once
    // an actual parallel pair turns up.
    let mut links = Vec::new();
    let mut alike = Vec::new();
    for group in sorted.chunk_by(|a, b| a.0 == b.0) {
        if group.len() < 2 {
            continue;
        }
        alike.clear();
        alike.extend(group.iter().map(|&(_, row)| (pair(row), row)));
        alike.sort_unstable();
        for same in alike.chunk_by(|a, b| a.0 == b.0).filter(|rows| rows.len() > 1) {
            if links.is_empty() {
                links.extend(0..sorted.len() as u32);
            }
            let mut previous = same[same.len() - 1].1;
            for &(_, row) in same {
                links[previous as usize] = row;
                previous = row;
            }
        }
    }
    links
}

/// A hash of `row`, for breaking ties evenly.
fn tie(row: u32) -> u32 {
    (u64::from(row).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as u32
}

/// Each row's priority as a key that orders as the priority does, NaN lowest. Empty when all rows
/// are equal.
fn keys(priority: &[f32]) -> Vec<u32> {
    priority.iter().map(|&p| if p.is_nan() { 0 } else { crate::order::number32(p) }).collect()
}

/// The rank of row `row`, higher first: its priority key in `keys` (missing lowest), then a hash
/// of its index, so equal priorities spread evenly.
fn rank(keys: &[u32], row: u32) -> u64 {
    crate::order::pair(keys.get(row as usize).copied().unwrap_or(0), tie(row))
}

/// The rows sorted along the Morton curve, each with its curve key.
fn along(anchors: &[[u32; 2]]) -> Vec<(u64, u32)> {
    let mut sorted: Vec<(u64, u32)> = anchors.iter().zip(0..).map(|(&a, r)| (morton(a), r)).collect();
    if sorted.len() < 4096 {
        sorted.sort_unstable();
    } else {
        // Split large Morton runs by their high bits before sorting the small,
        // contiguous buckets. Reuse the scratch space down the tree.
        let mut scratch = vec![(0, 0); sorted.len()];
        sort_curve(&mut sorted, &mut scratch, 56);
    }
    sorted
}

fn sort_curve(rows: &mut [(u64, u32)], scratch: &mut [(u64, u32)], shift: u32) {
    let digit = |key: u64| ((key >> shift) & 255) as usize;
    let mut offsets = [0_usize; 256];
    for &(key, _) in rows.iter() {
        offsets[digit(key)] += 1;
    }
    if offsets[digit(rows[0].0)] == rows.len() {
        if shift > 0 {
            sort_curve(rows, scratch, shift - 8);
        }
        return;
    }
    let mut start = 0;
    for count in &mut offsets {
        start += std::mem::replace(count, start);
    }
    for &row in rows.iter() {
        let offset = &mut offsets[digit(row.0)];
        scratch[*offset] = row;
        *offset += 1;
    }
    rows.copy_from_slice(scratch);
    start = 0;
    for end in offsets {
        let group = &mut rows[start..end];
        if group.len() > 256 && shift > 0 {
            sort_curve(group, &mut scratch[start..end], shift - 8);
        } else if group.len() > 1 && shift > 0 {
            group.sort_unstable();
        }
        start = end;
    }
}

/// The finest level whose tiles, grown by half a tile on each side, contain a row reaching `extent`
/// from its anchor: the finest `z` where `extent` is at most `2^(31 - z)`.
fn fit(extent: u32) -> u8 {
    let bits = 32 - extent.saturating_sub(1).leading_zeros();
    (31 - bits as i32).clamp(0, i32::from(MAX_LEVEL)) as u8
}

/// `x`'s bits spread to the even bit positions.
fn spread_bits(x: u32) -> u64 {
    let mut x = u64::from(x);
    x = (x | (x << 16)) & 0x0000_FFFF_0000_FFFF;
    x = (x | (x << 8)) & 0x00FF_00FF_00FF_00FF;
    x = (x | (x << 4)) & 0x0F0F_0F0F_0F0F_0F0F;
    x = (x | (x << 2)) & 0x3333_3333_3333_3333;
    (x | (x << 1)) & 0x5555_5555_5555_5555
}

/// The point's position on the Morton (Z-order) curve. The curve visits all of a cell's sub-cells
/// before leaving it, so the cells of every level are contiguous runs of it.
fn morton([u, v]: [u32; 2]) -> u64 {
    spread_bits(u) | spread_bits(v) << 1
}

/// The tile at level `z` containing anchor `anchor`.
fn tile_of(anchor: [u32; 2], z: u8) -> TileKey {
    let shift = 32 - u32::from(z);
    let at = |c: u32| if shift >= 32 { 0 } else { c >> shift };
    TileKey { z, x: at(anchor[0]), y: at(anchor[1]) }
}

/// A tile key packed into 53 bits as a job's answer stores it, so an `f64` holds it exactly.
pub(crate) fn pack(key: TileKey) -> u64 {
    u64::from(key.z) << 48 | u64::from(key.x) << 24 | u64::from(key.y)
}

fn unpack(key: u64) -> TileKey {
    TileKey { z: (key >> 48) as u8, x: ((key >> 24) & 0xFF_FFFF) as u32, y: (key & 0xFF_FFFF) as u32 }
}

/// The level each row is assigned. At each level, coarsest first, each cell takes the
/// highest-ranked row left in it, so a row is assigned at the first level where it outranks every
/// other row left in its cell. Rows with a nonzero `floor` are never chosen by rank. A row is never
/// assigned finer than its size or `ceiling` allows. If no cell took it by then, it is forced in at
/// that level. Rows `ends` marks as parallel are assigned together. Rows left over go to the
/// finest level.
///
/// Rows are processed in runs along the curve. Each run is the rows left in one cell. While a run
/// stays within one cell for several levels, those levels take its top rows in rank order in one
/// pass, using a heap. Where a run spreads over several cells, each cell's rows continue as a run
/// of their own. So a crowd in one cell for many levels costs its size once, not once per level.
/// Each row's rank and limits are gathered once, in curve order, so each level reads them in order.
fn place(
    sorted: &[(u64, u32)],
    extents: &[u32],
    keys: &[u32],
    floor: &[u8],
    ends: Option<(&[u32], &[u32])>,
    ceiling: &[u8],
) -> Vec<u8> {
    let n = sorted.len();
    let forcing = !extents.is_empty() || !ceiling.is_empty();
    let mates = ends.map(|(from, to)| mates(sorted, from, to)).unwrap_or_default();
    let mut level = vec![NEVER; n];
    let mut work: Vec<Entry> = sorted
        .iter()
        .map(|&(key, row)| {
            let r = row as usize;
            let own = extents.get(r).map_or(MAX_LEVEL, |&e| fit(e));
            let fits = own.min(ceiling.get(r).copied().unwrap_or(MAX_LEVEL));
            Entry { key, rank: rank(keys, row), row, fits, ranked: floor[r] == 0 }
        })
        .collect();
    let mut runs: Vec<(usize, usize, u8)> = vec![(0, n, 0)];
    let mut scratch: Vec<(u64, u32, u8)> = Vec::new();
    // Assigns row `r` level `l`, along with the rows joining the same two vertices.
    let land = |r: u32, l: u8, level: &mut [u8]| {
        level[r as usize] = l;
        let mut m = mates.get(r as usize).copied().unwrap_or(r);
        while m != r {
            if level[m as usize] == NEVER {
                level[m as usize] = l;
            }
            m = mates[m as usize];
        }
    };
    while let Some((a, mut b, mut z)) = runs.pop() {
        while a < b && z <= MAX_LEVEL {
            let (first, last) = (work[a].key, work[b - 1].key);
            let common = if first == last { 64 } else { (first ^ last).leading_zeros() };
            // The finest level at which one cell holds the whole run.
            let single = i64::from(common / 2) - i64::from(GRID_BITS);
            if single < i64::from(z) {
                // The run spans several cells at this level: split it into one run per cell.
                let shift = 2 * (32 - u32::from(z) - GRID_BITS);
                let mut i = a;
                while i < b {
                    let cell = work[i].key >> shift;
                    let mut j = i + 1;
                    while j < b && work[j].key >> shift == cell {
                        j += 1;
                    }
                    if j == i + 1 {
                        let row = work[i];
                        level[row.row as usize] = if row.ranked { z } else { row.fits.max(z) };
                    } else {
                        runs.push((i, j, z));
                    }
                    i = j;
                }
                b = a;
                break;
            }
            let deepest = single.min(i64::from(MAX_LEVEL)) as u8;
            // One row per level, in rank order: the top row for a single level, else a heap.
            if deepest == z {
                if let Some(e) = work[a..b].iter().filter(|e| e.ranked).max_by_key(|e| e.rank) {
                    land(e.row, z, &mut level);
                }
            } else {
                scratch.clear();
                scratch.extend(work[a..b].iter().filter(|e| e.ranked).map(|e| (e.rank, e.row, e.fits)));
                let mut heap = std::collections::BinaryHeap::from(std::mem::take(&mut scratch));
                for l in z..=deepest {
                    // Skip rows too large for this level. The forcing step below assigns them.
                    while let Some((_, r, fits)) = heap.pop() {
                        if level[r as usize] == NEVER && fits >= l {
                            land(r, l, &mut level);
                            break;
                        }
                    }
                }
                scratch = heap.into_vec();
            }
            // Force rows that no finer level may take to the level their size or edges allow.
            if forcing {
                for e in work[a..b].iter().filter(|e| e.fits <= deepest) {
                    if level[e.row as usize] == NEVER {
                        level[e.row as usize] = e.fits.max(z);
                    }
                }
            }
            // The remaining rows continue, in curve order, one level finer.
            let mut kept = a;
            for i in a..b {
                if level[work[i].row as usize] == NEVER {
                    work[kept] = work[i];
                    kept += 1;
                }
            }
            b = kept;
            z = deepest + 1;
        }
        // Rows no level took, such as edges with an unset endpoint, go to the finest level.
        for e in &work[a..b] {
            if level[e.row as usize] == NEVER {
                level[e.row as usize] = MAX_LEVEL;
            }
        }
    }
    level
}

/// A row `place` has yet to assign: its curve key, its rank, its index, the finest level its size
/// and edges allow, and whether a cell may take it by rank.
#[derive(Clone, Copy)]
struct Entry {
    key: u64,
    rank: u64,
    row: u32,
    fits: u8,
    ranked: bool,
}

/// Orders rows by tile, coarsest level first, and returns the order with the tiles. Each tile's
/// rows are in priority order, highest last. A large tile's rows are grouped by sub-cell, each
/// sub-cell in priority order. `sorted` holds the rows along the curve, with their curve keys.
fn tiled(
    sorted: &[(u64, u32)],
    anchors: &[[u32; 2]],
    extents: &[u32],
    keys: &[u32],
    level: &[u8],
) -> (Vec<u32>, Vec<Tile>) {
    let n = sorted.len();
    // Bucket rows by level, in curve order within each, so each tile's rows are contiguous.
    let mut starts = vec![0_usize; usize::from(MAX_LEVEL) + 2];
    for &l in level {
        starts[usize::from(l) + 1] += 1;
    }
    for z in 0..=usize::from(MAX_LEVEL) {
        starts[z + 1] += starts[z];
    }
    let mut by_level = vec![(0_u64, 0_u32); n];
    let mut next = starts.clone();
    for &(key, r) in sorted {
        let z = usize::from(level[r as usize]);
        by_level[next[z]] = (key, r);
        next[z] += 1;
    }
    // Sort by priority only, without the tie hash. Equal rows keep their curve order.
    let by_priority = |order: &mut Vec<u32>, from: usize| {
        if !keys.is_empty() {
            crate::order::by_key(&mut order[from..], |&r| u64::from(keys.get(r as usize).copied().unwrap_or(0)));
        }
    };
    let mut order = Vec::with_capacity(n);
    let mut tiles = Vec::new();
    for z in 0..=MAX_LEVEL {
        let rows = &by_level[starts[usize::from(z)]..starts[usize::from(z) + 1]];
        // A tile's rows share the first 2z bits of their curve keys.
        let tile_of_key = |key: u64| key.checked_shr(64 - 2 * u32::from(z)).unwrap_or(0);
        let mut i = 0;
        while i < rows.len() {
            let (first, row) = rows[i];
            let tile = tile_of_key(first);
            let j = i + rows[i..].partition_point(|&(key, _)| tile_of_key(key) == tile);
            let members = &rows[i..j];
            let reach = members.iter().map(|&(_, r)| extents.get(r as usize).copied().unwrap_or(0)).max().unwrap_or(0);
            let start = order.len();
            let mut cells = Vec::new();
            if members.len() > SUB_ROWS {
                // Along the curve, each sub-cell's rows are contiguous.
                let shift = 2 * (32 - u32::from(z) - SUB_BITS);
                let mask = (1_u64 << (2 * SUB_BITS)) - 1;
                let mut k = 0;
                for cell in 0..=mask {
                    let from = order.len();
                    while k < members.len() && (members[k].0 >> shift) & mask == cell {
                        order.push(members[k].1);
                        k += 1;
                    }
                    by_priority(&mut order, from);
                    cells.push(order.len() as u32);
                }
            } else {
                order.extend(members.iter().map(|&(_, r)| r));
                by_priority(&mut order, start);
            }
            let key = tile_of(anchors[row as usize], z);
            let reach = f64::from(reach) / 4_294_967_296.0;
            tiles.push(Tile { key, rows: start as u32..order.len() as u32, reach, cells });
            i = j;
        }
    }
    (order, tiles)
}

/// One tile of a pyramid: its rows' range in the pyramid's order, how far its rows reach past it
/// (as a fraction of the square), and for a large tile, where each sub-cell's rows end, with
/// sub-cells in curve order.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Tile {
    pub(crate) key: TileKey,
    pub(crate) rows: Range<u32>,
    pub(crate) reach: f64,
    pub(crate) cells: Vec<u32>,
}

/// How many pages of the order `ranges` touch beyond page `last`, and the last page they reach.
/// Levels lie in the order coarsest first, so a level's pages follow those of the levels above,
/// except for one page they may share.
fn pages_past(ranges: &[(u8, Range<u32>)], last: Option<u32>) -> (u32, Option<u32>) {
    let mut spans: Vec<(u32, u32)> = ranges
        .iter()
        .filter(|(_, r)| r.start < r.end)
        .map(|(_, r)| (r.start / PAGE_ROWS, (r.end - 1) / PAGE_ROWS))
        .collect();
    spans.sort_unstable();
    let (mut pages, mut reached) = (0, last);
    for (first, end) in spans {
        let from = reached.map_or(first, |l| first.max(l + 1));
        pages += (end + 1).saturating_sub(from);
        reached = Some(reached.map_or(end, |l| l.max(end)));
    }
    (pages, reached)
}

/// The first `rows` rows of `ranges`, in order: the rows drawn of a level whose pages alone exceed
/// the budget.
fn first(ranges: Vec<(u8, Range<u32>)>, mut rows: u32) -> Vec<(u8, Range<u32>)> {
    let mut out = Vec::new();
    for (z, range) in ranges {
        if rows == 0 {
            break;
        }
        let n = range.len().min(rows as usize) as u32;
        out.push((z, range.start..range.start + n));
        rows -= n;
    }
    out
}

/// The tile key of sub-cell `cell` of tile `key`, with sub-cells numbered along the curve.
fn sub_key(key: TileKey, cell: usize) -> TileKey {
    let (mut x, mut y) = (0, 0);
    for b in 0..SUB_BITS {
        x |= ((cell >> (2 * b)) as u32 & 1) << b;
        y |= ((cell >> (2 * b + 1)) as u32 & 1) << b;
    }
    TileKey { z: key.z + SUB_BITS as u8, x: key.x << SUB_BITS | x, y: key.y << SUB_BITS | y }
}

/// A table's rows grouped into tiles: the order (rows by tile, coarsest level first, each tile's
/// rows in priority order, highest last), each row's place in it, and the tiles.
#[derive(Debug)]
pub(crate) struct Pyramid {
    pub(crate) order: Vec<u32>,
    pub(crate) rank: Vec<u32>,
    pub(crate) tiles: Vec<Tile>,
    /// Identifies this pyramid among all others. Pages packed in its order are keyed by it.
    pub(crate) made: Version,
    /// Each tile's index in `tiles`, by key.
    index: FxHashMap<TileKey, u32>,
    /// Every key that has tiles below it.
    above: FxHashSet<TileKey>,
}

impl Pyramid {
    /// A pyramid of `order` and `tiles`, computing each row's place in the order.
    pub(crate) fn new(order: Vec<u32>, tiles: Vec<Tile>) -> Pyramid {
        let mut rank = vec![UNWIRED; order.len()];
        for (d, &r) in order.iter().enumerate() {
            if let Some(slot) = rank.get_mut(r as usize) {
                *slot = d as u32;
            }
        }
        Pyramid::ranked(order, rank, tiles)
    }

    /// A pyramid of `order`, each row's place in it, and `tiles`.
    fn ranked(order: Vec<u32>, rank: Vec<u32>, tiles: Vec<Tile>) -> Pyramid {
        let index = tiles.iter().enumerate().map(|(i, t)| (t.key, i as u32)).collect();
        let mut above = FxHashSet::default();
        for tile in &tiles {
            for up in 1..=tile.key.z {
                if !above.insert(tile.key.ancestor(up)) {
                    break;
                }
            }
        }
        Pyramid { order, rank, tiles, made: Version::next(), index, above }
    }

    /// The number of rows it orders.
    pub(crate) fn rows(&self) -> u32 {
        self.order.len() as u32
    }

    /// The ranges of the order the camera needs, coarsest level first, each with its level, and
    /// whether the `rows` budget dropped any of them.
    ///
    /// At each level it takes every tile whose rows reach into the visible region (for a large
    /// tile, only the sub-cells that do). It splits a tile into its children while the tile draws
    /// larger than `SPLIT_PX` near the camera's focus. When more tiles would split than a level
    /// allows, those drawn largest split first, and the next level lists their children in that
    /// order. A drawing holds whole pages of the order. So once a level's pages would exceed `rows`
    /// rows, that level and all finer ones are dropped and the coarser levels draw. If the first
    /// visible level exceeds the budget alone (for example, edges spanning the square, which cannot
    /// go finer), as many of its first rows as fit are drawn.
    pub(crate) fn wanted(&self, sight: &Sight<'_>, domain: &Domain, rows: u32) -> (Vec<(u8, Range<u32>)>, bool) {
        let fit = rows.div_ceil(PAGE_ROWS);
        if let [tile] = &self.tiles[..]
            && tile.key.z == 0
            && tile.rows.len() as u32 <= fit * PAGE_ROWS
        {
            return (vec![(0, tile.rows.clone())], false);
        }
        let region: Region = sight.region();
        let focus = sight.focus();
        let mut out: Vec<(u8, Range<u32>)> = Vec::new();
        let (mut held, mut last) = (0_u32, None);
        let mut level = vec![TileKey { z: 0, x: 0, y: 0 }];
        while !level.is_empty() {
            let mut found = Vec::new();
            // The level's tiles with tiles below them that draw larger than `SPLIT_PX`, with their
            // sizes.
            let mut large: Vec<(TileKey, f64)> = Vec::new();
            for key in level {
                let grow = 0.5 / f64::from(1_u32 << key.z);
                if !meets(&region, domain.bounds(key, grow)) {
                    continue;
                }
                if let Some(&t) = self.index.get(&key) {
                    let tile = &self.tiles[t as usize];
                    if meets(&region, domain.bounds(key, tile.reach)) {
                        let first = found.len();
                        if tile.cells.is_empty() {
                            found.push((key.z, tile.rows.clone()));
                        }
                        // A sub-cell's rows lie within it and reach no farther than the tile's.
                        let grow = tile.reach + 0.5 / f64::from(1_u32 << (u32::from(key.z) + SUB_BITS));
                        let mut start = tile.rows.start;
                        for (cell, &end) in tile.cells.iter().enumerate() {
                            if end > start && meets(&region, domain.bounds(sub_key(key, cell), grow)) {
                                let ours = found.len() > first;
                                match found.last_mut() {
                                    Some((_, range)) if ours && range.end == start => range.end = end,
                                    _ => found.push((key.z, start..end)),
                                }
                            }
                            start = end;
                        }
                    }
                }
                if self.above.contains(&key) {
                    let (size, _) = sight.measure(&focus, domain, key);
                    if size > SPLIT_PX {
                        large.push((key, size));
                    }
                }
            }
            // The tiles drawn largest split first, a quarter of `MAX_TILES` at most.
            crate::order::by_key(&mut large, |&(_, size)| !crate::order::number(size));
            let next: Vec<TileKey> = large.iter().take(MAX_TILES / 4).flat_map(|(key, _)| key.children()).collect();
            // If this level's pages exceed the budget, drop it, and the coarser levels draw.
            let (pages, reached) = pages_past(&found, last);
            if held + pages > fit {
                if out.is_empty() {
                    out = first(found, fit * PAGE_ROWS);
                }
                return (out, true);
            }
            (held, last) = (held + pages, reached);
            out.extend(found);
            level = next;
        }
        (out, false)
    }

    /// Decodes what a job answered, as [`encode`] wrote it: the square the pyramids tile, and
    /// each pyramid with its table's index among those asked and the bounds of the table's rows
    /// in position units, if any is placed. Stops at the first incomplete record. The worker
    /// ranked the rows, so reading copies each array once and does no work per row.
    pub(crate) fn read(bytes: &[u8]) -> (Domain, Vec<Answered>) {
        let Some((domain, mut rest)) = bytes.split_first_chunk::<32>() else { return (Domain::Earth, Vec::new()) };
        let domain = Domain::from_words(bytemuck::pod_read_unaligned(domain));
        // The next `n` words, copied out of the answer.
        let mut take = |n: usize| -> Option<Vec<u32>> {
            let (head, tail) = rest.split_at_checked(n.checked_mul(4)?)?;
            rest = tail;
            Some(bytemuck::pod_collect_to_vec(head))
        };
        let mut out = Vec::new();
        'tables: while let Some(&[table, n]) = take(2).as_deref() {
            let Some(bounds) = take(8) else { break };
            let bounds: [f64; 4] = bytemuck::pod_read_unaligned(bytemuck::cast_slice(&bounds));
            let (Some(order), Some(rank), Some(&[count])) = (take(n as usize), take(n as usize), take(1).as_deref())
            else {
                break;
            };
            let mut tiles = Vec::with_capacity(count as usize);
            let mut start = 0;
            for _ in 0..count {
                let Some(&[lo, hi, end, reach, cells]) = take(5).as_deref() else { break 'tables };
                let Some(cells) = take(cells as usize) else { break 'tables };
                let key = unpack(u64::from(lo) | u64::from(hi) << 32);
                let reach = f64::from(reach) / 4_294_967_296.0;
                tiles.push(Tile { key, rows: start..end, reach, cells });
                start = end;
            }
            out.push((table, (bounds[0] <= bounds[2]).then_some(bounds), Pyramid::ranked(order, rank, tiles)));
        }
        (domain, out)
    }
}

/// Encodes `pyramids` as a job's answer: the words of `domain`, the square they tile, then
/// little-endian `u32` words. Per pyramid: its table's index among those asked, its row count, its
/// table's entry in `bounds` (four `f64`, inverted when no row is placed), its order, each row's
/// place in the order, and its tile count. Then per tile: its packed key (two words), the end of
/// its rows, its reach, its sub-cell count, and where each sub-cell's rows end.
pub(crate) fn encode(domain: &Domain, bounds: &[[f64; 4]], pyramids: &[(u32, Pyramid)]) -> Vec<u8> {
    let words = |p: &Pyramid| 11 + 2 * p.order.len() + p.tiles.iter().map(|t| 5 + t.cells.len()).sum::<usize>();
    let mut out: Vec<u8> = Vec::with_capacity(32 + 4 * pyramids.iter().map(|(_, p)| words(p)).sum::<usize>());
    out.extend_from_slice(bytemuck::cast_slice(&domain.words()));
    let mut put = |words: &[u32]| out.extend_from_slice(bytemuck::cast_slice(words));
    for (table, pyramid) in pyramids {
        put(&[*table, pyramid.rows()]);
        put(bytemuck::cast_slice(&bounds[*table as usize]));
        put(&pyramid.order);
        put(&pyramid.rank);
        put(&[pyramid.tiles.len() as u32]);
        for tile in &pyramid.tiles {
            let key = pack(tile.key);
            let reach = (tile.reach * 4_294_967_296.0).min(f64::from(u32::MAX)) as u32;
            put(&[key as u32, (key >> 32) as u32, tile.rows.end, reach, tile.cells.len() as u32]);
            put(&tile.cells);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spatial_buckets_preserve_curve_and_row_order() {
        let points: Vec<_> = (0..8192_u32).map(|i| [i.wrapping_mul(37) % 11, i % 7]).collect();
        let mut expected: Vec<_> = points.iter().zip(0..).map(|(&p, i)| (morton(p), i)).collect();
        expected.sort_unstable();
        assert_eq!(along(&points), expected);
    }

    /// The anchor `u`, `v` across the square, in fixed point.
    fn at(u: f64, v: f64) -> [u32; 2] {
        [(u * 4_294_967_296.0) as u32, (v * 4_294_967_296.0) as u32]
    }

    /// A unit square of a plane, with rows placed `u` from the west and `v` from the north.
    fn square(points: &[[f64; 2]]) -> (Domain, Places) {
        let domain = Domain::Plane { min: [0.0, 0.0], size: 1.0 };
        (domain, Places::Points(points.iter().map(|&[u, v]| [u as f32, (1.0 - v) as f32]).collect()))
    }

    /// The level row `row` of `pyramid` is assigned.
    fn level_of(pyramid: &Pyramid, row: u32) -> u8 {
        let at = pyramid.rank[row as usize];
        pyramid.tiles.iter().find(|t| t.rows.contains(&at)).expect("a tile").key.z
    }

    #[test]
    fn crowded_rows_go_to_finer_levels_by_priority() {
        // Two rows in one cell: the higher goes to the root, the lower one level finer.
        let anchors = [at(0.3, 0.3), at(0.3, 0.3), at(0.8, 0.8)];
        let level = place(&along(&anchors), &[], &keys(&[1.0, 2.0, 0.0]), &[0, 0, 0], None, &[]);
        assert_eq!(level[1], 0, "the higher-priority row goes to the root");
        assert_eq!(level[2], 0, "a row alone in its cell goes to the root");
        assert_eq!(level[0], 1, "the lower-priority row goes one level finer");
        let alike = [at(0.3, 0.3); 4];
        let level = place(&along(&alike), &[], &[], &[0; 4], None, &[]);
        let mut sorted = level.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, vec![0, 1, 2, 3], "one row per level, ties broken by a hash of the row");
    }

    #[test]
    fn no_tile_holds_more_rows_than_cells() {
        let n = 50_000_u32;
        let anchors: Vec<[u32; 2]> =
            (0..n).map(|i| at(f64::from(i % 250) / 250.0, f64::from(i / 250) / 200.0)).collect();
        let sorted = along(&anchors);
        let level = place(&sorted, &[], &[], &vec![0; n as usize], None, &[]);
        let (order, tiles) = tiled(&sorted, &anchors, &[], &[], &level);
        assert_eq!(order.len(), n as usize);
        for tile in &tiles {
            assert!(tile.rows.len() <= 1 << (2 * GRID_BITS), "a tile has at most as many rows as grid cells");
        }
        assert!(tiles.len() > 1);
        // A large tile's rows are grouped by sub-cell, and each group lies within its sub-cell.
        let large = tiles.iter().find(|t| !t.cells.is_empty()).expect("a large tile");
        let mut start = large.rows.start;
        for (cell, &end) in large.cells.iter().enumerate() {
            let sub = sub_key(large.key, cell);
            for &r in &order[start as usize..end as usize] {
                assert_eq!(tile_of(anchors[r as usize], sub.z), sub, "row {r} lies in sub-cell {cell}");
            }
            start = end;
        }
        assert_eq!(start, large.rows.end);
    }

    #[test]
    fn large_rows_stay_coarse_and_edges_get_levels_by_their_own_priority() {
        let anchors = [at(0.1, 0.1), at(0.9, 0.9)];
        let extents = [1 << 30, 0];
        let level = place(&along(&anchors), &extents, &keys(&[0.0, 0.0]), &[0, 0], None, &[]);
        assert!(level[0] <= 1, "a row reaching a quarter of the square stays coarse");
        // Two vertices crowd one cell. The edges between them are assigned by their own priority,
        // parallel ones together, and one with an unset endpoint only at the finest level.
        let (domain, places) = square(&[[0.3, 0.3], [0.3, 0.3], [0.31, 0.3]]);
        let leveling = Leveling {
            domain,
            tables: vec![
                Placing {
                    rows: 3,
                    leveled: true,
                    answered: true,
                    places,
                    priority: [2.0, 1.0, 0.0].into(),
                    ..Placing::default()
                },
                Placing {
                    rows: 3,
                    leveled: true,
                    answered: true,
                    ends: Some((0, vec![[1, 2, UNWIRED].into(), [2, 1, 0].into()])),
                    ..Placing::default()
                },
            ],
        };
        let pyramids: FxHashMap<u32, Pyramid> = answer(&leveling).into_iter().collect();
        let edges = &pyramids[&1];
        assert_eq!(level_of(edges, 0), 0, "an edge alone in its cell shows from the root");
        assert_eq!(level_of(edges, 1), 0, "a parallel edge takes the same level");
        assert_eq!(level_of(edges, 2), MAX_LEVEL, "an edge with an unset endpoint goes to the finest level");
        // Its endpoints show with it: vertices 1 and 2 go to the root though they share a cell.
        let vertices = &pyramids[&0];
        assert_eq!((level_of(vertices, 1), level_of(vertices, 2)), (0, 0), "endpoints take their edge's level");
    }

    #[test]
    fn answers_read_back_as_written() {
        let (domain, places) = square(&[[0.1, 0.1], [0.9, 0.9], [0.5, 0.5]]);
        let leveling = Leveling {
            domain,
            tables: vec![Placing { rows: 3, leveled: true, answered: true, places, ..Placing::default() }],
        };
        let answered = answer(&leveling);
        let bounds = [bounds_of(&leveling.tables[0].places)];
        let (square, read) = Pyramid::read(&encode(&domain, &bounds, &answered));
        assert_eq!(square, domain);
        assert_eq!(read.len(), 1);
        let (table, around, pyramid) = &read[0];
        assert_eq!((*table, *around), (0, Some(bounds[0])));
        assert_eq!(pyramid.order, answered[0].1.order);
        assert_eq!(pyramid.tiles, answered[0].1.tiles);
        for (d, &r) in pyramid.order.iter().enumerate() {
            assert_eq!(pyramid.rank[r as usize], d as u32, "each row's rank is its place in the order");
        }
    }

    #[test]
    fn levels_count_only_the_pages_past_the_level_above() {
        // Two sub-cells in one page, one in the next, and a level below reaching the page where the
        // one above ended.
        let above = [(0, 10..20), (0, 50..60), (0, PAGE_ROWS + 3..PAGE_ROWS + 9)];
        let (pages, last) = pages_past(&above, None);
        assert_eq!((pages, last), (2, Some(1)));
        let below = [(1, PAGE_ROWS + 20..3 * PAGE_ROWS + 1)];
        assert_eq!(pages_past(&below, last), (2, Some(3)), "pages 2 and 3; page 1 was counted above");
    }

    #[test]
    fn a_level_over_the_budget_draws_its_first_rows() {
        let ranges = vec![(0, 0..3 * PAGE_ROWS), (0, 5 * PAGE_ROWS..6 * PAGE_ROWS)];
        assert_eq!(first(ranges.clone(), 2 * PAGE_ROWS), [(0, 0..2 * PAGE_ROWS)], "its first two pages");
        assert_eq!(
            first(ranges, 4 * PAGE_ROWS),
            [(0, 0..3 * PAGE_ROWS), (0, 5 * PAGE_ROWS..6 * PAGE_ROWS)],
            "every range when all fit"
        );
    }

    #[test]
    fn tile_keys_round_trip_through_an_f64() {
        let key = TileKey { z: MAX_LEVEL, x: (1 << 24) - 1, y: 12_345 };
        assert_eq!(unpack(pack(key)), key);
        assert_eq!(unpack(pack(key) as f64 as u64), key, "an f64 holds a packed key exactly");
    }

    #[test]
    fn whole_tables_order_rows_by_priority() {
        let leveling = Leveling {
            domain: Domain::Earth,
            tables: vec![Placing { rows: 3, answered: true, priority: [5.0, 1.0, 3.0].into(), ..Placing::default() }],
        };
        let pyramids = answer(&leveling);
        assert_eq!(pyramids[0].1.order, vec![1, 2, 0], "highest last, drawn on top");
        assert_eq!(pyramids[0].1.tiles.len(), 1);
    }
}
