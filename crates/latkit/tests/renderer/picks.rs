//! Queries answered from what the frame drew: every row near a point, nearest first, the rows in a
//! Shift-drag box, a row's screen position, and the sample a traced line passes through.

use crate::common::{self, SIZE, answer, camera, errors, frame, gpu, plain_theme, plane, step};
use latkit::{
    Areas, Axis, Button, Camera, Controls, Data, Device, Edges, Event, Ids, Input, Lines, Modifiers, Patch, Plot,
    Scene, Table, Vertices, View, field,
};

fn graph() -> Data {
    let data = Data::new("graph");
    data.apply(
        Patch::new()
            .set(
                Table::new("Node", vec![1_u64, 2, 3])
                    .field("x", vec![0.0, 10.0, -40.0])
                    .field("y", vec![0.0, 0.0, 30.0]),
            )
            .set(Table::new("Link", Ids::count(1)).reference("from", "Node", vec![1_u64]).reference(
                "to",
                "Node",
                vec![3_u64],
            )),
    )
    .expect("valid");
    data
}

fn view(gpu: &latkit::Gpu, controls: Controls) -> View {
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .controls(controls)
        .draw(Edges::of("graph", "Link").ends("from", "to").width(3.0))
        .draw(Vertices::of("graph", "Node").position(field("x"), field("y")).radius(4.0));
    let mut view = View::new(gpu, scene);
    view.set_camera(camera());
    view.set_sources([graph()]).expect("a source");
    frame(gpu, &mut view);
    view
}

#[test]
fn picks_list_every_row_in_reach_nearest_first() {
    let gpu = gpu();
    let mut view = view(&gpu, Controls::default());
    let c = SIZE as f32 / 2.0;
    let pending = view.pick([c + 3.0, c], 12.0);
    let hits = answer(&gpu, &mut view, pending);
    let ids: Vec<String> = hits.iter().map(|h| format!("{}{}", h.row.table, h.row.id)).collect();
    assert_eq!(ids.first().map(String::as_str), Some("Node1"), "{ids:?}");
    assert!(ids.contains(&"Node2".to_owned()) && ids.contains(&"Link0".to_owned()), "{ids:?}");
    assert!(!ids.contains(&"Node3".to_owned()), "out of reach: {ids:?}");
    assert!(hits.windows(2).all(|w| w[0].distance <= w[1].distance), "nearest first");
    assert!((hits[0].position[0]).abs() < 1.0, "where it lies: {:?}", hits[0].position);
    assert_eq!(errors(&mut view), Vec::new());
}

#[test]
fn picks_grow_past_the_first_answer_and_clear_sparse_and_empty_results() {
    let gpu = gpu();
    let data = Data::new("points");
    let count = 2053_usize;
    data.apply(Table::new("Node", Ids::count(count as u32)).field("x", vec![0.0; count]).field("y", vec![0.0; count]))
        .expect("valid");
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .draw(Vertices::of("points", "Node").position(field("x"), field("y")).radius(4.0));
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("source");
    frame(&gpu, &mut view);
    let center = [SIZE as f32 / 2.0; 2];
    let pending = view.pick(center, 6.0);
    let hits = answer(&gpu, &mut view, pending);
    assert_eq!(hits.len(), count, "an answer larger than the first reservation is complete");
    assert!(hits.iter().all(|hit| hit.distance == 0.0 && hit.point == center));
    let ids: std::collections::HashSet<_> = hits.iter().map(|hit| hit.row.clone()).collect();
    assert_eq!(ids.len(), count, "every hit names a distinct row");
    let mut x = vec![1000.0; count];
    for i in [0, 1024, count - 1] {
        x[i] = 0.0;
    }
    data.apply(Table::new("Node", Ids::count(count as u32)).field("x", x)).expect("move");
    frame(&gpu, &mut view);
    let pending = view.pick(center, 6.0);
    let hits = answer(&gpu, &mut view, pending);
    assert_eq!(hits.len(), 3, "sparse ranks across the prefix scan");
    let pending = view.pick([0.0, 0.0], 1.0);
    assert!(answer(&gpu, &mut view, pending).is_empty(), "no stale hit survives an empty answer");
    assert_eq!(errors(&mut view), Vec::new());
}

#[test]
fn a_hit_reports_the_row_and_position_from_its_frame() {
    let gpu = gpu();
    let mut view = view(&gpu, Controls::default());
    let c = SIZE as f32 / 2.0;
    let pending = view.pick([c, c], 6.0);
    // The answering frame draws node 1 at the center. Before its answer arrives, the nodes are
    // reordered and the camera moves away.
    step(&gpu, &mut view);
    let data = graph();
    let reordered =
        Table::new("Node", vec![3_u64, 2, 1]).field("x", vec![-40.0, 10.0, 0.0]).field("y", vec![30.0, 0.0, 0.0]);
    data.apply(Patch::new().replace(reordered)).expect("valid");
    view.set_sources([&data]).expect("a source");
    view.set_camera(Camera::Map { center: [500.0, 0.0], zoom: 0.0, pitch: 0.0, bearing: 0.0 });
    let hits = answer(&gpu, &mut view, pending);
    let first = hits.first().expect("a hit");
    assert_eq!(first.row, latkit::Row::new("graph", "Node", 1_u64), "{hits:?}");
    assert!(first.position[0].abs() < 1.0, "where its frame drew it: {:?}", first.position);
    assert_eq!(errors(&mut view), Vec::new());
}

#[test]
fn every_hit_of_geodesic_edges_lies_in_reach() {
    let gpu = gpu();
    // A lattice on the globe. Geodesic edges draw through a segment list, which holds fewer
    // segments than the query's list is sized for.
    let side = 24_usize;
    let (mut lon, mut lat, mut from, mut to) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for i in 0..side * side {
        lon.push(-170.0 + 340.0 * (i % side) as f64 / (side - 1) as f64);
        lat.push(-75.0 + 150.0 * (i / side) as f64 / (side - 1) as f64);
        if i % side < side - 1 {
            from.push(i as u64);
            to.push(i as u64 + 1);
        }
        if i + side < side * side {
            from.push(i as u64);
            to.push((i + side) as u64);
        }
    }
    let data = Data::new("grid");
    let lines = from.len();
    data.apply(
        Patch::new().set(Table::new("Bus", Ids::count((side * side) as u32)).field("lon", lon).field("lat", lat)).set(
            Table::new("Line", Ids::count(lines as u32)).reference("from", "Bus", from).reference("to", "Bus", to),
        ),
    )
    .expect("valid");
    let earth =
        latkit::Earth { grid: latkit::Grid::Off, ..latkit::Earth::default().projection(latkit::Projection::Globe) };
    let scene = Scene::new(earth)
        .theme(plain_theme())
        .draw(Edges::of("grid", "Line").ends("from", "to"))
        .draw(Vertices::of("grid", "Bus").position(field("lon"), field("lat")));
    let mut view = View::new(&gpu, scene);
    view.set_sources([&data]).expect("a source");
    view.fit(latkit::Fit::All);
    frame(&gpu, &mut view);
    let c = SIZE as f32 / 2.0;
    // A wide pick leaves its counts in the lists buffer. A later narrow pick must not add to them.
    for radius in [40.0, 4.0] {
        let pending = view.pick([c, c], radius);
        let hits = answer(&gpu, &mut view, pending);
        assert!(!hits.is_empty(), "the middle of the lattice is in reach");
        for hit in &hits {
            // A vertex is within the radius at its outline, but its point is its center, a marker
            // radius further.
            let reach = (hit.point[0] - c).hypot(hit.point[1] - c);
            let what = format!("{} {} at {:?}, {reach} away", hit.row.table, hit.row.id, hit.point);
            assert!(hit.distance <= radius && reach <= radius + 8.0, "{what}");
        }
    }
}

#[test]
fn locate_finds_a_row_on_screen() {
    let gpu = gpu();
    let mut view = view(&gpu, Controls::default());
    let pending = view.screen_of(&latkit::Row::new("graph", "Node", 3_u64));
    let point = answer(&gpu, &mut view, pending).expect("in view");
    let c = SIZE as f32 / 2.0;
    assert!((point[0] - (c - 40.0)).abs() < 0.5 && (point[1] - (c - 30.0)).abs() < 0.5, "{point:?}");
    let pending = view.screen_of(&latkit::Row::new("graph", "Node", 99_u64));
    assert_eq!(answer(&gpu, &mut view, pending), None, "no such row");
}

#[test]
fn a_bent_parallel_edges_pick_and_anchor_use_its_unjoined_centerline() {
    let gpu = gpu();
    let data = Data::new("grid");
    let bends = vec![vec![[20.0, 0.0]]; 2];
    data.apply(
        Patch::new()
            .set(Table::new("Bus", vec![1_u64, 2]).field("x", vec![-40.0, 20.0]).field("y", vec![0.0, 40.0]))
            .set(
                Table::new("Line", vec![71_u64, 42])
                    .reference("from", "Bus", vec![1_u64; 2])
                    .reference("to", "Bus", vec![2_u64; 2])
                    .field("bends", bends),
            ),
    )
    .unwrap();
    let parallel = latkit::Parallel { gap: 6.0.into(), converge: latkit::Converge::Straight };
    let theme =
        latkit::Theme { edge: latkit::EdgeTheme { parallel: Some(parallel), ..plain_theme().edge }, ..plain_theme() };
    let scene = Scene::new(plane())
        .theme(theme)
        .draw(Edges::of("grid", "Line").ends("from", "to").bends("bends").width(2.0))
        .draw(Vertices::of("grid", "Bus").position(field("x"), field("y")).radius(1.0));
    let make = |zoom| {
        let mut view = View::new(&gpu, scene.clone());
        view.set_sources([&data]).unwrap();
        view.set_camera(Camera::Map { center: [0.0; 2], zoom, pitch: 0.0, bearing: 0.0 });
        view
    };
    let (mut near, mut far) = (make(0.0), make(-1.0));
    let center = SIZE as f32 / 2.0;
    for id in [42_u64, 71] {
        let row = latkit::Row::new("grid", "Line", id);
        for (view, scale) in [(&mut near, 1.0), (&mut far, 0.5)] {
            frame(&gpu, view);
            let ask = view.screen_of(&row);
            let at = answer(&gpu, view, ask).expect("edge anchor");
            // The representative segment is vertical. Its unjoined endpoint stays at the
            // bend's y, independently of the miter that connects the two painted segments.
            assert!((at[1] - (center - scale * 20.0)).abs() < 0.25, "{row:?} at {at:?}");
            assert!(((at[0] - (center + scale * 20.0)).abs() - 4.0).abs() < 0.25, "{at:?}");
            let ask = view.pick(at, 0.5);
            let hits = answer(&gpu, view, ask);
            assert_eq!(hits.first().map(|hit| &hit.row), Some(&row));
            assert_eq!(errors(view), Vec::new());
        }
    }
}

#[test]
fn hidden_rows_have_no_screen_position() {
    let gpu = gpu();
    let data = graph();
    let links = Table::new("Link", vec![0_u64, 1])
        .reference("from", "Node", vec![1_u64, 1])
        .reference("to", "Node", vec![3_u64, 2])
        .field("on", vec![false, true]);
    let square = vec![vec![[-20.0, 0.0], [0.0, 0.0], [0.0, 20.0], [-20.0, 20.0], [-20.0, 0.0]]];
    let areas = Table::new("Area", vec![0_u64, 1])
        .field("geometry", vec![square.clone(), square])
        .field("on", vec![false, true]);
    data.apply(Patch::new().replace(links).set(areas)).expect("valid");
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .draw(Areas::of("graph", "Area").visible(field("on")))
        .draw(Edges::of("graph", "Link").ends("from", "to").width(3.0).visible(field("on")))
        .draw(Vertices::of("graph", "Node").position(field("x"), field("y")).radius(4.0));
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    frame(&gpu, &mut view);
    let mut screen_of = |table: &str, id: u64| {
        let pending = view.screen_of(&latkit::Row::new("graph", table, id));
        answer(&gpu, &mut view, pending)
    };
    let c = SIZE as f32 / 2.0;
    let link = screen_of("Link", 1).expect("a shown edge");
    assert!((link[0] - (c + 5.0)).abs() < 1.0 && (link[1] - c).abs() < 1.0, "the edge's middle: {link:?}");
    assert_eq!(screen_of("Link", 0), None, "a hidden edge");
    let area = screen_of("Area", 1).expect("a shown area");
    assert!((area[0] - (c - 10.0)).abs() < 1.0 && (area[1] - (c - 10.0)).abs() < 1.0, "the interior anchor: {area:?}");
    assert_eq!(screen_of("Area", 0), None, "a hidden area");
}

#[test]
fn a_shift_drag_selects_the_rows_in_its_box() {
    let gpu = gpu();
    let gestures = latkit::Gestures::default().with("shift+primary", latkit::Action::Box).expect("an input");
    let mut view = view(&gpu, Controls { gestures, ..Controls::default() });
    let c = SIZE as f32 / 2.0;
    let (shift, device) = (Modifiers { shift: true, ..Modifiers::default() }, Device::Mouse);
    let down = Input::Down { pointer: 1, point: [c - 5.0, c - 5.0], button: Button::Primary, modifiers: shift, device };
    view.input(&down, common::now());
    view.input(&Input::Move { pointer: 1, point: [c + 15.0, c + 5.0], modifiers: shift, device }, common::now());
    view.input(&Input::Up { pointer: 1, point: [c + 15.0, c + 5.0], modifiers: shift }, common::now());
    frame(&gpu, &mut view);
    let selected: Vec<Vec<latkit::Rows>> = view
        .events()
        .filter_map(|e| if let Event::Selection { rows, trigger: Some(_) } = e { Some(rows) } else { None })
        .collect();
    let rows = selected.last().expect("a selection");
    let mut ids: Vec<String> =
        rows.iter().flat_map(latkit::Rows::rows).map(|r| format!("{}{}", r.table, r.id)).collect();
    ids.sort();
    assert_eq!(ids, ["Link0", "Node1", "Node2"]);
    assert_eq!(view.camera(), &camera(), "the box does not turn or pan");
}

#[test]
fn picking_a_trace_returns_its_sample() {
    let gpu = gpu();
    let data = Data::new("signals");
    data.apply(Table::new("Signal", Ids::count(1))).expect("valid");
    for t in 0..=10 {
        data.apply(Patch::new().append("Signal", [f64::from(t)], [("v", vec![f64::from(t) / 10.0])])).expect("frame");
    }
    let axis = Axis { hidden: true, grid: false, ..Axis::default() };
    let scene = Scene::new(Plot { x: axis.clone(), y: axis, ..Plot::default() })
        .theme(plain_theme())
        .draw(Lines::of("signals", "Signal").trace("v").width(3.0));
    let mut view = View::new(&gpu, scene);
    view.set_camera(Camera::Plot { x: [0.0, 10.0], y: Some([0.0, 1.0]), follow: None });
    view.set_sources([&data]).expect("a source");
    frame(&gpu, &mut view);
    // A quarter of the way from frame 7 to frame 8.
    let at = view.screen([7.25, 0.725, 0.0]).expect("on the plot");
    let pending = view.pick(at, 6.0);
    let hits = answer(&gpu, &mut view, pending);
    let sample = hits.first().and_then(|h| h.sample).expect("a sample");
    assert_eq!((sample.frame, sample.across), (7, None), "the nearer frame: {sample:?}");
    assert!((sample.at - 7.25).abs() < 1e-3 && (sample.value - 0.725).abs() < 1e-4, "at the hit: {sample:?}");
}

#[test]
fn a_line_of_x_and_y_draws_once_both_land_and_its_hits_return_the_sample_drawn_there() {
    let gpu = gpu();
    // A phasor's quarter turn, far from where its coordinates lie along the axis, then its real
    // part against time running up the plot. Its imaginary part lands first.
    let data = Data::new("grid");
    data.apply(Table::new("Bus", Ids::count(1))).expect("valid");
    let point = |t: f64| {
        let angle = t * std::f64::consts::FRAC_PI_2 / 16.0;
        [0.8 * angle.cos(), 0.8 * angle.sin()]
    };
    let land = |name: &str, side: usize| {
        for t in 0..=16 {
            let value = point(f64::from(t))[side];
            data.apply(Patch::new().append("Bus", [f64::from(t)], [(name, vec![value])])).expect("frame");
        }
    };
    land("vi", 1);
    let axis = Axis { hidden: true, grid: false, ..Axis::default() };
    let scene = |y: latkit::Expr| {
        Scene::new(Plot { x: axis.clone(), y: axis.clone(), ..Plot::default() })
            .theme(plain_theme())
            .draw(Lines::of("grid", "Bus").trace((field("vr"), y)).width(3.0))
    };
    let mut view = View::new(&gpu, scene(field("vi")));
    view.set_camera(Camera::Plot { x: [-1.0, 1.0], y: Some([-1.0, 1.0]), follow: None });
    view.set_sources([&data]).expect("a source");
    let pixels = frame(&gpu, &mut view).pixels();
    assert!(pixels.iter().all(|p| *p == pixels[0]), "nothing draws before its x lands");
    land("vr", 0);
    frame(&gpu, &mut view);
    // Seven tenths of the way from frame 7 to frame 8, on the chord the line draws between them.
    let [a, b] = [point(7.0), point(8.0)];
    let [x, y] = [0, 1].map(|k| a[k] + (b[k] - a[k]) * 0.7);
    let pending = view.pick(view.screen([x, y, 0.0]).expect("on the plot"), 4.0);
    let hits = answer(&gpu, &mut view, pending);
    let sample = hits.first().and_then(|h| h.sample).expect("a sample");
    assert_eq!(sample.frame, 8, "the nearer frame: {sample:?}");
    assert!((sample.at - 7.7).abs() < 1e-3, "the coordinate at the hit: {sample:?}");
    assert!((sample.value - y).abs() < 1e-4 && sample.across.is_some_and(|v| (v - x).abs() < 1e-4), "{sample:?}");
    // A hover there gives the same sample.
    let pointer = view.screen([x, y, 0.0]).expect("on the plot");
    view.input(
        &Input::Move { pointer: 1, point: pointer, modifiers: Modifiers::default(), device: Device::Mouse },
        common::now(),
    );
    for _ in 0..30 {
        step(&gpu, &mut view);
    }
    let hovered = view.events().find_map(|e| match e {
        Event::Hovered { hit: Some(hit), .. } => hit.sample,
        _ => None,
    });
    assert!(hovered.is_some_and(|s| s.across.is_some_and(|v| (v - x).abs() < 1e-4)), "{hovered:?}");
    view.set_scene(scene(latkit::coordinate() * 0.05));
    frame(&gpu, &mut view);
    let pending = view.pick(view.screen([x, 7.7 * 0.05, 0.0]).expect("on the plot"), 4.0);
    let sample = answer(&gpu, &mut view, pending).first().and_then(|h| h.sample).expect("a sample");
    assert!((sample.at - 7.7).abs() < 1e-3 && (sample.value - 0.385).abs() < 1e-4, "time up the plot: {sample:?}");
    assert!(sample.across.is_some_and(|v| (v - x).abs() < 1e-4), "{sample:?}");
}

#[test]
fn picking_where_a_line_of_x_and_y_crosses_itself_returns_the_branch_hit() {
    let gpu = gpu();
    // Up one diagonal over frames 0 and 1, across, then down the other over frames 2 and 3.
    let data = Data::new("grid");
    data.apply(Table::new("Bus", Ids::count(1))).expect("valid");
    for (t, [vr, vi]) in [[-0.5, -0.5], [0.5, 0.5], [0.5, -0.5], [-0.5, 0.5]].into_iter().enumerate() {
        data.apply(Patch::new().append("Bus", [t as f64], [("vr", [vr]), ("vi", [vi])])).expect("frame");
    }
    let axis = Axis { hidden: true, grid: false, ..Axis::default() };
    let scene = Scene::new(Plot { x: axis.clone(), y: axis, ..Plot::default() })
        .theme(plain_theme())
        .draw(Lines::of("grid", "Bus").trace((field("vr"), field("vi"))).width(3.0));
    let mut view = View::new(&gpu, scene);
    view.set_camera(Camera::Plot { x: [-1.0, 1.0], y: Some([-1.0, 1.0]), follow: None });
    view.set_sources([&data]).expect("a source");
    frame(&gpu, &mut view);
    let mut at = |x: f64, y: f64| {
        let pending = view.pick(view.screen([x, y, 0.0]).expect("on the plot"), 4.0);
        answer(&gpu, &mut view, pending).first().and_then(|h| h.sample).map(|s| (s.frame, s.at))
    };
    let (frame_up, up) = at(0.1, 0.1).expect("the rising branch");
    assert!(frame_up == 1 && (up - 0.6).abs() < 1e-3, "{frame_up} {up}");
    let (frame_down, down) = at(0.1, -0.1).expect("the falling branch");
    assert!(frame_down == 2 && (down - 2.4).abs() < 1e-3, "{frame_down} {down}");
}

#[test]
fn a_trace_draws_each_row_at_its_own_scale_and_offset() {
    let gpu = gpu();
    let data = Data::new("signals");
    let rows = |base: f64| Table::new("Signal", Ids::count(2)).field("base", vec![base, 20.0]);
    data.apply(rows(0.0).field("gain", vec![1.0, -1.0]).field("tint", vec![0.0, 1.0])).expect("valid");
    for t in 0..=10 {
        data.apply(Patch::new().append("Signal", [f64::from(t)], [("v", vec![f64::from(t); 2])])).expect("frame");
    }
    // Both rows hold the same frames. The first draws them as they are, from 0 up to 10, and the
    // second their change from 20, turned over: from 20 down to 10. The scene eases their colors.
    let axis = Axis { hidden: true, grid: false, ..Axis::default() };
    let tint = field("tint").colormap(latkit::Colormap::GRAYS).domain(0.0..=1.0);
    let scene = |trace: latkit::Expr| {
        Scene::new(Plot { x: axis.clone(), y: axis.clone(), ..Plot::default() })
            .theme(plain_theme())
            .draw(Lines::of("signals", "Signal").trace(trace).width(3.0).color(tint.clone()))
    };
    let mut view = View::new(&gpu, scene((field("v") - field("base")) * field("gain")));
    view.set_camera(Camera::Plot { x: [0.0, 10.0], y: None, follow: None });
    view.set_sources([&data]).expect("a source");
    frame(&gpu, &mut view);
    // The value range shown: the values at the bottom and top of where marks draw.
    let shown = |view: &View| {
        let [x, y, w, h] = view.area();
        [y + h, y].map(|y| view.position([x + 0.5 * w, y]).expect("a position")[1])
    };
    let [lo, hi] = shown(&view);
    assert!(lo < 0.0 && lo > -6.0 && hi > 20.0 && hi < 26.0, "fits both: {lo}..{hi}");
    let drawn = |view: &mut View, value: f64| {
        let at = view.screen([7.0, value, 0.0]).expect("on the plot");
        let pending = view.pick(at, 4.0);
        let hits = answer(&gpu, view, pending);
        hits.first().map(|hit| (hit.row.id.clone(), hit.sample.expect("a sample")))
    };
    for (row, value) in [(0_u64, 7.0), (1, 13.0)] {
        let (id, sample) = drawn(&mut view, value).expect("a row drawn there");
        assert_eq!((id, sample.frame), (row.into(), 7));
        assert!((sample.value - value).abs() < 1e-6, "the value drawn: {sample:?}");
    }
    // Another offset moves the first row's trace by five, though it holds the frames it did.
    data.apply(Patch::new().set(rows(-5.0))).expect("valid");
    frame(&gpu, &mut view);
    assert_eq!(drawn(&mut view, 7.0), None, "nothing where it drew");
    let (id, sample) = drawn(&mut view, 12.0).expect("the row, five higher");
    assert!(id == 0_u64.into() && (sample.value - 12.0).abs() < 1e-6, "{id:?} {sample:?}");
    // A scale and an offset change at once, as samples do, and the value range with them: for an
    // offset that takes the trace out of it while its color eases, and for a scene that scales
    // each row another way.
    data.apply(Patch::new().set(rows(-100.0).field("tint", vec![1.0, 0.0]))).expect("valid");
    frame(&gpu, &mut view);
    let [lo, hi] = shown(&view);
    assert!(lo < 10.0 && hi > 110.0 && hi < 130.0, "fits both: {lo}..{hi}");
    view.set_scene(scene(field("v") * field("gain")));
    frame(&gpu, &mut view);
    let [lo, hi] = shown(&view);
    assert!(lo < -10.0 && lo > -13.0 && hi > 10.0 && hi < 13.0, "fits both: {lo}..{hi}");

    data.apply(Patch::new().set(rows(0.0).field("gain", vec![f64::NAN, 2.0]))).expect("valid");
    view.set_camera(Camera::Plot { x: [0.0, 10.0], y: Some([-1.0, 1.0]), follow: None });
    let zero = field("v") * 0.0;
    for trace in [zero.clone() * field("gain"), zero / field("gain")] {
        view.set_scene(scene(trace));
        frame(&gpu, &mut view);
        let at = view.screen([7.0, 0.0, 0.0]).expect("on the plot");
        let pending = view.pick(at, 4.0);
        let hits = answer(&gpu, &mut view, pending);
        assert_eq!(hits.len(), 1, "only the row with a gain draws at zero");
        assert_eq!(hits[0].row.id, 1_u64.into());
    }
}

#[test]
fn a_trace_hit_uses_the_drawn_match_join_and_view_state() {
    let gpu = gpu();
    let data = Data::new("signals");
    data.apply(Table::new("Signal", Ids::count(1)).field("name", vec!["alpha".to_owned()])).unwrap();
    data.apply(Patch::new().append("Signal", [0., 1., 2.], [("v", vec![1.; 3])])).unwrap();
    let calibration = Data::new("calibration");
    calibration.apply(Table::new("Signal", Ids::count(1)).field("offset", vec![5.])).unwrap();
    let offset = latkit::when(field("name").contains("alpha"))
        .then(field("offset").from_table("calibration", "Signal"))
        .otherwise(0.);
    let zoom = latkit::when(latkit::zoom().gt(-1000.)).then(1.).otherwise(2.);
    let trace = Lines::of("signals", "Signal").trace(field("v") + offset + zoom).width(4.);
    let scene = Scene::new(Plot::default()).theme(plain_theme()).draw(trace);
    let mut view = View::new(&gpu, scene);
    view.set_camera(Camera::Plot { x: [0., 2.], y: Some([0., 10.]), follow: None });
    view.set_sources([&data]).unwrap();
    frame(&gpu, &mut view);
    view.set_sources([&data, &calibration]).unwrap();
    frame(&gpu, &mut view);
    let point = view.screen([1., 7., 0.]).unwrap();
    let pending = view.pick(point, 2.);
    let hits = answer(&gpu, &mut view, pending);
    let sample = hits.first().and_then(|h| h.sample).expect("a hit on the transformed trace");
    assert_eq!((sample.frame, sample.at, sample.value), (1, 1., 7.));
}

#[test]
fn a_trace_keeps_large_absolute_indexes_on_the_gpu() {
    let gpu = gpu();
    let data = Data::new("signals");
    data.apply(Table::new("Signal", Ids::count(1))).expect("valid");
    let first = (1_u64 << 32) + 123;
    data.apply(Patch::new().frames(
        "Signal",
        "v",
        latkit::FrameRun::raw(
            first,
            (0..=10).map(f64::from).collect::<Vec<_>>(),
            (0..=10).map(|t| t as f32 / 10.0).collect::<Vec<_>>(),
        ),
    ))
    .unwrap();
    let axis = Axis { hidden: true, grid: false, ..Axis::default() };
    let scene = Scene::new(Plot { x: axis.clone(), y: axis, ..Plot::default() })
        .theme(plain_theme())
        .draw(Lines::of("signals", "Signal").trace("v").width(3.0));
    let mut view = View::new(&gpu, scene);
    view.set_camera(Camera::Plot { x: [0.0, 10.0], y: Some([0.0, 1.0]), follow: None });
    view.set_sources([&data]).expect("a source");
    frame(&gpu, &mut view);
    let at = view.screen([7.25, 0.725, 0.0]).expect("on the plot");
    let pending = view.pick(at, 6.0);
    let hits = answer(&gpu, &mut view, pending);
    let sample = hits.first().and_then(|h| h.sample).expect("a sample");
    assert_eq!(sample.frame, first + 7);
    assert!((sample.at - 7.25).abs() < 1e-3 && (sample.value - 0.725).abs() < 1e-4, "{sample:?}");
}
