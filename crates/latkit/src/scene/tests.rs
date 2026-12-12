//! Tests that scenes read from JSON equal the same scenes built in Rust, field for field.

use std::time::Duration;

use super::*;
use crate::{Category, Color, Colormap, ColormapKind, Expr, Length, field, units};

fn scene(json: &str) -> Scene {
    serde_json::from_str(json).expect("a scene")
}

#[test]
fn inline_tables_resolve_ids_and_forward_references() {
    let doc = r#"{
        "space":"plane",
        "tables":{
            "Line":{"fields":{"from":{"reference":"Bus","ids":["B"]},"to":{"reference":"Bus","ids":["A"]}}},
            "Bus":{"ids":["A","B"],"fields":{"x":[1,2],"y":[0,0]}}
        },
        "marks":[{"edges":"Line","ends":["from","to"]},{"vertices":"Bus","position":["$x","$y"]}]
    }"#;
    let mut drawn: Scene = crate::from_json(doc).unwrap();
    let reordered = Scene::new(Plane::default())
        .table(crate::Table::new("Bus", ["A", "B"]).field("x", vec![1., 2.]).field("y", vec![0., 0.]))
        .table(crate::Table::columns("Line").reference("from", "Bus", ["B"]).reference("to", "Bus", ["A"]));
    assert_eq!(drawn.tables, reordered.tables, "declaration order does not change table values");
    assert_eq!(drawn.failures(&[]).unwrap(), []);
    drawn.bind_tables(&[], &[]).unwrap();
    let snapshot = drawn.local.unwrap();
    assert_eq!(
        snapshot.get("Line", 0_u64, "from", None),
        Some(crate::Value::Row(crate::Row::new(snapshot.name(), "Bus", "B")))
    );
    for invalid in [
        r#"{"Bus":{"fields":{"x":[0],"y":[1,2]}}}"#,
        r#"{"Bus":{"ids":[1,1]}}"#,
        r#"{"Bus":{},"Bus":{}}"#,
        r#"{"Line":{"fields":{"from":{"reference":"missing","ids":[0]}}}}"#,
        r#"{"Bus":{"fields":{"x":{"file":"x.bin","dtype":"f64le","count":1}}}}"#,
    ] {
        let error = crate::from_json::<Scene>(&format!(r#"{{"space":"plane","tables":{invalid}}}"#)).unwrap_err();
        assert!(error.to_string().contains("tables"), "{error}");
    }
    let external = crate::Data::new("grid");
    external.apply(crate::Table::columns("Bus").field("x", vec![1.0])).unwrap();
    let missing = scene(r#"{"space":"plane","marks":[{"vertices":"Bus"}]}"#);
    let failures = missing.failures(&[external.into()]).unwrap();
    assert_eq!(failures.len(), 1);
    assert!(failures[0].to_string().contains("no scene-local table 'Bus'"));
}

#[test]
fn scenes_match_builders() {
    let json = r#"{
        "space": { "earth": { "projection": "globe" } },
        "marks": [
            { "edges": ["grid", "Branch"], "ends": ["from", "to"], "width": 2 },
            { "position": ["$lon", "$lat"], "vertices": ["grid", "Bus"], "radius": { "units": 3 },
                "color": { "colormap": "balance", "value": "$vm", "domain": [0.95, 1.05] } }
        ],
        "theme": { "base": "light", "vertex": { "radius": 5 } },
        "ease": 0
    }"#;
    let light = Theme::light();
    let built = Scene::new(Earth::default().projection(Projection::Globe))
        .theme(Theme { vertex: VertexTheme { radius: 5.0, ..light.vertex }, ..light })
        .ease(Duration::ZERO)
        .draw(Edges::of("grid", "Branch").ends("from", "to").width(2.0))
        .draw(
            Vertices::of("grid", "Bus")
                .position(field("lon"), field("lat"))
                .radius(units(3.0))
                .color(field("vm").colormap(Colormap::BALANCE).domain(0.95..=1.05)),
        );
    assert_eq!(scene(json), built);
    // A trace names its field, with or without `$`, or scales it by values: numbers, or what each
    // row holds. Anything else traces nothing, and says why when the mark compiles.
    let trace = |json: &str| -> Mark {
        serde_json::from_str(&format!(r#"{{ "lines": ["d", "t"], "trace": {json} }}"#)).expect(json)
    };
    let named = Lines::of("d", "t").trace("vm");
    assert_eq!((trace(r#""vm""#), trace(r#""$vm""#)), (named.clone().into(), named.into()));
    let scaled = trace(r#"{ "add": [{ "mul": [100, { "sub": ["$vm", 1] }] }, 5] }"#);
    assert_eq!(scaled, Lines::of("d", "t").trace(field("vm") * 100.0 - 95.0).into(), "the same scale and offset");
    let Mark::Lines(change) = trace(r#"{ "mul": [{ "sub": ["$vm", "$nominal"] }, "$gain"] }"#) else {
        unreachable!("lines")
    };
    let change = change.trace.expect("a trace").y;
    assert_eq!(change.field().map(|name| &**name), Some("vm"), "the first field it reads");
    assert_eq!(change.terms(), Some(&[field("gain"), -field("nominal") * field("gain")]));
    assert_eq!((change.scale(), Trace::from(field("vm") * field("gain")).y.scale()), (None, None));
    let joined = Trace::from(field("gain").of("bus") * field("vm")).y;
    assert_eq!(joined.field().map(|name| &**name), Some("vm"), "a joined gain scales the row's own field");
    assert_eq!(joined.terms(), Some(&[field("gain").of("bus"), 0.0.into()]));
    let zero = field("vm") * 0.0;
    for (trace, scale) in [
        (zero.clone() * field("gain"), Expr::from(0.0) * field("gain")),
        (zero / field("gain"), Expr::from(0.0) / field("gain")),
    ] {
        assert_eq!(Trace::from(trace).y.terms(), Some(&[scale, 0.0.into()]), "a missing gain still hides the row");
    }
    let Mark::Lines(squared) = trace(r#"{ "mul": ["$vm", "$vm"] }"#) else { unreachable!("lines") };
    assert_eq!(squared.trace.and_then(|trace| trace.y.field().cloned()), None);
    // `[x, y]` draws two sides against each other, each read as one side is, the coordinate too.
    let phasor = Lines::of("d", "t").trace((field("vr"), field("vi") * 100.0));
    assert_eq!(trace(r#"["vr", { "mul": ["$vi", 100] }]"#), phasor.into());
    let up = Lines::of("d", "t").trace((field("vm"), crate::coordinate()));
    assert_eq!(trace(r#"["vm", { "state": "coordinate" }]"#), up.into());
    let three = r#"{ "lines": ["d", "t"], "trace": ["vr", "vi", "vm"] }"#;
    assert!(serde_json::from_str::<Mark>(three).is_err(), "a trace has two sides at most");
}

#[test]
fn every_mark_defaults_as_its_json_form_does() {
    let json = |kind: &str| -> Mark { serde_json::from_str(&format!(r#"{{ "{kind}": ["d", "t"] }}"#)).expect(kind) };
    assert_eq!(json("vertices"), Vertices::of("d", "t").into());
    assert_eq!(json("edges"), Edges::of("d", "t").into());
    assert!(
        serde_json::from_str::<Mark>(r#"{ "faces": ["d", "t"] }"#).is_err(),
        "face surfaces are no longer a mark kind"
    );
    assert_eq!(json("lines"), Lines::of("d", "t").into());
    assert_eq!(json("areas"), Areas::of("d", "t").into());
}

#[test]
fn rows_pick_by_default_and_geometry_only_when_asked() {
    let picks = |mark: Mark| mark.picks();
    assert!(picks(Vertices::of("d", "t").into()) && picks(Edges::of("d", "t").into()), "vertices and edges");
    assert!(picks(Lines::of("d", "t").trace("v").into()), "a plot's traces");
    assert!(!picks(Lines::of("d", "t").into()) && !picks(Areas::of("d", "t").into()), "geometry");
    assert!(picks(Areas::of("d", "t").pick(true).into()) && !picks(Vertices::of("d", "t").pick(false).into()));
    let marks = scene(
        r#"{ "space": "earth", "marks": [ { "areas": ["m", "states"] },
        { "areas": ["m", "states"], "pick": true } ] }"#,
    )
    .marks;
    assert_eq!(marks.iter().map(Mark::picks).collect::<Vec<_>>(), [false, true], "JSON says the same");
}

#[test]
fn lines_and_controls_match_builders() {
    let json = r##"{
        "space": "plane",
        "controls": { "gestures": { "secondary": "none" }, "pickRadius": 12 },
        "marks": [
            { "lines": ["mesh", "Body"], "geometry": "outline", "color": "#66c7ff", "width": 2, "flow": 8 },
            { "vertices": ["mesh", "Vertex"], "select": false, "drag": true, "ring": "red" }
        ]
    }"##;
    let built = Scene::new(Plane::default())
        .controls(Controls {
            gestures: Gestures::default().with("secondary", Action::None).expect("an input"),
            pick_radius: 12.0,
            ..Controls::default()
        })
        .draw(
            Lines::of("mesh", "Body")
                .geometry("outline")
                .color(Color::hex("#66c7ff").expect("hex"))
                .width(2.0)
                .flow(8.0),
        )
        .draw(Vertices::of("mesh", "Vertex").select(false).drag(true).ring(Color::rgb(1.0, 0.0, 0.0)));
    assert_eq!(scene(json), built);
}

#[test]
fn a_string_with_a_dollar_reads_a_field_in_every_option_and_any_other_is_a_color() {
    let json = r##"{
        "space": "plane",
        "marks": [{ "vertices": ["grid", "Bus"], "position": ["$x", "$y"], "radius": "$r",
            "color": { "when": [["$on", "#ffb000"]], "otherwise": "gray" },
            "label": { "text": "$name", "color": "white" } }]
    }"##;
    let css = |css: &str| Color::css(css).expect("a CSS color");
    let built = Scene::new(Plane::default()).draw(
        Vertices::of("grid", "Bus")
            .position(field("x"), field("y"))
            .radius(field("r"))
            .color(crate::when(field("on")).then(css("#ffb000")).otherwise(css("gray")))
            .label(Label::new(field("name")).color(css("white"))),
    );
    assert_eq!(scene(json), built);
    let read = serde_json::from_str::<Scene>(
        r#"{ "space": "plane", "marks": [{ "vertices": ["grid", "Bus"], "radius": "kv" }] }"#,
    )
    .expect("a scene without the option it can't read");
    let error = read.unread[0].to_string();
    assert!(
        error.contains(r#""kv" is not a CSS color; "$kv" reads field kv"#),
        "a field's name without its $: {error}"
    );
}

#[test]
fn joins_read_from_another_table() {
    let json = r#"{
        "space": "plane",
        "marks": [{ "vertices": ["grid", "Bus"], "position": ["$x", "$y"],
            "radius": { "field": "r", "from": ["weather", "Station"] } }]
    }"#;
    let built = Scene::new(Plane::default()).draw(
        Vertices::of("grid", "Bus")
            .position(field("x"), field("y"))
            .radius(field("r").from_table("weather", "Station")),
    );
    assert_eq!(scene(json), built);
}

#[test]
fn areas_and_earth_options_match_builders() {
    let json = r##"{
        "space": { "earth": { "projection": "globe", "daylight": 1782043200, "atmosphere": true } },
        "marks": [
            { "areas": ["map", "states"], "geometry": "outline", "color": "#336699" },
            { "lines": ["map", "states"], "geometry": "outline" }
        ],
        "theme": { "area": { "color": "#223344" }, "earth": { "night": 0.4 } }
    }"##;
    let dark = Theme::dark();
    let theme = Theme {
        area: AreaTheme { color: Color::hex("#223344").expect("hex") },
        earth: EarthTheme { night: 0.4, ..dark.earth },
        ..dark
    };
    let built = Scene::new(Earth::default().projection(Projection::Globe).daylight(1_782_043_200.0).atmosphere(true))
        .theme(theme)
        .draw(Areas::of("map", "states").geometry("outline").color(Color::hex("#336699").expect("hex")))
        .draw(Lines::of("map", "states").geometry("outline"));
    assert_eq!(scene(json), built);
}

#[test]
fn comets_and_named_categories_match_builders() {
    let json = r##"{
        "space": "plane",
        "marks": [
            { "vertices": ["grid", "Bus"], "legend": "Kind",
                "color": { "colormap": { "kind": "categorical", "colors": ["#ff0000", "#0000ff"],
                    "categories": ["red", "blue"] }, "value": "$k" } }
        ],
        "theme": { "flow": { "color": "#00ff00", "width": 6, "spacing": { "units": 40 }, "length": { "units": 30 } } }
    }"##;
    let map = Colormap::new(ColormapKind::Categorical, [Color::rgb(1.0, 0.0, 0.0), Color::rgb(0.0, 0.0, 1.0)]).unwrap();
    let flow = FlowTheme {
        color: Color::rgb(0.0, 1.0, 0.0),
        width: Length::Px(6.0),
        spacing: Length::Units(40.0),
        length: Length::Units(30.0),
    };
    let built = Scene::new(Plane::default())
        .theme(Theme { flow, ..Theme::default() })
        .draw(Vertices::of("grid", "Bus").legend("Kind").color(field("k").colormap(map.categories(["red", "blue"]))));
    assert_eq!(scene(json), built);
    let continuous =
        r#"{ "colormap": { "kind": "sequential", "colors": ["red"], "categories": ["a"] }, "value": "$k" }"#;
    assert!(serde_json::from_str::<Expr>(continuous).is_err(), "only a categorical map has categories");
    let mut mixed = Scene::new(Plane::default())
        .theme(Theme { flow: FlowTheme { spacing: Length::Units(40.0), ..Theme::default().flow }, ..Theme::default() });
    let failures = mixed.sanitize();
    assert!(failures[0].to_string().starts_with("theme.flow.length: "), "{failures:?}");
    assert_eq!(mixed.theme.flow, Theme::default().flow, "both lengths reset to the theme's");
}

#[cfg(feature = "gpu")]
#[test]
fn the_legend_uses_the_domain_of_the_chosen_color_mapping() {
    use crate::expr::linear::Terms;
    use crate::{Data, Ids, Patch, Table, when};
    let all = ["home", "joined"].map(|name| {
        let data = Data::new(name);
        data.apply(Patch::new().set(Table::new("T", Ids::count(1)).field("x", vec![2.])).append(
            "T",
            [0.],
            [("v", [1.])],
        ))
        .unwrap();
        data.snapshot()
    });
    let home = field("v").colormap(Colormap::BALANCE).domain_all();
    let joined = field("v").from_table("joined", "T").colormap(Colormap::VIRIDIS).domain_all();
    let color = when(field("x").gt(1.0)).then(home).otherwise(joined);
    let draw = |color: Expr| {
        let scene = Scene::new(Plane::default()).draw(Vertices::of("home", "T").color(color).legend("value"));
        let compiled = compile::compile(&scene.marks[0], &all, scene.mark_context()).unwrap().unwrap();
        assert!(compiled.failures.is_empty(), "{:?}", compiled.failures);
        compiled.program
    };
    let program = draw(color);
    assert_eq!(program.extents.len(), 2);
    let history = program.extents.iter().find(|h| Some(h.constant as usize) == program.color_domain).unwrap();
    assert_eq!(program.columns[history.column as usize].from, Some(("joined".into(), "T".into())));
    let fitted = draw(field("x").colormap(Colormap::VIRIDIS).into());
    assert_eq!(fitted.color_fit(), Some(0));
    let scaled = draw((field("x") * 2.0).colormap(Colormap::VIRIDIS).domain_all().into());
    assert!(
        matches!(&scaled.extents[..], [e] if Some(e.constant as usize) == scaled.color_domain && e.shared.is_some())
    );
    let own = draw((field("v") * field("x") + 1.0).colormap(Colormap::VIRIDIS).domain_all().into());
    let terms = Terms::Rows(std::sync::Arc::new([field("x"), 1.0.into()]));
    assert!(matches!(&own.extents[..], [e] if e.terms == terms), "each row's own scale");
    let base =
        draw((field("v") * field("x").from_table("joined", "T")).colormap(Colormap::VIRIDIS).domain_all().into());
    let terms = Terms::Rows(std::sync::Arc::new([field("x").from_table("joined", "T"), 0.0.into()]));
    assert!(matches!(&base.extents[..], [e] if e.terms == terms), "a scale joined to each row");
    let first =
        draw((field("x").from_table("joined", "T") * field("v")).colormap(Colormap::VIRIDIS).domain_all().into());
    assert!(matches!(&first.extents[..], [e] if e.terms == terms), "the field with frames, read second");
    let input = field("v").from_table("joined", "T") * field("x");
    let through = draw(input.clone().colormap(Colormap::VIRIDIS).domain_all().into());
    let terms = Terms::Rows(std::sync::Arc::new([field("x"), 0.0.into()]));
    let shared = std::sync::Arc::new((input, Some(Colormap::VIRIDIS)));
    let read =
        |e: &crate::expr::compile::Extent| e.terms == terms && !e.field.is_own() && e.shared == Some(shared.clone());
    assert!(matches!(&through.extents[..], [e] if read(e)), "a joined field at each row's own scale");
    let joined = field("v").from_table("joined", "T");
    for input in [field("v") * joined.clone(), joined.clone() * joined - field("v")] {
        let scene = Scene::new(Plane::default())
            .draw(Vertices::of("home", "T").color(input.colormap(Colormap::VIRIDIS).domain_all()));
        let compiled = compile::compile(&scene.marks[0], &all, scene.mark_context()).unwrap().unwrap();
        assert_eq!(compiled.failures.len(), 1, "{:?}", compiled.failures);
    }
}

#[cfg(feature = "gpu")]
#[test]
fn a_trace_colors_each_sample_where_its_color_maps_a_sampled_field_of_its_table_or_the_coordinate() {
    use crate::expr::linear::Terms;
    use crate::{Data, Ids, Patch, Table, coordinate};
    let data = Data::new("d");
    let table = Table::new("T", Ids::count(1)).field("x", vec![2.]);
    data.apply(Patch::new().set(table).append("T", [0.], [("v", [1.]), ("w", [2.])])).unwrap();
    let all = [data.snapshot()];
    let draw = |color: Expr| {
        let scene = Scene::new(crate::Plot::default()).draw(Lines::of("d", "T").trace("v").color(color));
        let compiled = compile::compile(&scene.marks[0], &all, scene.mark_context()).unwrap().unwrap();
        (compiled.drawing.sampled, compiled.program.extents.clone(), compiled.failures)
    };
    let (sampled, extents, failures) = draw(field("w").colormap(Colormap::VIRIDIS).into());
    assert!(failures.is_empty(), "{failures:?}");
    let sampled = sampled.expect("each sample colored");
    let domain = extents.iter().find(|e| e.constant == sampled.domain).expect("a domain the view fills");
    assert!(domain.drawn && domain.column == sampled.column, "over the values drawn");
    let (_, extents, _) = draw(field("w").colormap(Colormap::VIRIDIS).domain_all().into());
    assert!(extents.iter().all(|e| !e.drawn), "over every value the field holds");
    let own = (field("w") * field("x") + 1.0).colormap(Colormap::VIRIDIS).domain(0.0..=1.0);
    let (sampled, _, failures) = draw(own.into());
    assert!(sampled.is_some() && failures.is_empty(), "each row's own scale: {failures:?}");
    let (sampled, _, failures) = draw((field("w") * field("x")).colormap(Colormap::VIRIDIS).into());
    assert!(sampled.is_none() && failures.is_empty(), "a fitted row-dependent scale colors whole rows: {failures:?}");
    let all = (field("w") * field("x")).colormap(Colormap::VIRIDIS).domain_all();
    let (sampled, extents, failures) = draw(all.into());
    assert!(sampled.is_some() && failures.is_empty(), "every value at each row's own scale: {failures:?}");
    assert!(matches!(&extents[0].terms, Terms::Rows(terms) if terms[0] == field("x")));
    let categories = Colormap::new(ColormapKind::Categorical, [Color::WHITE, Color::BLACK]).unwrap();
    let (sampled, _, failures) = draw(field("w").colormap(categories).into());
    assert!(sampled.is_none() && failures.is_empty(), "categories color each row as shown");
    let (sampled, _, failures) = draw(field("w").lag(1.0).colormap(Colormap::VIRIDIS).into());
    assert!(sampled.is_none() && failures.is_empty(), "a lagged field colors each row as shown");
    let (sampled, _, failures) = draw(field("x").colormap(Colormap::VIRIDIS).into());
    assert!(sampled.is_none() && failures.is_empty(), "a field without frames colors each row");
    let (sampled, extents, failures) = draw((coordinate() - 10.0).colormap(Colormap::VIRIDIS).into());
    let sampled = sampled.expect("each sample colored by its coordinate");
    let domain = extents.iter().find(|e| e.constant == sampled.domain).expect("a domain the view fills");
    assert!(failures.is_empty(), "{failures:?}");
    assert!(sampled.coordinates && domain.coordinates && domain.drawn, "over the coordinates drawn");
    assert_eq!(domain.terms, Terms::Same([1.0, -10.0]));
    let (_, extents, _) = draw(coordinate().colormap(Colormap::VIRIDIS).domain_all().into());
    assert!(extents.iter().all(|e| e.coordinates && !e.drawn), "over every coordinate the field holds");
}

#[cfg(feature = "gpu")]
#[test]
fn a_line_of_x_and_y_traces_two_sides_straight_and_unfilled_beside_no_other_trace() {
    use crate::gpu::shaders::{NONE, TRACE_ACROSS_COORDINATE, TRACE_UP_COORDINATE};
    use crate::{Data, Ids, Patch, Table, coordinate};
    let data = Data::new("d");
    let table = Table::new("T", Ids::count(1)).field("x", vec![2.]);
    data.apply(Patch::new().set(table).append("T", [0.], [("vr", [1.]), ("vi", [2.])])).unwrap();
    let all = [data.snapshot()];
    let phasor = || Lines::of("d", "T").trace((field("vr"), field("vi")));
    let compile = |scene: Scene, mark: usize| compile::compile(&scene.marks[mark], &all, scene.mark_context());
    let compiled = compile(Scene::new(crate::Plot::default()).draw(phasor()), 0).unwrap().unwrap();
    assert!(compiled.failures.is_empty(), "{:?}", compiled.failures);
    assert!(compiled.drawing.trace != NONE && compiled.drawing.trace_x != NONE, "a column for each side");
    assert_eq!(Trace::from((coordinate(), field("vi"))), Trace::from("vi"), "the coordinate itself runs across");
    for (sides, flag) in [
        ((coordinate() * 2.0, field("vi")), TRACE_ACROSS_COORDINATE),
        ((field("vr"), coordinate() * 2.0), TRACE_UP_COORDINATE),
    ] {
        let line = Lines::of("d", "T").trace(sides);
        let drawing = compile(Scene::new(crate::Plot::default()).draw(line), 0).unwrap().unwrap().drawing;
        let (trace, across) = (drawing.trace, drawing.trace_x);
        assert!(trace != NONE && across == trace && drawing.flags & flag != 0, "the coordinate of its field's samples");
    }
    let fails_at = |scene: Scene, mark: usize, path: &str| {
        let error = compile(scene, mark).err().expect("an error");
        assert!(error.to_string().starts_with(&format!("{path}: ")), "{error}");
    };
    fails_at(Scene::new(crate::Plot::default()).draw(phasor().fill(0.0)), 0, "fill");
    let steps = phasor().interpolation(Interpolation::StepAfter);
    fails_at(Scene::new(crate::Plot::default()).draw(steps), 0, "interpolation");
    let beside = Scene::new(crate::Plot::default()).draw(phasor()).draw(Lines::of("d", "T").trace("vi"));
    fails_at(beside, 1, "trace");
    let unsampled = Lines::of("d", "T").trace((field("x"), field("vi")));
    fails_at(Scene::new(crate::Plot::default()).draw(unsampled), 0, "trace[0].x");
    let timeless = Lines::of("d", "T").trace((coordinate(), coordinate()));
    fails_at(Scene::new(crate::Plot::default()).draw(timeless), 0, "trace");
}

#[cfg(feature = "gpu")]
#[test]
fn a_row_reads_the_coordinate_shown_from_a_constant_of_its_own() {
    use crate::expr::compile::Deps;
    use crate::{Data, Ids, Patch, Table, coordinate};
    let data = Data::new("d");
    data.apply(Patch::new().set(Table::new("T", Ids::count(1)).field("x", vec![2.]))).unwrap();
    let all = [data.snapshot()];
    let color = (coordinate() * 2.0).colormap(Colormap::VIRIDIS).domain(0.0..=10.0);
    let scene = Scene::new(Plane::default()).draw(Vertices::of("d", "T").color(color).visible(coordinate().gt(0.0)));
    let compiled = compile::compile(&scene.marks[0], &all, scene.mark_context()).unwrap().unwrap();
    assert!(compiled.failures.is_empty(), "{:?}", compiled.failures);
    let program = &compiled.program;
    let at = program.coordinate.expect("a constant the view fills") as usize;
    assert_eq!(program.constants[at], crate::gpu::shaders::MISSING, "missing until a frame shows one");
    let reading = program.channels.iter().filter(|c| c.reads.deps.intersects(Deps::COORDINATE)).count();
    assert_eq!(reading, 2, "both channels read the one constant");
}

#[test]
fn themes_read_a_base_and_options_over_it() {
    let theme = |json: &str| serde_json::from_str::<Theme>(json).expect("a theme");
    assert_eq!(theme(r#""light""#), Theme::light());
    assert_eq!(theme("{}"), Theme::dark());
    assert!(Theme::default().focus.selected.is_some());
    assert_eq!(theme(r#"{ "focus": { "selected": null } }"#).focus.selected, None, "null clears a color");
    let light = Theme::light();
    let glow = theme(r#"{ "base": "light", "focus": { "glow": 3 } }"#);
    assert_eq!(glow, Theme { focus: FocusTheme { glow: 3.0, ..light.focus }, ..light });
    assert!(serde_json::from_str::<Theme>(r#"{ "focus": { "glw": 3 } }"#).is_err(), "a typo");
}

#[test]
fn a_marks_theme_changes_the_scenes_for_that_mark_alone() {
    let read = scene(
        r#"{"space": "plane", "theme": {"base": "light", "focus": {"glow": 3}}, "marks": [
            {"areas": ["map", "land"], "theme": {"focus": {"dim": 1}, "grid": {"width": 2}}},
            {"vertices": ["grid", "Bus"], "theme": "dark"},
            {"vertices": ["grid", "Gen"], "theme": {"line": {"width": "x"}}}
        ]}"#,
    );
    let light = Theme::light();
    let mut land = Theme { focus: FocusTheme { glow: 3.0, ..light.focus }, ..light };
    land.focus.dim = 1.0;
    let mark = |i: usize| read.marks[i].theme_or(&read.theme);
    assert_eq!(*mark(0), land, "over the scene's theme");
    assert_eq!(*mark(1), Theme::dark(), "a base theme's name");
    assert_eq!(*mark(2), read.theme, "one it can't read is left out for the scene's");
    let unread: Vec<String> = read.unread.iter().map(ToString::to_string).collect();
    assert!(unread[0].starts_with("marks[0].theme.grid:"), "a view-wide group: {unread:?}");
    assert!(unread[1].starts_with("marks[2].theme:"), "an option it can't read: {unread:?}");
    let built = Areas::of("map", "land").theme(land);
    assert_eq!(read.marks[0], crate::Mark::from(built), "as built in Rust");
    // A scene theme it can't read leaves the default, for the scene and under its marks' options.
    let typo = scene(
        r#"{"space": "plane", "theme": {"edge": {"widht": 2}}, "marks": [
            {"vertices": ["grid", "Bus"], "theme": {"focus": {"dim": 1}}}
        ]}"#,
    );
    let dimmed = Theme { focus: FocusTheme { dim: 1.0, ..Theme::dark().focus }, ..Theme::dark() };
    assert_eq!(*typo.marks[0].theme_or(&typo.theme), dimmed, "the mark keeps its own options");
    assert_eq!(typo.unread.len(), 1, "only the scene's theme is left out: {:?}", typo.unread);
}

#[test]
fn presets_equal_their_values() {
    let controls = |json: &str| serde_json::from_str::<Controls>(json).expect("controls");
    assert_eq!(controls(r#""inspect""#), Controls::inspect());
    assert_eq!(controls(r#""none""#), Controls::none());
    let options = controls(
        r#"{ "gestures": { "wheel": "pan", "control+wheel": "zoom" }, "cycle": true, "press": 0.8, "motion": "reduced" }"#,
    );
    let gestures = Gestures::default().with("wheel", Action::Pan).and_then(|g| g.with("control+wheel", Action::Zoom));
    let expected = Controls {
        gestures: gestures.expect("inputs"),
        cycle: true,
        press: Duration::from_millis(800),
        motion: Motion::Reduced,
        ..Controls::default()
    };
    assert_eq!(options, expected);
    for (wrong, why) in [
        (r#"{ "gestures": { "wheel": "box" } }"#, "the wheel cannot draw a box"),
        (r#"{ "gestures": { "primry": "pan" } }"#, "a misspelled input"),
        (r#"{ "gestures": { "shift+shift+primary": "pan" } }"#, "a modifier twice"),
        (r#"{ "gestures": { "primary": "spin" } }"#, "an unknown action"),
    ] {
        assert!(serde_json::from_str::<Controls>(wrong).is_err(), "{why}");
    }
    assert_eq!(
        Gestures::default().with("pinch", Action::Pan).map_err(|e| e.to_string()),
        Err("pinch: \"pinch\" cannot pan".to_owned()),
        "the error names the input and the action"
    );
    assert_eq!(serde_json::from_str::<Layout>(r#""layered""#).expect("a layout"), Layout::Layered(Layered::default()));
    let layered = r#"{ "layered": { "direction": "down", "rankGap": 40 } }"#;
    let layered = serde_json::from_str::<Layout>(layered).expect("a layout");
    let down = Layered { direction: Direction::Down, rank_gap: 40.0, ..Layered::default() };
    assert_eq!(layered, Layout::Layered(down));
    assert_eq!(serde_json::from_str::<Marker>(r#""block""#).expect("a marker"), Marker::block());
    let gauge = serde_json::from_str::<Marker>(r#"{ "gauge": { "fill": "$f" } }"#).expect("a marker");
    assert_eq!(gauge, Marker::Gauge { fill: field("f"), shape: Shape::Ellipse });
    assert_eq!(serde_json::from_str::<Label>(r#""$name""#).expect("a label"), Label::new(field("name")));
    let label = serde_json::from_str::<Label>(r#"{ "text": "$name", "size": 10 }"#).expect("a label");
    assert_eq!(label, Label::new(field("name")).size(10.0));
    let grid = r#"{ "plane": { "grid": { "dots": { "step": 10 } } } }"#;
    let space = serde_json::from_str::<Space>(grid).expect("a space");
    assert_eq!(space, Space::Plane(Plane { grid: Grid::dots().step(10.0), ..Plane::default() }));
    assert_eq!(serde_json::from_str::<Space>(r#""earth""#).expect("a space"), Space::Earth(Earth::default()));
}

#[test]
fn unknown_options_are_left_out_and_a_mark_has_one_kind() {
    let scene =
        serde_json::from_str::<Scene>(r#"{"space": "plane", "marks": [{"vertices": ["a", "b"], "colour": "x"}]}"#)
            .expect("a scene without the typo");
    assert!(scene.unread[0].to_string().starts_with("marks[0].colour:"), "{:?}", scene.unread);
    assert_eq!(scene.marks[0], crate::Mark::from(Vertices::of("a", "b")));
    let two = r#"{"space": "plane", "marks": [{"vertices": ["a", "b"], "edges": ["a", "c"]}]}"#;
    assert!(serde_json::from_str::<Scene>(two).is_err(), "a mark of two kinds");
}

#[test]
fn rows_drawn_as_objects_read_as_built() {
    let json = r#"{
        "space": { "plane": { "y": "down" } },
        "theme": { "edge": { "halo": { "units": 3 }, "parallel": { "gap": { "units": 4 } } } },
        "marks": [
            { "edges": ["g", "Branch"], "ends": ["from", "to"], "meet": "nearest",
              "markers": ["diamond", { "marker": "rectangle", "at": "$mid", "size": { "units": 8, "atLeast": 4 } }],
              "width": { "match": "$kv", "cases": [[69, 1.5], ["high", 2.5]], "otherwise": 1 },
              "flow": { "speed": "$p", "width": { "units": "$load" }, "length": 12 } },
            { "vertices": ["g", "Bus"], "bearing": "$turn",
              "marker": { "symbol": { "paths": ["M0 0V-1"], "stroke": { "units": 2 } } },
              "color": { "value": "$kind",
                         "colormap": { "kind": "categorical", "colors": ["red", "blue"], "values": ["gas", 2] } },
              "label": { "text": "$name", "place": "$side", "offset": ["$dx", { "units": 1 }], "size": { "units": 12 } } },
            { "vertices": ["g", "Note"], "marker": "none", "label": { "text": "$name", "place": "bottom-left" } }
        ]
    }"#;
    let dark = Theme::dark();
    let parallel = Parallel { gap: Length::Units(4.0), ..Parallel::default() };
    let kinds = Colormap::new(ColormapKind::Categorical, [Color::css("red").unwrap(), Color::css("blue").unwrap()])
        .expect("colors")
        .values([Category::from("gas"), Category::from(2)]);
    let width = field("kv").matched([(Category::from(69), 1.5), (Category::from("high"), 2.5)], 1.0);
    let built = Scene::new(Plane { y: Vertical::Down, ..Plane::default() })
        .theme(Theme { edge: EdgeTheme { halo: Length::Units(3.0), parallel: Some(parallel), ..dark.edge }, ..dark })
        .draw(
            Edges::of("g", "Branch")
                .ends("from", "to")
                .meet(Meet::Nearest)
                .width(width)
                .flow(crate::Flow::of(field("p")).width(crate::units(field("load"))).length(12.0))
                .markers([
                    StrokeMarker::new(Shape::Diamond),
                    StrokeMarker::new(Shape::Rectangle).at(field("mid")).size(crate::units(8.0).at_least(4.0)),
                ]),
        )
        .draw(
            Vertices::of("g", "Bus")
                .bearing(field("turn"))
                .marker(Marker::symbol(["M0 0V-1"], 0.0).stroke(Length::Units(2.0)))
                .color(field("kind").colormap(kinds))
                .label(
                    Label::new(field("name"))
                        .place_by("side")
                        .offset(field("dx"), crate::units(1.0))
                        .size(Length::Units(12.0)),
                ),
        )
        .draw(Vertices::of("g", "Note").marker(Marker::None).label(Label::new(field("name")).place(Place::BottomLeft)));
    assert_eq!(scene(json), built);
    let bad = |mark: &str| serde_json::from_str::<Mark>(mark).is_err();
    assert!(bad(r#"{ "vertices": ["g", "t"], "label": { "text": "$n", "place": "middle" } }"#), "a place is named");
    assert!(bad(r#"{ "edges": ["g", "t"], "meet": "corner" }"#));
}

#[test]
fn glow_options_match_rust_and_apply_only_to_points_and_strokes() {
    let g = Glow::new(6.0).color(Color::WHITE).opacity(field("load"));
    let declared = scene(
        r##"{"space":"plane","marks":[
        {"vertices":"Bus","glow":{"radius":6,"color":"#fff","opacity":"$load"}},
        {"edges":"Link","glow":{"radius":3}},
        {"lines":"Path","glow":{"radius":3}}]}"##,
    );
    let built = Scene::new(Plane::default())
        .draw(Vertices::local("Bus").glow(g))
        .draw(Edges::local("Link").glow(Glow::new(3.0)))
        .draw(Lines::local("Path").glow(Glow::new(3.0)));
    assert_eq!(declared, built);
    assert!(serde_json::from_str::<Areas>(r#"{"areas":"A","glow":{"radius":3}}"#).is_err());
    for radius in [f32::NAN, -1.0, Glow::REACH + 1.0] {
        assert!(Glow::new(radius).validate().is_err());
    }
    // The schema states the same reach as the check.
    assert_eq!(crate::schema::<Glow>()["properties"]["radius"]["maximum"], Glow::REACH);
}
