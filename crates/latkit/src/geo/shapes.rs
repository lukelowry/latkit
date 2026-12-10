//! Converts geometry into drawable shapes: polygon triangles with a label anchor, and earth paths.
//!
//! On the earth, longitudes are unwrapped across the antimeridian so no shape streaks across the
//! map, and no piece spans more than [`EARTH_STEP`] degrees, so shapes follow the globe's curve:
//! triangles are split along a grid of that pitch, and paths gain points. Points are added
//! linearly in longitude and latitude, so one shape draws under every earth projection.

use std::collections::BinaryHeap;

use super::earcut::earcut;
use crate::data::Value;

type Point = [f64; 2];

/// Largest span in degrees, in longitude or latitude, of a triangle or path segment on the earth.
/// On the globe, a chord this long sags less than 1/2000 of its radius.
pub(crate) const EARTH_STEP: f64 = 2.0;

/// The shape of a line's geometry `value` on the earth, as [`earth_parts`] shapes each of its
/// parts. `None` if the value is its own shape.
pub(crate) fn earth_path(value: &Value) -> Option<Value> {
    match value {
        Value::Path(path) => earth_parts(std::slice::from_ref(path)).and_then(|mut parts| parts.pop()).map(Value::Path),
        Value::Parts(parts) => earth_parts(parts).map(Value::Parts),
        Value::Polygons(polygons) => {
            let shaped: Vec<Option<Vec<Vec<Point>>>> = polygons.iter().map(|rings| earth_parts(rings)).collect();
            shaped.iter().any(Option::is_some).then(|| {
                Value::Polygons(
                    shaped
                        .into_iter()
                        .zip(polygons)
                        .map(|(shaped, rings)| shaped.unwrap_or_else(|| rings.clone()))
                        .collect(),
                )
            })
        }
        _ => None,
    }
}

/// Triangulates `polygons`, each an outer ring followed by holes, into a point list: the label
/// anchor first, then three points per triangle. The anchor lies in the polygon with the largest
/// outer ring. Returns an empty list when there are no triangles. On the `earth`, rings are
/// unwrapped and triangles are split along the [`EARTH_STEP`] grid. Every triangle coordinate is
/// finite when stored as `f32`, so GPU draws need only fetch their own corner except at the
/// globe's horizon.
pub(crate) fn triangles(polygons: &[Vec<Vec<Point>>], earth: bool) -> Vec<Point> {
    let mut out = vec![[f64::NAN; 2]];
    let mut largest: Option<(f64, Vec<Vec<Point>>)> = None;
    for polygon in polygons {
        let rings: Vec<Vec<Point>> = if earth { unwrapped(polygon) } else { polygon.clone() };
        let Some(outer) = rings.first().filter(|r| r.len() >= 3) else { continue };
        let area = ring_area(outer).abs();
        let mut points: Vec<Point> = Vec::with_capacity(rings.iter().map(Vec::len).sum());
        let mut holes = Vec::with_capacity(rings.len().saturating_sub(1));
        for (k, ring) in rings.iter().enumerate() {
            if k > 0 {
                if ring.len() < 3 {
                    continue;
                }
                holes.push(points.len());
            }
            points.extend(ring.iter().copied().filter(|p| p[0].is_finite() && p[1].is_finite()));
        }
        let start = out.len();
        for t in earcut(&points, &holes) {
            let corners = t.map(|i| points[i as usize]);
            if !corners.iter().flatten().all(|&v| (v as f32).is_finite()) {
                continue;
            }
            if earth { split(corners, &mut out) } else { out.extend(corners) }
        }
        if out.len() > start && largest.as_ref().is_none_or(|(a, _)| area > *a) {
            largest = Some((area, rings));
        }
    }
    if out.len() == 1 {
        return Vec::new();
    }
    if let Some((_, rings)) = largest {
        out[0] = label_point(&rings);
    }
    out
}

/// Whether the segment from `a` to `b` of an earth path is shaped: it spans more than
/// [`EARTH_STEP`] degrees, as one across the antimeridian does.
pub(crate) fn bends(a: Point, b: Point) -> bool {
    (b[0] - a[0]).abs() > EARTH_STEP || (b[1] - a[1]).abs() > EARTH_STEP
}

/// Prepares `parts` for an earth path: longitudes unwrapped across the antimeridian, and points
/// added every [`EARTH_STEP`] degrees along longer segments. `None` if no segment needs either
/// (see [`bends`]).
pub(crate) fn earth_parts(parts: &[Vec<Point>]) -> Option<Vec<Vec<Point>>> {
    let changes = parts.iter().any(|part| part.windows(2).any(|w| bends(w[0], w[1])));
    changes.then(|| parts.iter().map(|part| densified(&unwrap(part))).collect())
}

/// Unwraps each ring of `polygon` so its longitudes are continuous, then shifts it by whole turns
/// to start within 180 degrees of the outer ring's first point. A ring whose longitudes travel a
/// whole turn circles a pole, so it is closed along the pole its points lie nearer.
fn unwrapped(polygon: &[Vec<Point>]) -> Vec<Vec<Point>> {
    let first = polygon.first().and_then(|r| r.first()).map_or(0.0, |p| p[0]);
    polygon
        .iter()
        .map(|ring| {
            let mut ring = unwrap(ring);
            if let (Some(&a), Some(&b)) = (ring.first(), ring.last())
                && (b[0] - a[0]).abs() > 180.0
            {
                let pole = if ring.iter().map(|p| p[1]).sum::<f64>() < 0.0 { -90.0 } else { 90.0 };
                ring.extend([[b[0], pole], [a[0], pole]]);
            }
            if let Some(start) = ring.first().map(|p| p[0]) {
                let shift = 360.0 * turns(first - start);
                if shift != 0.0 {
                    for p in &mut ring {
                        p[0] += shift;
                    }
                }
            }
            ring
        })
        .collect()
}

/// Shifts each longitude of `line` by whole turns to within 180 degrees of the previous point's.
/// Every longitude at a pole is one point, so a step along a pole, such as the edge that closes
/// Antarctica from 180 to -180, keeps its longitudes as given.
fn unwrap(line: &[Point]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(line.len());
    for (k, &p) in line.iter().enumerate() {
        let mut q = p;
        if let Some(prev) = out.last() {
            let a = line[k - 1];
            let polar = a[1].abs() >= 90.0 && a[1] == p[1];
            q[0] = if polar { prev[0] + (p[0] - a[0]) } else { p[0] + 360.0 * turns(prev[0] - p[0]) };
        }
        out.push(q);
    }
    out
}

/// Whole turns (360 degrees) that bring a longitude step of `degrees` within 180 degrees. A step of
/// exactly 180 is kept as given, because a zoom-1 tile's edges span exactly that and their
/// direction matters.
fn turns(degrees: f64) -> f64 {
    degrees.signum() * ((degrees.abs() - 180.0) / 360.0).ceil().max(0.0)
}

/// The most degrees a piece of the earth spans in longitude and in latitude. Coordinates that span
/// more are not degrees, as when a file in metres is drawn on the earth, so they are drawn as
/// given: shaping them would take points or grid cells without bound.
const EARTH_SPAN: [f64; 2] = [360.0, 180.0];

/// Adds points every [`EARTH_STEP`] degrees along longer segments of `line`, interpolated linearly
/// in longitude and latitude. A segment is unwrapped, so it spans at most a half turn: one that
/// spans more is not degrees and gains no points (see [`EARTH_SPAN`]).
fn densified(line: &[Point]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(line.len());
    for (k, &p) in line.iter().enumerate() {
        if k > 0 {
            let a = line[k - 1];
            let [lon, lat] = [(p[0] - a[0]).abs(), (p[1] - a[1]).abs()];
            // False for a span that is not a number too, which then adds nothing.
            let degrees = lon <= EARTH_SPAN[1] && lat <= EARTH_SPAN[1];
            let steps = if degrees { (lon.max(lat) / EARTH_STEP).ceil() as usize } else { 0 };
            for s in 1..steps {
                let t = s as f64 / steps as f64;
                out.push([a[0] + (p[0] - a[0]) * t, a[1] + (p[1] - a[1]) * t]);
            }
        }
        out.push(p);
    }
    out
}

/// Cuts triangle `t` along the [`EARTH_STEP`] grid and fans each cell's piece into triangles. A
/// triangle within one cell is kept whole. Each crossing is computed from its edge's endpoints in a
/// fixed order, so triangles sharing an edge get identical crossings and no cracks appear. A
/// triangle that spans more than the earth is kept whole too (see [`EARTH_SPAN`]).
fn split(t: [Point; 3], out: &mut Vec<Point>) {
    let cell = |v: f64| (v / EARTH_STEP).floor();
    let lo = [0, 1].map(|k| cell(t[0][k].min(t[1][k]).min(t[2][k])));
    let hi = [0, 1].map(|k| cell(t[0][k].max(t[1][k]).max(t[2][k])));
    // False for cells that are not finite too.
    let on_earth = (0..2).all(|k| hi[k] - lo[k] <= EARTH_SPAN[k] / EARTH_STEP);
    if lo == hi || !on_earth {
        out.extend(t);
        return;
    }
    let mut piece: Vec<Point> = Vec::with_capacity(9);
    let mut next: Vec<Point> = Vec::with_capacity(9);
    // At most 181 by 91 cells, as `on_earth` holds.
    let cells = |k: usize| stepped(lo[k], 1.0, (hi[k] - lo[k]) as usize + 1);
    for x in cells(0) {
        for y in cells(1) {
            piece.clear();
            piece.extend(t);
            for (axis, at, keep_above) in [
                (0, x * EARTH_STEP, true),
                (0, (x + 1.0) * EARTH_STEP, false),
                (1, y * EARTH_STEP, true),
                (1, (y + 1.0) * EARTH_STEP, false),
            ] {
                clip(&piece, axis, at, keep_above, &mut next);
                std::mem::swap(&mut piece, &mut next);
                if piece.len() < 3 {
                    break;
                }
            }
            for k in 1..piece.len().saturating_sub(1) {
                out.extend([piece[0], piece[k], piece[k + 1]]);
            }
        }
    }
}

/// `from + step * i` for each `i` below `count`. Counted, so it ends at any magnitude: a coordinate
/// that adds `step` to itself stops moving once it outgrows `step`'s precision.
fn stepped(from: f64, step: f64, count: usize) -> impl Iterator<Item = f64> + Clone {
    (0..count).map(move |i| from + step * i as f64)
}

/// Clips convex polygon `piece` to one side of the line where coordinate `axis` equals `at`: at or
/// above it when `keep_above`, else at or below it. Writes the result to `out`.
fn clip(piece: &[Point], axis: usize, at: f64, keep_above: bool, out: &mut Vec<Point>) {
    out.clear();
    let inside = |p: &Point| if keep_above { p[axis] >= at } else { p[axis] <= at };
    for (k, &p) in piece.iter().enumerate() {
        let q = piece[(k + 1) % piece.len()];
        let (p_in, q_in) = (inside(&p), inside(&q));
        if p_in {
            out.push(p);
        }
        if p_in != q_in {
            out.push(crossing(p, q, axis, at));
        }
    }
}

/// Where segment `p q` crosses the line where coordinate `axis` equals `at`. The endpoints are
/// ordered first, so the result does not depend on the segment's direction.
fn crossing(p: Point, q: Point, axis: usize, at: f64) -> Point {
    let (a, b) = if (p[0], p[1]) <= (q[0], q[1]) { (p, q) } else { (q, p) };
    let t = (at - a[axis]) / (b[axis] - a[axis]);
    let other = 1 - axis;
    let mut out = [0.0; 2];
    out[axis] = at;
    out[other] = a[other] + (b[other] - a[other]) * t;
    out
}

/// Twice the signed area of a ring.
fn ring_area(ring: &[Point]) -> f64 {
    let Some(&last) = ring.last() else { return 0.0 };
    let mut sum = 0.0;
    let mut j = last;
    for &p in ring {
        sum += (j[0] - p[0]) * (p[1] + j[1]);
        j = p;
    }
    sum
}

/// A polygon's label anchor: the interior point farthest from its edges, found to within 1/50 of
/// its longer side by polylabel's method.
fn label_point(rings: &[Vec<Point>]) -> Point {
    let Some(outer) = rings.first() else { return [f64::NAN; 2] };
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in outer {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let (short, long) = ((hi[0] - lo[0]).min(hi[1] - lo[1]), (hi[0] - lo[0]).max(hi[1] - lo[1]));
    if short.is_nan() || short <= 0.0 {
        return [lo[0].midpoint(hi[0]), lo[1].midpoint(hi[1])];
    }
    // Initial cells are squares as wide as the shorter side, with at most 16 along the longer side.
    let size = short.max(long / 16.0);
    let precision = long / 50.0;
    let probe = |center: Point, half: f64| Cell::new(center, half, signed_distance(center, rings));
    let mut queue = BinaryHeap::new();
    let mut h = size / 2.0;
    // At most 16 cells a side, as `size` is at least a sixteenth of the longer one.
    let centers = |k: usize| stepped(lo[k] + h, size, ((hi[k] - lo[k]) / size).ceil() as usize);
    for x in centers(0) {
        for y in centers(1) {
            queue.push(probe([x, y], h));
        }
    }
    let mut best = probe(centroid(outer), 0.0);
    let middle = probe([lo[0].midpoint(hi[0]), lo[1].midpoint(hi[1])], 0.0);
    if middle.distance > best.distance {
        best = middle;
    }
    // Each probe is a pass over the rings, so cap the probes to bound the cost on huge polygons.
    let mut probes = 0;
    while let Some(cell) = queue.pop() {
        if cell.distance > best.distance {
            best = cell;
        }
        if cell.max - best.distance <= precision || probes > 4096 {
            continue;
        }
        h = cell.half / 2.0;
        for [dx, dy] in [[-1.0, -1.0], [1.0, -1.0], [-1.0, 1.0], [1.0, 1.0]] {
            queue.push(probe([cell.center[0] + dx * h, cell.center[1] + dy * h], h));
            probes += 1;
        }
    }
    best.center
}

/// A square cell in polylabel's search: its center, half its side, the signed distance from its
/// center to the polygon's edges (negative outside), and `max`, an upper bound on that distance for
/// any point in the cell.
#[derive(Clone, Copy)]
struct Cell {
    center: Point,
    half: f64,
    distance: f64,
    max: f64,
}

impl Cell {
    fn new(center: Point, half: f64, distance: f64) -> Cell {
        Cell { center, half, distance, max: distance + half * std::f64::consts::SQRT_2 }
    }
}

impl PartialEq for Cell {
    fn eq(&self, other: &Cell) -> bool {
        self.max == other.max
    }
}

impl Eq for Cell {}

impl PartialOrd for Cell {
    fn partial_cmp(&self, other: &Cell) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Cell {
    fn cmp(&self, other: &Cell) -> std::cmp::Ordering {
        self.max.total_cmp(&other.max)
    }
}

/// The distance from `p` to the nearest edge of `rings`: positive inside, negative outside.
fn signed_distance(p: Point, rings: &[Vec<Point>]) -> f64 {
    let mut inside = false;
    let mut nearest = f64::INFINITY;
    for ring in rings {
        let Some(&last) = ring.last() else { continue };
        let mut a = last;
        for &b in ring {
            if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
                inside = !inside;
            }
            nearest = nearest.min(segment_distance_squared(p, a, b));
            a = b;
        }
    }
    let distance = nearest.sqrt();
    if inside { distance } else { -distance }
}

fn segment_distance_squared(p: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let length = dx * dx + dy * dy;
    let t = if length > 0.0 { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / length).clamp(0.0, 1.0) } else { 0.0 };
    let (x, y) = (a[0] + dx * t - p[0], a[1] + dy * t - p[1]);
    x * x + y * y
}

/// A ring's centroid, or its first point when it has no area.
fn centroid(ring: &[Point]) -> Point {
    let (mut area, mut x, mut y) = (0.0, 0.0, 0.0);
    let Some(&last) = ring.last() else { return [f64::NAN; 2] };
    let mut a = last;
    for &b in ring {
        let f = a[0] * b[1] - b[0] * a[1];
        x += (a[0] + b[0]) * f;
        y += (a[1] + b[1]) * f;
        area += f * 3.0;
        a = b;
    }
    if area == 0.0 { ring[0] } else { [x / area, y / area] }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x: f64, y: f64, side: f64) -> Vec<Point> {
        vec![[x, y], [x + side, y], [x + side, y + side], [x, y + side], [x, y]]
    }

    /// Total area of a point list's triangles, after its label anchor.
    fn covered(points: &[Point]) -> f64 {
        points[1..]
            .chunks(3)
            .map(|t| {
                ((t[1][0] - t[0][0]) * (t[2][1] - t[0][1]) - (t[2][0] - t[0][0]) * (t[1][1] - t[0][1])).abs() / 2.0
            })
            .sum()
    }

    #[test]
    fn triangles_never_publish_coordinates_that_overflow_the_gpu_representation() {
        let too_large = vec![vec![vec![[0.0, 0.0], [1e40, 0.0], [0.0, 1e40]]]];
        assert_eq!(triangles(&too_large, false), Vec::<Point>::new());
        let mixed = vec![too_large[0].clone(), vec![square(0.0, 0.0, 10.0)]];
        let points = triangles(&mixed, false);
        assert_eq!(points.len(), 7);
        assert!(points.iter().flatten().all(|&v| (v as f32).is_finite()));
        assert!((covered(&points) - 100.0).abs() < 1e-9);
    }

    #[test]
    fn a_square_triangulates_with_its_label_in_the_middle() {
        let points = triangles(&[vec![square(0.0, 0.0, 10.0)]], false);
        assert_eq!(points.len(), 1 + 6);
        assert!((covered(&points) - 100.0).abs() < 1e-9);
        let [x, y] = points[0];
        assert!((x - 5.0).abs() < 0.3 && (y - 5.0).abs() < 0.3, "{:?}", points[0]);
    }

    #[test]
    fn a_half_world_tile_does_not_wrap_regardless_of_its_first_corner() {
        // A zoom-1 tile is half the world wide, so its edges span exactly 180 degrees.
        let corners = [[0.0, 0.0], [180.0, 0.0], [180.0, 80.0], [0.0, 80.0]];
        for start in 0..4 {
            let mut ring: Vec<Point> = (0..4).map(|k| corners[(start + k) % 4]).collect();
            ring.push(ring[0]);
            let points = triangles(&[vec![ring]], true);
            assert!((covered(&points) - 180.0 * 80.0).abs() < 1e-6, "from corner {start}");
            assert!(points[1..].iter().all(|p| (0.0..=180.0).contains(&p[0])), "from corner {start}");
        }
    }

    #[test]
    fn a_hole_moves_the_label_off_it() {
        let polygon = vec![square(0.0, 0.0, 10.0), square(3.0, 3.0, 4.0)];
        let points = triangles(&[polygon], false);
        assert!((covered(&points) - 84.0).abs() < 1e-9);
        let [x, y] = points[0];
        assert!(!(3.0..=7.0).contains(&x) || !(3.0..=7.0).contains(&y), "{:?}", points[0]);
    }

    #[test]
    fn earth_triangles_split_along_the_grid_without_losing_area() {
        let points = triangles(&[vec![square(0.5, 0.5, 9.0)]], true);
        assert!((covered(&points) - 81.0).abs() < 1e-6, "{}", covered(&points));
        for t in points[1..].chunks(3) {
            for k in 0..2 {
                let (lo, hi) = (
                    t.iter().map(|p| p[k]).fold(f64::INFINITY, f64::min),
                    t.iter().map(|p| p[k]).fold(f64::NEG_INFINITY, f64::max),
                );
                assert!(hi - lo <= EARTH_STEP + 1e-9, "a triangle spans at most one grid step: {lo}..{hi}");
            }
        }
    }

    #[test]
    fn rings_across_the_antimeridian_stay_whole() {
        let ring = vec![[179.0, 0.0], [-179.0, 0.0], [-179.0, 1.0], [179.0, 1.0], [179.0, 0.0]];
        let points = triangles(&[vec![ring]], true);
        assert!((covered(&points) - 2.0).abs() < 1e-9, "{}", covered(&points));
        assert!(points[1..].iter().all(|p| p[0] >= 179.0 && p[0] <= 181.0), "unwrapped east: {points:?}");
        // Antarctica as Natural Earth closes it, along the pole from 180 to -180, stays on the map.
        let land = vec![[0.0, -70.0], [180.0, -70.0], [180.0, -90.0], [-180.0, -90.0], [-180.0, -70.0], [0.0, -70.0]];
        let points = triangles(&[vec![land]], true);
        assert!((covered(&points) - 360.0 * 20.0).abs() < 1e-6, "{}", covered(&points));
        assert!(points[1..].iter().all(|p| (-180.0..=180.0).contains(&p[0])), "within one world");
        // A ring circling a pole with no points on it is closed along that pole.
        let cap: Vec<Point> = (0..=36).map(|k| [-180.0 + 10.0 * f64::from(k), 80.0]).collect();
        let points = triangles(&[vec![cap]], true);
        assert!((covered(&points) - 360.0 * 10.0).abs() < 1e-6, "{}", covered(&points));
    }

    #[test]
    fn earth_parts_unwrap_and_bend() {
        assert!(earth_parts(&[vec![[0.0, 0.0], [1.0, 1.0]]]).is_none(), "short segments need no bending");
        let across = [vec![[170.0, 10.0], [-170.0, 10.0]]];
        let parts = earth_parts(&across).expect("a long segment bends");
        assert_eq!(parts[0].first(), Some(&[170.0, 10.0]));
        assert_eq!(parts[0].last(), Some(&[190.0, 10.0]));
        assert!(parts[0].windows(2).all(|w| (w[1][0] - w[0][0]).abs() <= EARTH_STEP + 1e-9));
    }

    #[test]
    fn coordinates_that_are_not_degrees_are_drawn_as_given_on_the_earth() {
        // A file in metres, read as degrees: a segment and a triangle millions of "degrees" long.
        let metres = vec![[0.0, 0.0], [10.0, 4.0e6], [20.0, f64::INFINITY], [30.0, f64::NAN], [40.0, 8.0e6]];
        let parts = earth_parts(std::slice::from_ref(&metres)).expect("its segments bend");
        assert_eq!(parts[0].len(), metres.len(), "no points along a segment that spans more than the earth");
        let ring = vec![[0.0, 0.0], [2.0e7, 0.0], [0.0, 1.0e7], [0.0, 0.0]];
        assert_eq!(triangles(&[vec![ring]], true).len(), 1 + 3, "its one triangle, whole");
        // The longest valid segment and triangles are still shaped: pole to pole, and half the earth.
        let poles = earth_parts(&[vec![[0.0, -90.0], [0.0, 90.0]]]).expect("it bends");
        assert_eq!(poles[0].len(), 91);
        let half = vec![[0.0, -90.0], [180.0, -90.0], [180.0, 90.0], [0.0, 90.0], [0.0, -90.0]];
        let points = triangles(&[vec![half]], true);
        assert!((covered(&points) - 180.0 * 180.0).abs() < 1e-6, "{}", covered(&points));
        assert!(points.len() > 1 + 6, "split along the grid");
    }

    #[test]
    fn grids_end_where_a_coordinate_plus_one_is_the_same_coordinate() {
        // Past 2^53 a step of one no longer moves a coordinate. The globe's grid and the label's
        // are counted, so both end. They run on a thread, so a grid that does not fails in a second.
        let (far, odd) = (2f64.powi(54), 2f64.powi(53));
        let split = vec![[far, far], [far + 8.0, far], [far + 8.0, far + 8.0], [far, far]];
        let label = vec![[odd - 1.0, odd - 1.0], [odd + 2.0, odd - 1.0], [odd + 2.0, odd], [odd - 1.0, odd]];
        let (done, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let split = triangles(&[vec![split]], true).len();
            done.send((split, triangles(&[vec![label]], false).len()))
        });
        let (split, label) = ended.recv_timeout(std::time::Duration::from_secs(1)).expect("both grids end");
        assert!(split > 0 && label > 0, "{split} {label}");
    }
}
