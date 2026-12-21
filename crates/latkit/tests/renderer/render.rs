//! Frames rendered headless and read back to check where and how each mark draws.

use crate::common::{self, SIZE, answer, at, camera, close, frame, gpu, green_edges, plain_theme, plane, step};
use latkit::{
    Areas, Axis, Budget, Button, Camera, Color, Colormap, Data, Device, Earth, Edges, Event, Expr, Fill, Follow, Ids,
    Input, Lines, Modifiers, Patch, Phase, Plot, Scene, Table, Theme, Vertices, View, coordinate, field, when,
};

#[test]
fn local_tables_render_like_external_data_and_swap_with_the_scene() {
    let gpu = gpu();
    let node = |x| Table::columns("Bus").field("x", vec![x]).field("y", vec![0.0]);
    let picture = |mark: Vertices| {
        Scene::new(plane())
            .theme(plain_theme())
            .ease(std::time::Duration::ZERO)
            .draw(mark.position(field("x"), field("y")).color(Color::WHITE).radius(6.))
    };
    let local = |x| picture(Vertices::local("Bus")).table(node(x));
    let external = Data::new("$scene");
    external.apply(node(28.)).unwrap();
    let named = || picture(Vertices::of("$scene", "Bus"));
    let mut reference = View::new(&gpu, named());
    reference.set_sources([&external]).unwrap();
    reference.set_camera(camera());
    let right = frame(&gpu, &mut reference).pixels();
    let mut view = View::new(&gpu, local(-28.));
    view.set_camera(camera());
    let left = frame(&gpu, &mut view).pixels();
    assert_ne!(left, right);
    view.set_scene(local(-28.));
    assert!(!view.needs_render(), "redeclaring identical columns does no GPU work");
    view.set_sources([&external]).unwrap();
    assert_eq!(frame(&gpu, &mut view).pixels(), left, "an external Bus cannot shadow the local Bus");
    view.set_scene(local(28.));
    assert_eq!(frame(&gpu, &mut view).pixels(), right, "replacing inline values draws the new positions");
    view.set_scene(named());
    assert_eq!(frame(&gpu, &mut view).pixels(), right);
    view.set_scene(local(-28.));
    assert_eq!(frame(&gpu, &mut view).pixels(), left);
}

#[test]
fn changing_projection_draws_and_picks_like_a_fresh_view() {
    let gpu = gpu();
    let data = Data::new("d");
    data.apply(Table::new("Node", Ids::count(3)).field("x", vec![0.0, 35.0, 150.0]).field("y", vec![0.0, 20.0, 0.0]))
        .unwrap();
    let make = |projection| {
        Scene::new(Earth::default().projection(projection))
            .theme(plain_theme())
            .ease(std::time::Duration::ZERO)
            .draw(Vertices::of("d", "Node").position(field("x"), field("y")).radius(5.0).color(Color::WHITE))
    };
    let mut changed = View::new(&gpu, make(latkit::Projection::Mercator));
    changed.set_sources([&data]).unwrap();
    let mut before = None;
    for projection in [latkit::Projection::Mercator, latkit::Projection::Globe, latkit::Projection::Mercator] {
        let scene = make(projection);
        changed.set_scene(scene.clone());
        let camera = Camera::Map { center: [0.0, 0.0], zoom: 0.0, pitch: 0.0, bearing: 0.0 };
        changed.set_camera(camera);
        let pixels = frame(&gpu, &mut changed).pixels();
        let mut fresh = View::new(&gpu, scene);
        fresh.set_sources([&data]).unwrap();
        fresh.set_camera(camera);
        let expected = frame(&gpu, &mut fresh).pixels();
        assert!(pixels.iter().zip(&expected).all(|(&a, &b)| close(a, b)), "{projection:?}");
        if let Some(previous) = &before {
            assert_ne!(&pixels, previous, "changing projection changes the picture");
        }
        before = Some(pixels);
        let center = SIZE as f32 / 2.0;
        let pending = changed.pick([center, center], 2.0);
        let hits = answer(&gpu, &mut changed, pending);
        assert_eq!(hits[0].row, latkit::Row::new("d", "Node", 0_u64));
        assert_eq!(common::errors(&mut changed), Vec::new());
    }
}

#[test]
fn area_triangles_across_geometry_pieces_follow_geometry_and_color_edits() {
    let gpu = gpu();
    let data = Data::new("d");
    let scene = Scene::new(plane()).theme(plain_theme()).ease(std::time::Duration::ZERO).draw(
        latkit::Areas::of("d", "Region")
            .color(latkit::when(field("red")).then(Color::rgb(1.0, 0.0, 0.0)).otherwise(Color::WHITE)),
    );
    let mut view = View::new(&gpu, scene);
    view.set_sources([&data]).unwrap();
    view.set_camera(camera());
    // More than 4,096 triangulated points force triangles across physical geometry pieces.
    for shift in [0.0, 14.0, -14.0] {
        let ring: Vec<_> = (0..=1800)
            .map(|i| {
                let angle = f64::from(i) * std::f64::consts::TAU / 1800.0;
                [shift + 40.0 * angle.cos(), 40.0 * angle.sin()]
            })
            .collect();
        data.apply(Table::new("Region", [7_u64]).field("geometry", vec![vec![ring]])).unwrap();
        for red in [false, true] {
            data.apply(Table::new("Region", [7_u64]).field("red", vec![red])).unwrap();
            let pixels = common::settle(&gpu, &mut view).pixels();
            let color = if red { [255, 0, 0, 255] } else { [255; 4] };
            for y in 0..SIZE {
                for x in 0..SIZE {
                    let distance = (f64::from(x) + 0.5 - f64::from(SIZE) / 2.0 - shift)
                        .hypot(f64::from(y) + 0.5 - f64::from(SIZE) / 2.0);
                    if distance < 38.0 {
                        assert!(close(at(&pixels, x, y), color), "inside at {x}, {y}, shift {shift}");
                    } else if distance > 42.0 {
                        assert!(close(at(&pixels, x, y), [0, 0, 0, 255]), "outside at {x}, {y}, shift {shift}");
                    }
                }
            }
        }
    }
    assert_eq!(common::errors(&mut view), Vec::new());
}

#[test]
fn vertices_draw_at_their_positions_in_their_colors() {
    let gpu = gpu();
    let data = Data::new("graph");
    data.apply(
        Table::new("Node", Ids::count(2))
            .field("x", vec![0.0, 30.0])
            .field("y", vec![0.0, 20.0])
            .field("kind", vec!["a", "b"]),
    )
    .expect("valid");
    let red = Color::rgb(1.0, 0.0, 0.0);
    let blue = Color::rgb(0.0, 0.0, 1.0);
    let scene = Scene::new(plane()).theme(plain_theme()).draw(
        Vertices::of("graph", "Node")
            .position(field("x"), field("y"))
            .radius(6.0)
            .color(latkit::when(field("kind").is("a")).then(red).otherwise(blue)),
    );
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    let pixels = frame(&gpu, &mut view).pixels();
    let center = SIZE / 2;
    assert!(close(at(&pixels, center, center), [255, 0, 0, 255]), "{:?}", at(&pixels, center, center));
    assert!(
        close(at(&pixels, center + 30, center - 20), [0, 0, 255, 255]),
        "{:?}",
        at(&pixels, center + 30, center - 20)
    );
    assert!(close(at(&pixels, center + 15, center), [0, 0, 0, 255]), "background between vertices");
}

#[test]
fn contains_ignores_case_and_rechecks_changed_texts() {
    let gpu = gpu();
    let data = Data::new("graph");
    data.apply(
        Table::new("Node", Ids::count(3))
            .field("x", vec![-30.0, 0.0, 30.0])
            .field("y", vec![0.0, 0.0, 0.0])
            .field("name", vec!["Alpha", "Beta", "Gamma"]),
    )
    .expect("valid");
    let scene = Scene::new(plane()).theme(plain_theme()).draw(
        Vertices::of("graph", "Node")
            .position(field("x"), field("y"))
            .radius(6.0)
            .color(Color::rgb(1.0, 0.0, 0.0))
            .visible(field("name").contains("TA")),
    );
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    let center = SIZE / 2;
    let shown = |pixels: &[[u8; 4]]| [center - 30, center, center + 30].map(|x| at(pixels, x, center)[0] > 128);
    assert_eq!(shown(&frame(&gpu, &mut view).pixels()), [false, true, false], "ignoring case, only Beta contains ta");
    data.apply(Table::new("Node", [0_u64]).field("name", vec!["Delta"])).expect("valid");
    assert_eq!(shown(&frame(&gpu, &mut view).pixels()), [true, true, false], "a changed text is checked again");
}

#[test]
fn an_option_that_does_not_fit_draws_as_if_unset_until_its_data_arrives() {
    let gpu = gpu();
    let data = Data::new("graph");
    data.apply(
        Table::new("Node", Ids::count(2))
            .field("x", vec![0.0, 30.0])
            .field("y", vec![0.0, 0.0])
            .field("r", vec![f64::NAN, 3.0]),
    )
    .expect("valid");
    let on = field("on").from_table("state", "Node").gt(0.5);
    let scene = Scene::new(plane()).theme(plain_theme()).draw(
        Vertices::of("graph", "Node")
            .position(field("x"), field("y"))
            .radius(field("r").fallback(8.0))
            .color(latkit::when(on).then(Color::rgb(1.0, 0.0, 0.0)).otherwise(Color::WHITE)),
    );
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    let center = SIZE / 2;
    let pixels = frame(&gpu, &mut view).pixels();
    let unset = plain_theme().vertex.color.to_rgba8();
    assert!(close(at(&pixels, center + 6, center), unset), "the theme's color, 8 across where r is missing");
    assert!(close(at(&pixels, center + 36, center), [0, 0, 0, 255]), "3 across where r has a value");
    let failures: Vec<String> = view.failures().map(|e| e.to_string()).collect();
    assert!(failures.len() == 1 && failures[0].starts_with("marks[0].color"), "{failures:?}");
    // The dataset the color joins arrives later, and the color draws.
    let state = Data::new("state");
    state.apply(Table::new("Node", Ids::count(2)).field("on", vec![1.0, 1.0])).expect("valid");
    view.set_sources([&data, &state]).expect("sources");
    let pixels = frame(&gpu, &mut view).pixels();
    assert!(close(at(&pixels, center + 6, center), [255, 0, 0, 255]), "{:?}", at(&pixels, center + 6, center));
    assert_eq!(view.failures().count(), 0);
}

#[test]
fn a_stroke_in_units_scales_with_the_zoom_and_one_in_pixels_does_not() {
    let gpu = gpu();
    let data = Data::new("graph");
    data.apply(
        Patch::new()
            .set(Table::new("Node", Ids::count(2)).field("x", vec![-50.0, 50.0]).field("y", vec![0.0, 0.0]))
            .set(Table::new("Link", Ids::count(1)).reference("from", "Node", vec![0_u64]).reference(
                "to",
                "Node",
                vec![1_u64],
            )),
    )
    .expect("valid");
    let thickness = |width: latkit::Size| {
        let scene = Scene::new(common::plane())
            .theme(green_edges())
            .draw(Edges::of("graph", "Link").ends("from", "to").width(width))
            .draw(Vertices::of("graph", "Node").position(field("x"), field("y")).size(8.0, 8.0));
        let mut view = View::new(&gpu, scene);
        view.set_camera(Camera::Map { center: [0.0; 2], zoom: 1.0, pitch: 0.0, bearing: 0.0 });
        view.set_sources([&data]).expect("a source");
        let pixels = frame(&gpu, &mut view).pixels();
        (0..SIZE).filter(|&y| at(&pixels, SIZE / 2, y)[1] > 128).count()
    };
    let (px, units) = (thickness(2.0.into()), thickness(latkit::units(2.0)));
    assert!((1..=3).contains(&px), "a 2 px width stays 2 pixels at zoom 1: {px}");
    assert!((4..=5).contains(&units), "a 2-unit width is 4 pixels at zoom 1: {units}");
}

#[test]
fn channels_follow_the_selection_and_the_zoom() {
    let gpu = gpu();
    let data = Data::new("graph");
    data.apply(Table::new("Node", Ids::count(2)).field("x", vec![0.0, 30.0]).field("y", vec![0.0, 0.0]))
        .expect("valid");
    let [red, green, blue] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].map(|[r, g, b]| Color::rgb(r, g, b));
    let color = latkit::when(latkit::selected()).then(red).when(latkit::zoom().ge(1.0)).then(green).otherwise(blue);
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .draw(Vertices::of("graph", "Node").position(field("x"), field("y")).radius(6.0).color(color));
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    let center = SIZE / 2;
    let pixels = frame(&gpu, &mut view).pixels();
    assert!(close(at(&pixels, center + 30, center), [0, 0, 255, 255]), "{:?}", at(&pixels, center + 30, center));
    view.set_selection([latkit::Rows::new("graph", "Node", [1_u64])]);
    let pixels = frame(&gpu, &mut view).pixels();
    assert!(
        close(at(&pixels, center + 30, center), [255, 0, 0, 255]),
        "selected: {:?}",
        at(&pixels, center + 30, center)
    );
    // Rows outside the selection dim, keeping their own color.
    let [r, g, b, _] = at(&pixels, center, center);
    assert!(b > 60 && r.max(g) < 20, "not selected: {:?}", [r, g, b]);
    view.set_camera(Camera::Map { center: [0.0; 2], zoom: 1.0, pitch: 0.0, bearing: 0.0 });
    let pixels = frame(&gpu, &mut view).pixels();
    let [r, g, b, _] = at(&pixels, center, center);
    assert!(g > 60 && r.max(b) < 20, "zoomed in: {:?}", [r, g, b]);
}

#[test]
fn edges_join_their_ends_and_colormaps_fit_the_values() {
    let gpu = gpu();
    let data = Data::new("grid");
    data.apply(
        Patch::new()
            .set(
                Table::new("Bus", vec![1_u64, 2, 3])
                    .field("x", vec![-40.0, 0.0, 40.0])
                    .field("y", vec![0.0, 0.0, 0.0])
                    .field("v", vec![0.0, 0.5, 1.0]),
            )
            .set(Table::new("Line", Ids::count(1)).reference("from", "Bus", vec![1_u64]).reference(
                "to",
                "Bus",
                vec![3_u64],
            )),
    )
    .expect("valid");
    let scene =
        Scene::new(plane()).theme(green_edges()).draw(Edges::of("grid", "Line").ends("from", "to").width(4.0)).draw(
            Vertices::of("grid", "Bus")
                .position(field("x"), field("y"))
                .radius(5.0)
                .color(field("v").colormap(Colormap::GRAYS)),
        );
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    let pixels = frame(&gpu, &mut view).pixels();
    let center = SIZE / 2;
    assert!(
        close(at(&pixels, center - 20, center), [0, 255, 0, 255]),
        "edge between the ends: {:?}",
        at(&pixels, center - 20, center)
    );
    assert!(
        close(at(&pixels, center - 40, center), [0, 0, 0, 255]),
        "fitted domain starts black: {:?}",
        at(&pixels, center - 40, center)
    );
    assert!(
        close(at(&pixels, center + 40, center), [255, 255, 255, 255]),
        "and ends white: {:?}",
        at(&pixels, center + 40, center)
    );
    let middle = at(&pixels, center, center);
    // Grays run evenly in lightness: the middle is OKLab's half lightness, about 100.
    assert!(middle[0] > 80 && middle[0] < 130, "the middle value is grey: {middle:?}");
}

#[test]
fn an_edge_whose_color_is_missing_blends_its_ends_where_its_blend_says() {
    let gpu = gpu();
    let data = Data::new("grid");
    data.apply(
        Patch::new()
            .set(
                Table::new("Bus", Ids::count(4))
                    .field("x", vec![-40.0, 40.0, -40.0, 40.0])
                    .field("y", vec![-20.0, -20.0, 20.0, 20.0])
                    .field("left", vec![true, false, true, false]),
            )
            .set(
                Table::new("Line", Ids::count(2))
                    .reference("from", "Bus", vec![0_u64, 2])
                    .reference("to", "Bus", vec![1_u64, 3])
                    .field("open", vec![false, true]),
            ),
    )
    .expect("valid");
    let plain = plain_theme();
    let theme = Theme { edge: latkit::EdgeTheme { color: None, ..plain.edge }, ..plain };
    let blue = latkit::when(field("open")).then(Color::rgb(0.0, 0.0, 1.0)).otherwise(latkit::Expr::missing());
    // Buses on the left are red, and those on the right green.
    let sides = latkit::when(field("left")).then(Color::rgb(1.0, 0.0, 0.0)).otherwise(Color::rgb(0.0, 1.0, 0.0));
    let drawn = |edges: Edges| {
        let scene = Scene::new(plane())
            .theme(theme.clone())
            .draw(edges.ends("from", "to").width(4.0).color(blue.clone()))
            .draw(Vertices::of("grid", "Bus").position(field("x"), field("y")).radius(3.0).color(sides.clone()));
        let mut view = View::new(&gpu, scene);
        view.set_camera(camera());
        view.set_sources([&data]).expect("a source");
        frame(&gpu, &mut view).pixels()
    };
    let center = SIZE / 2;
    // Y points up on the plane: the open line is above the middle, the other below. A line with a
    // color of its own keeps it, and one without blends its ends' colors from end to end.
    let pixels = drawn(Edges::of("grid", "Line"));
    assert!(close(at(&pixels, center, center - 20), [0, 0, 255, 255]), "{:?}", at(&pixels, center, center - 20));
    let middle = at(&pixels, center, center + 20);
    assert!(middle[0] > 90 && middle[1] > 90 && middle[2] < 10, "red and green meet halfway: {middle:?}");
    // With a blend at one place, a quarter of the way along, the color changes sharply there. A
    // marker without a color of its own, set on the change, takes the line's color pixel by pixel:
    // red before the change and green after it.
    let square = latkit::StrokeMarker::new(latkit::Shape::Rectangle).at(0.25).size(10.0);
    let pixels = drawn(Edges::of("grid", "Line").blend(0.25, 0.25).markers([square]));
    let beside = |dx: i32| at(&pixels, (center as i32 + dx) as u32, center + 24);
    assert!(close(beside(-22), [255, 0, 0, 255]) && close(beside(-15), [0, 255, 0, 255]), "{:?}", beside(-22));
    assert!(
        close(at(&pixels, center - 30, center + 20), [255, 0, 0, 255]),
        "{:?}",
        at(&pixels, center - 30, center + 20)
    );
    assert!(close(at(&pixels, center, center + 20), [0, 255, 0, 255]), "{:?}", at(&pixels, center, center + 20));
    assert!(close(at(&pixels, center, center - 20), [0, 0, 255, 255]), "a color of its own has no second to change to");
}

#[test]
fn a_colormap_draws_a_missing_value_in_the_themes_missing_color() {
    let gpu = gpu();
    let data = Data::new("grid");
    data.apply(
        Table::new("Bus", Ids::count(3))
            .field("x", vec![-40.0, 0.0, 40.0])
            .field("y", vec![0.0; 3])
            .field("v", vec![Some(0.0), None, Some(1.0)]),
    )
    .expect("valid");
    let [red, blue] = [Color::rgb(1.0, 0.0, 0.0), Color::rgb(0.0, 0.0, 1.0)];
    let plain = plain_theme();
    let theme = Theme { missing: red, vertex: latkit::VertexTheme { color: blue, ..plain.vertex }, ..plain };
    let scene = |color: latkit::Expr| {
        Scene::new(plane())
            .theme(theme.clone())
            .draw(Vertices::of("grid", "Bus").position(field("x"), field("y")).radius(6.0).color(color))
    };
    let mut view = View::new(&gpu, scene(field("v").colormap(Colormap::GRAYS).domain(0.0..=1.0).into()));
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    let pixels = frame(&gpu, &mut view).pixels();
    let center = SIZE / 2;
    assert!(close(at(&pixels, center - 40, center), [0, 0, 0, 255]), "0 maps to black");
    assert!(close(at(&pixels, center + 40, center), [255, 255, 255, 255]), "1 maps to white");
    let gap = at(&pixels, center, center);
    assert!(close(gap, [255, 0, 0, 255]), "a missing value takes the theme's missing color: {gap:?}");
    // An option given `missing()` takes the mark's theme color instead.
    view.set_scene(scene(latkit::Expr::missing()));
    let pixel = at(&frame(&gpu, &mut view).pixels(), center, center);
    assert!(close(pixel, [0, 0, 255, 255]), "missing() takes the vertex color: {pixel:?}");
}

#[test]
fn edges_ending_far_ahead_and_behind_the_eye_draw_whole() {
    let gpu = gpu();
    // A plane seen steeply from close by. From the center, one edge runs far ahead, its far end
    // deep in the view, and the other runs far back, under and past the eye. Each draws all the
    // way across the view. The one ahead is unbroken however much its ends' depths differ. The one
    // behind is clipped where it leaves the view, not dropped.
    let data = Data::new("grid");
    data.apply(
        Patch::new()
            .set(Table::new("Bus", vec![1_u64, 2, 3]).field("x", vec![0.0; 3]).field("y", vec![0.0, 1000.0, -1000.0]))
            .set(Table::new("Line", Ids::count(2)).reference("from", "Bus", vec![1_u64, 1]).reference(
                "to",
                "Bus",
                vec![2_u64, 3],
            )),
    )
    .expect("valid");
    let scene = Scene::new(plane())
        .theme(green_edges())
        .draw(Edges::of("grid", "Line").ends("from", "to").width(4.0))
        .draw(Vertices::of("grid", "Bus").position(field("x"), field("y")).radius(1.0));
    let mut view = View::new(&gpu, scene);
    view.set_camera(Camera::Map { center: [0.0; 2], zoom: 0.0, pitch: 60.0, bearing: 0.0 });
    view.set_sources([&data]).expect("a source");
    let pixels = frame(&gpu, &mut view).pixels();
    let middle = SIZE / 2;
    let column: String = (0..SIZE).map(|y| if at(&pixels, middle, y)[1] > 128 { '#' } else { '.' }).collect();
    assert!(!column.contains('.'), "the edges run down the middle, top to bottom: {column}");
}

#[test]
fn great_circles_longer_than_their_list_coarsen_instead_of_stopping_short() {
    let gpu = gpu();
    // One edge a third of the way around the equator: sixty arcs, where its list first holds six.
    let data = Data::new("grid");
    data.apply(
        Patch::new()
            .set(Table::new("Bus", vec![1_u64, 2]).field("lon", vec![-60.0, 60.0]).field("lat", vec![0.0, 0.0]))
            .set(Table::new("Line", Ids::count(1)).reference("from", "Bus", vec![1_u64]).reference(
                "to",
                "Bus",
                vec![2_u64],
            )),
    )
    .expect("valid");
    let theme = green_edges();
    let scene = Scene::new(Earth { grid: latkit::Grid::Off, ..Earth::default() })
        .theme(Theme { earth: latkit::EarthTheme { ground: Color::BLACK, ..theme.earth }, ..theme })
        .draw(Edges::of("grid", "Line").ends("from", "to").width(4.0))
        .draw(Vertices::of("grid", "Bus").position(field("lon"), field("lat")).radius(1.0));
    let mut view = View::new(&gpu, scene);
    view.set_camera(Camera::Map { center: [0.0; 2], zoom: -1.5, pitch: 0.0, bearing: 0.0 });
    view.set_sources([&data]).expect("a source");
    let green = |view: &View, pixels: &[[u8; 4]], lon: f64| {
        let [x, y] = view.screen([lon, 0.0, 0.0]).expect("in view").map(|v| v.round() as u32);
        let [r, g, ..] = at(pixels, x.min(SIZE - 1), y.min(SIZE - 1));
        g > 150 && r < 80
    };
    // Every frame that draws the edge draws it whole, coarsely while its list is too small.
    let mut drawn = 0;
    for frame in 0..12 {
        let pixels = step(&gpu, &mut view).pixels();
        if green(&view, &pixels, -50.0) {
            assert!(green(&view, &pixels, 50.0), "frame {frame}: the edge stops short of its far end");
            drawn += 1;
        }
    }
    assert!(drawn > 2, "the edge drew in {drawn} frames");
}

#[test]
fn new_data_versions_show_and_fit_frames_them() {
    let gpu = gpu();
    let data = Data::new("graph");
    data.apply(Table::new("Node", Ids::count(1)).field("x", vec![1000.0]).field("y", vec![1000.0])).expect("valid");
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .draw(Vertices::of("graph", "Node").position(field("x"), field("y")).radius(8.0).color(Color::WHITE));
    let mut view = View::new(&gpu, scene);
    view.set_sources([&data]).expect("a source");
    view.fit(latkit::Fit::All);
    let pixels = frame(&gpu, &mut view).pixels();
    let center = SIZE / 2;
    assert!(close(at(&pixels, center, center), [255, 255, 255, 255]), "fit centers the only vertex");
    data.apply(Table::new("Node", Ids::count(1)).field("x", vec![1010.0])).expect("valid");
    let pixels = frame(&gpu, &mut view).pixels();
    assert!(close(at(&pixels, center, center), [0, 0, 0, 255]), "the vertex moved away");
}

#[test]
fn a_camera_set_after_a_fit_replaces_it() {
    let gpu = gpu();
    let data = Data::new("graph");
    data.apply(Table::new("Node", Ids::count(1)).field("x", vec![1000.0]).field("y", vec![1000.0])).expect("valid");
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .draw(Vertices::of("graph", "Node").position(field("x"), field("y")).radius(8.0).color(Color::WHITE));
    let mut view = View::new(&gpu, scene);
    view.set_sources([&data]).expect("a source");
    // The fit has not framed the vertex yet when the camera is set, so the camera stays.
    view.fit(latkit::Fit::All);
    let set = camera();
    view.set_camera(set);
    let pixels = frame(&gpu, &mut view).pixels();
    assert_eq!(*view.camera(), set, "the later camera wins");
    let center = SIZE / 2;
    assert!(close(at(&pixels, center, center), [0, 0, 0, 255]), "the vertex stays out of view");
}

#[test]
fn a_mark_with_no_rows_does_not_delay_a_fit() {
    let gpu = gpu();
    // The links table is empty. It has nothing to frame and does not delay the fit.
    let data = Data::new("graph");
    data.apply(
        Patch::new().set(Table::new("Node", Ids::count(1)).field("x", vec![1000.0]).field("y", vec![1000.0])).set(
            Table::new("Link", Ids::count(0)).reference("from", "Node", Vec::<u64>::new()).reference(
                "to",
                "Node",
                Vec::<u64>::new(),
            ),
        ),
    )
    .expect("valid");
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .draw(Edges::of("graph", "Link").ends("from", "to").width(2.0))
        .draw(Vertices::of("graph", "Node").position(field("x"), field("y")).radius(8.0).color(Color::WHITE));
    let mut view = View::new(&gpu, scene);
    view.set_sources([&data]).expect("a source");
    view.fit(latkit::Fit::All);
    let pixels = frame(&gpu, &mut view).pixels();
    let center = SIZE / 2;
    assert!(close(at(&pixels, center, center), [255, 255, 255, 255]), "fit centers the only vertex");
    assert!(view.complete(), "waiting on {}", view.waiting());
}

#[test]
fn a_view_is_complete_only_once_a_frame_draws_it() {
    let gpu = gpu();
    let mut view = View::new(&gpu, Scene::new(plane()));
    view.set_camera(camera());
    let done = view.done();
    assert!(!view.complete(), "no frame has drawn it yet");
    answer(&gpu, &mut view, done);
    assert!(view.complete(), "waiting on {}", view.waiting());
}

#[test]
fn a_view_moved_to_another_gpu_keeps_its_state_and_draws_the_same_frame() {
    let (first, second) = (gpu(), gpu());
    let data = Data::new("graph");
    data.apply(Table::new("Node", Ids::count(2)).field("x", vec![0.0, 30.0]).field("y", vec![0.0, 20.0]))
        .expect("valid");
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .draw(Vertices::of("graph", "Node").position(field("x"), field("y")).radius(6.0).color(Color::WHITE));
    let mut view = View::new(&first, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    view.set_at(5.0);
    view.set_selection([latkit::Rows::new("graph", "Node", [1_u64])]);
    let pixels = frame(&first, &mut view).pixels();
    let before = (*view.camera(), view.at(), view.selection());
    view.move_to(&second);
    assert_eq!((*view.camera(), view.at(), view.selection()), before);
    assert!(frame(&second, &mut view).pixels() == pixels, "the same frame, drawn with the new GPU");
}

#[test]
fn a_fit_answers_once_it_frames_and_a_turn_or_reveal_waits_for_it() {
    let gpu = gpu();
    let data = Data::new("graph");
    data.apply(Table::new("Node", Ids::count(2)).field("x", vec![1000.0, 1100.0]).field("y", vec![1000.0, 1000.0]))
        .expect("valid");
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .draw(Vertices::of("graph", "Node").position(field("x"), field("y")).radius(8.0).color(Color::WHITE));
    let mut view = View::new(&gpu, scene);
    view.set_sources([&data]).expect("a source");
    view.fit(latkit::Fit::All);
    let framed = view.framed();
    // Turning keeps the fit, which frames at the new pitch, and a reveal follows it.
    view.turn(30.0, 0.0);
    view.fit(latkit::Fit::Reveal(latkit::Row::new("graph", "Node", 1_u64)));
    let revealed = view.framed();
    let Some(Camera::Map { center, pitch, .. }) = answer(&gpu, &mut view, framed) else { panic!("the fit applied") };
    assert!((center[0] - 1050.0).abs() < 1.0 && pitch == 30.0, "{center:?} at pitch {pitch}");
    assert!(answer(&gpu, &mut view, revealed).is_some(), "the reveal followed the fit");
    // A camera move replaces a fit not yet applied.
    view.fit(latkit::Fit::All);
    let replaced = view.framed();
    view.set_camera(camera());
    assert_eq!(answer(&gpu, &mut view, replaced), None);
}

#[test]
fn a_fit_with_nothing_to_frame_waits_for_rows_without_asking_for_frames() {
    let gpu = gpu();
    let data = Data::new("graph");
    data.apply(Table::new("Node", Ids::count(0)).field("x", Vec::<f64>::new()).field("y", Vec::<f64>::new()))
        .expect("valid");
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .draw(Vertices::of("graph", "Node").position(field("x"), field("y")).radius(8.0).color(Color::WHITE));
    let mut view = View::new(&gpu, scene);
    view.set_sources([&data]).expect("a source");
    view.fit(latkit::Fit::All);
    frame(&gpu, &mut view);
    assert!(view.complete(), "nothing to frame leaves nothing to wait on: {}", view.waiting());
    assert!(!view.needs_render(), "and asks for no frames");
    // The fit frames the rows that arrive later.
    data.apply(Table::new("Node", Ids::count(1)).field("x", vec![1000.0]).field("y", vec![1000.0])).expect("valid");
    let pixels = frame(&gpu, &mut view).pixels();
    assert!(close(at(&pixels, SIZE / 2, SIZE / 2), [255, 255, 255, 255]), "the fit centers the vertex");
}

#[test]
fn a_fit_frames_what_its_rows_draw_regardless_of_units_and_marker_sizes() {
    let gpu = gpu();
    let data = Data::new("graph");
    data.apply(Table::new("Node", Ids::count(2)).field("x", vec![0.0, 1.0]).field("y", vec![0.0, 1.0])).expect("valid");
    let scene =
        Scene::new(plane()).theme(plain_theme()).draw(Vertices::of("graph", "Node").position(field("x"), field("y")));
    let mut view = View::new(&gpu, scene);
    view.set_sources([&data]).expect("a source");
    view.fit(latkit::Fit::All);
    for _ in 0..4 {
        frame(&gpu, &mut view);
    }
    // Markers a few pixels across do not shrink the fit: the unit square fills most of the view.
    let [a, b] = [[0.0, 0.0, 0.0], [1.0, 1.0, 0.0]].map(|p| view.screen(p).expect("in view"));
    let across = (b[0] - a[0]).abs().min((b[1] - a[1]).abs());
    assert!(across > SIZE as f32 * 0.5, "the unit square spans {across} of {SIZE} pixels");
    // Markers sized in units with a least size in pixels frame the same from any starting zoom.
    let earth = Scene::new(Earth::default())
        .theme(plain_theme())
        .draw(Vertices::of("graph", "Node").position(field("x"), field("y")).radius(latkit::units(0.01).at_least(4.0)));
    let fitted = |zoom: f64| {
        let mut view = View::new(&gpu, earth.clone());
        view.set_camera(Camera::Map { center: [0.5, 0.5], zoom, pitch: 0.0, bearing: 0.0 });
        view.set_sources([&data]).expect("a source");
        view.fit(latkit::Fit::All);
        frame(&gpu, &mut view);
        let Camera::Map { zoom, .. } = *view.camera() else { panic!("a map camera") };
        zoom
    };
    let (far, near) = (fitted(1.0), fitted(12.0));
    assert!((far - near).abs() < 1e-6, "fitted at zoom {far} from afar and {near} from close in");
    // A fit keeps what its rows draw in view: a marker's box as its bearing turns it, and beside a
    // stroke, half its width and its halo. Two nodes a unit apart on a line show how many pixels a
    // unit takes.
    let line = Data::new("line");
    let nodes = Table::new("Node", Ids::count(2)).field("x", vec![0.0, 1.0]).field("y", vec![0.0, 0.0]);
    let link =
        Table::new("Link", Ids::count(1)).reference("a", "Node", vec![1_u64]).reference("b", "Node", vec![2_u64]);
    line.apply(latkit::Patch::new().set(nodes).set(link)).expect("valid");
    let unit = |scene: Scene| {
        let mut view = View::new(&gpu, scene);
        view.set_sources([&line]).expect("a source");
        view.fit(latkit::Fit::All);
        for _ in 0..4 {
            frame(&gpu, &mut view);
        }
        let [a, b] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]].map(|p| view.screen(p).expect("in view"));
        (b[0] - a[0]).abs()
    };
    // A fit pads its box by 24 pixels on each side.
    let room = SIZE as f32 - 48.0;
    let node = || Vertices::of("line", "Node").position(field("x"), field("y"));
    // Markers two units tall, turned a quarter turn, reach a unit past each node along the line.
    let tall = node().size(latkit::units(0.02), latkit::units(2.0)).bearing(90.0);
    let turned = unit(Scene::new(plane()).theme(plain_theme()).draw(tall));
    assert!((turned - room / 3.0).abs() < 2.0, "a unit spans {turned} pixels of {room} between turned markers");
    let edge = latkit::EdgeTheme { width: 2.0, halo: 20.0.into(), ..plain_theme().edge };
    let haloed = Scene::new(plane())
        .theme(latkit::Theme { edge, ..plain_theme() })
        .draw(latkit::Edges::of("line", "Link").ends("a", "b"))
        .draw(node().radius(1.0));
    let haloed = unit(haloed);
    assert!((haloed - (room - 42.0)).abs() < 2.0, "a unit spans {haloed} pixels of {room} beside a 20 pixel halo");
}

#[test]
fn sampled_fields_read_at_the_shown_coordinate() {
    let gpu = gpu();
    let data = Data::new("grid");
    data.apply(Table::new("Bus", Ids::count(1)).field("x", vec![0.0]).field("y", vec![0.0])).expect("valid");
    data.apply(Patch::new().append("Bus", [0.0], [("v", vec![0.0])]).append("Bus", [10.0], [("v", vec![1.0])]))
        .expect("frames");
    let gray = |v: latkit::Expr| v.colormap(Colormap::GRAYS).domain(0.0..=1.0);
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .draw(Vertices::of("grid", "Bus").position(field("x"), field("y")).radius(8.0).color(gray(field("v"))));
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    let center = SIZE / 2;
    // Halfway is OKLab's half lightness: about 100.
    for (t, want) in [(0.0, 0), (10.0, 255), (5.0, 100), (20.0, 255), (-1.0, 0)] {
        view.set_at(t);
        let pixel = at(&frame(&gpu, &mut view).pixels(), center, center);
        if t < 0.0 {
            // Before the first frame there is no value, so the vertex takes the theme's missing
            // color.
            assert!(close(pixel, plain_theme().missing.to_rgba8()), "at {t}: {pixel:?}");
        } else {
            assert!(pixel[0].abs_diff(want) <= 3, "at {t}: {pixel:?}");
        }
    }
    view.set_scene(
        Scene::new(plane()).theme(plain_theme()).draw(
            Vertices::of("grid", "Bus").position(field("x"), field("y")).radius(8.0).color(gray(field("v").step())),
        ),
    );
    view.set_at(5.0);
    let pixel = at(&frame(&gpu, &mut view).pixels(), center, center);
    assert!(close(pixel, [0, 0, 0, 255]), "a step reads the last frame: {pixel:?}");
    let mut shown = |color: latkit::Expr, t: f64| {
        let vertex = Vertices::of("grid", "Bus").position(field("x"), field("y")).radius(8.0).color(color);
        view.set_scene(Scene::new(plane()).theme(plain_theme()).draw(vertex));
        view.set_at(t);
        at(&frame(&gpu, &mut view).pixels(), center, center)[0]
    };
    // A domain over the field's history spans every frame, not only the value shown.
    let history = || field("v").colormap(Colormap::GRAYS).domain_all();
    let greatest = shown(history().into(), 10.0);
    assert!(greatest > 250, "the greatest value maps to the colormap's end: {greatest}");
    // With a center, a domain reaches as far below it as above, so the center maps to the middle.
    let centered = shown(history().center(0.0).into(), 0.0);
    assert!(centered.abs_diff(100) <= 3, "the center of every value maps to the middle: {centered}");
    let fitted = shown(field("v").colormap(Colormap::GRAYS).center(0.0).into(), 5.0);
    assert!(fitted > 250, "a fitted domain reaches from its center to the value shown: {fitted}");
    let curved = shown(gray(field("v")).exponent(0.5).into(), 2.5);
    assert!(curved.abs_diff(100) <= 3, "an exponent of a half maps a quarter to the middle: {curved}");
    for at in [10.0, f64::INFINITY] {
        let lagged = shown(gray(field("v").lag(5.0)).into(), at);
        assert!(lagged.abs_diff(100) <= 3, "a lag reads that far behind the coordinate shown: {lagged}");
    }
}

#[test]
fn a_domain_over_all_values_spans_every_rows_history_at_its_own_scale() {
    let gpu = gpu();
    let data = Data::new("grid");
    let buses = Table::new("Bus", Ids::count(2)).field("x", vec![-20.0, 20.0]).field("y", vec![0.0, 0.0]);
    data.apply(buses.field("k", vec![1.0, -2.0])).expect("valid");
    // Each bus runs from 0 to 1, so at its own scale the first spans 0 to 1 and the second -2 to 0.
    data.apply(Patch::new().append("Bus", [0.0, 10.0], [("v", vec![0.0, 0.0, 1.0, 1.0])])).expect("frames");
    let scene = |k: latkit::Expr| {
        let color = (field("v") * k).colormap(Colormap::GRAYS).domain_all();
        let vertices = Vertices::of("grid", "Bus").position(field("x"), field("y")).radius(8.0).color(color);
        Scene::new(plane()).theme(plain_theme()).draw(vertices)
    };
    let mut view = View::new(&gpu, scene(field("k")));
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    view.set_at(10.0);
    let center = SIZE / 2;
    let pixels = frame(&gpu, &mut view).pixels();
    let [first, second] = [center - 20, center + 20].map(|x| at(&pixels, x, center)[0]);
    assert!(first > 250 && second < 5, "1 is the greatest of every value, -2 the least: {first} and {second}");
    let domains = |view: &mut View| {
        let told = view.events().filter_map(|e| if let Event::Domains(d) = e { Some(d) } else { None }).last();
        (view.domains(), told)
    };
    assert_eq!(domains(&mut view), (vec![Some([-2.0, 1.0])], Some(vec![Some([-2.0, 1.0])])));
    data.apply(Patch::new().append("Bus", [20.0], [("v", vec![3.0, 0.0])])).expect("a frame");
    frame(&gpu, &mut view);
    assert_eq!(domains(&mut view), (vec![Some([-2.0, 3.0])], Some(vec![Some([-2.0, 3.0])])), "a new frame widens it");
    frame(&gpu, &mut view);
    assert_eq!(domains(&mut view).1, None, "reported once");
    // A scale joined to each row from another dataset spans the same way, and follows its changes.
    let base = Data::new("base");
    base.apply(Table::new("Bus", Ids::count(2)).field("k", vec![1.0, -2.0])).expect("valid");
    view.set_scene(scene(field("k").from_table("base", "Bus")));
    view.set_sources([&data, &base]).expect("sources");
    frame(&gpu, &mut view);
    assert_eq!(view.domains(), vec![Some([-2.0, 3.0])]);
    base.apply(Table::new("Bus", Ids::count(2)).field("k", vec![2.0, 1.0])).expect("valid");
    frame(&gpu, &mut view);
    assert_eq!(domains(&mut view).0, vec![Some([0.0, 6.0])], "a new joined scale");
    base.apply(Table::new("Bus", Ids::count(2)).field("k", vec![f64::NAN; 2])).expect("missing scales");
    frame(&gpu, &mut view);
    assert_eq!(domains(&mut view), (vec![Some([0.0, 1.0])], Some(vec![Some([0.0, 1.0])])), "empty history resets");
    frame(&gpu, &mut view);
    assert_eq!(domains(&mut view).1, None, "the reset is reported once");
    base.apply(Table::new("Bus", Ids::count(2)).field("k", vec![-1.0, f64::NAN])).expect("one valid scale");
    frame(&gpu, &mut view);
    assert_eq!(domains(&mut view), (vec![Some([-3.0, 0.0])], Some(vec![Some([-3.0, 0.0])])), "history recovers");
    // Marks over different tables that map the same input through the same colormap share one.
    let loads = Table::new("Load", Ids::count(1)).field("x", vec![0.0]).field("y", vec![0.0]).field("k", vec![1.0]);
    data.apply(Patch::new().set(loads).append("Load", [0.0], [("v", vec![9.0])])).expect("a load");
    let shared = scene(field("k"));
    let load = Vertices::of("grid", "Load").position(field("x"), field("y")).radius(8.0);
    view.set_scene(shared.draw(load.color((field("v") * field("k")).colormap(Colormap::GRAYS).domain_all())));
    view.set_sources([&data]).expect("a source");
    frame(&gpu, &mut view);
    assert_eq!(view.domains(), vec![Some([-2.0, 9.0]); 2], "every table's values");
}

#[test]
fn shared_domains_combine_static_values_and_referenced_history() {
    let gpu = gpu();
    let data = Data::new("grid");
    let buses = Table::new("Bus", Ids::count(2));
    let group = |target| Table::new("Group", Ids::count(1)).reference("bus", "Bus", vec![target]);
    let values = Table::new("Static", Ids::count(1)).reference("bus", "Value", vec![0_u64]);
    let empty = Table::new("Missing", Ids::count(1)).reference("bus", "Empty", vec![0_u64]);
    data.apply(
        Patch::new()
            .set(buses)
            .set(group(0_u64))
            .set(values)
            .set(Table::new("Value", Ids::count(1)).field("v", vec![10.0]))
            .set(empty)
            .set(Table::new("Empty", Ids::count(1)))
            .append("Bus", [0., 1.], [("v", [100., 1000., 200., 2000.])])
            .append("Empty", [0.], [("v", [f32::NAN])]),
    )
    .unwrap();
    let mut scene = Scene::new(plane());
    for table in ["Group", "Static", "Missing"] {
        scene = scene.draw(
            Vertices::of("grid", table)
                .position(0., 0.)
                .color(field("v").of("bus").colormap(Colormap::GRAYS).domain_all()),
        );
    }
    let mut view = View::new(&gpu, scene);
    view.set_sources([&data]).unwrap();
    frame(&gpu, &mut view);
    assert_eq!(view.domains(), vec![Some([10., 200.]); 3]);
    data.apply(group(1_u64)).unwrap();
    frame(&gpu, &mut view);
    assert_eq!(view.domains(), vec![Some([10., 2000.]); 3], "rewiring changes the included history");
}

#[test]
fn opaque_markers_hide_vertices_below_and_show_vertices_above() {
    let gpu = gpu();
    let data = Data::new("mesh");
    data.apply(
        Patch::new()
            .set(
                Table::new("Vertex", Ids::count(5))
                    .field("x", vec![-40.0, 40.0, 0.0, 0.0, 20.0])
                    .field("y", vec![-30.0, -30.0, 40.0, 0.0, 0.0])
                    .field("z", vec![0.0, 0.0, 0.0, -20.0, 20.0])
                    .field("hue", vec![0.0, 0.0, 0.0, 1.0, 1.0]),
            )
            .set(
                Table::new("Face", Ids::count(1))
                    .reference("a", "Vertex", vec![0_u64])
                    .reference("b", "Vertex", vec![1_u64])
                    .reference("c", "Vertex", vec![2_u64])
                    .field("geometry", vec![vec![vec![[-40.0, -30.0], [40.0, -30.0], [0.0, 40.0], [-40.0, -30.0]]]]),
            ),
    )
    .expect("valid");
    let red = Color::rgb(1.0, 0.0, 0.0);
    let blue = Color::rgb(0.0, 0.0, 1.0);
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .draw(
            Vertices::of("mesh", "Face")
                .position(0.0, 0.0)
                .elevation(-50.0)
                .radius(40.0)
                .color(Color::rgb(1.0, 0.0, 0.0)),
        )
        .draw(
            Vertices::of("mesh", "Vertex")
                .position(field("x"), field("y"))
                .elevation(field("z"))
                .radius(4.0)
                .color(latkit::when(field("hue").gt(0.5)).then(blue).otherwise(red)),
        );
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    let pixels = frame(&gpu, &mut view).pixels();
    let center = SIZE / 2;
    assert!(close(at(&pixels, center - 10, center + 10), [255, 0, 0, 255]), "an opaque marker shows its color");
    assert!(close(at(&pixels, center, center), [255, 0, 0, 255]), "the vertex below the opaque marker is hidden");
    assert!(close(at(&pixels, center + 20, center), [0, 0, 255, 255]), "the vertex above it shows");
}

#[test]
fn presses_click_and_drag_the_rows_they_hit() {
    let gpu = gpu();
    let data = Data::new("graph");
    data.apply(Table::new("Node", vec![7_u64, 8]).field("x", vec![0.0, 40.0]).field("y", vec![0.0, 0.0]))
        .expect("valid");
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .draw(Vertices::of("graph", "Node").position(field("x"), field("y")).radius(6.0).drag(true));
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    frame(&gpu, &mut view);
    let center = SIZE as f32 / 2.0;
    let modifiers = Modifiers::default();
    let device = Device::Mouse;
    let press = |view: &mut View, point: [f32; 2]| {
        view.input(&Input::Down { pointer: 1, point, button: Button::Primary, modifiers, device }, common::now());
    };
    press(&mut view, [center + 40.0, center]);
    view.input(&Input::Up { pointer: 1, point: [center + 40.0, center], modifiers }, common::now());
    frame(&gpu, &mut view);
    let events: Vec<Event> = view.events().collect();
    let clicked = events.iter().find_map(|e| if let Event::Click { hit, .. } = e { Some(hit) } else { None });
    assert_eq!(clicked.map(|hit| hit.row.id.clone()), Some(8_u64.into()), "{events:?}");
    assert!(events.iter().any(|e| matches!(e, Event::Selection { rows, trigger: Some(_) } if rows.len() == 1)));

    press(&mut view, [center, center]);
    frame(&gpu, &mut view);
    view.input(&Input::Move { pointer: 1, point: [center + 10.0, center - 20.0], modifiers, device }, common::now());
    view.input(&Input::Up { pointer: 1, point: [center + 10.0, center - 20.0], modifiers }, common::now());
    let drags: Vec<(Phase, [f64; 3])> = view
        .events()
        .filter_map(|e| if let Event::Drag { phase, position, .. } = e { Some((phase, position)) } else { None })
        .collect();
    assert_eq!(drags.iter().map(|d| d.0).collect::<Vec<_>>(), [Phase::Start, Phase::End]);
    let end = drags.last().expect("an end").1;
    assert!((end[0] - 10.0).abs() < 0.5 && (end[1] - 20.0).abs() < 0.5, "the drag ends at the pointer: {end:?}");
    assert_eq!(view.camera(), &camera(), "dragging a row does not pan");
}

#[test]
fn lines_trace_their_samples_across_a_plot() {
    let gpu = gpu();
    let data = Data::new("signals");
    data.apply(Table::new("Signal", Ids::count(1))).expect("valid");
    for t in 0..=10 {
        data.apply(Patch::new().append("Signal", [f64::from(t)], [("v", vec![0.5])])).expect("frame");
    }
    let axis = Axis { grid: false, hidden: true, ..Axis::default() };
    let scene = Scene::new(Plot { x: axis.clone(), y: axis, ..Plot::default() })
        .theme(plain_theme())
        .draw(Lines::of("signals", "Signal").trace("v").color(Color::rgb(1.0, 0.0, 0.0)).width(4.0));
    let mut view = View::new(&gpu, scene);
    view.set_camera(Camera::Plot { x: [0.0, 10.0], y: Some([0.0, 1.0]), follow: None });
    view.set_sources([&data]).expect("a source");
    let pixels = frame(&gpu, &mut view).pixels();
    let center = SIZE / 2;
    assert!(close(at(&pixels, center, center), [255, 0, 0, 255]), "{:?}", at(&pixels, center, center));
    assert!(close(at(&pixels, center, center - 20), [0, 0, 0, 255]), "only the line is drawn");
}

#[test]
fn a_tick_and_the_playhead_on_a_plot_cameras_edge_draw_wherever_its_columns_start() {
    let gpu = gpu();
    let data = Data::new("signals");
    data.apply(Table::new("Signal", Ids::count(1))).expect("valid");
    for t in 0..=10 {
        data.apply(Patch::new().append("Signal", [f64::from(t)], [("v", vec![0.5])])).expect("frame");
    }
    let plain = plain_theme();
    let theme = Theme {
        grid: latkit::GridTheme { color: Color::rgb(0.0, 1.0, 0.0), width: 2.0, ..plain.grid },
        plot: latkit::PlotTheme { playhead: Color::rgb(0.0, 0.0, 1.0) },
        ..plain
    };
    let x = Axis { ticks: Some(vec![(0.0, None), (10.0, None)]), ..Axis::default() };
    let y = Axis { grid: false, hidden: true, ..Axis::default() };
    let scene = Scene::new(Plot { x, y, ..Plot::default() })
        .theme(theme)
        .draw(Lines::of("signals", "Signal").trace("v").color(Color::rgb(1.0, 0.0, 0.0)));
    let mut view = View::new(&gpu, scene);
    view.set_camera(Camera::Plot { x: [0.0, 10.0], y: Some([0.0, 1.0]), follow: None });
    view.set_sources([&data]).expect("a source");
    // A trace draws from a whole pixel column, so the range drawn starts up to half a pixel from
    // the camera's: after it with the first left edge, and before it with the second.
    for left in [10.3, 10.7] {
        view.set_insets([0.0, 10.0, 0.0, left]);
        for (shown, tick) in [(10.0, 0.0), (0.0, 10.0)] {
            view.set_at(shown);
            let pixels = frame(&gpu, &mut view).pixels();
            let lit = |v: f64, channel: usize| {
                let [x, y] = view.screen([v, 0.25, 0.0]).expect("in view");
                let (column, row) = (x.round() as u32, y.round() as u32);
                (column - 1..=column).any(|x| at(&pixels, x, row)[channel] > 128)
            };
            assert!(lit(tick, 1), "the grid line of the tick at {tick}, with the left edge at {left}");
            assert!(lit(shown, 2), "the playhead at {shown}, with the left edge at {left}");
        }
    }
}

#[test]
fn a_plot_that_draws_nothing_ahead_ends_at_the_shown_coordinate_and_its_range_follows_it() {
    let gpu = gpu();
    let data = Data::new("signals");
    data.apply(Table::new("Signal", Ids::count(1))).expect("valid");
    for t in 0..=10 {
        data.apply(Patch::new().append("Signal", [f64::from(t)], [("v", vec![0.5])])).expect("frame");
    }
    let axis = Axis { grid: false, hidden: true, ..Axis::default() };
    let scene = Scene::new(Plot { x: axis.clone(), y: axis, ahead: false })
        .theme(plain_theme())
        .draw(Lines::of("signals", "Signal").trace("v").color(Color::rgb(1.0, 0.0, 0.0)).width(4.0));
    let mut view = View::new(&gpu, scene);
    let limits = |x: [f64; 2], follow| Camera::Plot { x, y: Some([0.0, 1.0]), follow };
    view.set_camera(limits([0.0, 10.0], None));
    view.set_sources([&data]).expect("a source");
    let (quarter, middle) = (SIZE / 4, SIZE / 2);
    let red = |pixels: &[[u8; 4]], x: u32| close(at(pixels, x, middle), [255, 0, 0, 255]);
    // Frames that differ only in the coordinate start from the still, which holds the trace whole.
    for (shown, left, right) in [(5.0, true, false), (9.0, true, true), (1.0, false, false)] {
        view.set_at(shown);
        let pixels = frame(&gpu, &mut view).pixels();
        assert_eq!((red(&pixels, quarter), red(&pixels, 3 * quarter)), (left, right), "at {shown}");
    }
    // A range that trails the coordinate ends at it, at the width it was given, with no event.
    view.set_camera(limits([0.0, 4.0], Some(Follow::Trail)));
    assert_eq!(*view.camera(), limits([-3.0, 1.0], Some(Follow::Trail)));
    view.set_at(8.0);
    assert_eq!(*view.camera(), limits([4.0, 8.0], Some(Follow::Trail)));
    assert!(view.events().all(|event| !matches!(event, Event::Camera(_))), "following is no event");
}

#[test]
fn a_plot_kept_up_to_date_column_by_column_equals_one_drawn_whole() {
    let gpu = gpu();
    // A line a frame, pixel columns of many frames each, and dashes, which run on across the seam
    // of the slate's ring of columns. The traces take their row's color, each sample's, and, where
    // dashed, the color of the value shown, so their slate keeps rows where the others keep colors.
    for (per, dashed, of) in [(1_u32, false, field("hue")), (9, false, field("v")), (1, true, field("v").step())] {
        let rows = 5_u32;
        let data = Data::new("signals");
        data.apply(Table::new("Signal", Ids::count(rows)).field("hue", (0..rows).map(f64::from).collect::<Vec<_>>()))
            .expect("valid");
        let mut frames = 0_u32;
        let mut append = |count: u32| {
            for _ in 0..count {
                let values: Vec<f64> =
                    (0..rows).map(|row| 0.5 + 0.4 * (f64::from(frames * (row + 3)) * 0.37).sin()).collect();
                data.apply(Patch::new().append("Signal", [f64::from(frames) / f64::from(per)], [("v", values)]))
                    .expect("frame");
                frames += 1;
            }
            f64::from(frames - 1) / f64::from(per)
        };
        let axis = Axis { grid: false, hidden: true, ..Axis::default() };
        let scene = || {
            // A width that a selection changes still bounds how far a stroke reaches.
            let width = latkit::when(latkit::selected()).then(3.0).otherwise(2.0);
            let lines = Lines::of("signals", "Signal").trace("v").width(width).dash(dashed);
            let color = of.clone().colormap(Colormap::GRAYS).domain(-2.0..=f64::from(rows));
            Scene::new(Plot { x: axis.clone(), y: axis.clone(), ..Plot::default() })
                .theme(plain_theme())
                .draw(lines.color(color))
        };
        let limits = |end: f64| Camera::Plot { x: [end - 40.0, end], y: Some([0.0, 1.0]), follow: None };
        let mut live = View::new(&gpu, scene());
        live.set_sources([&data]).expect("a source");
        live.set_camera(limits(append(60 * per)));
        let mut pixels = frame(&gpu, &mut live).pixels();
        let whole = live.stats().instances;
        // The range slides three times its width as frames arrive, 3.2 pixel columns a step.
        for _ in 0..120 {
            let end = append(per);
            live.set_at(end);
            live.set_camera(limits(end));
            pixels = frame(&gpu, &mut live).pixels();
        }
        assert!(live.stats().instances * 2 < whole, "a frame draws {} of {whole}", live.stats().instances);
        let mut fresh = View::new(&gpu, scene());
        fresh.set_camera(*live.camera());
        fresh.set_at(live.at());
        fresh.set_sources([&data]).expect("a source");
        let drawn_whole = frame(&gpu, &mut fresh).pixels();
        let differ = pixels.iter().zip(&drawn_whole).filter(|(a, b)| a != b).count();
        assert_eq!(differ, 0, "{per} frames a unit, dashed {dashed}: pixels differ");
        assert!(pixels.iter().any(|&p| p != pixels[0]), "the traces draw");
    }
}

#[test]
fn a_plot_over_its_draw_budget_shows_whole_traces_stretched_until_they_draw_again() {
    let gpu = gpu();
    gpu.set_budget(Budget { draw_per_frame: Some(64), ..gpu.budget() });
    let rows = 4_u32;
    let data = Data::new("signals");
    data.apply(Table::new("Signal", Ids::count(rows))).expect("valid");
    let append = |frames: std::ops::Range<u32>| {
        for t in frames {
            let values: Vec<f64> = (0..rows).map(|row| 0.5 + 0.4 * (f64::from(t * (row + 2)) * 0.11).sin()).collect();
            data.apply(Patch::new().append("Signal", [f64::from(t)], [("v", values)])).expect("frame");
        }
    };
    append(0..200);
    let axis = Axis { grid: false, hidden: true, ..Axis::default() };
    let scene = || {
        Scene::new(Plot { x: axis.clone(), y: axis.clone(), ..Plot::default() })
            .theme(plain_theme())
            .draw(Lines::of("signals", "Signal").trace("v").color(Color::rgb(1.0, 0.0, 0.0)).width(2.0))
    };
    let limits = |x: [f64; 2]| Camera::Plot { x, y: Some([0.0, 1.0]), follow: None };
    let drawn = |pixels: &[[u8; 4]]| pixels.iter().filter(|p| p[0] > 128).count();
    let mut view = View::new(&gpu, scene());
    view.set_camera(limits([0.0, 239.0]));
    view.set_sources([&data]).expect("a source");
    // A first slate past the allowance shows once whole.
    let first = step(&gpu, &mut view).pixels();
    assert!(view.needs_render() && !view.complete(), "columns are still to draw");
    let whole = frame(&gpu, &mut view).pixels();
    assert!(drawn(&first) == 0 && drawn(&whole) > 0, "{} of {}", drawn(&first), drawn(&whole));
    // Frames that land draw whole in the frame they land, past the allowance.
    append(200..240);
    let landed = step(&gpu, &mut view).pixels();
    let mut fresh = View::new(&gpu, scene());
    fresh.set_camera(*view.camera());
    fresh.set_sources([&data]).expect("a source");
    assert!(landed == frame(&gpu, &mut fresh).pixels(), "what lands draws whole at once");
    // At another range, the traces show at once, stretched from what was drawn, and every
    // column then draws again at the new range.
    view.set_camera(limits([40.0, 120.0]));
    let stretched = step(&gpu, &mut view).pixels();
    assert!(view.needs_render(), "columns are still to draw");
    let settled = frame(&gpu, &mut view).pixels();
    assert!(drawn(&stretched) * 2 > drawn(&settled), "{} of {}", drawn(&stretched), drawn(&settled));
    assert!(stretched != settled, "the stretched traces give way to ones drawn at the range");
    let mut fresh = View::new(&gpu, scene());
    fresh.set_camera(*view.camera());
    fresh.set_sources([&data]).expect("a source");
    assert!(settled == frame(&gpu, &mut fresh).pixels(), "drawn over several frames, it equals one drawn whole");
}

#[test]
fn a_plot_never_shows_less_while_a_trace_or_its_source_is_replaced() {
    let gpu = gpu();
    // Too little to draw or upload a trace in one frame.
    gpu.set_budget(Budget { draw_per_frame: Some(64), upload_per_frame: Some(8 << 10), ..gpu.budget() });
    let rows = 4_u32;
    // Two fields that mirror each other, so each covers as many pixels as the other.
    let recorded = |phase: f64| {
        let data = Data::new("signals");
        data.apply(Table::new("Signal", Ids::count(rows))).expect("valid");
        for t in 0..2000_u32 {
            let v = |row: u32| 0.5 + 0.4 * (f64::from(t) * 0.01 * f64::from(row + 2) + phase).sin();
            let (v, w): (Vec<f64>, Vec<f64>) = (0..rows).map(|row| (v(row), 1.0 - v(row))).unzip();
            data.apply(Patch::new().append("Signal", [f64::from(t)], [("v", v), ("w", w)])).expect("frame");
        }
        data
    };
    let axis = Axis { grid: false, hidden: true, ..Axis::default() };
    let scene = |trace: &str| {
        Scene::new(Plot { x: axis.clone(), y: axis.clone(), ..Plot::default() })
            .theme(plain_theme())
            .draw(Lines::of("signals", "Signal").trace(trace).color(Color::rgb(1.0, 0.0, 0.0)).width(2.0))
    };
    let drawn = |pixels: &[[u8; 4]]| pixels.iter().filter(|p| p[0] > 128).count();
    let shown = |view: &mut View| {
        view.set_camera(Camera::Plot { x: [0.0, 1999.0], y: Some([0.0, 1.0]), follow: None });
        frame(&gpu, view).pixels()
    };
    let (first, second) = (recorded(0.0), recorded(1.0));
    let mut view = View::new(&gpu, scene("v"));
    view.set_sources([&first]).expect("a source");
    let whole = drawn(&shown(&mut view));
    // Every frame until the view settles shows a whole plot: what it showed, then what replaced it.
    let replaced = |view: &mut View, what: &str| {
        let mut frames = 0;
        while view.needs_render() {
            let covered = drawn(&step(&gpu, view).pixels());
            assert!(covered * 10 > whole * 9, "{what}, frame {frames}: {covered} of {whole} pixels");
            frames += 1;
        }
        assert!(frames > 2, "{what} takes more than a frame's allowance: {frames}");
    };
    view.set_scene(scene("w"));
    replaced(&mut view, "another field");
    view.set_sources([&second]).expect("a source");
    replaced(&mut view, "another source");
    let mut fresh = View::new(&gpu, scene("w"));
    fresh.set_sources([&second]).expect("a source");
    assert!(shown(&mut view) == shown(&mut fresh), "replaced over several frames, it equals one drawn whole");
    assert_eq!(common::errors(&mut view), []);
}

#[test]
fn a_named_plot_trace_can_be_replaced_by_a_geometry_line() {
    let gpu = gpu();
    let data = Data::new("d");
    let path = Table::new("Path", Ids::count(1)).field("geometry", vec![vec![[-40., 0.], [40., 0.]]]);
    data.apply(path).unwrap();
    data.apply(Patch::new().append("Path", [0., 1.], [("v", vec![0.; 2])])).unwrap();
    let line = || Lines::of("d", "Path").named("line").width(4.).color(Color::WHITE);
    let mut view = View::new(&gpu, Scene::new(Plot::default()).theme(plain_theme()).draw(line().trace("v")));
    view.set_sources([&data]).unwrap();
    view.set_camera(Camera::Plot { x: [0., 1.], y: Some([-1., 1.]), follow: None });
    frame(&gpu, &mut view);
    let destination = Scene::new(plane()).theme(plain_theme()).draw(line());
    view.set_scene(destination.clone());
    view.set_camera(camera());
    let mut fresh = View::new(&gpu, destination);
    fresh.set_sources([&data]).unwrap();
    fresh.set_camera(camera());
    let expected = frame(&gpu, &mut fresh).pixels();
    assert!(at(&expected, SIZE / 2, SIZE / 2)[0] > 200);
    assert!(frame(&gpu, &mut view).pixels() == expected, "the switched scene draws the entire geometry line");
}

#[test]
fn a_budgeted_trace_updates_while_its_offset_keeps_changing() {
    let gpu = gpu();
    gpu.set_budget(Budget { draw_per_frame: Some(64), ..gpu.budget() });
    let data = Data::new("signals");
    let rows = |offset: f64| Table::new("Signal", Ids::count(4)).field("offset", vec![offset; 4]);
    data.apply(rows(0.)).unwrap();
    let times: Vec<_> = (0..2000).map(f64::from).collect();
    let values: Vec<_> =
        times.iter().flat_map(|t| (0..4).map(move |r| (t * 0.016).sin() * 0.15 + f64::from(r) * 0.02)).collect();
    data.apply(Patch::new().append("Signal", times, [("v", values)])).unwrap();
    let axis = Axis { grid: false, hidden: true, ..Axis::default() };
    let scene = |name: &str| {
        let line = Lines::of("signals", "Signal")
            .named(name)
            .trace(field("v") + field("offset"))
            .width(2.)
            .color(Color::WHITE);
        Scene::new(Plot { x: axis.clone(), y: axis.clone(), ..Plot::default() })
            .theme(plain_theme())
            .ease(std::time::Duration::ZERO)
            .draw(line)
    };
    let camera = Camera::Plot { x: [0., 1999.], y: Some([-0.5, 1.5]), follow: None };
    let open = |name: &str| {
        let mut view = View::new(&gpu, scene(name));
        view.set_sources([&data]).unwrap();
        view.set_camera(camera);
        view
    };
    let mut view = open("first");
    let initial = frame(&gpu, &mut view).pixels();
    // Hand the displayed layer to a replacement just as its offsets start changing.
    view.set_scene(scene("live"));
    let target = common::Target::new(&gpu);
    for i in 0..64 {
        data.apply(Patch::new().set(rows(0.75 + f64::from(i % 2) * 0.05))).unwrap();
        target.draw(&mut view);
    }
    assert!(target.pixels() != initial, "the plot updates before the writes stop");
    assert!(
        frame(&gpu, &mut view).pixels() == frame(&gpu, &mut open("live")).pixels(),
        "all columns reach the final offset"
    );
}

#[test]
fn a_trace_colors_each_sample_by_the_field_its_color_maps() {
    let gpu = gpu();
    // A rising trace, and a field that holds its values but in the middle frames.
    let data = Data::new("signals");
    data.apply(Table::new("Signal", Ids::count(1))).expect("valid");
    for t in 0..=10 {
        let v = f64::from(t) / 10.0;
        let held = (!(4..=6).contains(&t)).then_some(v);
        let fields = [("v", vec![Some(v)]), ("held", vec![held])];
        data.apply(Patch::new().append("Signal", [f64::from(t)], fields)).expect("frame");
        let shifted = f64::from(t) + if (1..10).contains(&t) { 0.25 } else { 0.0 };
        data.apply(Patch::new().append("Signal", [shifted], [("shifted", [v])])).expect("shifted frame");
    }
    let axis = Axis { grid: false, hidden: true, ..Axis::default() };
    let plot = latkit::PlotTheme { playhead: Color::TRANSPARENT };
    let theme = Theme { missing: Color::rgb(1.0, 0.0, 0.0), plot, ..plain_theme() };
    let trace = |color: Expr| Lines::of("signals", "Signal").trace("v").color(color).width(4.0);
    let view_for = |line: Lines, at: f64| {
        let scene = Scene::new(Plot { x: axis.clone(), y: axis.clone(), ..Plot::default() }).theme(theme.clone());
        let mut view = View::new(&gpu, scene.draw(line));
        view.set_camera(Camera::Plot { x: [0.0, 10.0], y: Some([-0.2, 1.2]), follow: None });
        view.set_at(at);
        view.set_sources([&data]).expect("a source");
        view
    };
    let shown = |color, at| view_for(trace(color), at);
    // The trace's pixel at coordinate `t`, where it holds `t / 10`.
    let on = |pixels: &[[u8; 4]], t: f64| {
        let y = (1.2 - t / 10.0) / 1.4 * f64::from(SIZE);
        at(pixels, (t / 10.0 * f64::from(SIZE)) as u32, y.round() as u32)
    };
    let grays = |field_name: &str| field(field_name).colormap(Colormap::GRAYS);
    let early = frame(&gpu, &mut shown(grays("v").domain(0.0..=1.0).into(), 2.0)).pixels();
    let (low, high) = (on(&early, 2.5), on(&early, 7.5));
    assert!(low[3] == 255 && high[3] == 255 && low[0] == low[1], "the trace draws in grays: {low:?}");
    assert!(high[0] > low[0].saturating_add(60), "each sample takes its value's color: {low:?} {high:?}");
    assert!(
        early == frame(&gpu, &mut shown(grays("v").domain(0.0..=1.0).into(), 8.0)).pixels(),
        "whatever the coordinate shown"
    );
    assert!(
        early == frame(&gpu, &mut shown(grays("v").into(), 2.0)).pixels(),
        "a fitted domain spans the values drawn, here 0 to 1"
    );
    let gapped = frame(&gpu, &mut shown(grays("held").domain(0.0..=1.0).into(), 2.0)).pixels();
    assert_eq!(on(&gapped, 2.5), low, "a field holding the trace's values colors it alike");
    let gap = on(&gapped, 5.0);
    assert!(gap[0] > 200 && gap[1] < 60 && gap[2] < 60, "a sample without one takes the missing color: {gap:?}");
    // Equal frame counts and ordinal ranges do not imply equal timestamps.
    let shifted = grays("shifted").domain(0.0..=1.0);
    let missing = theme.missing;
    assert!(
        frame(&gpu, &mut shown(shifted.into(), 8.0)).pixels() == frame(&gpu, &mut shown(missing.into(), 8.0)).pixels(),
        "mismatched timestamps use the missing color"
    );
    let clear = Color::rgba(1.0, 1.0, 1.0, 0.0);
    let stops = [(0.0, clear), (0.2, clear), (0.24, Color::WHITE), (0.26, Color::WHITE), (0.3, clear), (1.0, clear)];
    let map = Colormap::new(latkit::ColormapKind::Sequential, stops).unwrap();
    let opacity: Expr = field("v").colormap(map).domain(0.0..=1.0).into();
    let pixels = frame(&gpu, &mut shown(opacity.clone(), 8.0)).pixels();
    let between: Vec<_> = (21..30).map(|t| on(&pixels, f64::from(t) / 10.0)[0]).collect();
    assert!(between.iter().any(|&v| v > 225), "opacity can peak between two transparent samples: {between:?}");
    assert_eq!(on(&pixels, 7.5), [0, 0, 0, 255], "a transparent stop reveals the background");
    let filled = frame(&gpu, &mut view_for(trace(opacity).fill(-0.2), 8.0)).pixels();
    let inside = |x| at(&filled, x, SIZE * 4 / 5)[0];
    assert!((SIZE / 5..SIZE * 3 / 10).any(|x| inside(x) > 0), "the fill follows the same opacity peak");
    assert_eq!(inside(SIZE * 3 / 4), 0, "a transparent fill reveals the background");
}

#[test]
fn another_fields_color_colors_the_frames_each_pixel_column_draws() {
    let gpu = gpu();
    // A wave over 4,096 frames, and a field of ones that colors it white.
    let data = Data::new("signals");
    data.apply(Table::new("Signal", Ids::count(1))).expect("valid");
    let frames = 4096_u32;
    let times: Vec<f64> = (0..frames).map(f64::from).collect();
    let wave: Vec<f64> = (0..frames).map(|f| 0.5 + 0.4 * (f64::from(f) / 20.0).sin()).collect();
    let ones = vec![1.0; frames as usize];
    data.apply(Patch::new().append("Signal", times, [("v", wave), ("w", ones)])).expect("frames");
    let axis = Axis { grid: false, hidden: true, ..Axis::default() };
    let plot = latkit::PlotTheme { playhead: Color::TRANSPARENT };
    let theme = Theme { missing: Color::rgb(1.0, 0.0, 0.0), plot, ..plain_theme() };
    let color = field("w").colormap(Colormap::GRAYS).domain(0.0..=1.0);
    let line = Lines::of("signals", "Signal").trace("v").color(color).width(2.0);
    let scene = Scene::new(Plot { x: axis.clone(), y: axis, ..Plot::default() }).theme(theme).draw(line);
    let mut view = View::new(&gpu, scene);
    view.set_sources([&data]).expect("a source");
    // Whether the line draws white and red anywhere across `x`.
    let mut drawn = |x: [f64; 2]| {
        view.set_camera(Camera::Plot { x, y: Some([0.0, 1.0]), follow: None });
        let pixels = frame(&gpu, &mut view).pixels();
        let white = pixels.iter().any(|p| p[0] > 200 && p[1] > 200 && p[2] > 200);
        let red = pixels.iter().any(|p| p[0] > 200 && p[1] < 60 && p[2] < 60);
        [white, red]
    };
    assert_eq!(drawn([0.0, 512.0]), [true, false], "4 frames a column take their colors");
    assert_eq!(drawn([0.0, 4096.0]), [true, false], "32 a column draw buckets, colored from their least to greatest");
}

#[test]
fn the_coordinate_colors_a_row_as_shown_and_a_trace_at_each_sample() {
    let gpu = gpu();
    // A rising trace, each value a tenth of its coordinate.
    let data = Data::new("signals");
    data.apply(Table::new("Signal", Ids::count(1))).expect("valid");
    for t in 0..=10 {
        data.apply(Patch::new().append("Signal", [f64::from(t)], [("v", [f64::from(t) / 10.0])])).expect("frame");
    }
    let axis = Axis { grid: false, hidden: true, ..Axis::default() };
    let theme = Theme { plot: latkit::PlotTheme { playhead: Color::TRANSPARENT }, ..plain_theme() };
    let view_for = |color: Expr, at: f64| {
        let line = Lines::of("signals", "Signal").trace("v").color(color).width(4.0);
        let scene = Scene::new(Plot { x: axis.clone(), y: axis.clone(), ..Plot::default() }).theme(theme.clone());
        let mut view = View::new(&gpu, scene.draw(line));
        view.set_camera(Camera::Plot { x: [0.0, 10.0], y: Some([-0.2, 1.2]), follow: None });
        view.set_at(at);
        view.set_sources([&data]).expect("a source");
        view
    };
    let shown = |color: Expr, at: f64| frame(&gpu, &mut view_for(color, at)).pixels();
    let by_value = shown(field("v").colormap(Colormap::GRAYS).domain(0.0..=1.0).into(), 2.0);
    let fixed = coordinate().colormap(Colormap::GRAYS).domain(0.0..=10.0);
    assert!(shown(fixed.into(), 8.0) == by_value, "each sample takes its coordinate's color, wherever shown");
    let fitted = (coordinate() / 10.0).colormap(Colormap::GRAYS);
    assert!(shown(fitted.into(), 2.0) == by_value, "a fitted domain spans the coordinates drawn");
    let all = coordinate().colormap(Colormap::GRAYS).domain_all();
    assert!(shown(all.into(), 2.0) == by_value, "or every coordinate the field holds");
    // A row reads the coordinate shown, and takes its color again as it moves. A color that moves
    // draws through a slate, whose edges may round a step apart.
    let alike = |a: Vec<[u8; 4]>, b: Vec<[u8; 4]>| a.into_iter().zip(b).all(|(a, b)| close(a, b));
    let gray = Color::rgb(0.25, 0.25, 0.25);
    let mut view = view_for(when(coordinate().gt(5.0)).then(Color::WHITE).otherwise(gray), 2.0);
    assert!(alike(frame(&gpu, &mut view).pixels(), shown(gray.into(), 2.0)), "before 5, gray");
    view.set_at(8.0);
    assert!(alike(frame(&gpu, &mut view).pixels(), shown(Color::WHITE.into(), 8.0)), "past 5, white");
}

#[test]
fn a_line_of_x_and_y_draws_each_sample_at_both_values_up_to_the_coordinate_shown() {
    let gpu = gpu();
    // A phasor that turns once around a circle of radius 0.8 over 64 frames.
    let data = Data::new("grid");
    data.apply(Table::new("Bus", Ids::count(1))).expect("valid");
    let turn = |degrees: f64| [0.8 * degrees.to_radians().cos(), 0.8 * degrees.to_radians().sin()];
    for t in 0..=64 {
        let [vr, vi] = turn(f64::from(t) * 360.0 / 64.0);
        data.apply(Patch::new().append("Bus", [f64::from(t)], [("vr", [vr]), ("vi", [vi])])).expect("frame");
    }
    let axis = Axis { grid: false, hidden: true, ..Axis::default() };
    let view_for = |ahead: bool, at: f64, color: Expr| {
        let line = Lines::of("grid", "Bus").trace((field("vr"), field("vi"))).color(color).width(4.0);
        let plot = Plot { x: axis.clone(), y: axis.clone(), ahead };
        let mut view = View::new(&gpu, Scene::new(plot).theme(plain_theme()).draw(line));
        view.set_camera(Camera::Plot { x: [-1.0, 1.0], y: Some([-1.0, 1.0]), follow: None });
        view.set_at(at);
        view.set_sources([&data]).expect("a source");
        view
    };
    // The red the line shows at values `[x, y]` once `view` draws.
    let drawn = |mut view: View| {
        let pixels = frame(&gpu, &mut view).pixels();
        move |[x, y]: [f64; 2]| {
            let [column, row] = view.screen([x, y, 0.0]).expect("on the plot");
            at(&pixels, column as u32, row as u32)[0]
        }
    };
    let around = [22.5, 67.5, 135.0, 180.0, 270.0].map(turn);
    let white = || Expr::from(Color::WHITE);
    // With the coordinate shown in the middle of its x range, no playhead crosses the plot.
    let red = drawn(view_for(true, 0.0, white()));
    assert_eq!(around.map(|p| red(p) > 128), [true; 5], "the whole circle");
    assert!(red([0.0, 0.0]) < 128 && red([0.0, 0.4]) < 128, "nothing across its middle");
    let red = drawn(view_for(false, 16.0, white()));
    let quarter = [true, true, false, false, false];
    assert_eq!(around.map(|p| red(p) > 128), quarter, "a quarter turn, its samples up to the coordinate");
    // A colormap of the coordinate runs from the first sample drawn to the last.
    let by_time = || Expr::from(coordinate().colormap(Colormap::GRAYS));
    let [early, late] = [around[0], around[4]].map(drawn(view_for(true, 0.0, by_time())));
    assert!(early < 64 && late > 128, "{early} early, {late} late");
    let last = drawn(view_for(false, 16.0, by_time()))(around[1]);
    assert!(last > 128, "the last drawn is late: {last}");
    // Its x range shows values, so it follows no coordinate, and a fit frames the values drawn
    // across the plot with the headroom it gives those up it.
    let mut view = view_for(true, 0.0, white());
    view.set_camera(Camera::Plot { x: [-1.0, 1.0], y: None, follow: Some(Follow::Trail) });
    view.set_at(40.0);
    assert_eq!(view.camera(), &Camera::Plot { x: [-1.0, 1.0], y: None, follow: Some(Follow::Trail) });
    view.fit(latkit::Fit::All);
    frame(&gpu, &mut view);
    let Camera::Plot { x, y: None, follow: None } = *view.camera() else { panic!("{:?}", view.camera()) };
    assert!(x.iter().zip([-0.992, 0.992]).all(|(a, b)| (a - b).abs() < 1e-4), "{x:?}");
}

#[test]
fn a_vertex_at_both_fields_marks_where_a_line_of_x_and_y_is_at_the_coordinate_shown() {
    let gpu = gpu();
    let data = Data::new("grid");
    data.apply(Table::new("Bus", Ids::count(1))).expect("valid");
    let turn = |t: f64| [0.8 * (t * 22.5).to_radians().cos(), 0.8 * (t * 22.5).to_radians().sin()];
    for t in 0..=16 {
        let [vr, vi] = turn(f64::from(t));
        data.apply(Patch::new().append("Bus", [f64::from(t)], [("vr", [vr]), ("vi", [vi])])).expect("frame");
    }
    let axis = Axis { grid: false, hidden: true, ..Axis::default() };
    let red = Color::rgb(1.0, 0.0, 0.0);
    let scene = Scene::new(Plot { x: axis.clone(), y: axis, ..Plot::default() })
        .theme(plain_theme())
        .draw(Lines::of("grid", "Bus").trace((field("vr"), field("vi"))).color(Color::WHITE).width(2.0))
        .draw(Vertices::of("grid", "Bus").position(field("vr"), field("vi")).radius(4.0).color(red));
    let mut view = View::new(&gpu, scene);
    view.set_camera(Camera::Plot { x: [-1.0, 1.0], y: Some([-1.0, 1.0]), follow: None });
    view.set_sources([&data]).expect("a source");
    for t in [4.0, 10.0] {
        view.set_at(t);
        let pixels = frame(&gpu, &mut view).pixels();
        let [x, y] = turn(t);
        let [column, row] = view.screen([x, y, 0.0]).expect("on the plot");
        assert!(close(at(&pixels, column as u32, row as u32), [255, 0, 0, 255]), "the dot at frame {t}");
    }
}

#[test]
fn past_its_budget_a_line_of_x_and_y_draws_each_bucket_across_the_values_it_spans() {
    let gpu = gpu();
    // So small a budget that a thousand rows' traces hold buckets of frames, not each frame.
    gpu.set_budget(Budget { bytes: Some(8 << 20), upload_per_frame: Some(32 << 20), ..gpu.budget() });
    let (rows, frames) = (1024_u32, 2048_u32);
    let data = Data::new("grid");
    data.apply(Table::new("Bus", Ids::count(rows))).expect("valid");
    // Every row turns once around a circle of radius 0.8.
    let turn = |degrees: f64| [0.8 * degrees.to_radians().cos(), 0.8 * degrees.to_radians().sin()];
    let samples: Vec<_> = (0..frames).map(|f| turn(f64::from(f) * 360.0 / f64::from(frames))).collect();
    let each =
        |side: usize| samples.iter().flat_map(|p| std::iter::repeat_n(p[side], rows as usize)).collect::<Vec<_>>();
    let times: Vec<f64> = (0..frames).map(f64::from).collect();
    data.apply(Patch::new().append("Bus", times, [("vr", each(0)), ("vi", each(1))])).expect("frames");
    let axis = Axis { grid: false, hidden: true, ..Axis::default() };
    let line = Lines::of("grid", "Bus").trace((field("vr"), field("vi"))).color(Color::WHITE).width(4.0);
    let scene = Scene::new(Plot { x: axis.clone(), y: axis, ..Plot::default() }).theme(plain_theme()).draw(line);
    let mut view = View::new(&gpu, scene);
    view.set_camera(Camera::Plot { x: [-1.0, 1.0], y: Some([-1.0, 1.0]), follow: None });
    view.set_sources([&data]).expect("a source");
    let pixels = frame(&gpu, &mut view).pixels();
    assert_eq!(common::errors(&mut view), []);
    let segments = view.stats().instances;
    assert!(segments < u64::from(rows * (frames - 1)), "fewer segments than frames: {segments}");
    let lit = |[x, y]: [f64; 2]| {
        let [column, row] = view.screen([x, y, 0.0]).expect("on the plot");
        at(&pixels, column as u32, row as u32)[0] > 128
    };
    assert_eq!([22.5, 67.5, 135.0, 180.0, 270.0].map(|d| lit(turn(d))), [true; 5], "the whole circle");
    assert!(!lit([0.0, 0.0]) && !lit([0.0, 0.4]), "nothing across its middle");
}

#[test]
fn a_parametric_line_cannot_draw_or_pick_values_from_disjoint_frames() {
    let gpu = gpu();
    let axis = Axis { grid: false, hidden: true, ..Axis::default() };
    let line = Lines::of("grid", "Bus").trace((field("x"), field("y"))).color(Color::WHITE).width(4.0);
    let scene = Scene::new(Plot { x: axis.clone(), y: axis, ahead: true }).theme(plain_theme()).draw(line);
    for disjoint in [false, true] {
        let data = Data::new("grid");
        let times: Vec<_> = (0..64).map(f64::from).collect();
        let x = (0..64)
            .map(|f| {
                if disjoint && f % 2 == 0 {
                    f64::NAN
                } else if f < 32 {
                    -0.6
                } else {
                    0.6
                }
            })
            .collect::<Vec<_>>();
        let y = (0..64).map(|f| if disjoint && f % 2 == 1 { f64::NAN } else { 0.0 }).collect();
        data.apply(Patch::new().replace(Table::new("Bus", Ids::count(1))).append("Bus", times, [("x", x), ("y", y)]))
            .unwrap();
        let mut view = View::new(&gpu, scene.clone());
        view.set_camera(Camera::Plot { x: [-1.0, 1.0], y: Some([-1.0, 1.0]), follow: None });
        view.set_sources([&data]).unwrap();
        let pixels = frame(&gpu, &mut view).pixels();
        let [x, y] = view.screen([0.0; 3]).unwrap();
        assert_eq!(at(&pixels, x as u32, y as u32)[0] > 128, !disjoint);
        let pending = view.pick([x, y], 2.0);
        assert_eq!(answer(&gpu, &mut view, pending).is_empty(), disjoint);
    }
}

#[test]
fn a_line_of_x_and_y_draws_frames_within_a_pixel_as_one_segment() {
    let gpu = gpu();
    let (rows, frames) = (16_u32, 4096_u32);
    let up = |row: u32| -0.75 + 1.5 * f64::from(row) / f64::from(rows - 1);
    // Each row runs across the plot from -0.6 to 0.6 at its own height, `across` giving the share
    // of the way it has come by each frame. Rows that draw at their own scale draw every frame.
    let shown = |across: &dyn Fn(u32) -> f64, by_row: bool| {
        let data = Data::new("grid");
        data.apply(Table::new("Bus", Ids::count(rows)).field("one", vec![1.0; rows as usize])).expect("valid");
        let times: Vec<f64> = (0..frames).map(f64::from).collect();
        let x = (0..frames).flat_map(|f| (0..rows).map(move |_| -0.6 + 1.2 * across(f)));
        let y = (0..frames).flat_map(|_| (0..rows).map(up));
        data.apply(Patch::new().append("Bus", times, [("vr", x.collect::<Vec<_>>()), ("vi", y.collect())]))
            .expect("frames");
        let axis = Axis { grid: false, hidden: true, ..Axis::default() };
        let x = if by_row { field("vr") * field("one") } else { field("vr") };
        let line = Lines::of("grid", "Bus").trace((x, field("vi"))).color(Color::WHITE).width(2.0);
        let plot = Plot { x: axis.clone(), y: axis, ahead: true };
        let mut view = View::new(&gpu, Scene::new(plot).theme(plain_theme()).draw(line));
        view.set_camera(Camera::Plot { x: [-1.0, 1.0], y: Some([-1.0, 1.0]), follow: None });
        view.set_sources([&data]).expect("a source");
        let pixels = frame(&gpu, &mut view).pixels();
        assert_eq!(common::errors(&mut view), []);
        (pixels, view.stats().instances)
    };
    let every = u64::from(rows * (frames - 1));
    let quarter = f64::from(frames / 4);
    let paths: [&dyn Fn(u32) -> f64; 2] = [
        // Moving a fraction of a pixel a frame: buckets of a few frames each lie within a pixel.
        &|f| f64::from(f) / f64::from(frames - 1),
        // Halfway, it rests for half its frames, which draw as a point.
        &|f| (f64::from(f) / quarter).min(1.0) * 0.5 + (f64::from(f) / quarter - 3.0).clamp(0.0, 1.0) * 0.5,
    ];
    for (path, fewer) in paths.into_iter().zip([2, 4]) {
        let (each, segments) = shown(path, true);
        assert!(segments >= every, "rows at their own scale draw every frame: {segments}");
        let (quiet, segments) = shown(path, false);
        assert!(segments * fewer < every, "{segments} segments");
        let lit = |pixels: &[[u8; 4]]| pixels.iter().map(|p| p[0] > 128).collect::<Vec<_>>();
        assert!(lit(&quiet) == lit(&each), "the pixels every frame lights");
    }
}

#[test]
fn a_line_on_a_plot_fills_to_another_field_or_a_value() {
    let gpu = gpu();
    let data = Data::new("signals");
    data.apply(Table::new("Signal", Ids::count(1))).expect("valid");
    let append = |t: u32| {
        let fields = [("high", vec![0.8]), ("low", vec![0.4])];
        data.apply(Patch::new().append("Signal", [f64::from(t)], fields)).expect("frame");
    };
    (0..=10).for_each(append);
    let axis = Axis { grid: false, hidden: true, ..Axis::default() };
    let scene = |fill: Fill| {
        let mut theme = plain_theme();
        theme.line.fill = 0.5;
        let lines = Lines::of("signals", "Signal").trace("high").fill(fill).color(Color::rgb(1.0, 0.0, 0.0));
        Scene::new(Plot { x: axis.clone(), y: axis.clone(), ..Plot::default() }).theme(theme).draw(lines.width(2.0))
    };
    let shown = |fill: Fill, x: [f64; 2]| {
        let mut view = View::new(&gpu, scene(fill));
        view.set_camera(Camera::Plot { x, y: Some([0.0, 1.0]), follow: None });
        view.set_sources([&data]).expect("a source");
        view
    };
    // The rows of the target where values 0.9, 0.6, and 0.2 lie, and whether each is filled: half
    // the row's red over the black background.
    let filled = |pixels: &[[u8; 4]], value: f64| {
        let [r, g, b, _] = at(pixels, SIZE / 2, ((1.0 - value) * f64::from(SIZE)) as u32);
        assert!(g == 0 && b == 0 && (r == 0 || (110..=145).contains(&r)), "at {value}: {r} {g} {b}");
        r > 0
    };
    let mut band = shown("low".into(), [0.0, 10.0]);
    let pixels = frame(&gpu, &mut band).pixels();
    assert_eq!([0.9, 0.6, 0.2].map(|v| filled(&pixels, v)), [false, true, false], "between the two fields");
    let pixels = frame(&gpu, &mut shown(0.0.into(), [0.0, 10.0])).pixels();
    assert_eq!([0.9, 0.6, 0.2].map(|v| filled(&pixels, v)), [false, true, true], "down to the value");
    // As frames arrive and the range slides, the area keeps up column by column.
    for t in 11..=40 {
        append(t);
        band.set_camera(Camera::Plot { x: [f64::from(t) - 10.0, f64::from(t)], y: Some([0.0, 1.0]), follow: None });
        frame(&gpu, &mut band);
    }
    let slid = frame(&gpu, &mut band).pixels();
    assert!(
        slid == frame(&gpu, &mut shown("low".into(), [30.0, 40.0])).pixels(),
        "drawn column by column, it equals one drawn whole"
    );
    assert!(filled(&slid, 0.6));
}

#[test]
fn scrolling_trace_and_area_draw_across_slate_pages() {
    let gpu = gpu();
    // An area across the plot, which makes its frames multisample, under a level trace.
    let zone = vec![vec![[-1e3, 0.1], [1e3, 0.1], [1e3, 0.3], [-1e3, 0.3], [-1e3, 0.1]]];
    let data = Data::new("signals");
    let tables = Patch::new()
        .set(Table::new("Signal", Ids::count(1)))
        .set(Table::new("Zone", Ids::count(1)).field("geometry", vec![zone]));
    data.apply(tables).expect("valid");
    let append = |t: u32| {
        data.apply(Patch::new().append("Signal", [f64::from(t)], [("v", vec![0.5])])).expect("frame");
    };
    (0..=10).for_each(append);
    let axis = Axis { grid: false, hidden: true, ..Axis::default() };
    let scene = Scene::new(Plot { x: axis.clone(), y: axis, ..Plot::default() })
        .theme(plain_theme())
        .draw(Areas::of("signals", "Zone").color(Color::rgb(0.0, 0.0, 1.0)))
        .draw(Lines::of("signals", "Signal").trace("v").width(4.0).color(Color::rgb(1.0, 0.0, 0.0)));
    let mut view = View::new(&gpu, scene);
    view.set_sources([&data]).expect("a source");
    view.set_camera(Camera::Plot { x: [0.0, 10.0], y: Some([0.0, 1.0]), follow: None });
    // The area's triangles are made on another thread.
    common::settle(&gpu, &mut view);
    let (trace, area) = (SIZE / 2, (0.8 * f64::from(SIZE)) as u32);
    for t in 10..=40 {
        append(t + 1);
        view.set_camera(Camera::Plot { x: [f64::from(t) - 10.0, f64::from(t)], y: Some([0.0, 1.0]), follow: None });
        let pixels = frame(&gpu, &mut view).pixels();
        let (left, right) = (at(&pixels, SIZE / 4, trace), at(&pixels, 3 * SIZE / 4, trace));
        assert!(left[0] > 200 && right[0] > 200, "trace at {t}: {left:?} {right:?}");
        assert!(at(&pixels, SIZE / 2, area)[2] > 200, "at {t}: the area draws");
    }
    assert_eq!(common::errors(&mut view), []);
}

#[test]
fn lines_traced_in_priority_order_draw_their_whole_span() {
    let gpu = gpu();
    let data = Data::new("signals");
    data.apply(Patch::new().axis("time", "s").set(Table::new("Signal", Ids::count(1)).field("rank", vec![1.0])))
        .expect("valid");
    for t in 0..=10 {
        data.apply(Patch::new().append("Signal", [f64::from(t)], [("v", vec![0.5])])).expect("frame");
    }
    let axis = Axis { grid: false, hidden: true, ..Axis::default() };
    let scene = Scene::new(Plot { x: axis.clone(), y: axis, ..Plot::default() }).theme(plain_theme()).draw(
        Lines::of("signals", "Signal").trace("v").priority(field("rank")).color(Color::rgb(1.0, 0.0, 0.0)).width(4.0),
    );
    let mut view = View::new(&gpu, scene);
    view.set_camera(Camera::Plot { x: [0.0, 10.0], y: Some([0.0, 1.0]), follow: None });
    view.set_at(0.0);
    view.set_sources([&data]).expect("a source");
    let pixels = frame(&gpu, &mut view).pixels();
    let center = SIZE / 2;
    // Ordered by priority, the table is drawn as a paged table. Its trace still spans every frame,
    // not only those near the shown coordinate at its start.
    for x in [center - 40, center, center + 40] {
        assert!(close(at(&pixels, x, center), [255, 0, 0, 255]), "at {x}: {:?}", at(&pixels, x, center));
    }
}

#[test]
fn trace_bounds_include_last_points_and_ignore_missing_hidden_and_unfitted_rows() {
    let gpu = gpu();
    let rows = 4097_u32;
    let data = Data::new("signals");
    data.apply(
        Table::new("Signal", Ids::count(rows))
            .field("shown", (0..rows).map(|r| r == 0 || r == rows - 1).collect::<Vec<_>>()),
    )
    .unwrap();
    for t in 0..7 {
        let mut values = vec![1e9; rows as usize];
        values[0] = match t {
            0 => f64::NAN,
            1 => -3.0,
            _ => 2.0,
        };
        values[rows as usize - 1] = match t {
            5 => f64::NAN,
            6 => 13.0,
            _ => 4.0,
        };
        data.apply(Patch::new().append("Signal", [f64::from(t)], [("v", values)])).unwrap();
    }
    let axis = Axis { grid: false, hidden: true, ..Axis::default() };
    let scene = Scene::new(Plot { x: axis.clone(), y: axis, ..Plot::default() })
        .ease(std::time::Duration::ZERO)
        .draw(Lines::of("signals", "Signal").trace("v").visible(field("shown")));
    let mut view = View::new(&gpu, scene);
    view.set_sources([&data]).unwrap();
    view.set_camera(Camera::Plot { x: [0.0, 1.0], y: Some([8.0, 9.0]), follow: None });
    let middle = |view: &View| view.position([SIZE as f32 * 0.5; 2]).unwrap()[1];
    for (fit, fitted) in [
        (latkit::Fit::All, 5.0),
        (latkit::Fit::All, 5.0),
        (latkit::Fit::Rows(vec![latkit::Rows::new("signals", "Signal", [u64::from(rows - 1)])]), 8.5),
    ] {
        view.fit(fit);
        // Until its traces are measured, a fit shows the value range the plot had, never the unit
        // range: the one its camera set, and then with the camera already in place.
        for _ in 0..8 {
            step(&gpu, &mut view);
            assert!(middle(&view) > 4.0, "the range it had, then the traces': {}", middle(&view));
        }
        frame(&gpu, &mut view);
        assert!((middle(&view) - fitted).abs() < 1e-4, "exact finite bounds: {}", middle(&view));
        let Camera::Plot { x, .. } = *view.camera() else { panic!("plot camera") };
        assert_eq!(x, [0.0, 6.0]);
    }
}

#[test]
fn a_plot_without_a_value_range_fits_it_to_its_traces_without_reading_back() {
    let gpu = gpu();
    let data = Data::new("signals");
    data.apply(Table::new("Signal", Ids::count(2))).unwrap();
    for t in 0..64 {
        let v = f64::from(t);
        data.apply(Patch::new().append("Signal", [v], [("v", vec![v, -v])])).unwrap();
    }
    let axis = Axis { grid: false, hidden: true, ..Axis::default() };
    let scene = Scene::new(Plot { x: axis.clone(), y: axis.clone(), ..Plot::default() })
        .ease(std::time::Duration::ZERO)
        .draw(Lines::of("signals", "Signal").trace("v"));
    let mut view = View::new(&gpu, scene);
    view.set_sources([&data]).unwrap();
    // The value range shown: the values at the bottom and top of where marks draw.
    let shown = |view: &View| {
        let [x, y, w, h] = view.area();
        let at = |y: f32| view.position([x + 0.5 * w, y]).expect("a position")[1];
        [at(y + h), at(y)]
    };
    view.set_camera(Camera::Plot { x: [0.0, 63.0], y: None, follow: None });
    frame(&gpu, &mut view);
    let [lo, hi] = shown(&view);
    assert!(lo < -63.0 && hi > 63.0 && hi < 80.0, "the traces' values with headroom: {lo}..{hi}");
    // Narrowed to its first frames, the range follows the values drawn there, fitted from the
    // samples on the CPU: nothing is read back from the GPU.
    let before = gpu.work();
    view.set_camera(Camera::Plot { x: [0.0, 7.0], y: None, follow: None });
    frame(&gpu, &mut view);
    let [lo, hi] = shown(&view);
    assert!(lo < -7.0 && hi > 7.0 && hi < 12.0, "the first frames' values: {lo}..{hi}");
    assert_eq!((gpu.work() - before).readbacks, 0);
    // A trace that scales its field fits to the values it draws, 86 to 114 there, and an axis's
    // least range keeps the fit from closing in on them.
    let least = Axis { min_span: Some(500.0), ..axis.clone() };
    let scaled = Lines::of("signals", "Signal").trace(latkit::field("v") * 2.0 + 100.0);
    let scene =
        Scene::new(Plot { x: axis.clone(), y: least, ..Plot::default() }).ease(std::time::Duration::ZERO).draw(scaled);
    let mut view = View::new(&gpu, scene);
    view.set_sources([&data]).unwrap();
    view.set_camera(Camera::Plot { x: [0.0, 7.0], y: None, follow: None });
    frame(&gpu, &mut view);
    let [lo, hi] = shown(&view);
    assert!((lo + 150.0).abs() < 2.0 && (hi - 350.0).abs() < 2.0, "500 around the values drawn: {lo}..{hi}");
}

#[test]
fn a_plot_fit_frames_the_whole_trace_at_any_shown_coordinate() {
    let gpu = gpu();
    let data = Data::new("signals");
    data.apply(Table::new("Signal", Ids::count(1))).expect("valid");
    for t in 0..=10 {
        data.apply(Patch::new().append("Signal", [f64::from(t) * 6.0], [("v", vec![f64::from(t)])])).expect("frame");
    }
    let scene = Scene::new(Plot::default()).draw(Lines::of("signals", "Signal").trace("v"));
    let mut view = View::new(&gpu, scene);
    view.set_sources([&data]).expect("a source");
    view.set_at(0.0);
    view.fit(latkit::Fit::All);
    frame(&gpu, &mut view);
    let Camera::Plot { x, .. } = *view.camera() else { panic!("a plot camera") };
    assert_eq!(x, [0.0, 60.0], "the whole span, though only its first sample shows");
}

#[test]
fn lines_wait_for_the_first_frame_of_the_field_they_trace() {
    let gpu = gpu();
    let data = Data::new("signals");
    data.apply(Patch::new().axis("time", "s").set(Table::new("Signal", Ids::count(1)))).expect("valid");
    // The color reads the traced field too, and maps every value to coolwarm's red end.
    let red = field("v").colormap(Colormap::named("coolwarm").expect("a catalog colormap")).domain(-1.0..=0.0);
    let scene = Scene::new(Plot::default())
        .theme(plain_theme())
        .draw(Lines::of("signals", "Signal").trace("v").color(red).width(4.0));
    let mut view = View::new(&gpu, scene);
    view.set_sources([&data]).expect("a source");
    frame(&gpu, &mut view);
    assert_eq!(common::errors(&mut view), Vec::new(), "a field not recorded yet is no error");
    assert_eq!(view.failures().count(), 0, "nor for the color that reads it");
    for t in 0..3 {
        data.apply(Patch::new().append("Signal", [f64::from(t)], [("v", vec![f64::from(t)])])).expect("valid");
    }
    view.set_camera(Camera::Plot { x: [0.0, 2.0], y: Some([0.0, 2.0]), follow: None });
    let pixels = frame(&gpu, &mut view).pixels();
    assert!(pixels.iter().any(|p| p[0] > 150 && p[1] < 60), "the trace draws once recorded");
    assert_eq!(common::errors(&mut view), Vec::new());
    assert_eq!(view.failures().count(), 0);
}

#[test]
fn new_data_and_the_scene_reading_it_change_together() {
    let gpu = gpu();
    let dataset = |field_name: &str| {
        let data = Data::new("d");
        data.apply(
            Table::new("T", Ids::count(1)).field("x", vec![0.0]).field("y", vec![0.0]).field(field_name, vec![1.0]),
        )
        .expect("valid");
        data
    };
    let reading = |field_name: &str| {
        Scene::new(plane()).theme(plain_theme()).draw(
            Vertices::of("d", "T")
                .position(field("x"), field("y"))
                .radius(6.0)
                .color(field(field_name).colormap(Colormap::GRAYS).domain(0.0..=1.0)),
        )
    };
    let mut view = View::new(&gpu, reading("a"));
    view.set_camera(camera());
    view.set_sources([dataset("a")]).expect("a source");
    frame(&gpu, &mut view);
    // Data the mark no longer fits, then a scene that fits it, both before the frame: no failure.
    view.set_sources([dataset("b")]).expect("a source");
    view.set_scene(reading("b"));
    let pixels = frame(&gpu, &mut view).pixels();
    assert_eq!(common::failures(&mut view), None);
    let center = SIZE / 2;
    assert!(at(&pixels, center, center)[0] > 200, "the new mark draws: {:?}", at(&pixels, center, center));
    // Data that no mark fits by the frame is reported then, once, and listed until data fits again.
    view.set_sources([dataset("a")]).expect("a source");
    frame(&gpu, &mut view);
    let failures = common::failures(&mut view).expect("a change");
    assert!(failures.len() == 1 && failures[0].to_string().contains("no field b"), "{failures:?}");
    assert_eq!(view.failures().collect::<Vec<_>>(), failures, "failures() lists what was reported");
    view.set_camera(Camera::Map { center: [5.0, 0.0], zoom: 0.0, pitch: 0.0, bearing: 0.0 });
    frame(&gpu, &mut view);
    assert_eq!(common::failures(&mut view), None, "reported once");
    view.set_sources([dataset("b")]).expect("a source");
    frame(&gpu, &mut view);
    assert_eq!(common::failures(&mut view), Some(Vec::new()), "data that fits clears the failure");
}

#[test]
fn a_missing_dataset_is_waited_for_and_a_missing_table_fails() {
    let gpu = gpu();
    let scene =
        Scene::new(plane()).theme(plain_theme()).draw(Vertices::of("d", "Bus").position(field("x"), field("y")));
    let mut view = View::new(&gpu, scene);
    frame(&gpu, &mut view);
    assert!(view.waiting().data, "waits for the dataset it names");
    let data = Data::new("d");
    data.apply(Table::new("Buses", Ids::count(1)).field("x", vec![0.0]).field("y", vec![0.0])).expect("valid");
    view.set_sources([&data]).expect("a source");
    frame(&gpu, &mut view);
    let failures = common::failures(&mut view).expect("a change");
    assert!(failures.len() == 1 && failures[0].to_string().contains("no table 'Bus'"), "{failures:?}");
    assert!(view.complete(), "a failed mark leaves nothing to wait on");
}

#[test]
fn hover_skips_vertices_hidden_below_opaque_markers() {
    let gpu = gpu();
    let data = Data::new("mesh");
    data.apply(
        Patch::new()
            .set(
                Table::new("Vertex", Ids::count(5))
                    .field("x", vec![-40.0, 40.0, 0.0, 0.0, 20.0])
                    .field("y", vec![-30.0, -30.0, 40.0, 0.0, 0.0])
                    .field("z", vec![0.0, 0.0, 0.0, -20.0, 20.0]),
            )
            .set(
                Table::new("Face", Ids::count(1))
                    .reference("a", "Vertex", vec![0_u64])
                    .reference("b", "Vertex", vec![1_u64])
                    .reference("c", "Vertex", vec![2_u64])
                    .field("geometry", vec![vec![vec![[-40.0, -30.0], [40.0, -30.0], [0.0, 40.0], [-40.0, -30.0]]]]),
            ),
    )
    .expect("valid");
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .draw(
            Vertices::of("mesh", "Face")
                .position(0.0, 0.0)
                .elevation(-50.0)
                .radius(40.0)
                .color(Color::rgb(1.0, 0.0, 0.0))
                .pick(false),
        )
        .draw(
            Vertices::of("mesh", "Vertex")
                .position(field("x"), field("y"))
                .elevation(field("z"))
                .radius(3.0)
                .drag(true),
        );
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    frame(&gpu, &mut view);
    let center = SIZE as f32 / 2.0;
    let hover = |view: &mut View, point: [f32; 2]| {
        let modifiers = Modifiers::default();
        view.input(&Input::Move { pointer: 1, point, modifiers, device: Device::Mouse }, common::now());
        frame(&gpu, view);
        view.events().filter_map(|e| if let Event::Hovered { hit, .. } = e { Some(hit) } else { None }).last()
    };
    let above = hover(&mut view, [center + 20.0, center]).expect("a hover event");
    assert_eq!(above.map(|hit| hit.row.id), Some(4_u64.into()), "the vertex above the opaque marker");
    let below = hover(&mut view, [center, center]).expect("a hover event");
    assert_eq!(below, None, "the vertex below the opaque marker is hidden");
}

#[test]
fn a_streamed_tilted_mesh_answers_hover_and_drags() {
    let gpu = gpu();
    // An octahedron standing on the ground, its corners streamed as sampled fields.
    let corners: [[f64; 3]; 6] =
        [[0.0, 0.0, 0.0], [1.0, 0.0, 1.0], [0.0, 1.0, 1.0], [-1.0, 0.0, 1.0], [0.0, -1.0, 1.0], [0.0, 0.0, 2.0]];
    let faces = [[0, 1, 2], [0, 2, 3], [0, 3, 4], [0, 4, 1], [5, 2, 1], [5, 3, 2], [5, 4, 3], [5, 1, 4]];
    let column = |k: usize| corners.iter().map(|c| c[k]).collect::<Vec<_>>();
    let edges: std::collections::BTreeSet<[u64; 2]> = faces
        .iter()
        .flat_map(|f| [[f[0], f[1]], [f[1], f[2]], [f[2], f[0]]])
        .map(|[a, b]| [a.min(b) as u64, a.max(b) as u64])
        .collect();
    let corner = |k: usize| edges.iter().map(|e| e[k]).collect::<Vec<_>>();
    let data = Data::new("mesh");
    data.apply(
        Patch::new()
            .set(Table::new("Vertex", Ids::count(6)))
            .set(Table::new("Edge", Ids::count(edges.len() as u32)).reference("a", "Vertex", corner(0)).reference(
                "b",
                "Vertex",
                corner(1),
            ))
            .append("Vertex", [0.0], [("x", column(0)), ("y", column(1)), ("z", column(2))]),
    )
    .expect("valid");
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .draw(Edges::of("mesh", "Edge").ends("a", "b").width(0.7).pick(false))
        .draw(
            Vertices::of("mesh", "Vertex")
                .position(field("x"), field("y"))
                .elevation(field("z"))
                .radius(2.0)
                .select(false)
                .drag(true),
        );
    let mut view = View::new(&gpu, scene);
    view.set_camera(Camera::Map { center: [0.0; 2], zoom: 0.0, pitch: 58.0, bearing: 30.0 });
    view.fit(latkit::Fit::Bounds { min: [-2.0, -2.0, 0.0], max: [2.0, 2.0, 2.0] });
    view.set_sources([&data]).expect("a source");
    frame(&gpu, &mut view);
    let top = view.screen([0.0, 0.0, 2.0]).expect("the top is in view");
    let (modifiers, device) = (Modifiers::default(), Device::Mouse);
    view.input(&Input::Move { pointer: 1, point: top, modifiers, device }, common::now());
    frame(&gpu, &mut view);
    let hovered = view.events().find_map(|e| if let Event::Hovered { hit, .. } = e { hit } else { None });
    assert_eq!(hovered.map(|hit| hit.row.id), Some(5_u64.into()), "the top vertex is hovered");
    assert_eq!(view.hovered().map(|row| row.id.clone()), Some(5_u64.into()), "and reads as hovered");
    assert_eq!(view.cursor(), latkit::Cursor::Grab);
    view.input(&Input::Down { pointer: 1, point: top, button: Button::Primary, modifiers, device }, common::now());
    view.input(&Input::Move { pointer: 1, point: [top[0], top[1] - 30.0], modifiers, device }, common::now());
    let (phase, position) = view
        .events()
        .find_map(|e| if let Event::Drag { phase, position, .. } = e { Some((phase, position)) } else { None })
        .expect("a drag");
    assert_eq!(phase, Phase::Start);
    assert!(position[2] > 2.0, "dragged up: {position:?}");
}

#[test]
fn long_histories_draw_from_their_levels_of_detail() {
    let gpu = gpu();
    let data = Data::new("signals");
    data.apply(Table::new("Signal", Ids::count(1))).expect("valid");
    // Twenty thousand frames on a 128 pixel plot: buckets of 64 frames, with a spike in one.
    let mut patch = Patch::new();
    for t in 0..20_000 {
        let v = if t == 10_000 { 0.9 } else { 0.1 };
        patch = patch.append("Signal", [f64::from(t)], [("v", vec![v])]);
    }
    data.apply(patch).expect("frames");
    let axis = Axis { grid: false, hidden: true, ..Axis::default() };
    let scene = Scene::new(Plot { x: axis.clone(), y: axis, ..Plot::default() })
        .theme(plain_theme())
        .draw(Lines::of("signals", "Signal").trace("v").color(Color::rgb(1.0, 0.0, 0.0)).width(2.0));
    let mut view = View::new(&gpu, scene.clone());
    view.set_camera(Camera::Plot { x: [0.0, 20_000.0], y: Some([0.0, 1.0]), follow: None });
    view.set_sources([&data]).expect("a source");
    let pixels = frame(&gpu, &mut view).pixels();
    let spike = view.screen([10_000.0, 0.85, 0.0]).expect("on the plot");
    let pixel = at(&pixels, spike[0].round() as u32, spike[1].round() as u32);
    assert!(pixel[0] > 150, "the one-frame spike survives in its bucket: {pixel:?}");
    let base = view.screen([5_000.0, 0.1, 0.0]).expect("on the plot");
    assert!(at(&pixels, base[0].round() as u32, base[1].round() as u32)[0] > 150, "and the level line draws");
    let stats = view.stats();
    assert_eq!(stats.rows, 1);
    // Reusing circular records through overlapping windows and changes of detail must draw
    // exactly what a fresh view draws, including windows that no longer contain the spike.
    for x in [[1000.0, 19_000.0], [9000.0, 11_000.0], [12_000.0, 19_000.0], [0.0, 20_000.0]] {
        let camera = Camera::Plot { x, y: Some([0.0, 1.0]), follow: None };
        view.set_camera(camera);
        let reused = frame(&gpu, &mut view).pixels();
        let mut fresh = View::new(&gpu, scene.clone());
        fresh.set_camera(camera);
        fresh.set_sources([&data]).expect("a source");
        assert_eq!(reused, frame(&gpu, &mut fresh).pixels(), "reused trace records at {x:?}");
    }
}

#[test]
fn frames_report_gpu_time_where_timestamps_are_supported() {
    let gpu = gpu();
    let data = Data::new("graph");
    data.apply(Table::new("Node", Ids::count(1)).field("x", vec![0.0]).field("y", vec![0.0])).expect("valid");
    let scene =
        Scene::new(plane()).theme(plain_theme()).draw(Vertices::of("graph", "Node").position(field("x"), field("y")));
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    if !gpu.device().features().contains(wgpu::Features::TIMESTAMP_QUERY) {
        frame(&gpu, &mut view);
        assert_eq!(view.stats().gpu_ms, 0.0, "an adapter without timestamps reports zero GPU time");
        return;
    }
    for _ in 0..common::SETTLE {
        if view.stats().gpu_ms > 0.0 {
            break;
        }
        common::finish(&gpu);
        step(&gpu, &mut view);
    }
    // The value is in milliseconds. No frame exceeds the deadline `finish` enforces, even on a
    // loaded CPU renderer, whereas a count of nanoseconds would.
    let ms = view.stats().gpu_ms;
    assert!(ms > 0.0 && ms < common::DEADLINE.as_secs_f32() * 1000.0, "{ms} ms");
}

#[test]
fn a_long_polyline_joins_its_segments_across_projection_pages() {
    let gpu = gpu();
    // Center a long row's page boundary on the canvas. A missing endpoint leaves a 12-pixel gap.
    let boundary = (1 << 20) / (3 * 32) - 4;
    let points: Vec<[f64; 2]> = (0..=boundary + 8).map(|i| [f64::from((i - boundary) * 12), 0.0]).collect();
    let data = Data::new("d");
    data.apply(Table::new("Path", Ids::count(1)).field("geometry", vec![points])).unwrap();
    let scene = Scene::new(plane()).theme(plain_theme()).draw(Lines::of("d", "Path").width(3.0).color(Color::WHITE));
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).unwrap();
    let pixels = frame(&gpu, &mut view).pixels();
    for x in 4..SIZE - 4 {
        assert!(at(&pixels, x, SIZE / 2)[0] > 200, "gap at x={x}");
    }
}

#[test]
fn dashes_run_on_across_a_paths_segments() {
    let gpu = gpu();
    // A dashed path of a hundred segments, each a pixel long. If each segment restarted its dashes,
    // each would show only a dash's blank first half, and the path would show nothing.
    let points: Vec<[f64; 2]> = (0..=100).map(|i| [f64::from(i) - 50.0, 0.0]).collect();
    let data = Data::new("d");
    data.apply(Table::new("Path", Ids::count(1)).field("geometry", vec![points])).expect("valid");
    let scene =
        Scene::new(plane()).theme(plain_theme()).draw(Lines::of("d", "Path").width(3.0).dash(true).color(Color::WHITE));
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    let pixels = frame(&gpu, &mut view).pixels();
    let c = SIZE / 2;
    let on = (c - 40..c + 40).filter(|&x| at(&pixels, x, c)[0] > 128).count();
    assert!(on > 20 && on < 60, "dashes cover about half the path: {on} of 80 pixels");
}

/// A view of a 1-pixel gray line from x -50 to 50, with red comets 8 pixels wide, spaced 30 apart
/// with tails of 8 (in position units if `units`). Comets flow at `speed`, or not at all if `None`.
fn comets(gpu: &latkit::Gpu, units: bool, speed: Option<f64>) -> View {
    let data = Data::new("d");
    let path = vec![vec![[-50.0, 0.0], [50.0, 0.0]]];
    data.apply(Table::new("Path", Ids::count(1)).field("geometry", path).field("wide", vec![16.0])).expect("valid");
    let mut view = View::new(gpu, comets_scene(units, speed.map(latkit::Flow::of)));
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    view
}

fn comets_scene(units: bool, flow: Option<latkit::Flow>) -> Scene {
    let length = |v| if units { latkit::Length::Units(v) } else { latkit::Length::Px(v) };
    let theme = latkit::FlowTheme {
        color: Color::rgb(1.0, 0.0, 0.0),
        spacing: length(30.0),
        length: length(8.0),
        width: 8.0.into(),
    };
    let line = Lines::of("d", "Path").width(1.0).color(Color::rgb(0.25, 0.25, 0.25));
    let line = match flow {
        Some(flow) => line.flow(flow),
        None => line,
    };
    Scene::new(plane()).theme(Theme { flow: theme, ..plain_theme() }).ease(std::time::Duration::ZERO).draw(line)
}

/// The x of each comet head along pixel row `y`: the reddest pixel of each run of red.
fn heads(pixels: &[[u8; 4]], y: u32) -> Vec<u32> {
    common::heads_along(pixels, &[[0.0, y as f32], [(SIZE - 1) as f32, y as f32]])
}

#[test]
fn comets_run_wider_than_their_line() {
    let gpu = gpu();
    let mut view = comets(&gpu, false, Some(40.0));
    let c = SIZE / 2;
    let red = |pixels: &[[u8; 4]], y: u32| (c - 45..c + 45).filter(|&x| at(pixels, x, y)[0] > 100).count();
    // Comets never settle, so render a few frames instead of waiting.
    let target = common::Target::new(&gpu);
    for _ in 0..4 {
        target.draw(&mut view);
    }
    let pixels = target.pixels();
    assert!(view.needs_render(), "comets travel every frame");
    // In a run of frames where only comets moved, a frame starts from the still, which holds the
    // backdrop and the line.
    assert_eq!(view.stats().draws, 2, "such a frame draws the still and the comets");
    let beside = red(&pixels, c + 2);
    assert!(beside > 0 && beside < 60, "comets reach past the line, spaced apart: {beside} of 90 pixels");
    assert_eq!(red(&pixels, c + 6), 0, "and no further than their width");
    // A row's own width takes the place of the theme's.
    view.set_scene(comets_scene(false, Some(latkit::Flow::of(40.0).width(field("wide")).length(4.0))));
    for _ in 0..4 {
        target.draw(&mut view);
    }
    assert!(red(&target.pixels(), c + 6) > 0, "a row's comets are as wide as the row says");
    view.set_scene(comets_scene(false, Some(40.0.into())));
    // While the camera pans, comets fade out and rest, and once it holds still they come back.
    for i in 1..=10 {
        view.set_camera(Camera::Map { center: [0.5 * f64::from(i), 0.0], zoom: 0.0, pitch: 0.0, bearing: 0.0 });
        target.draw(&mut view);
    }
    assert_eq!(red(&target.pixels(), c + 2), 0, "comets rest while the camera moves");
    assert!(red(&common::rest(&gpu, &mut view).pixels(), c + 2) > 0, "and come back once it holds still");
    view.set_scene(comets_scene(false, None));
    assert_eq!(red(&frame(&gpu, &mut view).pixels(), c + 2), 0, "a line without flow has no comets");
}

#[test]
fn comets_carry_on_from_where_they_are_when_their_flow_changes() {
    let gpu = gpu();
    let mut view = comets(&gpu, false, Some(40.0));
    for _ in 0..3 {
        step(&gpu, &mut view);
    }
    // Long after the view began, as with a page left open, a long pause moves them only a tenth
    // of a second's travel.
    common::wait(100_000.0);
    let paused = heads(&step(&gpu, &mut view).pixels(), SIZE / 2 + 2);
    let before = heads(&step(&gpu, &mut view).pixels(), SIZE / 2 + 2);
    let moved = |a: &[u32], b: &[u32]| a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(99);
    assert!(!before.is_empty() && moved(&paused, &before) <= 2, "{paused:?} then {before:?}");
    view.set_scene(comets_scene(false, Some(41.0.into())));
    let after = heads(&step(&gpu, &mut view).pixels(), SIZE / 2 + 2);
    assert_eq!(before.len(), after.len(), "{before:?} then {after:?}");
    assert!(moved(&before, &after) <= 2, "a new speed moves comets one frame's travel: {before:?} then {after:?}");
}

#[test]
fn one_marks_comets_can_rest_while_another_keeps_moving() {
    let gpu = gpu();
    let data = Data::new("d");
    for (table, y) in [("Path", 0.), ("Other", 30.)] {
        data.apply(Table::new(table, Ids::count(1)).field("geometry", vec![vec![[-50., y], [50., y]]])).unwrap();
    }
    let scene = |visible: bool, speed| {
        let line = |name: &str, alpha, speed| {
            let mut theme = plain_theme();
            theme.flow = latkit::FlowTheme {
                color: Color::rgba(1., 0., 0., alpha),
                spacing: 30.0.into(),
                length: 8.0.into(),
                width: 8.0.into(),
            };
            Lines::of("d", name).width(1.).theme(theme).flow(speed)
        };
        Scene::new(plane())
            .ease(std::time::Duration::ZERO)
            .draw(line("Path", if visible { 1. } else { 0. }, speed))
            .draw(line("Other", 1., 13.))
    };
    let mut view = View::new(&gpu, scene(true, 24.));
    view.set_camera(camera());
    view.set_sources([&data]).unwrap();
    let y = SIZE / 2 + 2;
    let before = heads(&common::rest(&gpu, &mut view).pixels(), y);
    assert_ne!(before, [] as [u32; 0]);
    view.set_scene(scene(false, 24.));
    assert_eq!(heads(&common::rest(&gpu, &mut view).pixels(), y), [] as [u32; 0]);
    view.set_scene(scene(false, 30.));
    assert_eq!(heads(&common::rest(&gpu, &mut view).pixels(), y), [] as [u32; 0]);
    view.set_scene(scene(true, 30.));
    let after = heads(&step(&gpu, &mut view).pixels(), y);
    assert_eq!(before.len(), after.len());
    assert!(before.iter().zip(&after).all(|(a, b)| a.abs_diff(*b) <= 2), "{before:?} then {after:?}");
}

#[test]
fn comets_follow_their_rows_when_rows_move_without_easing() {
    let gpu = gpu();
    // Two lines whose comets travel at different speeds, so each row's travel distance differs.
    let data = Data::new("d");
    let paths = vec![vec![[-50.0, 30.0], [50.0, 30.0]], vec![[-50.0, 0.0], [50.0, 0.0]]];
    data.apply(Table::new("Path", vec!["a", "b"]).field("geometry", paths).field("speed", vec![17.0, 40.0]))
        .expect("valid");
    let flow = latkit::FlowTheme {
        color: Color::rgb(1.0, 0.0, 0.0),
        spacing: latkit::Length::Px(30.0),
        length: latkit::Length::Px(8.0),
        width: 8.0.into(),
    };
    let line = Lines::of("d", "Path").width(1.0).color(Color::rgb(0.25, 0.25, 0.25)).flow(field("speed"));
    let scene = Scene::new(plane()).theme(Theme { flow, ..plain_theme() }).ease(std::time::Duration::ZERO).draw(line);
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    for _ in 0..40 {
        step(&gpu, &mut view);
    }
    let before = heads(&step(&gpu, &mut view).pixels(), SIZE / 2 + 2);
    // Row b moves to row 0 at once. Its comets continue from where they were, not from a's.
    data.apply(Patch::new().remove("Path", vec!["a"])).expect("valid");
    let after = heads(&step(&gpu, &mut view).pixels(), SIZE / 2 + 2);
    let moved = before.iter().zip(&after).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(99);
    assert!(!before.is_empty() && before.len() == after.len() && moved <= 2, "{before:?} then {after:?}");
}

#[test]
fn comets_in_units_stay_on_their_lines_as_the_view_zooms() {
    let gpu = gpu();
    let c = f64::from(SIZE / 2);
    // Comet heads in position units at zoom 0 and zoom 1, moving so slowly they stay still.
    let heads_at = |units: bool| {
        let mut view = comets(&gpu, units, Some(1e-4));
        [0.0, 1.0].map(|zoom: f64| {
            view.set_camera(Camera::Map { center: [0.0; 2], zoom, pitch: 0.0, bearing: 0.0 });
            let heads = heads(&common::rest(&gpu, &mut view).pixels(), SIZE / 2 + 2);
            heads.into_iter().map(|x| (f64::from(x) - c) / 2f64.powf(zoom)).collect::<Vec<_>>()
        })
    };
    let stayed = |[near, zoomed]: &[Vec<f64>; 2]| zoomed.iter().all(|z| near.iter().any(|n| (n - z).abs() <= 1.5));
    let drawn = heads_at(true);
    assert!(drawn[1].len() >= 2, "comets 30 units apart across 64: {drawn:?}");
    assert!(stayed(&drawn), "comets in units stay where they were: {drawn:?}");
    let on_screen = heads_at(false);
    assert!(!stayed(&on_screen), "comets in pixels keep their spacing on screen instead: {on_screen:?}");
}

#[test]
fn sizes_in_units_clamp_to_their_pixel_limits() {
    let gpu = gpu();
    let data = Data::new("d");
    let node = Table::new("Node", Ids::count(1)).field("x", vec![0.0]).field("y", vec![0.0]);
    let path = vec![vec![[-50.0, 0.0], [50.0, 0.0]]];
    data.apply(node.field("geometry", path).field("least", vec![5.0]).field("most", vec![6.0])).expect("valid");
    let red = Color::rgb(1.0, 0.0, 0.0);
    // The height in pixels of a red mark through the center, at zoom 0 (one unit per pixel).
    let tall = |mark: latkit::Mark| {
        let mut view = View::new(&gpu, Scene::new(plane()).theme(plain_theme()).draw(mark));
        view.set_camera(camera());
        view.set_sources([&data]).expect("a source");
        let pixels = frame(&gpu, &mut view).pixels();
        (0..SIZE).filter(|&y| at(&pixels, SIZE / 2, y)[0] > 128).count()
    };
    let across = |radius: latkit::Size| {
        tall(Vertices::of("d", "Node").position(field("x"), field("y")).radius(radius).color(red).into())
    };
    assert!(across(latkit::units(0.01)) <= 1, "a hundredth of a unit covers at most a pixel");
    let held = across(latkit::units(0.01).at_least(5.0));
    assert!((9..=11).contains(&held), "a radius of at least 5 pixels: {held} across");
    let capped = across(latkit::units(1000.0).at_most(6.0));
    assert!((11..=13).contains(&capped), "a radius of at most 6 pixels: {capped} across");
    // A bound can be each row's own, on a marker and on a stroke.
    let own = across(latkit::units(0.01).at_least(field("least")));
    assert!((9..=11).contains(&own), "a radius of at least the row's 5 pixels: {own} across");
    let line = Lines::of("d", "Node").width(latkit::units(1000.0).at_most(field("most"))).color(red);
    let wide = tall(line.into());
    assert!((5..=7).contains(&wide), "a width of at most the row's 6 pixels: {wide} across");
}

#[test]
fn sizes_in_units_are_degrees_on_the_earth() {
    let gpu = gpu();
    let data = Data::new("d");
    data.apply(Table::new("Node", Ids::count(1)).field("lon", vec![0.0]).field("lat", vec![0.0])).expect("valid");
    let marker =
        Vertices::of("d", "Node").position(field("lon"), field("lat")).radius(latkit::units(0.25)).color(Color::WHITE);
    let ground = Theme { earth: latkit::EarthTheme { ground: Color::BLACK, ..plain_theme().earth }, ..plain_theme() };
    let scene = Scene::new(Earth { grid: latkit::Grid::Off, ..Earth::default() }).theme(ground).draw(marker);
    let mut view = View::new(&gpu, scene);
    // At zoom 6 the world is 256 * 2⁶ pixels around, so a degree spans 45.5 pixels.
    view.set_camera(Camera::Map { center: [0.0; 2], zoom: 6.0, pitch: 0.0, bearing: 0.0 });
    view.set_sources([&data]).expect("a source");
    let pixels = frame(&gpu, &mut view).pixels();
    let across = (0..SIZE).filter(|&x| at(&pixels, x, SIZE / 2)[0] > 128).count();
    assert!((21..=25).contains(&across), "a radius of a quarter degree is 23 pixels across: {across}");
}

#[test]
fn where_depth_varies_the_nearest_mark_shows_whatever_order_it_draws_in() {
    let gpu = gpu();
    let (blue, red) = (Color::rgb(0.0, 0.0, 1.0), Color::rgb(1.0, 0.0, 0.0));
    // Two rows at the same place: the first, drawn first, stands 30 units nearer the camera.
    let data = Data::new("d");
    data.apply(
        Table::new("Node", Ids::count(2))
            .field("x", vec![0.0, 0.0])
            .field("y", vec![0.0, 0.0])
            .field("z", vec![30.0, 0.0])
            .field("near", vec![1.0, 0.0]),
    )
    .expect("valid");
    let vertices = Vertices::of("d", "Node")
        .position(field("x"), field("y"))
        .radius(8.0)
        .color(latkit::when(field("near").gt(0.5)).then(blue).otherwise(red));
    let center = |elevated: bool| {
        let vertices = if elevated { vertices.clone().elevation(field("z")) } else { vertices.clone() };
        let mut view = View::new(&gpu, Scene::new(plane()).theme(plain_theme()).draw(vertices));
        view.set_camera(Camera::Map { center: [0.0; 2], zoom: 0.0, pitch: 0.0, bearing: 0.0 });
        view.set_sources([&data]).expect("a source");
        at(&frame(&gpu, &mut view).pixels(), SIZE / 2, SIZE / 2)
    };
    assert!(close(center(true), [0, 0, 255, 255]), "the nearer row shows: {:?}", center(true));
    assert!(close(center(false), [255, 0, 0, 255]), "on flat ground, the row drawn last shows: {:?}", center(false));
}

/// A view of `lines` drawn between two pairs of buses through `camera`: line 0 raised `raised`
/// units along the x axis, and line 1 on the ground along the y axis, drawn after it. Each line's
/// `near` field is 1 for the raised one.
fn crossing(gpu: &latkit::Gpu, lines: Edges, raised: f64, camera: Camera) -> View {
    let data = Data::new("d");
    data.apply(
        Patch::new()
            .set(
                Table::new("Bus", Ids::count(4))
                    .field("x", vec![-60.0, 60.0, 0.0, 0.0])
                    .field("y", vec![0.0, 0.0, -60.0, 60.0])
                    .field("z", vec![raised, raised, 0.0, 0.0]),
            )
            .set(
                Table::new("Line", Ids::count(2))
                    .reference("from", "Bus", vec![0_u64, 2])
                    .reference("to", "Bus", vec![1_u64, 3])
                    .field("near", vec![1.0, 0.0]),
            ),
    )
    .expect("valid");
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .draw(Vertices::of("d", "Bus").position(field("x"), field("y")).elevation(field("z")))
        .draw(lines.ends("from", "to"));
    let mut view = View::new(gpu, scene);
    view.set_camera(camera);
    view.set_sources([&data]).expect("a source");
    view
}

/// A camera tilted by `pitch` degrees, looking at the ground behind the crossing of [`crossing`]'s
/// lines, so the raised one passes over the other in the middle of the view. `pitch` is 0, or
/// past the 10° by which a row appears raised by all of its elevation.
fn over_crossing(raised: f64, pitch: f64) -> Camera {
    Camera::Map { center: [0.0, raised * pitch.to_radians().tan()], zoom: 0.0, pitch, bearing: 0.0 }
}

/// The four pixels around the middle of the view.
fn middle(pixels: &[[u8; 4]]) -> [[u8; 4]; 4] {
    let m = SIZE / 2;
    [(m - 1, m - 1), (m, m - 1), (m - 1, m), (m, m)].map(|(x, y)| at(pixels, x, y))
}

#[test]
fn where_depth_varies_a_hairline_uses_its_height_at_the_crossing() {
    let gpu = gpu();
    let red = Color::rgb(1.0, 0.0, 0.0);
    let blue = Color::rgb(0.0, 0.0, 1.0);
    // At the center of a pixel red rises through 12, above blue at 10. Its mean height
    // is only 8. Neither line ever covers a whole pixel.
    for (reverse, start) in [(false, 0.), (true, 0.), (false, 12.)] {
        let pair = |a, b| if reverse { vec![b, a] } else { vec![a, b] };
        let scene = Scene::new(plane())
            .theme(plain_theme())
            .table(
                Table::new("Bus", Ids::count(4))
                    .field("x", vec![-59.5, 20.5, 0.5, 0.5])
                    .field("y", vec![-0.5, -0.5, -40.5, 39.5])
                    .field("z", vec![start, 16., 10., 10.]),
            )
            .table(
                Table::new("Line", Ids::count(2))
                    .reference("from", "Bus", pair(0_u64, 2))
                    .reference("to", "Bus", pair(1_u64, 3))
                    .field("kv", if reverse { vec![10., 16.] } else { vec![16., 10.] }),
            )
            .draw(Vertices::local("Bus").position(field("x"), field("y")).elevation(field("z")))
            .draw(
                Edges::local("Line")
                    .ends("from", "to")
                    .width(0.5)
                    .priority(field("kv"))
                    .color(when(field("kv").gt(11.)).then(red).otherwise(blue)),
            );
        let mut view = View::new(&gpu, scene);
        view.set_camera(camera());
        let [r, _, b, _] = at(&frame(&gpu, &mut view).pixels(), SIZE / 2, SIZE / 2);
        assert!(r > b && r < 250, "near line keeps fractional coverage: red {r}, blue {b}");
        if start > 10. {
            assert!(b > 8, "the nearer line blends over the lower stroke without a background seam");
        }
    }
}

#[test]
fn where_depth_varies_a_thin_line_blends_over_the_line_behind_it() {
    let gpu = gpu();
    let (blue, red) = (Color::rgb(0.0, 0.0, 1.0), Color::rgb(1.0, 0.0, 0.0));
    // The raised line is thinner than a pixel, so it covers every pixel only in part. The ground
    // line under it is 4 pixels wide.
    let near = || latkit::when(field("near").gt(0.5));
    let lines = Edges::of("d", "Line").width(near().then(0.75).otherwise(4.0)).color(near().then(blue).otherwise(red));
    let pixels = frame(&gpu, &mut crossing(&gpu, lines, 30.0, camera())).pixels();
    let middle = SIZE / 2;
    let column: Vec<[u8; 4]> = (middle - 3..=middle + 3).map(|y| at(&pixels, middle, y)).collect();
    assert!(
        column.iter().all(|p| p[0] > 64),
        "the ground line shows all along, never cut to the background: {column:?}"
    );
    assert!(column.iter().any(|p| p[2] > 32), "the thin line shows over it: {column:?}");
}

#[test]
fn where_depth_varies_a_translucent_line_hides_nothing_behind_it() {
    let gpu = gpu();
    let (blue, red) = (Color::rgb(0.0, 0.0, 1.0).alpha(0.5), Color::rgb(1.0, 0.0, 0.0));
    let lines = Edges::of("d", "Line").width(4.0).color(latkit::when(field("near").gt(0.5)).then(blue).otherwise(red));
    let pixel = at(&frame(&gpu, &mut crossing(&gpu, lines, 30.0, camera())).pixels(), SIZE / 2, SIZE / 2);
    assert!(pixel[0] > 64 && pixel[2] > 64, "the line behind shows through the translucent one over it: {pixel:?}");
}

#[test]
fn where_depth_varies_rows_a_selection_dims_never_hide_the_selected_ones() {
    let gpu = gpu();
    let (red, blue) = (Color::rgb(1.0, 0.0, 0.0), Color::rgb(0.0, 0.0, 1.0));
    // The ground line is selected, so the raised one over it dims.
    let lines = Edges::of("d", "Line").width(4.0).color(latkit::when(field("near").gt(0.5)).then(red).otherwise(blue));
    let mut view = crossing(&gpu, lines, 30.0, camera());
    view.set_selection([latkit::Rows::new("d", "Line", vec![1_u64])]);
    let pixel = at(&frame(&gpu, &mut view).pixels(), SIZE / 2, SIZE / 2);
    assert!(pixel[2] > pixel[0], "the selected line shows under the dimmed one: {pixel:?}");
}

/// Two crossing lines thinner than a pixel, line 0 blue and line 1 red.
fn thin_lines() -> Edges {
    let near = latkit::when(field("near").gt(0.5));
    Edges::of("d", "Line").width(0.75).color(near.then(Color::rgb(0.0, 0.0, 1.0)).otherwise(Color::rgb(1.0, 0.0, 0.0)))
}

#[test]
fn where_rows_stand_at_different_heights_a_thin_one_blends_over_the_rows_below_it() {
    let gpu = gpu();
    // The raised line is first in its table, so in table order the line below would draw over it.
    for pitch in [0.0, 50.0] {
        let crossed =
            middle(&frame(&gpu, &mut crossing(&gpu, thin_lines(), 30.0, over_crossing(30.0, pitch))).pixels());
        assert!(crossed.iter().all(|p| p[2] > p[0]), "at {pitch}°, the raised line shows on top: {crossed:?}");
    }
}

#[test]
fn great_circles_at_different_heights_draw_lowest_first() {
    let gpu = gpu();
    // The crossing of `crossing`, a degree each way from the origin, along great circles.
    let data = Data::new("d");
    data.apply(
        Patch::new()
            .set(
                Table::new("Bus", Ids::count(4))
                    .field("lon", vec![-1.0, 1.0, 0.0, 0.0])
                    .field("lat", vec![0.0, 0.0, -1.0, 1.0])
                    .field("z", vec![0.1, 0.1, 0.0, 0.0]),
            )
            .set(
                Table::new("Line", Ids::count(2))
                    .reference("from", "Bus", vec![0_u64, 2])
                    .reference("to", "Bus", vec![1_u64, 3])
                    .field("near", vec![1.0, 0.0]),
            ),
    )
    .expect("valid");
    let ground = Theme { earth: latkit::EarthTheme { ground: Color::BLACK, ..plain_theme().earth }, ..plain_theme() };
    let scene = Scene::new(Earth { grid: latkit::Grid::Off, ..Earth::default() })
        .theme(ground)
        .draw(Vertices::of("d", "Bus").position(field("lon"), field("lat")).elevation(field("z")).radius(1.0))
        .draw(thin_lines().ends("from", "to"));
    let mut view = View::new(&gpu, scene);
    view.set_camera(Camera::Map { center: [0.0; 2], zoom: 6.0, pitch: 0.0, bearing: 0.0 });
    view.set_sources([&data]).expect("a source");
    let crossed = middle(&frame(&gpu, &mut view).pixels());
    assert!(crossed.iter().all(|p| p[2] > p[0]), "the raised great circle shows on top: {crossed:?}");
}

#[test]
fn rows_at_one_height_keep_their_order_as_the_camera_tilts() {
    let gpu = gpu();
    // Both lines lie on the ground, so the one later in the table draws on top, as seen from above.
    for pitch in [0.0, 50.0] {
        let crossed = middle(&frame(&gpu, &mut crossing(&gpu, thin_lines(), 0.0, over_crossing(0.0, pitch))).pixels());
        assert!(crossed.iter().all(|p| p[0] > p[2]), "at {pitch}°, the later line shows on top: {crossed:?}");
    }
}

#[test]
fn hover_picks_the_row_drawn_on_top_where_rows_stand_at_different_heights() {
    let gpu = gpu();
    let mut view = crossing(&gpu, thin_lines(), 30.0, camera());
    frame(&gpu, &mut view);
    // Over the crossing, the pointer is as near both lines. The raised one draws on top.
    let point = [SIZE as f32 / 2.0; 2];
    view.input(
        &Input::Move { pointer: 1, point, modifiers: Modifiers::default(), device: Device::Mouse },
        common::now(),
    );
    frame(&gpu, &mut view);
    assert_eq!(view.hovered(), Some(&latkit::Row::new("d", "Line", 0_u64)), "the raised line is hovered");
}

#[test]
fn rows_at_many_heights_draw_lowest_first() {
    let gpu = gpu();
    // A thousand markers smaller than a pixel at one place, at heights on both sides of the ground
    // in a shuffled order. Only the highest, in the middle of the table, is blue.
    let count: u32 = 1000;
    let heights: Vec<f64> = (0..count).map(|i| f64::from((i * 389) % count) * 0.25 - 125.0).collect();
    let top = heights.iter().copied().fold(f64::MIN, f64::max);
    let data = Data::new("d");
    // On the edge between two pixels, so each marker covers half of either and none hides the rest.
    data.apply(
        Table::new("Node", Ids::count(count))
            .field("x", vec![0.5; count as usize])
            .field("y", vec![0.0; count as usize])
            .field("z", heights),
    )
    .expect("valid");
    let markers = Vertices::of("d", "Node").position(field("x"), field("y")).elevation(field("z")).radius(0.4).color(
        latkit::when(field("z").gt(top - 0.1)).then(Color::rgb(0.0, 0.0, 1.0)).otherwise(Color::rgb(1.0, 0.0, 0.0)),
    );
    let mut view = View::new(&gpu, Scene::new(plane()).theme(plain_theme()).draw(markers));
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    let pixel = at(&frame(&gpu, &mut view).pixels(), SIZE / 2, SIZE / 2);
    assert!(pixel[2] > 96, "the highest marker draws last, over the red ones: {pixel:?}");
}

#[test]
fn where_depth_varies_a_marker_smaller_than_a_pixel_shows_over_a_line_under_it() {
    let gpu = gpu();
    let data = Data::new("d");
    // A bus raised 30 units over the middle of a line drawn after it, between two others on the ground.
    data.apply(
        Patch::new()
            .set(
                Table::new("Bus", Ids::count(3))
                    .field("x", vec![0.0, -60.0, 60.0])
                    .field("y", vec![0.0, 0.0, 0.0])
                    .field("z", vec![30.0, 0.0, 0.0]),
            )
            .set(Table::new("Line", Ids::count(1)).reference("from", "Bus", vec![1_u64]).reference(
                "to",
                "Bus",
                vec![2_u64],
            )),
    )
    .expect("valid");
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .draw(
            Vertices::of("d", "Bus")
                .position(field("x"), field("y"))
                .elevation(field("z"))
                .radius(0.4)
                .color(Color::rgb(0.0, 0.0, 1.0)),
        )
        .draw(Edges::of("d", "Line").ends("from", "to").width(4.0).color(Color::rgb(1.0, 0.0, 0.0)));
    let mut view = View::new(&gpu, scene);
    view.set_camera(Camera::Map { center: [0.0; 2], zoom: 0.0, pitch: 0.0, bearing: 0.0 });
    view.set_sources([&data]).expect("a source");
    // The bus covers the pixel only in part, so it tints the line there instead of hiding it.
    let pixel = at(&frame(&gpu, &mut view).pixels(), SIZE / 2, SIZE / 2);
    assert!(
        pixel[2] > 16 && pixel[0] > 64,
        "the raised bus shows over the line drawn after it, however small: {pixel:?}"
    );
}

#[test]
fn a_raised_vertex_hides_an_edge_passing_under_it() {
    let gpu = gpu();
    let data = Data::new("d");
    // A bus raised 30 units over the middle of a line between two others on the ground.
    data.apply(
        Patch::new()
            .set(
                Table::new("Bus", Ids::count(3))
                    .field("x", vec![0.0, -60.0, 60.0])
                    .field("y", vec![0.0, 0.0, 0.0])
                    .field("z", vec![30.0, 0.0, 0.0]),
            )
            .set(Table::new("Line", Ids::count(1)).reference("from", "Bus", vec![1_u64]).reference(
                "to",
                "Bus",
                vec![2_u64],
            )),
    )
    .expect("valid");
    // The edge draws after the vertices, so in order it would cross the raised bus.
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .draw(
            Vertices::of("d", "Bus")
                .position(field("x"), field("y"))
                .elevation(field("z"))
                .radius(10.0)
                .color(Color::rgb(0.0, 0.0, 1.0)),
        )
        .draw(Edges::of("d", "Line").ends("from", "to").width(4.0).color(Color::rgb(1.0, 0.0, 0.0)));
    let mut view = View::new(&gpu, scene);
    view.set_camera(Camera::Map { center: [0.0; 2], zoom: 0.0, pitch: 0.0, bearing: 0.0 });
    view.set_sources([&data]).expect("a source");
    let pixel = at(&frame(&gpu, &mut view).pixels(), SIZE / 2, SIZE / 2);
    assert!(close(pixel, [0, 0, 255, 255]), "the raised bus hides the line under it: {pixel:?}");
}

#[test]
fn looking_straight_down_a_raised_row_draws_over_its_ground_position() {
    let gpu = gpu();
    let data = Data::new("d");
    // Two buses at one place 40 units off center: one raised 60 units, one on the ground and drawn
    // after it. In perspective, the raised one would appear 18 pixels further out.
    data.apply(
        Table::new("Bus", Ids::count(2))
            .field("x", vec![40.0, 40.0])
            .field("y", vec![0.0, 0.0])
            .field("z", vec![60.0, 0.0]),
    )
    .expect("valid");
    let raised = Color::rgb(0.0, 0.0, 1.0);
    let ground = Color::rgb(1.0, 0.0, 0.0);
    let scene = Scene::new(plane()).theme(plain_theme()).draw(
        Vertices::of("d", "Bus")
            .position(field("x"), field("y"))
            .elevation(field("z"))
            .radius(4.0)
            .color(latkit::when(field("z").gt(0.5)).then(raised).otherwise(ground)),
    );
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    let pixel = at(&frame(&gpu, &mut view).pixels(), SIZE / 2 + 40, SIZE / 2);
    assert!(close(pixel, [0, 0, 255, 255]), "the raised bus shows over its ground position: {pixel:?}");
}

#[test]
fn nets_join_their_members_as_stars() {
    let gpu = gpu();
    let data = Data::new("d");
    data.apply(
        Patch::new().set(Table::new("Net", Ids::count(1))).set(
            Table::new("Bus", Ids::count(3))
                .field("x", vec![-30.0, 30.0, 0.0])
                .field("y", vec![-15.0, -15.0, 30.0])
                .reference("net", "Net", vec![0_u64, 0, 0]),
        ),
    )
    .expect("valid");
    let buses = Vertices::of("d", "Bus").position(field("x"), field("y")).radius(2.0).color(Color::rgb(0.0, 0.0, 1.0));
    let net = Edges::of("d", "Net").joins("Bus", "net").width(2.0).color(Color::rgb(1.0, 0.0, 0.0));
    let mut view = View::new(&gpu, Scene::new(plane()).theme(plain_theme()).draw(net).draw(buses));
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    let pixels = frame(&gpu, &mut view).pixels();
    let red = |x: u32, y: u32| at(&pixels, x, y)[0] > 128;
    // The members' center is the origin. The spokes meet there and run out to each member.
    let c = SIZE / 2;
    assert!(red(c, c), "the star's middle");
    assert!(red(c, c - 15), "the spoke up to the member at the top (y up)");
    assert!(!red(c + 20, c - 20), "nothing where no spoke runs");
}

#[test]
fn a_categorical_map_with_values_colors_each_row_by_the_value_it_equals() {
    let gpu = gpu();
    let data = Data::new("d");
    let rows = Table::new("V", Ids::count(3)).field("x", vec![-30.0, 0.0, 30.0]).field("y", vec![0.0; 3]);
    data.apply(rows.field("kind", vec!["gas", "wind", "coal"])).expect("valid");
    let (red, green, blue) = (Color::rgb(1.0, 0.0, 0.0), Color::rgb(0.0, 1.0, 0.0), Color::rgb(0.0, 0.0, 1.0));
    let kinds = Colormap::new(latkit::ColormapKind::Categorical, [red, green]).expect("colors").values(["gas", "wind"]);
    let scene = Scene::new(plane())
        .theme(Theme { missing: blue, ..plain_theme() })
        .draw(Vertices::of("d", "V").position(field("x"), field("y")).radius(8.0).color(field("kind").colormap(kinds)));
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    let pixels = frame(&gpu, &mut view).pixels();
    let c = SIZE / 2;
    let colors = [-30_i32, 0, 30].map(|x| at(&pixels, (c as i32 + x) as u32, c));
    assert!(close(colors[0], [255, 0, 0, 255]) && close(colors[1], [0, 255, 0, 255]), "each value's color: {colors:?}");
    assert!(close(colors[2], [0, 0, 255, 255]), "a value among none takes the missing color: {colors:?}");
}

#[test]
fn a_plane_whose_y_grows_down_draws_greater_y_lower() {
    let gpu = gpu();
    let data = Data::new("d");
    data.apply(Table::new("V", Ids::count(1)).field("x", vec![0.0]).field("y", vec![30.0])).expect("valid");
    let down = latkit::Plane { y: latkit::Vertical::Down, ..plane() };
    let scene = Scene::new(down)
        .theme(plain_theme())
        .draw(Vertices::of("d", "V").position(field("x"), field("y")).radius(6.0).color(Color::WHITE));
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    let pixels = frame(&gpu, &mut view).pixels();
    let c = SIZE / 2;
    assert!(close(at(&pixels, c, c + 30), [255; 4]), "below the middle: {:?}", at(&pixels, c, c + 30));
    assert!(close(at(&pixels, c, c - 30), [0, 0, 0, 255]), "and not above it");
}

#[test]
fn glow_changes_only_the_exterior_and_tracks_row_updates() {
    let gpu = gpu();
    let data = Data::new("d");
    let nodes = |level| Table::columns("Bus").field("x", vec![0.0]).field("y", vec![0.0]).field("level", vec![level]);
    data.apply(nodes(1.0)).unwrap();
    let base =
        Vertices::of("d", "Bus").position(field("x"), field("y")).radius(6.0).color(Color::rgba(0.0, 0.2, 1.0, 0.5));
    let scene = |mark| Scene::new(plane()).theme(plain_theme()).ease(std::time::Duration::ZERO).draw(mark);
    let mut view = View::new(&gpu, scene(base.clone()));
    view.set_sources([&data]).unwrap();
    view.set_camera(camera());
    let before = frame(&gpu, &mut view).pixels();
    let mid = SIZE / 2;
    view.set_scene(scene(base.glow(latkit::Glow::new(12.0).opacity(field("level")).color(Color::rgb(1.0, 0.0, 0.0)))));
    let after = frame(&gpu, &mut view).pixels();
    assert_eq!(at(&before, mid, mid), at(&after, mid, mid));
    assert!(at(&after, mid + 10, mid)[0] > at(&before, mid + 10, mid)[0] + 20);
    assert_eq!(at(&after, mid + 20, mid), at(&before, mid + 20, mid));
    let picked = view.pick([(mid + 12) as f32, mid as f32], 0.0);
    assert_eq!(answer(&gpu, &mut view, picked), Vec::<latkit::Hit>::new());
    data.apply(nodes(0.0)).unwrap();
    assert_eq!(before, frame(&gpu, &mut view).pixels());
}

#[test]
fn stroke_glow_respects_dash_gaps_and_row_color() {
    let gpu = gpu();
    let data = Data::new("d");
    let path = vec![[-50.0, 0.0], [0.0, 0.0], [50.0, 0.0]];
    data.apply(Table::columns("Path").field("geometry", vec![path])).unwrap();
    let mark = Lines::of("d", "Path").width(4.0).dash(true).color(Color::rgb(0.0, 1.0, 0.0));
    let scene = |line| Scene::new(plane()).theme(plain_theme()).draw(line);
    let mut view = View::new(&gpu, scene(mark.clone()));
    view.set_sources([&data]).unwrap();
    view.set_camera(camera());
    let before = frame(&gpu, &mut view).pixels();
    view.set_scene(scene(mark.glow(latkit::Glow::new(9.0).opacity(0.8))));
    let after = frame(&gpu, &mut view).pixels();
    let y = SIZE / 2;
    let mut ink = 0;
    let mut gap = 0;
    for x in y - 36..y + 36 {
        assert_eq!(at(&before, x, y), at(&after, x, y));
        if at(&before, x, y)[1] > 245 {
            assert!(at(&after, x, y + 5)[1] > at(&before, x, y + 5)[1] + 20);
            ink += 1;
        } else if at(&before, x, y)[1] == 0 {
            assert_eq!(at(&before, x, y + 5), at(&after, x, y + 5));
            gap += 1;
        }
    }
    assert!(ink > 0 && gap > 0);
}

#[test]
fn glowing_sloped_edges_keep_their_depth_and_endpoint_gradient() {
    let gpu = gpu();
    let data = Data::new("d");
    data.apply(
        Patch::new()
            .set(
                Table::columns("Bus")
                    .field("x", vec![-45.0, 45.0])
                    .field("y", vec![0.0, 0.0])
                    .field("z", vec![0.0, 24.0])
                    .field("end", vec![0.0, 1.0]),
            )
            .set(Table::columns("Link").reference("from", "Bus", [0_u64]).reference("to", "Bus", [1_u64])),
    )
    .unwrap();
    let nodes = Vertices::of("d", "Bus")
        .position(field("x"), field("y"))
        .elevation(field("z"))
        .color(latkit::when(field("end").gt(0.5)).then(Color::rgb(1.0, 0.0, 0.0)).otherwise(Color::rgb(0.0, 0.0, 1.0)));
    let edges = Edges::of("d", "Link").ends("from", "to").width(5.0);
    let scene = |mark: Edges| Scene::new(plane()).theme(plain_theme()).draw(nodes.clone()).draw(mark);
    let mut view = View::new(&gpu, scene(edges.clone()));
    view.set_sources([&data]).unwrap();
    view.set_camera(over_crossing(12.0, 35.0));
    let before = frame(&gpu, &mut view).pixels();
    view.set_scene(scene(edges.glow(latkit::Glow::new(16.0).color(Color::WHITE).opacity(0.8))));
    let after = frame(&gpu, &mut view).pixels();
    let mut gradient = 0;
    for (&a, &b) in before.iter().zip(&after) {
        if a[0] > 20 && a[2] > 20 && u16::from(a[0]) + u16::from(a[2]) >= 254 {
            assert!(close(a, b), "interior color {a:?} became {b:?}");
            gradient += 1;
        }
    }
    assert!(gradient > 50);
    assert_ne!(before, after);
}

#[test]
fn a_glow_brighter_than_its_mark_meets_the_outline_without_a_dark_seam() {
    let gpu = gpu();
    let data = Data::new("d");
    data.apply(Table::columns("Bus").field("x", vec![0.0]).field("y", vec![0.0])).unwrap();
    // A light gray disc under a white glow at full opacity: from the disc out through its
    // antialiased outline into the glow, nothing is darker than the disc.
    let gray = Color::rgb(0.6, 0.6, 0.6);
    let disc = Vertices::of("d", "Bus").position(field("x"), field("y")).radius(10.5).color(gray);
    let scene = |mark| Scene::new(plane()).theme(plain_theme()).ease(std::time::Duration::ZERO).draw(mark);
    let mut view = View::new(&gpu, scene(disc.clone()));
    view.set_sources([&data]).unwrap();
    view.set_camera(camera());
    let mid = SIZE / 2;
    let core = at(&frame(&gpu, &mut view).pixels(), mid, mid)[1];
    view.set_scene(scene(disc.glow(latkit::Glow::new(12.0).opacity(1.0).color(Color::WHITE))));
    let lit = frame(&gpu, &mut view).pixels();
    let across: Vec<u8> = (0..14).map(|d| at(&lit, mid + d, mid)[1]).collect();
    assert_eq!(across[0], core, "the disc keeps its color");
    assert!(across.iter().all(|&g| g + 2 >= core), "darker than the disc along its outline: {across:?}");
    assert!(across[12] > core, "the glow is brighter than the disc: {across:?}");
}

#[test]
fn a_glow_its_mark_cannot_draw_is_left_out_and_the_mark_still_draws() {
    let gpu = gpu();
    let data = Data::new("d");
    data.apply(Table::columns("Bus").field("x", vec![0.0]).field("y", vec![0.0])).unwrap();
    let disc = Vertices::of("d", "Bus").position(field("x"), field("y")).radius(6.0);
    let scene = |mark| Scene::new(plane()).theme(plain_theme()).ease(std::time::Duration::ZERO).draw(mark);
    let mut view = View::new(&gpu, scene(disc.clone()));
    view.set_sources([&data]).unwrap();
    view.set_camera(camera());
    let plain = frame(&gpu, &mut view).pixels();
    assert!(at(&plain, SIZE / 2, SIZE / 2)[3] > 0, "the disc draws");
    // A radius out of range, and a marker with no outline a glow follows.
    let diamond = disc.clone().marker(latkit::Marker::Shape(latkit::Shape::Diamond));
    let cases = [
        (disc.clone().glow(latkit::Glow::new(-1.0)), disc.clone(), "marks[0].glow.radius"),
        (diamond.clone().glow(latkit::Glow::new(8.0)), diamond, "marks[0].glow"),
    ];
    for (glowing, without, path) in cases {
        view.set_scene(scene(glowing));
        let drawn = frame(&gpu, &mut view).pixels();
        let failures: Vec<String> = view.failures().map(|failure| failure.to_string()).collect();
        assert!(matches!(&failures[..], [only] if only.starts_with(path)), "{failures:?}");
        // The same picture as the mark without the glow, not an empty one.
        assert!(at(&drawn, SIZE / 2, SIZE / 2)[3] > 0, "{path}: the mark draws");
        view.set_scene(scene(without));
        assert_eq!(frame(&gpu, &mut view).pixels(), drawn, "{path}");
    }
}
