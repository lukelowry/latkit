//! Tiles: the vector tiles the camera needs and the time tiles a plot window needs are fetched
//! from the host once for all views, decoded, and drawn as a dataset in each view. GeoJSON reads
//! as data.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::common::{self, SETTLE, SIZE, at, errors, failures, frame, gpu, plain_theme, step};
use latkit::Tiles;
use latkit::host::{Host, Raster, Request, TextRun};
use latkit::{
    Areas, Axis, Camera, Color, Data, Earth, Ids, Lines, Patch, Pending, Plot, Projection, Query, Reading, Scene,
    Source, Table, Vertices, View, field,
};

const C: u32 = SIZE / 2;

#[test]
fn a_shared_live_tail_matches_data_across_publication_and_history_reads() {
    let gpu = gpu();
    let data = Data::new("signals");
    data.apply(Patch::new().axis("time", "s").replace(Table::new("Signal", Ids::count(2)))).unwrap();
    let base = data.snapshot();
    let mut state = latkit::Recording::new(base.clone(), Some(8), 1 << 20).unwrap();
    let files = Arc::new(Mutex::new(BTreeMap::<String, Vec<u8>>::new()));
    let reads = Arc::new(Mutex::new(Vec::new()));
    let miss = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // A reader of the recording as `state` holds it, which fetches its archive from `files`.
    let live = |state: &latkit::Recording| {
        let (files, reads, miss) = (files.clone(), reads.clone(), miss.clone());
        Tiles::live("signals", "live.json", (**state).clone(), "{field}/{level}/{index}.latk".into()).fetch(
            move |request| {
                reads.lock().unwrap().push(request.url.to_string());
                if request.url.ends_with("0/0/0.latk") && miss.load(std::sync::atomic::Ordering::Relaxed) {
                    return Pending::ready(Ok(Vec::new()));
                }
                Pending::ready(
                    files
                        .lock()
                        .unwrap()
                        .get(&*request.url)
                        .cloned()
                        .ok_or_else(|| latkit::Error::Io(request.url.to_string().into())),
                )
            },
        )
    };
    let tiles = live(&state);
    let scene = Scene::new(Plot::default()).theme(plain_theme()).draw(Lines::of("signals", "Signal").trace("v"));
    let open = |source: Source, x| {
        let mut view = View::new(&gpu, scene.clone());
        view.set_sources([source]).unwrap();
        view.set_camera(Camera::Plot { x, y: Some([-2., 2.]), follow: None });
        view
    };
    let mut view = open(tiles.clone().into(), [0., 80.]);
    let mut peer = open(tiles.clone().into(), [0., 80.]);
    let mut reference = open((&data).into(), [0., 80.]);
    for (i, (start, end)) in
        [(0, 7), (7, 12), (12, 17), (17, 21), (21, 25), (25, 37), (37, 64), (64, 70)].into_iter().enumerate()
    {
        let seq = i as u64 + 1;
        let at: Vec<_> = (start..end).map(f64::from).collect();
        let values: Vec<_> = at.iter().flat_map(|x| [x.sin(), x.cos()]).collect();
        let patch = Patch::new().append("Signal", at, [("v", values)]);
        data.apply(patch.clone()).unwrap();
        tiles.advance(&state.append(seq, patch).unwrap()).unwrap();
        for (path, bytes) in state.archive(false) {
            assert!(files.lock().unwrap().insert(path, bytes).is_none());
        }
        let expected = common::settle(&gpu, &mut reference).pixels();
        let drawn = common::settle(&gpu, &mut view).pixels();
        assert!(drawn == expected, "live pixels before publication at {end}");
        if matches!(end, 21 | 64 | 70) {
            let mut fresh = open(data.snapshot().into(), [0., 80.]);
            assert!(common::settle(&gpu, &mut fresh).pixels() == drawn, "full and incremental plans agree at {end}");
        }
        let ends = state.publishable(false);
        tiles.publish(seq, &ends, false).unwrap();
        state.publish(seq, &ends, false).unwrap();
        let uploaded = gpu.work().uploaded;
        assert!(
            common::settle(&gpu, &mut peer).pixels() == expected,
            "a second view draws the published tail at {end}"
        );
        assert_eq!(gpu.work().uploaded, uploaded, "a peer borrows the already uploaded pages");
        assert!(common::settle(&gpu, &mut view).pixels() == drawn, "publishing leaves visible pixels in place");
    }
    // A view that opens after every publication reads the archived frames the reader kept.
    reference.set_camera(Camera::Plot { x: [2., 12.], y: Some([-2., 2.]), follow: None });
    let expected = common::settle(&gpu, &mut reference).pixels();
    let mut late = open(tiles.clone().into(), [2., 12.]);
    assert!(common::settle(&gpu, &mut late).pixels() == expected, "a late view draws the archived frames");
    assert!(reads.lock().unwrap().is_empty(), "the reader kept the frames its publications archived");
    // A reader that opens now holds only what is not yet archived, and reads the archive.
    miss.store(true, std::sync::atomic::Ordering::Relaxed);
    let opened = live(&state);
    let mut history = open(opened.clone().into(), [2., 12.]);
    let mut reported = false;
    for _ in 0..SETTLE {
        step(&gpu, &mut history);
        if failures(&mut history).is_some_and(|errors| !errors.is_empty()) {
            reported = true;
            break;
        }
    }
    assert!(reported, "a missing durable span is a retryable failure");
    miss.store(false, std::sync::atomic::Ordering::Relaxed);
    opened.refresh();
    assert!(common::settle(&gpu, &mut history).pixels() == expected, "archived spans draw as the data does");
    assert!(!reads.lock().unwrap().is_empty(), "a reader that opens later reads archived spans");
    drop((history, opened));
    reads.lock().unwrap().clear();
    check_live_detail(&gpu, &mut view, &tiles, &data, &mut state, &files, open);
    assert!(reads.lock().unwrap().is_empty(), "automatic detail changes reuse the locally archived summaries");
    check_frames_end_a_history(&gpu, base, &mut state, &files, live, open, &expected);
    assert!(reads.lock().unwrap().iter().any(|path| path == "0/0/0.latk"), "its past comes from the store");
}

/// A recording that takes a field as frames, the end of the history `state` recorded and archived
/// in `files`, draws what a reader of `state` does: when the field joins, whose first frames draw
/// `expected`, and when frames given again move it on.
fn check_frames_end_a_history(
    gpu: &latkit::Gpu,
    base: latkit::Snapshot,
    state: &mut latkit::Recording,
    files: &Mutex<BTreeMap<String, Vec<u8>>>,
    live: impl Fn(&latkit::Recording) -> Tiles,
    open: impl Fn(Source, [f64; 2]) -> View,
    expected: &[[u8; 4]],
) {
    // The entries `state` has yet to archive, as frames.
    let ending = |state: &latkit::Recording| {
        state.archive(true).map(|(_, bytes)| Patch::from_span(&bytes).unwrap()).fold(Patch::new(), Patch::extend)
    };
    let mut joined = latkit::Recording::new(base, Some(8), 1 << 20).unwrap();
    let late = live(&joined);
    late.advance(&joined.append(1, ending(state)).unwrap()).unwrap();
    let drawn = |tiles: &Tiles, x| common::settle(gpu, &mut open(tiles.clone().into(), x)).pixels();
    assert!(drawn(&late, [2., 12.]) == expected, "a field that joins late draws its past from the store");
    assert!(drawn(&late, [0., 1500.]) == drawn(&live(state), [0., 1500.]), "and its whole history at any detail");
    // Frames given again move it past what the first recorded since, under a view.
    let mut shown = open(late.clone().into(), [0., 1700.]);
    common::settle(gpu, &mut shown);
    let at: Vec<f64> = (1270..1500).map(f64::from).collect();
    let values: Vec<_> = at.iter().flat_map(|x| [x.sin(), x.cos()]).collect();
    state.append(34, Patch::new().append("Signal", at, [("v", values)])).unwrap();
    files.lock().unwrap().extend(state.archive(false));
    let ends = state.publishable(false);
    state.publish(34, &ends, false).unwrap();
    late.advance(&joined.append(2, ending(state)).unwrap()).unwrap();
    let recorded = drawn(&live(state), [0., 1700.]);
    assert!(drawn(&late, [0., 1700.]) == recorded, "frames given again move it on");
    // The view that was showing it covers the same pixels, blended from the spans it held.
    let inked = |pixels: &[[u8; 4]]| pixels.iter().map(|pixel| *pixel != pixels[0]).collect::<Vec<_>>();
    assert!(inked(&common::settle(gpu, &mut shown).pixels()) == inked(&recorded), "under a view showing it");
}

fn check_live_detail(
    gpu: &latkit::Gpu,
    view: &mut View,
    tiles: &Tiles,
    data: &Data,
    state: &mut latkit::Recording,
    files: &Mutex<BTreeMap<String, Vec<u8>>>,
    open: impl Fn(Source, [f64; 2]) -> View,
) {
    // A continuously attached plot crosses the pixel threshold from raw frames to min/max
    // buckets. These summaries passed through the same live source and can be reused locally.
    let camera = Camera::Plot { x: [0., 1500.], y: Some([-2., 2.]), follow: None };
    view.set_camera(camera);
    common::settle(gpu, view);
    for i in 0..25 {
        let at = (70 + i * 48..118 + i * 48).map(f64::from).collect::<Vec<_>>();
        let values: Vec<_> = at.iter().flat_map(|x| [x.sin(), x.cos()]).collect();
        let patch = Patch::new().append("Signal", at, [("v", values)]);
        data.apply(patch.clone()).unwrap();
        let seq = 9 + i as u64;
        tiles.advance(&state.append(seq, patch).unwrap()).unwrap();
        for (p, b) in state.archive(false) {
            files.lock().unwrap().insert(p, b);
        }
        let ends = state.publishable(false);
        tiles.publish(seq, &ends, false).unwrap();
        state.publish(seq, &ends, false).unwrap();
        let actual = common::settle(gpu, view).pixels();
        if i >= 17 {
            let mut fresh = open(data.snapshot().into(), [0., 1500.]);
            assert!(actual == common::settle(gpu, &mut fresh).pixels(), "coarse trace at batch {i}");
        }
    }
}

/// Writes protocol buffer fields.
#[derive(Default)]
struct Writer(Vec<u8>);

impl Writer {
    fn varint(&mut self, mut v: u64) {
        while v >= 0x80 {
            self.0.push((v as u8) | 0x80);
            v >>= 7;
        }
        self.0.push(v as u8);
    }

    fn bytes(&mut self, field: u64, bytes: &[u8]) {
        self.varint(field << 3 | 2);
        self.varint(bytes.len() as u64);
        self.0.extend_from_slice(bytes);
    }

    fn packed(&mut self, field: u64, values: &[u32]) {
        let mut inner = Writer::default();
        for &v in values {
            inner.varint(u64::from(v));
        }
        self.bytes(field, &inner.0);
    }
}

fn zig(v: i64) -> u32 {
    ((v << 1) ^ (v >> 63)) as u32
}

/// A tile whose layer `water` has a square named `bay` that covers the tile and extends into its
/// buffer. Clipped, it covers the tile exactly.
fn tile() -> Vec<u8> {
    let (x, side) = (-64_i64, 4224_i64);
    tile_of(&[9, zig(x), zig(x), 26, zig(side), 0, 0, zig(side), zig(-side), 0, 15])
}

/// A tile whose layer `water` has a feature named `bay` of 2,025 small squares: more points than a
/// frame can afford to shape.
fn dense_tile() -> Vec<u8> {
    let (step, side) = (90_i64, 80_i64);
    let mut geometry = Vec::new();
    let mut cursor = [0_i64, 0];
    for i in 0..45 {
        for j in 0..45 {
            let [x, y] = [5 + step * i, 5 + step * j];
            let to = [zig(x - cursor[0]), zig(y - cursor[1])];
            geometry.extend([9, to[0], to[1], 26, zig(side), 0, 0, zig(side), zig(-side), 0, 15]);
            cursor = [x, y + side];
        }
    }
    tile_of(&geometry)
}

/// A tile whose layer `water` has one polygon feature named `bay` with `geometry`.
fn tile_of(geometry: &[u32]) -> Vec<u8> {
    let mut feature = Writer::default();
    feature.packed(2, &[0, 0]);
    feature.varint(3 << 3);
    feature.varint(3);
    feature.packed(4, geometry);
    let mut value = Writer::default();
    value.bytes(1, b"bay");
    let mut layer = Writer::default();
    layer.bytes(1, b"water");
    layer.bytes(2, &feature.0);
    layer.bytes(3, b"name");
    layer.bytes(4, &value.0);
    let mut tile = Writer::default();
    tile.bytes(3, &layer.0);
    tile.0
}

/// A host serving every `tiles/{z}/{x}/{y}` tile as [`tile`], or as [`dense_tile`] with `dense`,
/// and recording the fetches.
#[derive(Default)]
struct Served {
    fetched: Mutex<Vec<String>>,
    dense: bool,
}

/// The host given to the GPU: the served tiles, shared with the test.
struct Serving(Arc<Served>);

impl Host for Serving {
    fn rasterize(&self, _: &TextRun) -> latkit::Result<Raster> {
        Err(latkit::Error::Unsupported("no text in this test host".into()))
    }

    fn fetch(&self, request: &Request) -> Pending<Vec<u8>> {
        self.0.fetched.lock().expect("unpoisoned").push(request.url.to_string());
        let tile = if self.0.dense { dense_tile } else { tile };
        Pending::ready(Ok(match &*request.url {
            url if url.starts_with("tiles/") => tile(),
            "index.html" => b"<!doctype html>".to_vec(),
            _ => Vec::new(),
        }))
    }
}

#[test]
fn an_index_missing_or_not_tile_json_fails_as_what_it_is() {
    let gpu = gpu();
    // The host serves a page of HTML at `index.html`, and nothing at other URLs outside `tiles/`.
    gpu.set_host(Serving(Arc::new(Served::default())));
    let scene = Scene::new(Earth::default()).draw(Areas::of("base", "water"));
    let mut view = View::new(&gpu, scene);
    view.set_sources([&Tiles::new("base", "index.html")]).expect("a source");
    frame(&gpu, &mut view);
    let told = failures(&mut view).expect("a failures event");
    let [latkit::Error::Invalid { path, .. }] = told.as_slice() else { panic!("one invalid input: {told:?}") };
    assert_eq!(path.to_string(), "base", "named by the tiles' dataset");
    // An index not there yet, as a recording's before its first frames, is not found, and fetched
    // again after its retry.
    view.set_sources([&Tiles::new("base", "missing.json")]).expect("a source");
    frame(&gpu, &mut view);
    let told = failures(&mut view).expect("a failures event");
    let [latkit::Error::Io(reason)] = told.as_slice() else { panic!("one missing index: {told:?}") };
    assert!(reason.contains("missing.json was not found"), "{reason}");
    assert_eq!(view.failures().count(), 1, "the failure lasts");
    assert_eq!(errors(&mut view), Vec::new(), "and stops nothing else drawing");
    // Tiles that draw clear it.
    view.set_sources([&Tiles::new("base", "tiles/{z}/{x}/{y}.pbf")]).expect("a source");
    frame(&gpu, &mut view);
    assert_eq!(failures(&mut view), Some(Vec::new()), "a failures event says it cleared");
}

#[test]
fn tiles_the_camera_needs_draw_as_a_dataset() {
    let gpu = gpu();
    let served = Arc::new(Served::default());
    gpu.set_host(Serving(served.clone()));
    let earth = Earth { grid: latkit::Grid::Off, ..Earth::default() };
    let scene = Scene::new(earth)
        .draw(Areas::of("base", "water").color(Color::hex("#ff0000").expect("hex")))
        .theme(plain_theme());
    let camera = Camera::Map { center: [0.0, 0.0], zoom: 2.0, pitch: 0.0, bearing: 0.0 };
    let tiles = Tiles::new("base", "tiles/{z}/{x}/{y}.pbf");
    let mut view = View::new(&gpu, scene.clone());
    view.set_camera(camera);
    view.set_sources([&tiles]).expect("a source");
    let pixels = frame(&gpu, &mut view).pixels();
    let fetched = served.fetched.lock().expect("unpoisoned").clone();
    assert!(!fetched.is_empty() && fetched.iter().all(|url| url.starts_with("tiles/")), "{fetched:?}");
    let ids = |view: &View| -> Vec<latkit::Id> {
        let water = Query::of("water").ids_alone();
        view.snapshot("base").and_then(|d| d.query(&water).ok()).expect("the tiles' dataset").table.ids().collect()
    };
    let before = ids(&view);
    assert!(before.len() >= 4, "a row per tile drawn: {}", before.len());
    let stats = view.stats();
    assert_eq!((stats.tiles, stats.tiles_loading), (before.len() as u64, 0), "stats count the tiles drawn");
    assert!(at(&pixels, C + 8, C + 8)[0] > 150, "filled: {:?}", at(&pixels, C + 8, C + 8));
    assert_eq!(errors(&mut view), Vec::new());
    // A second view of the same tiles draws what the first fetched, without fetching again.
    let mut second = View::new(&gpu, scene);
    second.set_camera(camera);
    second.set_sources([&tiles]).expect("a source");
    let asked = served.fetched.lock().expect("unpoisoned").len();
    frame(&gpu, &mut second);
    assert_eq!(served.fetched.lock().expect("unpoisoned").len(), asked, "fetched once for every view");
    assert_eq!(ids(&second), before, "the same rows");
    drop(second);
    // Zooming in needs finer tiles, which replace their ancestors in the frame where the last of
    // them arrives. The ancestors' rows stay in the dataset, not drawn, until they outnumber the
    // rows drawn.
    view.set_camera(Camera::Map { center: [10.0, 10.0], zoom: 6.0, pitch: 0.0, bearing: 0.0 });
    let mut loading = false;
    for _ in 0..SETTLE {
        let pixels = step(&gpu, &mut view).pixels();
        let water = at(&pixels, C + 8, C + 8);
        assert!(water[0] > 240, "a replacement tile should never expose the ground: {water:?}");
        let now = view.stats().tiles_loading > 0;
        if loading && !now {
            break;
        }
        loading |= now;
    }
    frame(&gpu, &mut view);
    let stats = view.stats();
    assert_eq!(stats.drawn, stats.tiles, "a row per tile drawn: the finer tiles' rows, not their ancestors'");
    let held = ids(&view);
    assert!(before.iter().all(|id| held.contains(id)), "the ancestors' rows stay while they are few");
    view.set_sources::<Source>([]).expect("no sources");
    assert!(view.snapshot("base").is_none(), "a dataset no source provides is removed");
    // The tiles stay fetched while the app keeps their `Tiles`: shown again, they draw at once.
    let fetches = || served.fetched.lock().expect("unpoisoned").len();
    let asked = fetches();
    frame(&gpu, &mut view);
    view.set_sources([&tiles]).expect("a source");
    frame(&gpu, &mut view);
    assert!(view.stats().tiles > 0 && fetches() == asked, "drawn again without a fetch");
    // Tiles no view draws go once they are over the budget, and are fetched when next shown.
    view.set_sources::<Source>([]).expect("no sources");
    gpu.set_budget(latkit::Budget { tiles: Some(0), ..gpu.budget() });
    frame(&gpu, &mut view);
    view.set_sources([&tiles]).expect("a source");
    frame(&gpu, &mut view);
    assert!(view.stats().tiles > 0 && fetches() > asked, "fetched again after the budget dropped them");
    assert_eq!(errors(&mut view), Vec::new());
}

#[test]
fn replacing_polygon_tiles_keeps_the_network_segment_count() {
    let gpu = gpu();
    gpu.set_host(Serving(Arc::new(Served::default())));
    let tiles = Tiles::new("base", "tiles/{z}/{x}/{y}.pbf");
    let scene = Scene::new(Earth::default().grid(latkit::Grid::Off))
        .table(
            Table::new("Bus", Ids::count(2))
                .field("x", vec![-1., 1.])
                .field("y", vec![0., 0.])
                .field("z", vec![0.1, 0.3]),
        )
        .table(Table::new("Line", Ids::count(1)).reference("from", "Bus", [0_u64]).reference("to", "Bus", [1_u64]))
        .draw(Areas::of("base", "water"))
        .draw(latkit::Edges::local("Line").ends("from", "to"))
        .draw(Vertices::local("Bus").position(field("x"), field("y")).elevation(field("z")));
    let mut view = View::new(&gpu, scene);
    view.set_sources([&tiles]).unwrap();
    let camera = |zoom| Camera::Map { center: [0.0, 0.0], zoom, pitch: 45.0, bearing: 0.0 };
    // Warm both levels and the single lists buffer before measuring.
    for zoom in [0., 6., 0.] {
        view.set_camera(camera(zoom));
        frame(&gpu, &mut view);
    }
    let coarse = view.stats().tiles;
    let before = gpu.work();
    view.set_camera(camera(6.));
    frame(&gpu, &mut view);
    assert!(coarse > 0 && view.stats().tiles > coarse, "replaced the map with more polygon rows");
    assert_eq!(errors(&mut view), Vec::new());
    assert_eq!((gpu.work() - before).readbacks, 0, "map tiles should not invalidate geodesic counts");
}

#[test]
fn tiles_decode_once_per_table_and_only_once_the_camera_is_placed() {
    let gpu = gpu();
    let served = Arc::new(Served { dense: true, ..Served::default() });
    gpu.set_host(Serving(served.clone()));
    let earth = Earth { grid: latkit::Grid::Off, ..Earth::default() };
    let place = Data::new("place");
    let point = Table::new("P", Ids::count(1)).field("x", vec![10.0]).field("y", vec![10.0]);
    place.apply(Patch::new().replace(point)).expect("valid");
    let marks = |scene: Scene| {
        scene.draw(Areas::of("base", "water")).draw(Vertices::of("place", "P").position(field("x"), field("y")))
    };
    let scene = marks(Scene::new(earth.clone())).theme(plain_theme());
    // A view that starts with a fit fetches no tiles before the fit places its camera. Tiles count
    // toward no fit, so only tiles near the point it frames are fetched, never the whole earth.
    let mut view = View::new(&gpu, scene);
    view.fit(latkit::Fit::All);
    let tiles = Tiles::new("base", "tiles/{z}/{x}/{y}.pbf");
    view.set_sources([Source::from(&tiles), Source::from(&place)]).expect("sources");
    // The frame in which the fit places the camera fetches them, with no later frame to ask.
    let fetched = || served.fetched.lock().expect("unpoisoned").clone();
    let start = *view.camera();
    for _ in 0..SETTLE {
        assert_eq!(fetched(), Vec::<String>::new(), "none before the camera is placed");
        step(&gpu, &mut view);
        if *view.camera() != start {
            break;
        }
    }
    let fetched = fetched();
    assert!(!fetched.is_empty() && !fetched.iter().any(|url| url.starts_with("tiles/0/")), "{fetched:?}");
    frame(&gpu, &mut view);
    // As the camera zooms in and out, tiles come and go. A job decodes each tile and shapes its
    // rows, and no frame shapes them again, even when it draws rows an earlier frame loaded.
    let camera = |zoom| Camera::Map { center: [10.0, 10.0], zoom, pitch: 0.0, bearing: 0.0 };
    let fetches = || served.fetched.lock().expect("unpoisoned").len() as u64;
    let (jobs, asked) = (gpu.work().jobs, fetches());
    for zoom in [6.0, 0.0] {
        view.set_camera(camera(zoom));
        frame(&gpu, &mut view);
    }
    assert!(fetches() > asked, "tiles were fetched");
    assert_eq!(gpu.work().jobs - jobs, fetches() - asked, "one job per tile");
    // The globe draws the same shapes, so it decodes only the tiles it fetches, and the water rows
    // stay where they were: nothing fades in again.
    let ids = |view: &View| -> Vec<latkit::Id> {
        let water = Query::of("water").ids_alone();
        view.snapshot("base").and_then(|d| d.query(&water).ok()).expect("the tiles' dataset").table.ids().collect()
    };
    let (before, jobs, asked) = (ids(&view), gpu.work().jobs, fetches());
    let globe = marks(Scene::new(Earth { projection: Projection::Globe, ..earth })).theme(plain_theme());
    view.set_scene(globe.clone());
    frame(&gpu, &mut view);
    assert_eq!(gpu.work().jobs - jobs, fetches() - asked, "the globe decodes only the tiles it fetched");
    assert!(ids(&view).starts_with(&before), "the water rows stay where they were");
    // Another table of the tiles decodes alone, from the bytes held, and the water rows stay.
    let (before, jobs, asked) = (ids(&view), gpu.work().jobs, fetches());
    view.set_scene(globe.draw(Lines::of("base", "water:lines")));
    frame(&gpu, &mut view);
    assert!(fetches() == asked && gpu.work().jobs > jobs, "decoded without fetching again");
    assert_eq!(ids(&view), before, "the water rows stay as they were");
    assert_eq!(errors(&mut view), Vec::new());
}

/// A host serving files by path, recording the requested paths.
struct Files {
    files: BTreeMap<String, Vec<u8>>,
    asked: Mutex<Vec<String>>,
}

/// The host given to the GPU: the files, shared with the test.
struct ServingFiles(Arc<Files>);

impl Host for ServingFiles {
    fn rasterize(&self, _: &TextRun) -> latkit::Result<Raster> {
        Err(latkit::Error::Unsupported("no text in this test host".into()))
    }

    fn fetch(&self, request: &Request) -> Pending<Vec<u8>> {
        self.0.asked.lock().expect("unpoisoned").push(request.url.to_string());
        Pending::ready(self.0.files.get(&*request.url).cloned().ok_or_else(|| latkit::Error::Io("no such file".into())))
    }
}

#[test]
fn tiled_parametric_lines_stay_visible_at_a_coarse_budget() {
    let gpu = gpu();
    gpu.set_budget(latkit::Budget { bytes: Some(8 << 20), ..gpu.budget() });
    let data = Data::new("grid");
    let (rows, frames) = (1024, 2048);
    data.apply(Patch::new().axis("time", "s").replace(Table::new("Bus", Ids::count(rows)))).unwrap();
    let times: Vec<_> = (0..frames).map(f64::from).collect();
    let channel = |coordinate: fn(f64) -> f64| {
        times
            .iter()
            .flat_map(|t| {
                let angle = t * std::f64::consts::TAU / f64::from(frames);
                std::iter::repeat_n(0.8 * coordinate(angle), rows as usize)
            })
            .collect::<Vec<_>>()
    };
    data.apply(Patch::new().append("Bus", &times, [("x", channel(f64::cos)), ("y", channel(f64::sin))])).unwrap();
    let mut files = BTreeMap::new();
    data.snapshot()
        .to_tiles(64, |path, bytes| {
            files.insert(path.to_owned(), bytes.to_vec());
            Ok(())
        })
        .unwrap();
    let files = Arc::new(Files { files, asked: Mutex::default() });
    let served = ServingFiles(files.clone());
    let tiles = Tiles::new("grid", "frames.json").fetch(move |request| served.fetch(request));
    let axis = Axis { hidden: true, grid: false, ..Axis::default() };
    let scene = Scene::new(Plot { x: axis.clone(), y: axis, ahead: true })
        .theme(plain_theme())
        .draw(Lines::of("grid", "Bus").trace((latkit::field("x"), latkit::field("y"))).color(Color::WHITE).width(4.0));
    let mut reference = None;
    for source in [Source::from(&data), tiles.clone().into()] {
        let mut view = View::new(&gpu, scene.clone());
        view.set_camera(Camera::Plot { x: [-1., 1.], y: Some([-1., 1.]), follow: None });
        view.set_sources([source]).unwrap();
        let pixels = common::settle(&gpu, &mut view).pixels();
        // Each quadrant keeps its arc, allowing small differences in tessellation.
        let mut quadrants = [0_i32; 4];
        for y in 0..SIZE {
            for x in 0..SIZE {
                if at(&pixels, x, y)[0] > 128 {
                    quadrants[usize::from(x >= C) + 2 * usize::from(y >= C)] += 1;
                }
            }
        }
        assert!(quadrants.iter().all(|&lit| lit > 100), "missing arc: {quadrants:?}");
        assert!(at(&pixels, C, C)[0] < 128, "unexpected line through the center");
        if let Some(expected) = reference {
            for (lit, original) in quadrants.into_iter().zip::<[i32; 4]>(expected) {
                assert!(
                    (lit - original).abs() < original / 4,
                    "tiled arc covers {lit} pixels, expected about {original}"
                );
            }
        }
        let point = view.screen([0.0, 0.8, 0.0]).unwrap();
        let pick = view.pick(point, 5.0);
        let hits = common::answer(&gpu, &mut view, pick);
        let across = hits.iter().find_map(|hit| hit.sample?.across);
        assert!(across.is_some_and(|x| x.abs() < 0.05), "the arc is picked where it draws: {across:?}");
        if reference.is_some() {
            let before = files.asked.lock().unwrap().len();
            let mut peer = View::new(&gpu, scene.clone());
            peer.set_camera(Camera::Plot { x: [-1., 1.], y: Some([-1., 1.]), follow: None });
            peer.set_sources([tiles.clone()]).unwrap();
            let peer_pixels = common::settle(&gpu, &mut peer).pixels();
            assert!(peer_pixels.iter().any(|pixel| pixel[0] > 128));
            assert_eq!(files.asked.lock().unwrap().len(), before, "a warm view reuses the same tiles");
        }
        reference = Some(quadrants);
        let reported = errors(&mut view);
        assert!(reported.is_empty(), "{reported:?}");
    }
    let asked = files.asked.lock().unwrap();
    assert!(!asked.iter().any(|path| path.split('/').nth(1) == Some("0")), "raw spans requested: {asked:?}");
}

#[test]
fn time_tiles_draw_the_spans_a_plot_window_needs() {
    let gpu = gpu();
    let data = Data::new("signals");
    data.apply(Patch::new().axis("time", "s").set(Table::new("Signal", Ids::count(1)))).expect("valid");
    let times: Vec<f64> = (0..20_000).map(f64::from).collect();
    let values: Vec<f64> = times.iter().map(|t| 0.5 + 0.4 * (t / 50.0).sin()).collect();
    data.apply(Patch::new().append("Signal", &times, [("v", values)])).expect("frames");
    let mut files = BTreeMap::new();
    data.snapshot()
        .to_tiles(256, |path, bytes| {
            files.insert(format!("history/{path}"), bytes.to_vec());
            Ok(())
        })
        .expect("tiles");
    let written = files.len();
    let served = Arc::new(Files { files, asked: Mutex::default() });
    gpu.set_host(ServingFiles(served.clone()));
    let axis = Axis { grid: false, hidden: true, ..Axis::default() };
    let red = Color::rgb(1.0, 0.0, 0.0);
    let scene = Scene::new(Plot { x: axis.clone(), y: axis, ..Plot::default() })
        .theme(plain_theme())
        .draw(Lines::of("signals", "Signal").trace("v").color(red).width(2.0));
    let camera = Camera::Plot { x: [1000.0, 1400.0], y: Some([0.0, 1.0]), follow: None };
    let mut whole = View::new(&gpu, scene.clone());
    whole.set_sources([&data]).expect("a source");
    whole.set_camera(camera);
    let expected = frame(&gpu, &mut whole).pixels();
    let mut tiled = View::new(&gpu, scene);
    tiled.set_sources([Tiles::new("signals", "history/frames.json")]).expect("a source");
    tiled.set_camera(camera);
    let pixels = frame(&gpu, &mut tiled).pixels();
    assert_eq!(errors(&mut tiled), Vec::new());
    let stats = tiled.stats();
    assert_eq!(stats.tiles_loading, 0, "every requested span arrived");
    let differing = pixels.iter().zip(&expected).filter(|(a, b)| !common::close(**a, **b)).count();
    if differing > SIZE as usize {
        let ascii = |p: &[[u8; 4]]| {
            (0..SIZE / 4)
                .map(|y| {
                    (0..SIZE / 2).map(|x| if at(p, x * 2, y * 4)[0] > 100 { '#' } else { '.' }).collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        eprintln!("whole:\n{}\ntiled:\n{}", ascii(&expected), ascii(&pixels));
        eprintln!("asked: {:?}", served.asked.lock().expect("unpoisoned"));
    }
    assert!(differing <= SIZE as usize, "the window draws as the whole history does: {differing} pixels differ");
    assert!(pixels.iter().any(|p| p[0] > 200), "the trace draws");
    let asked = served.asked.lock().expect("unpoisoned").clone();
    assert!(asked.len() * 8 < written, "only the spans the window draws are fetched: {asked:?} of {written}");
}

#[test]
fn joined_recorded_colors_match_memory_across_time_tiles() {
    let gpu = gpu();
    let case = Data::new("case");
    case.apply(Table::new("Bus", vec![19_u64, 7]).field("x", vec![-24., 24.])).unwrap();
    let recorded = Data::new("run");
    recorded.apply(Patch::new().axis("time", "s").set(Table::new("Bus", vec![7_u64, 19]))).unwrap();
    // Irregular timestamps, distinct buses, and the global maximum in the final partial tile.
    let times: Vec<f64> = (0..1001)
        .map(|i| {
            let t = if (12..=33).contains(&i) { 12 } else { i };
            f64::from(t * t) / 1000.0
        })
        .collect();
    let volts: Vec<f64> =
        (0..1001).flat_map(|i| [if i == 1000 { 2.0 } else { 0.4 + f64::from(i % 2) * 0.4 }, 0.15]).collect();
    let base = recorded.snapshot();
    let unused = vec![7.; 2 * times.len()];
    recorded.apply(Patch::new().append("Bus", &times, [("v", volts.clone()), ("unused", unused.clone())])).unwrap();
    let mut files = BTreeMap::new();
    recorded
        .snapshot()
        .to_tiles(8, |path, bytes| {
            files.insert(path.to_owned(), bytes.to_vec());
            Ok(())
        })
        .unwrap();
    let files = Arc::new(Files { files, asked: Mutex::default() });
    gpu.set_host(ServingFiles(files.clone()));
    // The tiles of the files, whose fetches `hold` holds back.
    let (hold, held) = (Arc::new(AtomicBool::new(false)), Held::default());
    let tiles = Tiles::new("run", "frames.json").fetch({
        let (files, hold, held) = (files.clone(), hold.clone(), held.clone());
        move |request: &Request| {
            let answer = ServingFiles(files.clone()).fetch(request);
            if !hold.load(Ordering::Relaxed) {
                return answer;
            }
            let (pending, resolver) = Pending::new();
            held.lock().unwrap().push((resolver, answer.take().and_then(Result::ok)));
            pending
        }
    });
    // A reader of the recording that follows only `v`, the second field to join it.
    let mut writer = latkit::Recording::new(base, Some(8), 1 << 20).unwrap();
    let live = Tiles::live("run", "live.json", (*writer).clone(), "{field}/{level}/{index}.latk".into());
    let first = writer.append(1, Patch::new().append("Bus", &times, [("unused", unused)])).unwrap().encode();
    live.install(1, &first, None).unwrap();
    let batch = writer.append(2, Patch::new().append("Bus", &times, [("v", volts)])).unwrap();
    live.install(2, &batch.encode_fields(Some(&[1]), &[]), None).unwrap();
    let ends = writer.publishable(true);
    writer.publish(2, &ends, true).unwrap();
    live.publish(2, &ends, true).unwrap();
    for history in [false, true] {
        let ramp = latkit::field("v").from_table("run", "Bus").colormap(latkit::Colormap::GRAYS);
        let color = if history { ramp.domain_all() } else { ramp.domain(0.0..=2.0) };
        let scene = Scene::new(common::plane())
            .theme(plain_theme())
            .draw(Vertices::of("case", "Bus").position(latkit::field("x"), 0.).color(color).radius(6.));
        let open = |source| {
            let mut view = View::new(&gpu, scene.clone());
            view.set_sources([Source::from(&case), source]).unwrap();
            view.set_camera(common::camera());
            view
        };
        let mut direct = open(Source::from(&recorded));
        let mut tiled = open(tiles.clone().into());
        let mut projected = open(live.clone().into());
        let pair = |pixels: Vec<[u8; 4]>| [at(&pixels, C - 24, C), at(&pixels, C + 24, C)];
        let colors = |v: &mut View, t: f64| {
            v.set_at(t);
            pair(common::settle(&gpu, v).pixels())
        };
        for t in [times[1000], times[327].midpoint(times[328]), times[29], times[998], times[0]] {
            let expected = colors(&mut direct, t);
            assert_ne!(expected[0], expected[1], "the two buses have distinct voltages");
            assert_eq!(colors(&mut tiled, t), expected, "history {history}, coordinate {t}");
            assert_eq!(colors(&mut projected, t), expected, "projected history {history}, coordinate {t}");
        }
        // A seek to frames the tiles have yet to fetch shows the frames it showed until they land.
        let (shown, far) = (colors(&mut direct, times[0]), times[601 + 200 * usize::from(history)]);
        hold.store(true, Ordering::Relaxed);
        tiled.set_at(far);
        assert_eq!(pair(frame(&gpu, &mut tiled).pixels()), shown, "a seek shows the frames held until its own land");
        assert!(!tiled.complete(), "and the view waits for them");
        hold.store(false, Ordering::Relaxed);
        for (resolver, file) in held.lock().unwrap().drain(..) {
            resolver.resolve(file.ok_or_else(|| latkit::Error::Io("no such file".into())));
        }
        let landed = colors(&mut tiled, far);
        assert_eq!(landed, colors(&mut direct, far), "then its own");
        assert_ne!(landed, shown, "which differ");
        assert_eq!(colors(&mut projected, far), landed, "projected history {history}");
        for view in [&mut tiled, &mut projected] {
            view.set_scene(Scene::new(common::plane()).theme(plain_theme()));
            common::settle(&gpu, view);
            let snapshot = view.snapshot("run").unwrap();
            assert!(snapshot.get("Bus", 7_u64, "v", 0.).is_none(), "the previous selection released its raw pages");
            assert_eq!(snapshot.describe().span, Some([times[0], times[1000]]));
            view.set_scene(scene.clone());
            assert_eq!(common::settle(&gpu, view).pixels(), common::settle(&gpu, &mut direct).pixels());
        }
    }
    fetched_few_raw_tiles_of_v(&files);
}

/// Asserts the views fetched no tile of `unused` and, of `v`, only a few raw ones.
fn fetched_few_raw_tiles_of_v(files: &Files) {
    let asked = files.asked.lock().unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(&files.files["frames.json"]).unwrap();
    let fields = manifest["frames"].as_array().unwrap();
    let prefix = |name| format!("{}/", fields.iter().position(|f| f["field"] == name).unwrap());
    let unused = prefix("unused");
    assert!(!asked.iter().any(|url| url.starts_with(&unused)), "unused fields fetched: {asked:?}");
    let raw_prefix = prefix("v") + "0/";
    let raw = asked.iter().filter(|url| url.starts_with(&raw_prefix)).count();
    assert!(raw < 40, "five seeks per view should not fetch the 126 raw tiles: {raw}");
    assert!(
        asked.iter().filter(|url| url.starts_with(&prefix("v"))).all(|url| url.starts_with(&raw_prefix)),
        "indexed point reads and whole-history colors need only raw cursor tiles: {asked:?}"
    );
}

#[test]
fn time_tiles_draw_the_columns_a_span_reaches_as_it_lands_and_start_over_on_a_new_index() {
    let gpu = gpu();
    let rows = 8_u32;
    let data = Data::new("signals");
    data.apply(Patch::new().axis("time", "s").set(Table::new("Signal", Ids::count(rows)))).expect("valid");
    let record = |frames: std::ops::Range<u32>| {
        let times: Vec<f64> = frames.clone().map(f64::from).collect();
        let wave = |t: u32, row: u32| 0.5 + 0.4 * (f64::from(t * (row + 1)) * 0.013).sin();
        let values: Vec<f64> = frames.flat_map(|t| (0..rows).map(move |row| wave(t, row))).collect();
        data.apply(Patch::new().append("Signal", &times, [("v", values)])).expect("frames");
    };
    let files = Arc::new(Mutex::new(BTreeMap::<String, Vec<u8>>::new()));
    let write = || {
        let mut files = files.lock().expect("unpoisoned");
        data.snapshot()
            .to_tiles(16, |path, bytes| {
                files.insert(path.to_owned(), bytes.to_vec());
                Ok(())
            })
            .expect("tiles");
    };
    record(0..1600);
    write();
    // Every fetch answers at once but the first of a span in the middle of the range, held back.
    let middle = "0/1/6.latk";
    let (served, asked, held) = (files.clone(), Arc::new(Mutex::new(Vec::<String>::new())), Held::default());
    let (asking, holding) = (asked.clone(), held.clone());
    let tiles = Tiles::new("signals", "frames.json").fetch(move |request: &Request| {
        let mut asked = asking.lock().expect("unpoisoned");
        let again = asked.iter().any(|url| *url == middle);
        asked.push(request.url.to_string());
        let file = served.lock().expect("unpoisoned").get(&*request.url).cloned();
        if &*request.url != middle || again {
            return Pending::ready(file.ok_or_else(|| latkit::Error::Io("no such file".into())));
        }
        let (pending, resolver) = Pending::new();
        holding.lock().expect("unpoisoned").push((resolver, file));
        pending
    });
    let axis = Axis { grid: false, hidden: true, ..Axis::default() };
    let scene = Scene::new(Plot { x: axis.clone(), y: axis, ..Plot::default() })
        .theme(plain_theme())
        .draw(Lines::of("signals", "Signal").trace("v"));
    // The range a run's whole duration takes, as the frames fill it.
    let camera = Camera::Plot { x: [0.0, 3000.0], y: Some([0.0, 1.0]), follow: None };
    let open = || {
        let mut view = View::new(&gpu, scene.clone());
        view.set_sources([tiles.clone()]).expect("a source");
        view.set_camera(camera);
        view
    };
    // Renders until settled with `waiting` fetches held back, returning the target and the
    // instances every frame drew.
    let settle = |view: &mut View, waiting: u64| {
        let target = common::Target::new(&gpu);
        let mut drawn = 0;
        for _ in 0..SETTLE {
            target.draw(view);
            drawn += view.stats().instances;
            if !view.needs_render() && view.stats().tiles_loading == waiting {
                return (target, drawn);
            }
        }
        panic!("the view settles within {SETTLE} frames");
    };
    let last = |view: &View| view.snapshot("signals").and_then(|data| data.describe().span).map_or(0.0, |[_, l]| l);
    let mut live = open();
    settle(&mut live, 1);
    assert!((1590.0..1600.0).contains(&last(&live)), "fetched without a host, up to frame {}", last(&live));
    let release: Vec<_> = held.lock().expect("unpoisoned").drain(..).collect();
    assert_eq!(release.len(), 1, "the middle span waits");
    for (resolver, file) in release {
        resolver.resolve(file.ok_or_else(|| latkit::Error::Io("no such file".into())));
    }
    let (_, landed) = settle(&mut live, 0);
    // A span landing within the range draws its own columns, where another value range draws
    // every column.
    live.set_camera(Camera::Plot { x: [0.0, 3000.0], y: Some([0.0, 1.01]), follow: None });
    let (_, whole) = settle(&mut live, 0);
    assert!(landed * 2 < whole, "landed {landed} of {whole}");
    live.set_camera(camera);
    settle(&mut live, 0);
    // An index written again over more frames starts over.
    record(1600..1800);
    write();
    tiles.refresh();
    let pixels = settle(&mut live, 0).0.pixels();
    assert!((1790.0..1800.0).contains(&last(&live)), "the frames the new index lists, up to {}", last(&live));
    let asked = asked.lock().expect("unpoisoned").clone();
    let count = |path: &str| asked.iter().filter(|url| *url == path).count();
    assert_eq!((count("frames.json"), count("base.latk")), (2, 2), "the new index opens anew: {asked:?}");
    let drawn_whole = settle(&mut open(), 0).0.pixels();
    let differ = pixels.iter().zip(&drawn_whole).filter(|(a, b)| a != b).count();
    assert_eq!(differ, 0, "the plot equals one drawn whole");
    assert!(pixels.iter().any(|&p| p != pixels[0]), "the traces draw");
}

/// Fetches held back until released, each with the file it answers.
type Held = Arc<Mutex<Vec<(latkit::Resolver<Vec<u8>>, Option<Vec<u8>>)>>>;

#[test]
fn tiles_at_one_url_fetched_two_ways_draw_their_own_files() {
    let gpu = gpu();
    // Tiles of a history of `frames` frames drawn as dataset `name`, whose fetches `held` holds
    // back, if given.
    let written = |name: &str, frames: u32, held: Option<Held>| {
        let data = Data::new("signals");
        let base = Patch::new().axis("time", "s").set(Table::new("Signal", Ids::count(1)));
        data.apply(base.clone()).expect("valid");
        let times: Vec<f64> = (0..frames).map(f64::from).collect();
        data.apply(Patch::new().append("Signal", &times, [("v", vec![0.5; times.len()])])).expect("frames");
        let mut files = BTreeMap::new();
        data.snapshot()
            .to_tiles(64, |path, bytes| {
                files.insert(path.to_owned(), bytes.to_vec());
                Ok(())
            })
            .expect("tiles");
        // A server may write the base as a patch that names no dataset: views name it.
        files.insert("base.latk".to_owned(), base.to_bytes());
        Tiles::new(name, "frames.json").fetch(move |request: &Request| {
            let file = files.get(&*request.url).cloned();
            let Some(held) = &held else {
                return Pending::ready(file.ok_or_else(|| latkit::Error::Io("no such file".into())));
            };
            let (pending, resolver) = Pending::new();
            held.lock().expect("unpoisoned").push((resolver, file));
            pending
        })
    };
    let scene =
        |name: &str| Scene::new(Plot::default()).theme(plain_theme()).draw(Lines::of(name, "Signal").trace("v"));
    let open = |tiles: Tiles| {
        let mut view = View::new(&gpu, scene("signals"));
        view.set_sources([tiles]).expect("a source");
        view.set_camera(Camera::Plot { x: [0.0, 300.0], y: Some([0.0, 1.0]), follow: None });
        frame(&gpu, &mut view);
        view
    };
    let last =
        |view: &View, name: &str| view.snapshot(name).and_then(|data| data.describe().span).map_or(0.0, |[_, l]| l);
    // Both views draw at once, so they would share one source if tiles were told apart by URL alone.
    let mut long = open(written("signals", 200, None));
    let short = open(written("signals", 40, None));
    assert_eq!(long.snapshot("signals").unwrap().get("Signal", 0_u64, "v", 37.0), Some(latkit::Value::Number(0.5)));
    let [long_last, short_last] = [&long, &short].map(|view| last(view, "signals"));
    assert!((190.0..200.0).contains(&long_last), "the long history, up to {long_last}");
    assert!((30.0..40.0).contains(&short_last), "the short history, up to {short_last}");
    // A scene drawing other tiles, set before them: both load while the view goes on drawing
    // the old ones, and swap in together once the tiles can draw.
    let drawn = frame(&gpu, &mut long).pixels();
    let held = Held::default();
    let later = written("later", 100, Some(held.clone()));
    long.set_scene(scene("later"));
    long.set_sources([later.clone()]).expect("a source");
    assert!(matches!(long.sources(), [Source::Tiles(tiles)] if *tiles == later), "the sources given");
    for _ in 0..3 {
        let release: Vec<_> = held.lock().expect("unpoisoned").drain(..).collect();
        assert_eq!(frame(&gpu, &mut long).pixels(), drawn, "the old tiles draw meanwhile");
        assert!((190.0..200.0).contains(&last(&long, "signals")), "the long history, up to {}", last(&long, "signals"));
        for (resolver, file) in release {
            resolver.resolve(file.ok_or_else(|| latkit::Error::Io("no such file".into())));
        }
    }
    for _ in 0..SETTLE {
        if long.complete() {
            break;
        }
        for (resolver, file) in held.lock().expect("unpoisoned").drain(..) {
            resolver.resolve(file.ok_or_else(|| latkit::Error::Io("no such file".into())));
        }
        frame(&gpu, &mut long);
    }
    assert!(long.complete(), "the later tiles land, waiting on {}", long.waiting());
    assert!((90.0..100.0).contains(&last(&long, "later")), "the later history, up to {}", last(&long, "later"));
    assert!(long.snapshot("signals").is_none(), "the old tiles go with the swap");
    assert_eq!(errors(&mut long), Vec::new());
}

#[test]
fn geojson_draws_as_lines_and_vertices_on_the_globe() {
    let gpu = gpu();
    let bytes = br#"{"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {"name": "border"},
         "geometry": {"type": "LineString", "coordinates": [[-60, 0], [60, 0]]}},
        {"type": "Feature", "properties": {"name": "center"},
         "geometry": {"type": "Point", "coordinates": [0, 30]}}]}"#;
    let data =
        pollster::block_on(Data::read(bytes, Reading { name: Some("map"), ..Reading::default() })).expect("GeoJSON");
    let earth = Earth { grid: latkit::Grid::Off, ..Earth::default().projection(Projection::Globe) };
    let red = Color::hex("#ff0000").expect("hex");
    let scene = Scene::new(earth)
        .draw(Lines::of("map", "lines").width(3.0).color(red))
        .draw(Vertices::of("map", "points").radius(6.0).color(red))
        .theme(plain_theme());
    let mut view = View::new(&gpu, scene);
    view.set_camera(Camera::Map { center: [0.0, 0.0], zoom: 0.5, pitch: 0.0, bearing: 0.0 });
    view.set_sources([&data]).expect("a source");
    let pixels = frame(&gpu, &mut view).pixels();
    assert!(at(&pixels, C, C)[0] > 150, "the long line bends over the globe through its middle");
    let dot = view.screen([0.0, 30.0, 0.0]).expect("in view");
    assert!(at(&pixels, dot[0] as u32, dot[1] as u32)[0] > 150, "the point");
    assert_eq!(errors(&mut view), Vec::new());
}
