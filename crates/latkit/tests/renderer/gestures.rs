//! Interaction events. A secondary click, or a touch held still, requests a menu of the rows under
//! it. Two fingers move the camera as their inputs say, and one left down pans on. Dragging from a vertex with the connect input connects to the vertex it is released over,
//! and dragging an edge detaches its nearer end. A dragged row keeps its grab point under the pointer, and the drag's
//! patch moves it there. On a plot, dragging the playhead line or clicking moves the coordinate shown,
//! and a drag elsewhere pans. A double click opens the row
//! it hits, clicking again cycles through the rows under the point, and Delete reports the
//! selection. Keys can step through rows too.
//!
//! Hover is reported whether or not it glows, and follows the frame. Setters emit no events. A scene's first frame requests every pipeline its input can use.
//! The wheel zooms as the controls say, and reduced motion applies every move at once. A flight
//! takes the seconds it is given. A zoom slows into its limit, and a flat map shows past its edge
//! with the camera's center on the world.

use std::time::Duration;

use crate::common::{self, SIZE, TICK, camera, frame, gpu, plain_theme, plane, step};
use latkit::{
    Action, Button, Camera, Controls, Data, Device, Edges, End, Event, Gestures, Ids, Input, Key, Lines, Modifiers,
    Motion, Patch, Phase, Row, Rows, Scene, Table, Vertices, View, field,
};

const C: f32 = SIZE as f32 / 2.0;

/// Three nodes and a link from node 1 to node 3, which stands above the other two.
fn graph() -> Data {
    let data = Data::new("graph");
    data.apply(
        Patch::new()
            .set(
                Table::new("Node", vec![1_u64, 2, 3])
                    .field("x", vec![-40.0, 40.0, 0.0])
                    .field("y", vec![0.0, 0.0, 40.0]),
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

/// The graph on a plane, with nodes 16 pixels across.
fn scene(controls: Controls) -> Scene {
    Scene::new(plane())
        .theme(plain_theme())
        .controls(controls)
        .draw(Edges::of("graph", "Link").ends("from", "to").width(3.0))
        .draw(Vertices::of("graph", "Node").position(field("x"), field("y")).radius(8.0))
}

fn view(gpu: &latkit::Gpu, controls: Controls) -> View {
    view_of(gpu, controls, &graph())
}

/// A view of `graph`, rendered until settled.
fn view_of(gpu: &latkit::Gpu, controls: Controls, graph: &Data) -> View {
    let mut view = View::new(gpu, scene(controls));
    view.set_camera(camera());
    view.set_sources([graph]).expect("a source");
    frame(gpu, &mut view);
    view
}

fn editing() -> Controls {
    Controls { delete: true, ..with(&[("alt+primary", Action::Connect)]) }
}

/// The default controls with the inputs `keys` name taking their actions.
fn with(keys: &[(&str, Action)]) -> Controls {
    let gestures = keys.iter().try_fold(Gestures::default(), |g, (key, action)| g.with(key, *action));
    Controls { gestures: gestures.expect("inputs"), ..Controls::default() }
}

/// Feeds `inputs`, rendering two frames after each, then renders until `wanted` matches an event.
fn after<T>(gpu: &latkit::Gpu, view: &mut View, inputs: &[Input], wanted: impl Fn(&Event) -> Option<T>) -> T {
    for input in inputs {
        view.input(input, common::now());
        step(gpu, view);
        step(gpu, view);
    }
    for _ in 0..common::SETTLE {
        if let Some(found) = view.events().find_map(|e| wanted(&e)) {
            return found;
        }
        step(gpu, view);
    }
    panic!("the event arrives within {} frames", common::SETTLE);
}

fn down(point: [f32; 2], button: Button) -> Input {
    Input::Down { pointer: 1, point, button, modifiers: Modifiers::default(), device: Device::Mouse }
}

fn moved(point: [f32; 2]) -> Input {
    Input::Move { pointer: 1, point, modifiers: Modifiers::default(), device: Device::Mouse }
}

fn up(point: [f32; 2]) -> Input {
    Input::Up { pointer: 1, point, modifiers: Modifiers::default() }
}

/// Alt held, which connects a primary drag in the `editing` controls.
const ALT: Modifiers = Modifiers { alt: true, shift: false, control: false, meta: false };

/// A drag with Alt held from `from` through `through` to a release at `to`.
fn alt_drag(from: [f32; 2], through: &[[f32; 2]], to: [f32; 2]) -> Vec<Input> {
    let moved = |point| Input::Move { pointer: 1, point, modifiers: ALT, device: Device::Mouse };
    let mut inputs = vec![
        moved(from),
        Input::Down { pointer: 1, point: from, button: Button::Primary, modifiers: ALT, device: Device::Mouse },
    ];
    inputs.extend(through.iter().map(|&point| moved(point)));
    inputs.extend([moved(to), Input::Up { pointer: 1, point: to, modifiers: ALT }]);
    inputs
}

fn key(key: Key) -> Input {
    Input::Key { key, down: true, modifiers: Modifiers::default() }
}

fn connected(e: &Event) -> Option<(End, Option<End>, Option<Row>)> {
    if let Event::Connect { from, to, edge, .. } = e { Some((from.clone(), to.clone(), edge.clone())) } else { None }
}

#[test]
fn secondary_clicks_request_a_menu() {
    let gpu = gpu();
    let mut view = view(&gpu, editing());
    let at = [C - 40.0, C];
    let inputs = [moved(at), down(at, Button::Secondary), up(at)];
    let menu = |e: &Event| {
        if let Event::Menu { hits, trigger } = e { Some((hits.clone(), trigger.device)) } else { None }
    };
    let (hits, device) = after(&gpu, &mut view, &inputs, menu);
    assert_eq!(device, Device::Mouse);
    assert_eq!(hits.first().map(|h| h.row.clone()), Some(Row::new("graph", "Node", 1_u64)));
    // The pointer still lies over the node, and the keys point at no row.
    let (hits, device) = after(&gpu, &mut view, &[key(Key::Menu)], menu);
    assert_eq!((hits, device), (Vec::new(), Device::Keyboard), "the keys' menu lists no row they did not step to");
}

#[test]
fn dragging_from_a_vertex_with_the_connect_input_connects() {
    let gpu = gpu();
    let mut view = view(&gpu, editing());
    let (node, target) = ([C - 40.0, C], [C + 40.0, C]);
    let inputs = alt_drag(node, &[[C - 20.0, C], [C + 20.0, C]], target);
    let (from, to, edge) = after(&gpu, &mut view, &inputs, connected);
    assert_eq!(from, End { row: Row::new("graph", "Node", 1_u64) });
    assert_eq!(to.map(|t| t.row), Some(Row::new("graph", "Node", 2_u64)));
    assert_eq!(edge, None);
    let pending = view.screen_of(&from.row);
    let located = common::answer(&gpu, &mut view, pending).expect("node 1 is in view");
    assert!((located[0] - node[0]).hypot(located[1] - node[1]) < 0.5, "node 1 at {located:?}");
}

#[test]
fn a_dragged_row_keeps_its_grab_point_under_the_pointer_and_its_patch_moves_it() {
    let gpu = gpu();
    let data = Data::new("graph");
    data.apply(Table::new("Node", vec![1_u64]).field("x", vec![-40.0]).field("y", vec![0.0])).expect("valid");
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .draw(Vertices::of("graph", "Node").position(field("x"), field("y")).radius(8.0).drag(true));
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    frame(&gpu, &mut view);
    // Grabbed 5 units right of its center, then moved 30 right and 20 down the screen, which on a
    // plane is 20 units toward lesser y.
    let grab = [C - 35.0, C];
    let inputs = [moved(grab), down(grab, Button::Primary), moved([C - 25.0, C + 10.0]), moved([C - 5.0, C + 20.0])];
    let dragged = |e: &Event| match e {
        Event::Drag { phase: Phase::Move, position, patch, .. } => Some((*position, patch.clone())),
        _ => None,
    };
    let (position, patch) = after(&gpu, &mut view, &inputs, dragged);
    let off = (position[0] + 10.0).hypot(position[1] + 20.0);
    assert!(off < 0.5, "the grab point stays under the pointer: {position:?}");
    data.apply(patch.expect("a patch of the position fields")).expect("valid");
    assert_eq!(data.snapshot().get("Node", 1_u64, "x", None), Some(latkit::Value::Number(position[0])));
}

#[test]
fn on_a_plot_the_playhead_line_drags_a_click_moves_it_and_a_drag_elsewhere_pans() {
    let gpu = gpu();
    // Without axes, the plot fills the view.
    let hidden = latkit::Axis { hidden: true, ..latkit::Axis::default() };
    let plot = latkit::Plot { x: hidden.clone(), y: hidden, ..latkit::Plot::default() };
    let mut view = View::new(&gpu, Scene::new(plot).theme(plain_theme()));
    view.set_camera(Camera::Plot { x: [0.0, 10.0], y: Some([0.0, 1.0]), follow: None });
    view.set_at(5.0);
    frame(&gpu, &mut view);
    let seek = |e: &Event| if let Event::At(at) = e { Some(*at) } else { None };
    // A click away from the line moves it there.
    let left = [C - 40.0, C];
    let clicked = after(&gpu, &mut view, &[moved(left), down(left, Button::Primary), up(left)], seek);
    assert!(clicked < 5.0, "the click moved it left, to {clicked}");
    // A drag away from the line pans, and leaves the coordinate shown. Held still before its
    // release, it does not coast.
    let shown = *view.camera();
    view.events().for_each(drop);
    let away = [C + 20.0, C];
    for input in [moved(away), down(away, Button::Primary), moved([C + 30.0, C]), moved([C + 40.0, C])] {
        view.input(&input, common::now());
        step(&gpu, &mut view);
    }
    common::wait(0.5);
    view.input(&up([C + 40.0, C]), common::now());
    frame(&gpu, &mut view);
    assert!(*view.camera() != shown && view.at() == clicked, "panned, with the coordinate left at {clicked}");
    assert!(!view.events().any(|e| matches!(e, Event::At(_))), "a pan moves no coordinate");
    // A drag that starts on the line moves it with the pointer.
    let line = view.screen([clicked, 0.5, 0.0]).expect("the line is in view");
    let dragged = [moved(line), down(line, Button::Primary), moved([line[0] + 20.0, C]), moved([line[0] + 40.0, C])];
    let to = after(&gpu, &mut view, &dragged, seek);
    let under = view.position([line[0] + 40.0, C]).expect("on the plot")[0];
    assert!((to - under).abs() < 1e-6 && view.at() == to, "the line follows the pointer to {under}, not {to}");
}

#[test]
fn the_first_frame_requests_every_pipeline_the_scene_can_use() {
    let gpu = gpu();
    // The first frame requests every pipeline the scene can use. A menu, a connection, a selection,
    // the keys, and a later transition then need no pipeline requested late.
    let scene = scene(editing()).ease(std::time::Duration::from_millis(200));
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([graph()]).expect("a source");
    frame(&gpu, &mut view);
    let at = [C - 40.0, C];
    let menu = |e: &Event| matches!(e, Event::Menu { .. }).then_some(());
    after(&gpu, &mut view, &[moved(at), down(at, Button::Secondary), up(at)], menu);
    let target = [C + 40.0, C];
    after(&gpu, &mut view, &alt_drag(at, &[[C, C]], target), connected);
    let selected = |e: &Event| matches!(e, Event::Selection { .. }).then_some(());
    after(&gpu, &mut view, &[moved(at), down(at, Button::Primary), up(at)], selected);
    after(&gpu, &mut view, &[key(Key::Menu)], menu);
    let moved_graph = graph();
    moved_graph
        .apply(Patch::new().set(Table::new("Node", vec![1_u64, 2, 3]).field("x", vec![-20.0, 20.0, 0.0])))
        .expect("valid");
    view.set_sources([&moved_graph]).expect("a source");
    frame(&gpu, &mut view);
    assert_eq!(gpu.work().late, 0, "every pipeline was requested at the first frame");
}

#[test]
fn dragging_an_edge_detaches_its_nearer_end() {
    let gpu = gpu();
    let mut view = view(&gpu, editing());
    // The link runs from node 1 up to node 3. Pressed nearer node 3, it detaches that end.
    let near_three = [C - 10.0, C - 30.0];
    let target = [C + 40.0, C];
    let inputs = [
        moved(near_three),
        down(near_three, Button::Primary),
        moved([C, C - 20.0]),
        moved([C + 30.0, C - 5.0]),
        moved(target),
        up(target),
    ];
    let (from, to, edge) = after(&gpu, &mut view, &inputs, connected);
    assert_eq!(from.row, Row::new("graph", "Node", 1_u64), "the end that stays");
    assert_eq!(to.map(|t| t.row), Some(Row::new("graph", "Node", 2_u64)));
    assert_eq!(edge, Some(Row::new("graph", "Link", 0_u64)));
}

#[test]
fn a_double_click_before_any_probe_answer_still_opens() {
    let gpu = gpu();
    let mut view = view(&gpu, editing());
    // Both clicks arrive before any frame reports the rows under them.
    let at = [C + 40.0, C];
    for input in [down(at, Button::Primary), up(at), down(at, Button::Primary), up(at)] {
        view.input(&input, common::now());
    }
    let opened =
        after(&gpu, &mut view, &[], |e| if let Event::Open { hit, .. } = e { Some(hit.row.clone()) } else { None });
    assert_eq!(opened, Row::new("graph", "Node", 2_u64));
}

#[test]
fn the_selection_drops_rows_removed_from_the_data() {
    let gpu = gpu();
    let data = graph();
    let mut view = view_of(&gpu, editing(), &data);
    view.set_selection([Rows::new("graph", "Node", [2_u64, 3])]);
    data.apply(Patch::new().remove("Node", vec![2_u64])).expect("valid");
    let selected = after(&gpu, &mut view, &[], |e| match e {
        Event::Selection { rows, trigger } => Some((rows.clone(), *trigger)),
        _ => None,
    });
    let kept = vec![Rows::new("graph", "Node", [3_u64])];
    assert_eq!(selected, (kept.clone(), None), "a data change has no trigger");
    assert_eq!(view.selection(), kept);
}

#[test]
fn delete_reports_the_selection() {
    let gpu = gpu();
    let mut view = view(&gpu, editing());
    let at = [C + 40.0, C];
    let inputs = [moved(at), down(at, Button::Primary), up(at), key(Key::Delete)];
    let (rows, device) = after(&gpu, &mut view, &inputs, |e| {
        if let Event::Delete { rows, trigger } = e { Some((rows.clone(), trigger.device)) } else { None }
    });
    assert_eq!(rows, vec![Rows::new("graph", "Node", [2_u64])]);
    assert_eq!(device, Device::Keyboard);
}

#[test]
fn a_shift_click_toggles_when_box_select_is_on() {
    let gpu = gpu();
    let mut view = view(&gpu, with(&[("shift+primary", Action::Box)]));
    let (at, shift) = ([C + 40.0, C], Modifiers { shift: true, ..Modifiers::default() });
    let press = Input::Down { pointer: 1, point: at, button: Button::Primary, modifiers: shift, device: Device::Mouse };
    let release = Input::Up { pointer: 1, point: at, modifiers: shift };
    let toggled = after(&gpu, &mut view, &[moved(at), press, release], |e| match e {
        Event::Selection { rows, trigger: Some(trigger) } => Some((rows.clone(), trigger.modifiers.shift)),
        _ => None,
    });
    assert_eq!(toggled, (vec![Rows::new("graph", "Node", [2_u64])], true), "a click, not an empty box");
}

#[test]
fn the_keys_step_open_and_select() {
    let gpu = gpu();
    let mut view = view(&gpu, editing());
    let link = Row::new("graph", "Link", 0_u64);
    // Tab waits for the rows nearest the center, then hovers the nearest one: the link.
    let hovered = after(&gpu, &mut view, &[key(Key::Tab)], |e| match e {
        Event::Hovered { hit: Some(hit), trigger } => Some((hit.row.clone(), trigger.device)),
        _ => None,
    });
    assert_eq!(hovered, (link.clone(), Device::Keyboard));
    assert_eq!(view.hovered(), Some(&link));
    let opened = after(&gpu, &mut view, &[key(Key::Enter)], |e| match e {
        Event::Open { hit, trigger } => Some((hit.row.clone(), trigger.device)),
        _ => None,
    });
    assert_eq!(opened, (link.clone(), Device::Keyboard));
    let menu = after(&gpu, &mut view, &[key(Key::Menu)], |e| match e {
        Event::Menu { hits, trigger } => {
            Some((hits.iter().map(|hit| hit.row.clone()).collect::<Vec<_>>(), hits[0].point == trigger.point))
        }
        _ => None,
    });
    assert_eq!(menu, (vec![link.clone()], true), "the keys' menu is for the row they point at, where it lies");
    let selected = after(&gpu, &mut view, &[key(Key::Space)], |e| match e {
        Event::Selection { rows, .. } => Some(rows.clone()),
        _ => None,
    });
    assert_eq!(selected, vec![Rows::from(link)]);
    // The next Tab goes unused, so focus leaves the view and the hover clears. Shift+Tab leaves
    // too: the view is one stop in the page's tab order.
    assert!(!view.input(&key(Key::Tab), common::now()), "focus leaves the view");
    let left =
        after(&gpu, &mut view, &[], |e| if let Event::Hovered { hit, .. } = e { Some(hit.clone()) } else { None });
    assert_eq!(left, None);
    let back = Input::Key { key: Key::Tab, down: true, modifiers: Modifiers { shift: true, ..Modifiers::default() } };
    assert!(!view.input(&back, common::now()), "Shift+Tab leaves the view");
}

/// Nodes on a plane, seen from straight above with every move applied at once: 1 in the middle,
/// 2 right of it, 3 left, 4 above, and 5 below and a little right.
fn compass(gpu: &latkit::Gpu) -> View {
    let data = Data::new("graph");
    let (x, y) = (vec![0.0, 40.0, -40.0, 0.0, 10.0], vec![0.0, 0.0, 0.0, 40.0, -50.0]);
    data.apply(Table::new("Node", vec![1_u64, 2, 3, 4, 5]).field("x", x).field("y", y)).expect("valid");
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .controls(Controls { motion: Motion::Reduced, ..Controls::default() })
        .draw(Vertices::of("graph", "Node").position(field("x"), field("y")).radius(6.0));
    let mut view = View::new(gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    frame(gpu, &mut view);
    view
}

#[test]
fn arrows_step_to_the_nearest_row_their_way_from_where_it_lies_now() {
    let gpu = gpu();
    let mut view = compass(&gpu);
    let node = |id: u64| Row::new("graph", "Node", id);
    let stepped = |e: &Event| match e {
        Event::Hovered { hit: Some(hit), trigger } if trigger.device == Device::Keyboard => Some(hit.row.clone()),
        _ => None,
    };
    let mut press = |k: Key| after(&gpu, &mut view, &[key(k)], stepped);
    assert_eq!(press(Key::Tab), node(1), "Tab steps to the row nearest the middle");
    assert_eq!(press(Key::Right), node(2));
    assert_eq!(press(Key::Left), node(1), "the nearest that way, passing over the row stepped from");
    assert_eq!(press(Key::Up), node(4));
    assert_eq!(press(Key::Down), node(1));
    assert_eq!(press(Key::Down), node(5), "any row within 45° of the way");
    // Moved 20 pixels left, row 5 lies nearer row 1 than row 2. Stepping from where row 5 was
    // would reach row 2.
    view.set_camera(Camera::Map { center: [20.0, 0.0], zoom: 0.0, pitch: 0.0, bearing: 0.0 });
    frame(&gpu, &mut view);
    assert_eq!(after(&gpu, &mut view, &[key(Key::Up)], stepped), node(1), "steps start where the row lies now");
    assert_eq!(after(&gpu, &mut view, &[key(Key::Down)], stepped), node(5));
    // With no row that way, the arrow pans the camera instead and the keys keep their row.
    let before = map(&view).0;
    assert!(view.input(&key(Key::Right), common::now()), "the key is used");
    for _ in 0..8 {
        step(&gpu, &mut view);
    }
    assert_ne!(map(&view).0, before, "the camera pans");
    assert_eq!(view.hovered(), Some(&node(5)));
}

#[test]
fn a_step_passes_over_the_rest_of_the_row_it_starts_from() {
    let gpu = gpu();
    // A path right, up, and right again, with a node above its bend.
    let data = Data::new("graph");
    let path = vec![vec![[-30.0, 0.0], [-10.0, 0.0], [-10.0, 20.0], [30.0, 20.0]]];
    data.apply(
        Patch::new()
            .set(Table::new("Path", vec![1_u64]).field("geometry", path))
            .set(Table::new("Node", vec![9_u64]).field("x", vec![-10.0]).field("y", vec![45.0])),
    )
    .expect("valid");
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .draw(Lines::of("graph", "Path").width(3.0).pick(true))
        .draw(Vertices::of("graph", "Node").position(field("x"), field("y")).radius(6.0));
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    frame(&gpu, &mut view);
    let stepped = |e: &Event| match e {
        Event::Hovered { hit: Some(hit), trigger } if trigger.device == Device::Keyboard => Some(hit.row.clone()),
        _ => None,
    };
    assert_eq!(after(&gpu, &mut view, &[key(Key::Tab)], stepped), Row::new("graph", "Path", 1_u64));
    // Up from the path's corner, its own last stretch lies nearer than the node.
    assert_eq!(after(&gpu, &mut view, &[key(Key::Up)], stepped), Row::new("graph", "Node", 9_u64));
}

#[test]
fn hover_is_reported_without_glow_and_follows_the_frame() {
    let gpu = gpu();
    let data = graph();
    let mut view = view_of(&gpu, Controls { hover: false, ..Controls::default() }, &data);
    let at = [C + 40.0, C];
    // The frame that probes reads the depth it drew: it draws nothing a second time.
    let still = view.stats().draws;
    view.input(&moved(at), common::now());
    step(&gpu, &mut view);
    assert_eq!(view.stats().draws, still, "a probe adds no draw");
    let hovered = after(&gpu, &mut view, &[], |e| match e {
        Event::Hovered { hit: Some(hit), trigger } => Some((hit.row.clone(), trigger.device)),
        _ => None,
    });
    assert_eq!(hovered, (Row::new("graph", "Node", 2_u64), Device::Mouse));
    // The node moves out from under the still pointer, and the hover follows.
    data.apply(Patch::new().set(Table::new("Node", vec![2_u64]).field("x", vec![200.0]))).expect("valid");
    let left =
        after(&gpu, &mut view, &[], |e| if let Event::Hovered { hit, .. } = e { Some(hit.clone()) } else { None });
    assert_eq!(left, None);
}

#[test]
fn setters_emit_no_events_but_a_flight_reports_the_camera() {
    let gpu = gpu();
    let mut view = view(&gpu, editing());
    let set = Camera::Map { center: [10.0, 0.0], zoom: 0.0, pitch: 0.0, bearing: 0.0 };
    view.set_camera(set);
    view.set_selection([Rows::new("graph", "Node", [1_u64])]);
    frame(&gpu, &mut view);
    let told: Vec<Event> = view.events().filter(|e| matches!(e, Event::Camera(_) | Event::Selection { .. })).collect();
    assert_eq!(told, Vec::new(), "setters emit no events");
    view.fly(Camera::Map { center: [-10.0, 0.0], zoom: 0.0, pitch: 0.0, bearing: 0.0 }, None);
    let flown = after(&gpu, &mut view, &[], |e| if let Event::Camera(camera) = e { Some(*camera) } else { None });
    assert_ne!(flown, set, "a flight reports where it moved");
}

#[test]
fn a_flight_takes_the_seconds_it_is_given() {
    let gpu = gpu();
    let mut view = view(&gpu, editing());
    let Camera::Map { center, zoom, pitch, bearing } = *view.camera() else { unreachable!("a plane's camera") };
    let x = |view: &View| if let Camera::Map { center, .. } = view.camera() { center[0] } else { f64::NAN };
    let to = Camera::Map { center: [center[0] + 1.0, center[1]], zoom, pitch, bearing };
    view.fly(to, Some(Duration::from_secs(2)));
    // One second of frames in, halfway through the two seconds, smoothstep puts the camera halfway.
    let second = (1.0 / TICK).round() as usize;
    for _ in 0..second {
        step(&gpu, &mut view);
    }
    assert!((x(&view) - (center[0] + 0.5)).abs() < 1e-9, "halfway: {}", x(&view));
    for _ in 0..second {
        step(&gpu, &mut view);
    }
    assert_eq!(*view.camera(), to, "arrives on time");
}

#[test]
fn waiting_reports_when_the_frame_is_complete() {
    let gpu = gpu();
    let mut view = view(&gpu, editing());
    let waiting = after(&gpu, &mut view, &[], |e| if let Event::Waiting(waiting) = e { Some(*waiting) } else { None });
    assert!(waiting.is_empty() && view.complete(), "the latest waiting event reports a complete frame: {waiting}");
}

fn selected(e: &Event) -> Option<Vec<Rows>> {
    if let Event::Selection { rows, .. } = e { Some(rows.clone()) } else { None }
}

#[test]
fn clicking_again_cycles_through_the_rows_under_the_point() {
    let gpu = gpu();
    let mut view = view(&gpu, Controls { cycle: true, ..Controls::default() });
    // Inside node 1, 6 units toward node 3: 2 units short of where the link leaves its outline.
    let s = 6.0 / std::f32::consts::SQRT_2;
    let at = [C - 40.0 + s, C - s];
    let (node, link) = (Row::new("graph", "Node", 1_u64), Row::new("graph", "Link", 0_u64));
    let click = [down(at, Button::Primary), up(at)];
    assert_eq!(after(&gpu, &mut view, &[&[moved(at)][..], &click].concat(), selected), vec![Rows::from(node.clone())]);
    // Clicks slower than a double click, without moving, select the next row under the point, then
    // wrap back.
    common::wait(1.0);
    assert_eq!(after(&gpu, &mut view, &click, selected), vec![Rows::from(link)]);
    common::wait(1.0);
    assert_eq!(after(&gpu, &mut view, &click, selected), vec![Rows::from(node)]);
}

#[test]
fn a_touch_held_still_requests_a_menu_and_does_not_click() {
    let gpu = gpu();
    let mut view = view(&gpu, Controls::default());
    let at = [C - 40.0, C];
    let touch = Input::Down {
        pointer: 1,
        point: at,
        button: Button::Primary,
        modifiers: Modifiers::default(),
        device: Device::Touch,
    };
    let (hits, device) = after(&gpu, &mut view, &[touch], |e| {
        if let Event::Menu { hits, trigger } = e { Some((hits.clone(), trigger.device)) } else { None }
    });
    assert_eq!(device, Device::Touch);
    assert_eq!(hits.first().map(|h| h.row.clone()), Some(Row::new("graph", "Node", 1_u64)));
    view.input(&up(at), common::now());
    for _ in 0..10 {
        step(&gpu, &mut view);
    }
    assert!(
        !view.events().any(|e| matches!(e, Event::Click { .. } | Event::Selection { .. })),
        "the release neither clicks nor selects"
    );
}

#[test]
fn the_wheel_zooms_as_the_controls_say() {
    let gpu = gpu();
    let wheel = |control| Input::Wheel {
        point: [C, C],
        delta: [0.0, -120.0],
        modifiers: Modifiers { control, ..Modifiers::default() },
    };
    let mut view = view(&gpu, with(&[("wheel", Action::None), ("control+wheel", Action::Zoom)]));
    assert!(!view.input(&wheel(false), common::now()), "the plain wheel is left to scroll the page");
    assert!(view.input(&wheel(true), common::now()), "Control+wheel (a trackpad pinch) zooms");
    let mut view = view_off(&gpu);
    assert!(!view.input(&wheel(true), common::now()), "nothing zooms");
    // A browser sends a trackpad pinch as the wheel with Control held, 100 pixels for each factor
    // of e the fingers spread, so half of 100 ln 2 pixels zooms half a level.
    let mut view = on_plane(&gpu, &[]);
    let pinch = Input::Wheel {
        point: [C, C],
        delta: [0.0, -50.0 * std::f32::consts::LN_2],
        modifiers: Modifiers { control: true, ..Modifiers::default() },
    };
    view.input(&pinch, common::now());
    step(&gpu, &mut view);
    assert!((zoom(&view) - 0.5).abs() < 1e-6, "the pinch zooms as far as the fingers spread: {}", zoom(&view));
}

#[test]
fn gestures_slow_into_the_limits_a_fit_sets_and_a_set_camera_goes_past_them() {
    let gpu = gpu();
    let reach = latkit::Reach { zoom_in: Some(8.0), ..latkit::Reach::default() };
    let mut view = view(&gpu, Controls { motion: Motion::Reduced, reach, ..Controls::default() });
    view.fit(latkit::Fit::All);
    frame(&gpu, &mut view);
    let Camera::Map { zoom: framed, .. } = *view.camera() else { panic!("a map camera") };
    // A level short of the deepest zoom the reach allows past the fit, each notch of the wheel
    // zooms a level toward a corner, less and less of it.
    let limit = framed + 8.0;
    view.set_camera(Camera::Map { center: [5.0, -3.0], zoom: limit - 1.0, pitch: 0.0, bearing: 0.0 });
    let wheel =
        |delta| Input::Wheel { point: [C + 30.0, C - 20.0], delta: [0.0, delta], modifiers: Modifiers::default() };
    let mut last = zoom(&view);
    for _ in 0..4 {
        view.input(&wheel(-400.0), common::now());
        step(&gpu, &mut view);
        assert!(zoom(&view) > last && zoom(&view) < limit, "nearer the limit, never past: {}", zoom(&view));
        last = zoom(&view);
    }
    assert!(limit - last < 0.01, "four notches reach the limit: {}", limit - last);
    // Drags take the center no farther from the nodes the fit framed, 80 units across, than about
    // their width again.
    view.set_camera(Camera::Map { center: [0.0; 2], zoom: framed, pitch: 0.0, bearing: 0.0 });
    for _ in 0..6 {
        for input in
            [down([C - 30.0, C + 50.0], Button::Primary), moved([C + 30.0, C + 50.0]), up([C + 30.0, C + 50.0])]
        {
            view.input(&input, common::now());
            step(&gpu, &mut view);
        }
    }
    let (center, ..) = map(&view);
    assert!(center[0] < -110.0 && center[0] > -160.0, "a box width past the box, and no farther: {center:?}");
    // The limits bind gestures alone. A camera set past one stays, and a gesture only brings it back.
    let past = Camera::Map { center: [5.0, -3.0], zoom: limit + 2.0, pitch: 0.0, bearing: 0.0 };
    view.set_camera(past);
    frame(&gpu, &mut view);
    assert_eq!(*view.camera(), past, "the camera goes where it is set");
    view.input(&wheel(-400.0), common::now());
    step(&gpu, &mut view);
    assert_eq!(zoom(&view), limit + 2.0, "no gesture zooms farther past");
    view.input(&wheel(400.0), common::now());
    step(&gpu, &mut view);
    assert!((zoom(&view) - (limit + 1.0)).abs() < 1e-9, "and one zooms back freely: {}", zoom(&view));
}

fn view_off(gpu: &latkit::Gpu) -> View {
    view(gpu, with(&[("wheel", Action::None), ("pinch", Action::None)]))
}

fn zoom(view: &View) -> f64 {
    let Camera::Map { zoom, .. } = *view.camera() else { panic!("a map camera") };
    zoom
}

#[test]
fn reduced_motion_applies_every_move_at_once() {
    let gpu = gpu();
    let wheel = Input::Wheel { point: [C, C], delta: [0.0, -120.0], modifiers: Modifiers::default() };
    // With motion, a wheel notch glides over several frames. Without, it applies in one.
    let mut moving = view(&gpu, Controls { motion: Motion::Full, ..Controls::default() });
    let before = zoom(&moving);
    moving.input(&wheel, common::now());
    step(&gpu, &mut moving);
    let glided = zoom(&moving) - before;
    assert!(glided > 0.0 && glided < 0.29, "glides: {glided}");
    let mut still = view(&gpu, Controls { motion: Motion::Reduced, ..Controls::default() });
    still.input(&wheel, common::now());
    step(&gpu, &mut still);
    assert!((zoom(&still) - before - 0.3).abs() < 1e-6, "applies at once: {}", zoom(&still) - before);
    // A view moves in full unless its scene says otherwise, whatever the system prefers.
    let mut full = view(&gpu, Controls::default());
    full.set_reduced_motion(true);
    full.input(&wheel, common::now());
    step(&gpu, &mut full);
    assert!(zoom(&full) - before < 0.29, "glides by default: {}", zoom(&full) - before);
    // A scene that follows the system preference reduces motion with it, and a flight jumps to
    // its end.
    let mut system = view(&gpu, Controls { motion: Motion::System, ..Controls::default() });
    system.set_reduced_motion(true);
    let to = Camera::Map { center: [-10.0, 5.0], zoom: 1.0, pitch: 0.0, bearing: 0.0 };
    system.fly(to, None);
    step(&gpu, &mut system);
    step(&gpu, &mut system);
    assert_eq!(*system.camera(), to);
    assert!(!system.needs_render(), "nothing moves on its own");
}

#[test]
fn a_flat_map_shows_past_its_edge_with_the_camera_s_center_on_the_world() {
    let gpu = gpu();
    let controls = Controls { motion: Motion::Reduced, ..Controls::default() };
    let mut view = View::new(&gpu, Scene::new(latkit::Earth::default()).theme(plain_theme()).controls(controls));
    // Set over the antimeridian, the camera stays there, half its view past the world's edge, and
    // no frame moves it.
    let edge = Camera::Map { center: [180.0, 0.0], zoom: 4.0, pitch: 0.0, bearing: 0.0 };
    view.set_camera(edge);
    frame(&gpu, &mut view);
    assert_eq!(*view.camera(), edge);
    assert!(!view.events().any(|e| matches!(e, Event::Camera(_))), "no frame moves the camera");
    // A drag that would take the center off the world leaves it at the edge. One back onto the
    // world moves it as far as the drag: 40 of the 4096 pixels the world spans at zoom 4.
    for (to, x) in [(C - 40.0, 180.0), (C + 40.0, 180.0 - 360.0 * 40.0 / 4096.0)] {
        for input in [down([C, C], Button::Primary), moved([to, C]), up([to, C])] {
            view.input(&input, common::now());
        }
        frame(&gpu, &mut view);
        let (center, ..) = map(&view);
        assert!((center[0] - x).abs() < 1e-9 && center[1].abs() < 1e-9, "dragged to {to}: {center:?}");
    }
    // The wheel zooms out until the world spans a third of the view.
    let least = (f64::from(SIZE) / 3.0 / 256.0).log2();
    for _ in 0..12 {
        view.input(
            &Input::Wheel { point: [C, C], delta: [0.0, 400.0], modifiers: Modifiers::default() },
            common::now(),
        );
        step(&gpu, &mut view);
    }
    assert!(zoom(&view) > least && zoom(&view) - least < 0.01, "{} past {least}", zoom(&view) - least);
}

/// A plane with a draggable node at the origin and one 40 units right, seen from straight above,
/// with every move applied at once.
fn on_plane(gpu: &latkit::Gpu, keys: &[(&str, Action)]) -> View {
    plane_view(gpu, Controls { motion: Motion::Reduced, ..with(keys) })
}

fn plane_view(gpu: &latkit::Gpu, controls: Controls) -> View {
    let data = Data::new("graph");
    data.apply(Table::new("Node", vec![1_u64, 2]).field("x", vec![0.0, 40.0]).field("y", vec![0.0, 0.0]))
        .expect("valid");
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .controls(controls)
        .draw(Vertices::of("graph", "Node").position(field("x"), field("y")).radius(6.0).drag(true));
    let mut view = View::new(gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    frame(gpu, &mut view);
    view
}

fn map(view: &View) -> ([f64; 2], f64, f64, f64) {
    let Camera::Map { center, zoom, pitch, bearing } = *view.camera() else { panic!("a map camera") };
    (center, zoom, pitch, bearing)
}

fn touch(pointer: u32, point: [f32; 2], down: bool) -> Input {
    let (modifiers, device) = (Modifiers::default(), Device::Touch);
    if down {
        Input::Down { pointer, point, button: Button::Primary, modifiers, device }
    } else {
        Input::Move { pointer, point, modifiers, device }
    }
}

#[test]
fn pointer_driven_colors_clear_when_the_pointer_leaves() {
    let gpu = gpu();
    let graph = graph();
    let ink = latkit::when(latkit::pointer().lt(10.0)).then(latkit::Color::WHITE).otherwise(latkit::Color::BLACK);
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .draw(Vertices::of("graph", "Node").position(field("x"), field("y")).radius(8.0).color(ink).pick(false));
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&graph]).expect("a source");
    let point = [C + 40.0, C];
    let sample = |view: &mut View| common::at(&frame(&gpu, view).pixels(), point[0] as u32, point[1] as u32);
    let unlit = sample(&mut view);
    assert!(common::close(unlit, [0, 0, 0, 255]));
    for gone in [Input::Leave, Input::Blur] {
        view.input(&moved(point), common::now());
        assert!(common::close(sample(&mut view), [255; 4]));
        view.input(&gone, common::now());
        assert_eq!(sample(&mut view), unlit, "after {gone:?}");
    }
}

#[test]
fn a_probe_asked_before_the_pointer_left_or_focus_was_lost_lands_unused() {
    let gpu = gpu();
    for gone in [Input::Leave, Input::Blur] {
        let mut view = on_plane(&gpu, &[]);
        // The pointer rests on node 2 for one frame, which probes under it, then leaves or the view
        // loses focus before the probe's answer lands.
        view.input(&moved([C + 40.0, C]), common::now());
        step(&gpu, &mut view);
        view.input(&gone, common::now());
        frame(&gpu, &mut view);
        assert_eq!(view.hovered(), None, "after {gone:?}, nothing is hovered");
        assert!(!view.events().any(|e| matches!(e, Event::Hovered { hit: Some(_), .. })), "no late hover: {gone:?}");
    }
}

#[test]
fn a_cancelled_drag_restores_the_row_exactly_wherever_the_camera_went() {
    let gpu = gpu();
    let data = Data::new("graph");
    data.apply(Table::new("Node", vec![1_u64]).field("x", vec![3.0]).field("y", vec![7.0])).expect("valid");
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .draw(Vertices::of("graph", "Node").position(field("x"), field("y")).radius(8.0).drag(true));
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    frame(&gpu, &mut view);
    // Dragged from its middle (y points up), as an editor would, applying each patch.
    let inputs = [moved([C + 3.0, C - 7.0]), down([C + 3.0, C - 7.0], Button::Primary), moved([C + 30.0, C + 30.0])];
    let started = |e: &Event| match e {
        Event::Drag { phase: Phase::Start, patch, .. } => Some(patch.clone()),
        _ => None,
    };
    data.apply(after(&gpu, &mut view, &inputs, started).expect("a patch")).expect("valid");
    view.set_camera(Camera::Map { center: [25.0, -15.0], zoom: 1.0, pitch: 0.0, bearing: 0.0 });
    step(&gpu, &mut view);
    assert!(view.input(&Input::Cancel { pointer: 1 }, common::now()), "the cancel stops the drag");
    let (position, patch) = view
        .events()
        .find_map(|e| match e {
            Event::Drag { phase: Phase::Cancel, position, patch, .. } => Some((position, patch)),
            _ => None,
        })
        .expect("a cancel");
    assert_eq!([position[0], position[1]], [3.0, 7.0], "where the row stood");
    data.apply(patch.expect("a patch")).expect("valid");
    let snapshot = data.snapshot();
    let got = |field: &str| snapshot.get("Node", 1_u64, field, None);
    assert_eq!((got("x"), got("y")), (Some(latkit::Value::Number(3.0)), Some(latkit::Value::Number(7.0))));
}

#[test]
fn a_cancelled_drag_of_a_row_the_layout_placed_leaves_its_fields_empty() {
    let gpu = gpu();
    let data = Data::new("graph");
    data.apply(Table::new("Node", vec![1_u64]).field("x", vec![None::<f64>]).field("y", vec![None::<f64>]))
        .expect("valid");
    let scene = Scene::new(plane())
        .theme(plain_theme())
        .layout(latkit::Stress::default())
        .draw(Vertices::of("graph", "Node").position(field("x"), field("y")).radius(8.0).drag(true));
    let mut view = View::new(&gpu, scene);
    view.set_camera(camera());
    view.set_sources([&data]).expect("a source");
    frame(&gpu, &mut view);
    let pending = view.screen_of(&Row::new("graph", "Node", 1_u64));
    let at = common::answer(&gpu, &mut view, pending).expect("the layout placed the node");
    // Dragged, as an editor would, applying the start's patch, which writes x and y.
    let inputs = [moved(at), down(at, Button::Primary), moved([at[0] + 30.0, at[1] + 30.0])];
    let started = |e: &Event| match e {
        Event::Drag { phase: Phase::Start, patch, .. } => Some(patch.clone()),
        _ => None,
    };
    data.apply(after(&gpu, &mut view, &inputs, started).expect("a patch")).expect("valid");
    assert!(view.input(&Input::Cancel { pointer: 1 }, common::now()), "the cancel stops the drag");
    let patch = view
        .events()
        .find_map(|e| match e {
            Event::Drag { phase: Phase::Cancel, patch, .. } => Some(patch),
            _ => None,
        })
        .expect("a cancel");
    data.apply(patch.expect("a patch that empties the fields again")).expect("valid");
    let snapshot = data.snapshot();
    let got = |field: &str| snapshot.get("Node", 1_u64, field, None);
    assert_eq!((got("x"), got("y")), (None, None), "x and y are empty again, so the layout places the row");
}

#[test]
fn every_button_does_what_its_input_says() {
    let gpu = gpu();
    let mut view = View::new(&gpu, Scene::new(latkit::Plot::default()).theme(plain_theme()));
    let shown = Camera::Plot { x: [0.0, 10.0], y: Some([0.0, 1.0]), follow: None };
    view.set_camera(shown);
    frame(&gpu, &mut view);
    // A middle click does nothing.
    for input in [down([C, C], Button::Middle), up([C, C])] {
        view.input(&input, common::now());
    }
    frame(&gpu, &mut view);
    assert!(!view.events().any(|e| matches!(e, Event::Camera(_) | Event::Click { .. })), "a middle click does nothing");
    // A middle drag pans, as its input says.
    let dragged = [down([C, C], Button::Middle), moved([C + 20.0, C]), moved([C + 40.0, C]), up([C + 40.0, C])];
    let panned = |e: &Event| if let Event::Camera(Camera::Plot { x, .. }) = e { Some(*x) } else { None };
    let x = after(&gpu, &mut view, &dragged, panned);
    assert!(x[0] < 0.0 && (x[1] - x[0] - 10.0).abs() < 1e-9, "panned left, keeping its width: {x:?}");
}

#[test]
fn a_cancelled_drag_puts_the_row_back_and_nothing_coasts() {
    let gpu = gpu();
    let mut view = on_plane(&gpu, &[]);
    let inputs = [moved([C, C]), down([C, C], Button::Primary), moved([C + 10.0, C - 10.0])];
    let started = |e: &Event| matches!(e, Event::Drag { phase: Phase::Start, .. }).then_some(());
    after(&gpu, &mut view, &inputs, started);
    assert!(view.input(&Input::Cancel { pointer: 1 }, common::now()), "the cancel stops the drag");
    let cancelled: Vec<[f64; 3]> = view
        .events()
        .filter_map(|e| match e {
            Event::Drag { phase: Phase::Cancel, position, .. } => Some(position),
            _ => None,
        })
        .collect();
    let [back] = cancelled[..] else { panic!("one cancel: {cancelled:?}") };
    assert!(back[0].abs() < 0.5 && back[1].abs() < 0.5, "the row goes back where it started: {back:?}");
    assert!(!view.input(&Input::Cancel { pointer: 1 }, common::now()), "a second cancel finds nothing to stop");
    // A fast pan cancelled mid-drag stops where it is, though released it would coast.
    for cancel in [false, true] {
        let mut view = plane_view(&gpu, Controls { motion: Motion::Full, ..Controls::default() });
        let at = [C - 30.0, C + 30.0];
        view.input(&down(at, Button::Primary), common::now());
        frame(&gpu, &mut view);
        for dx in [10.0, 20.0, 30.0] {
            view.input(&moved([at[0] + dx, at[1]]), common::now());
            step(&gpu, &mut view);
        }
        let stopped = *view.camera();
        assert_ne!(stopped, camera(), "the drag panned");
        let end = if cancel { Input::Cancel { pointer: 1 } } else { up([at[0] + 30.0, at[1]]) };
        view.input(&end, common::now());
        frame(&gpu, &mut view);
        assert_eq!(*view.camera() == stopped, cancel, "released, the pan coasts; cancelled, it stops");
    }
}

#[test]
fn losing_focus_stops_a_press_and_the_keys() {
    let gpu = gpu();
    let mut view = on_plane(&gpu, &[]);
    view.input(&down([C + 40.0, C], Button::Primary), common::now());
    view.input(&Input::Blur, common::now());
    view.input(&up([C + 40.0, C]), common::now());
    frame(&gpu, &mut view);
    assert!(!view.events().any(|e| matches!(e, Event::Click { .. } | Event::Selection { .. })), "no click");
    let stepped = |e: &Event| match e {
        Event::Hovered { hit: Some(_), trigger } if trigger.device == Device::Keyboard => Some(()),
        _ => None,
    };
    after(&gpu, &mut view, &[key(Key::Tab)], stepped);
    view.input(&Input::Blur, common::now());
    assert_eq!(view.hovered(), None, "the keys stop pointing at a row");
}

#[test]
fn the_wheel_pans_and_tilts_as_bound() {
    let gpu = gpu();
    let mut view = on_plane(&gpu, &[("wheel", Action::Pan), ("shift+wheel", Action::Tilt)]);
    let wheel = |shift| Input::Wheel {
        point: [C, C],
        delta: [0.0, 20.0],
        modifiers: Modifiers { shift, ..Modifiers::default() },
    };
    let (before, zoom, ..) = map(&view);
    assert!(view.input(&wheel(false), common::now()), "the wheel pans");
    step(&gpu, &mut view);
    let (after, zoomed, pitch, _) = map(&view);
    assert!(
        (after[1] - before[1] + 20.0).abs() < 1e-6 && zoomed == zoom && pitch == 0.0,
        "scrolled down 20: {after:?}"
    );
    assert!(view.input(&wheel(true), common::now()), "Shift+wheel tilts");
    step(&gpu, &mut view);
    let (_, _, tilted, bearing) = map(&view);
    assert!((tilted - 6.0).abs() < 1e-6 && bearing == 0.0, "tilted 6°: {tilted}");
}

#[test]
fn a_zoom_box_frames_the_box_dragged() {
    let gpu = gpu();
    let mut view = on_plane(&gpu, &[("shift+primary", Action::ZoomBox)]);
    let shift = Modifiers { shift: true, ..Modifiers::default() };
    let device = Device::Mouse;
    let (from, to) = ([C - 20.0, C - 20.0], [C + 20.0, C + 20.0]);
    view.input(
        &Input::Down { pointer: 1, point: from, button: Button::Primary, modifiers: shift, device },
        common::now(),
    );
    view.input(&Input::Move { pointer: 1, point: to, modifiers: shift, device }, common::now());
    view.input(&Input::Up { pointer: 1, point: to, modifiers: shift }, common::now());
    frame(&gpu, &mut view);
    // 40 pixels at zoom 0 fill the 80 pixels inside the view's 24-pixel padding at zoom 1.
    let (center, zoom, ..) = map(&view);
    assert!((zoom - 1.0).abs() < 0.05 && center[0].abs() < 0.5 && center[1].abs() < 0.5, "{center:?} {zoom}");
    assert!(!view.events().any(|e| matches!(e, Event::Selection { .. })), "a zoom box selects nothing");
}

#[test]
fn two_fingers_twist_and_slide_as_bound() {
    let gpu = gpu();
    let mut view = on_plane(&gpu, &[("twist", Action::Turn), ("slide", Action::Tilt), ("pinch", Action::None)]);
    view.input(&touch(1, [C - 30.0, C + 30.0], true), common::now());
    view.input(&touch(2, [C + 30.0, C + 30.0], true), common::now());
    // The fingers turn 30° clockwise about their middle, one finger at a time, which slides it
    // too. Then both slide up 10 pixels.
    let (s, c) = (30.0 * 30_f32.to_radians().sin(), 30.0 * 30_f32.to_radians().cos());
    view.input(&touch(2, [C + c, C + 30.0 + s], false), common::now());
    view.input(&touch(1, [C - c, C + 30.0 - s], false), common::now());
    step(&gpu, &mut view);
    let (_, _, pitch, bearing) = map(&view);
    assert!((bearing - 330.0).abs() < 0.5, "the ground turns with the fingers: bearing {bearing}");
    view.input(&touch(1, [C - c, C + 20.0 - s], false), common::now());
    view.input(&touch(2, [C + c, C + 20.0 + s], false), common::now());
    step(&gpu, &mut view);
    let (_, zoom, tilted, _) = map(&view);
    assert!((tilted - pitch - 3.0).abs() < 0.1 && zoom == 0.0, "sliding up 10 tilts 3°: {pitch} to {tilted}");
    // One finger lifts, and the other pans on from where it is: 10 pixels, 10 units of ground.
    let (held, ..) = map(&view);
    view.input(&Input::Up { pointer: 2, point: [C + c, C + 20.0 + s], modifiers: Modifiers::default() }, common::now());
    view.input(&touch(1, [C - c + 10.0, C + 20.0 - s], false), common::now());
    step(&gpu, &mut view);
    let (panned, _, pitch, _) = map(&view);
    let far = (panned[0] - held[0]).hypot(panned[1] - held[1]);
    assert!((far - 10.0).abs() < 1.0 && pitch == tilted, "the finger left down pans: {far} units");
}

#[test]
fn a_tilt_drag_keeps_the_bearing() {
    let gpu = gpu();
    let mut view = on_plane(&gpu, &[("secondary", Action::Tilt)]);
    let at = [C - 30.0, C + 30.0];
    let inputs = [down(at, Button::Secondary), moved([at[0] + 40.0, at[1]]), moved([at[0] + 40.0, at[1] - 20.0])];
    for input in &inputs {
        view.input(input, common::now());
        step(&gpu, &mut view);
    }
    frame(&gpu, &mut view);
    let (_, _, pitch, bearing) = map(&view);
    assert!(pitch > 5.0 && bearing == 0.0, "tilted {pitch}°, still facing north: {bearing}");
}
