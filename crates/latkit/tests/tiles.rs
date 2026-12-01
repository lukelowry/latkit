//! Tiles: the vector tiles the camera needs and the time tiles a plot window needs are fetched
//! from the host once for all views, decoded, and drawn as a dataset in each view. GeoJSON reads
//! as data.

#![cfg(feature = "gpu")]

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use common::{SETTLE, SIZE, at, errors, failures, frame, gpu, plain_theme, step};
use latkit::Tiles;
use latkit::host::{Host, Raster, Request, TextRun};
use latkit::{
    Areas, Axis, Camera, Color, Data, Earth, Ids, Lines, Patch, Pending, Plot, Projection, Query, Reading, Scene,
    Source, Table, Vertices, View,
};

const C: u32 = SIZE / 2;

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
    let Some(gpu) = gpu() else { return };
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
    let Some(gpu) = gpu() else { return };
    let served = Arc::new(Served::default());
    gpu.set_host(Serving(served.clone()));
    let earth = Earth { grid: latkit::Grid::Off, ..Earth::default() };
    let scene = Scene::new(earth)
        .draw(Areas::of("base", "water").color(Color::hex("#ff0000").expect("hex")))
        .theme(plain_theme());
    let camera = Camera::Map { center: [0.0, 0.0, 0.0], zoom: 2.0, pitch: 0.0, bearing: 0.0 };
    let tiles = Tiles::new("base", "tiles/{z}/{x}/{y}.pbf");
    let mut view = View::new(&gpu, scene.clone());
    view.set_camera(camera);
    view.set_sources([&tiles]).expect("a source");
    let pixels = frame(&gpu, &mut view);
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
    view.set_camera(Camera::Map { center: [10.0, 10.0, 0.0], zoom: 6.0, pitch: 0.0, bearing: 0.0 });
    let mut loading = false;
    for _ in 0..SETTLE {
        step(&gpu, &mut view);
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
    gpu.set_budget(latkit::Budget { tiles: 0, ..gpu.budget() });
    frame(&gpu, &mut view);
    view.set_sources([&tiles]).expect("a source");
    frame(&gpu, &mut view);
    assert!(view.stats().tiles > 0 && fetches() > asked, "fetched again after the budget dropped them");
    assert_eq!(errors(&mut view), Vec::new());
}

#[test]
fn tiles_arrive_shaped_by_the_jobs_that_decode_them() {
    let Some(gpu) = gpu() else { return };
    let served = Arc::new(Served { dense: true, ..Served::default() });
    gpu.set_host(Serving(served.clone()));
    let earth = Earth { grid: latkit::Grid::Off, ..Earth::default() };
    let scene = Scene::new(earth).draw(Areas::of("base", "water")).theme(plain_theme());
    let mut view = View::new(&gpu, scene);
    let camera = |zoom| Camera::Map { center: [10.0, 10.0, 0.0], zoom, pitch: 0.0, bearing: 0.0 };
    view.set_camera(camera(2.0));
    view.set_sources([&Tiles::new("base", "tiles/{z}/{x}/{y}.pbf")]).expect("a source");
    frame(&gpu, &mut view);
    // As the camera zooms in and out, tiles come and go. A job decodes each tile and shapes its
    // rows, and no frame shapes them again, even when it draws rows an earlier frame loaded.
    let fetches = || served.fetched.lock().expect("unpoisoned").len() as u64;
    let (jobs, asked) = (gpu.work().jobs, fetches());
    for zoom in [6.0, 0.0] {
        view.set_camera(camera(zoom));
        frame(&gpu, &mut view);
    }
    assert!(fetches() > asked, "tiles were fetched");
    assert_eq!(gpu.work().jobs - jobs, fetches() - asked, "one job per tile");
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
fn time_tiles_draw_the_spans_a_plot_window_needs() {
    let Some(gpu) = gpu() else { return };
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
    let expected = frame(&gpu, &mut whole);
    let mut tiled = View::new(&gpu, scene);
    tiled.set_sources([Tiles::new("signals", "history/frames.json")]).expect("a source");
    tiled.set_camera(camera);
    let pixels = frame(&gpu, &mut tiled);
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
fn time_tiles_the_app_fetches_refresh_as_frames_are_recorded() {
    let Some(gpu) = gpu() else { return };
    let data = Data::new("signals");
    data.apply(Patch::new().axis("time", "s").set(Table::new("Signal", Ids::count(1)))).expect("valid");
    let record = |frames: std::ops::Range<u32>| {
        let times: Vec<f64> = frames.map(f64::from).collect();
        data.apply(Patch::new().append("Signal", &times, [("v", vec![0.5; times.len()])])).expect("frames");
    };
    let files = Arc::new(Mutex::new(BTreeMap::<String, Vec<u8>>::new()));
    let write = || {
        let mut files = files.lock().expect("unpoisoned");
        data.snapshot()
            .to_tiles(64, |path, bytes| {
                files.insert(path.to_owned(), bytes.to_vec());
                Ok(())
            })
            .expect("tiles");
    };
    record(0..100);
    write();
    let served = files.clone();
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let asking = asked.clone();
    let tiles = Tiles::new("signals", "frames.json").fetch(move |request: &Request| {
        asking.lock().expect("unpoisoned").push(request.url.to_string());
        let file = served.lock().expect("unpoisoned").get(&*request.url).cloned();
        Pending::ready(file.ok_or_else(|| latkit::Error::Io("no such file".into())))
    });
    let scene = Scene::new(Plot::default()).theme(plain_theme()).draw(Lines::of("signals", "Signal").trace("v"));
    let mut view = View::new(&gpu, scene);
    view.set_sources([tiles.clone()]).expect("a source");
    view.set_camera(Camera::Plot { x: [0.0, 300.0], y: Some([0.0, 1.0]), follow: None });
    let mut last = || {
        frame(&gpu, &mut view);
        view.snapshot("signals").and_then(|data| data.describe().span).map_or(0.0, |[_, last]| last)
    };
    let before = last();
    assert!((90.0..100.0).contains(&before), "fetched without a host, up to frame {before}");
    record(100..250);
    write();
    tiles.refresh();
    let after = last();
    assert!((240.0..250.0).contains(&after), "the frames the refreshed index lists, up to {after}");
    let asked = asked.lock().expect("unpoisoned").clone();
    let count = |path: &str| asked.iter().filter(|url| *url == path).count();
    assert_eq!((count("frames.json"), count("base.latk")), (2, 1), "a refresh keeps the base: {asked:?}");
}

/// Fetches held back until released, each with the file it answers.
type Held = Arc<Mutex<Vec<(latkit::Resolver<Vec<u8>>, Option<Vec<u8>>)>>>;

#[test]
fn tiles_at_one_url_fetched_two_ways_draw_their_own_files() {
    let Some(gpu) = gpu() else { return };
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
    let [long_last, short_last] = [&long, &short].map(|view| last(view, "signals"));
    assert!((190.0..200.0).contains(&long_last), "the long history, up to {long_last}");
    assert!((30.0..40.0).contains(&short_last), "the short history, up to {short_last}");
    // A scene drawing other tiles, set before them: both load while the view goes on drawing
    // the old ones, and swap in together once the tiles can draw.
    let drawn = frame(&gpu, &mut long);
    let held = Held::default();
    let later = written("later", 100, Some(held.clone()));
    long.set_scene(scene("later"));
    long.set_sources([later.clone()]).expect("a source");
    assert!(matches!(long.sources(), [Source::Tiles(tiles)] if *tiles == later), "the sources given");
    for _ in 0..3 {
        let release: Vec<_> = held.lock().expect("unpoisoned").drain(..).collect();
        assert_eq!(frame(&gpu, &mut long), drawn, "the old tiles draw meanwhile");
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
    let Some(gpu) = gpu() else { return };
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
    view.set_camera(Camera::Map { center: [0.0, 0.0, 0.0], zoom: 0.5, pitch: 0.0, bearing: 0.0 });
    view.set_sources([&data]).expect("a source");
    let pixels = frame(&gpu, &mut view);
    assert!(at(&pixels, C, C)[0] > 150, "the long line bends over the globe through its middle");
    let dot = view.screen([0.0, 30.0, 0.0]).expect("in view");
    assert!(at(&pixels, dot[0] as u32, dot[1] as u32)[0] > 150, "the point");
    assert_eq!(errors(&mut view), Vec::new());
}
