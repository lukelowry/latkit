//! Tests of the executable's behavior: files, pipes, exit codes, diagnostics, and every output a
//! render writes, from a still to a video.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

mod renderer;

const SCENE: &str =
    r#"{"space":"plane","ease":0,"marks":[{"vertices":["grid","Bus"],"position":["$x","$y"],"radius":6}]}"#;
const DATA: &str = r#"{"name":"grid","patch":[{"replace":{"table":"Bus","ids":[10,20],"fields":{"x":[-10,10],"y":[0,0],"name":["Alpha","Beta"]}}}]}"#;
const CAMERA: &str = r#"{"center":[0,0],"zoom":2,"pitch":0,"bearing":0}"#;

fn run(dir: &Path, args: &[&str], input: Option<&[u8]>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_latkit"))
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(bytes) = input {
        child.stdin.take().unwrap().write_all(bytes).unwrap();
    }
    drop(child.stdin.take());
    child.wait_with_output().unwrap()
}

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("scene.json"), SCENE).unwrap();
    std::fs::write(dir.path().join("grid.json"), DATA).unwrap();
    std::fs::write(dir.path().join("camera.json"), CAMERA).unwrap();
    dir
}

fn ok(output: &Output) {
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

/// Writes a frames file whose lines set the two buses' `x` from slices of one binary file.
fn frames(dir: &Path, xs: &[[f32; 2]]) {
    let bytes: Vec<u8> = xs.iter().flatten().flat_map(|x| x.to_le_bytes()).collect();
    std::fs::create_dir_all(dir.join("sequence")).unwrap();
    std::fs::write(dir.join("sequence/x.f32"), bytes).unwrap();
    let lines: Vec<String> = (0..xs.len())
        .map(|i| {
            format!(
                r#"{{"at":{i},"patch":{{"grid":[{{"set":{{"table":"Bus","ids":[10,20],"fields":{{"x":{{"file":"x.f32","dtype":"f32le","offset":{},"count":2}}}}}}}}]}}}}"#,
                i * 8
            )
        })
        .collect();
    std::fs::write(dir.join("sequence/frames.jsonl"), lines.join("\n")).unwrap();
}

const COMMON: [&str; 9] = [
    "render",
    "scene.json",
    "-d",
    "grid.json",
    "--camera",
    "camera.json",
    "--frames",
    "sequence/frames.jsonl",
    "--size=64x64",
];

#[test]
fn usage_errors_exit_2_before_reading_or_drawing() {
    let dir = tempfile::tempdir().unwrap();
    let help = run(dir.path(), &["render", "--help"], None);
    ok(&help);
    assert!(String::from_utf8(help.stdout).unwrap().contains("--frames"));
    for args in [
        vec!["render", "missing.json"],
        vec!["render", "missing.json", "-o", "out.png", "--size", "0x10"],
        vec!["render", "missing.json", "-o", "out.png", "--scale", "NaN"],
        vec!["render", "missing.json", "-o", "out.png", "--at", "inf"],
        vec!["render", "missing.json", "-o", "out.png", "--elapsed", "1e100"],
        vec!["render", "missing.json", "-o", "out.png", "--deadline", "0"],
        vec!["render", "missing.json", "-o", "out.gif"],
        vec!["render", "missing.json", "-o", "out.mp4", "--span", "2,1"],
        vec!["render", "missing.json", "-o", "out.png", "--span", "0,1"],
        vec!["render", "missing.json", "-o", "out.mp4", "--at", "1"],
        vec!["render", "missing.json", "-o", "out.mp4", "--span", "0,1", "--elapsed", "1"],
        vec!["render", "missing.json", "--frames", "f.jsonl", "-o", "out.mp4", "--rate", "2"],
        vec!["render", "missing.json", "-o", "out.mp4", "--rate", "0"],
        vec!["render", "missing.json", "--frames", "f.jsonl", "-o", "out.mp4", "--size", "3x64"],
        vec!["render", "missing.json", "--frames", "f.jsonl", "-o", "out.mp4", "--transparent"],
        vec!["render", "missing.json", "--frames", "f.jsonl", "-o", "out.mp4", "--fps", "0"],
        vec!["render", "missing.json", "--frames", "f.jsonl", "-o", "out/%04d.y4m"],
        vec!["render", "a.json", "b.json", "-o", "out.png"],
        vec!["render", "a.json", "-o", "out.png", "--quality", "80"],
        vec!["render", "a.json", "-o", "out.webp", "--format", "png", "--quality", "80"],
        vec!["render", "a.json", "-o", "out.png", "--bitrate", "100000"],
        vec!["render", "a.json", "-o", "out.y4m", "--bitrate", "100000"],
        vec!["render", "a.json", "-o", "out.png", "--tiles", "base.pmtiles"],
        vec!["validate", "-", "-d", "-"],
        vec!["validate", "a.json", "--format", "png", "--quality", "80"],
        vec!["validate", "a.json", "--size", "640x", "--camera", "{}"],
    ] {
        assert_eq!(run(dir.path(), &args, None).status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn validation_reads_everything_without_a_gpu_and_is_silent_on_success() {
    let dir = fixture();
    frames(dir.path(), &[[-4.0, 4.0], [0.0, 8.0]]);
    let sequence = ["validate", "scene.json", "-d", "grid.json", "--frames", "sequence/frames.jsonl"];
    for (args, stdin) in [
        (vec!["validate", "scene.json", "-d", "grid.json"], None),
        (vec!["validate", "-", "-d", "grid.json"], Some(SCENE.as_bytes())),
        (vec!["validate", "scene.json", "-d", "-"], Some(DATA.as_bytes())),
        (sequence.to_vec(), None),
        ([sequence.as_slice(), &["--span", "0,1", "-o", "out.y4m"]].concat(), None),
    ] {
        let output = run(dir.path(), &args, stdin);
        ok(&output);
        assert!(output.stdout.is_empty() && output.stderr.is_empty());
    }
    // A frame that patches a missing dataset fails at its line, reported as JSON when requested.
    let bad = r#"{"at":0,"patch":{"absent":[{"forget":{"before":0}}]}}"#;
    std::fs::write(dir.path().join("sequence/bad.jsonl"), format!("{{\"at\":0}}\n{bad}")).unwrap();
    let args = ["--diagnostics", "json", "validate", "scene.json", "-d", "grid.json", "--frames", "sequence/bad.jsonl"];
    let output = run(dir.path(), &args, None);
    assert_eq!(output.status.code(), Some(1));
    let told: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(told["type"], "error");
    assert_eq!(told["detail"]["code"], "invalid");
    assert_eq!(told["detail"]["path"], "frames[1].patch.absent");
    // A per-view camera must fit its own view's space: a plot camera cannot look at a plane.
    std::fs::write(dir.path().join("sequence/bad.jsonl"), r#"{"camera": [{"x": [0, 1]}]}"#).unwrap();
    let output = run(dir.path(), &args, None);
    let told: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(told["detail"]["path"], "frames[0].camera[0]");
    assert!(told["detail"]["source"].as_str().unwrap().ends_with("bad.jsonl"));
    // `--camera` takes JSON or a file of it, as a query does.
    ok(&run(dir.path(), &["validate", "scene.json", "-d", "grid.json", "--camera", CAMERA], None));
    let plot = r#"{"x": [0, 1], "y": [0, 1]}"#;
    let args = ["--diagnostics", "json", "validate", "scene.json", "-d", "grid.json", "--camera", plot];
    let told: serde_json::Value = serde_json::from_slice(&run(dir.path(), &args, None).stderr).unwrap();
    assert_eq!(told["detail"]["path"], "--camera[0]");
}

#[test]
fn failures_report_path_and_source_and_leave_existing_output_intact() {
    let dir = fixture();
    let output = run(dir.path(), &["--diagnostics", "json", "validate", "scene.json"], None);
    assert_eq!(output.status.code(), Some(1));
    let told: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(told["detail"]["path"], "marks[0].vertices");
    assert_eq!(told["detail"]["source"], "scene.json");
    let twice = run(dir.path(), &["validate", "scene.json", "-d", "grid.json", "-d", "grid.json"], None);
    assert!(String::from_utf8_lossy(&twice.stderr).contains("two sources named 'grid'"));
    std::fs::write(dir.path().join("out.png"), b"keep this").unwrap();
    assert_eq!(run(dir.path(), &["render", "scene.json", "-o", "out.png"], None).status.code(), Some(1));
    assert_eq!(std::fs::read(dir.path().join("out.png")).unwrap(), b"keep this");
    // A legend needs a color mapped through a colormap with a domain or named categories.
    let legend = r#"{"space":"plane","marks":[{"vertices":["grid","Bus"],"legend":"Buses"}]}"#;
    let output =
        run(dir.path(), &["--diagnostics", "json", "validate", "-", "-d", "grid.json"], Some(legend.as_bytes()));
    let told: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(told["detail"]["path"], "marks[0].legend");
}

#[test]
fn inspect_describes_datasets_and_geojson_needs_a_name() {
    let dir = fixture();
    let geo = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"n":1},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
    std::fs::write(dir.path().join("places.geojson"), geo).unwrap();
    let output = run(dir.path(), &["inspect", "grid.json", "places=places.geojson"], None);
    ok(&output);
    let told: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(told[0]["name"], "grid");
    let bus = &told[0]["tables"][0];
    assert_eq!((&bus["name"], &bus["rows"]), (&"Bus".into(), &2.into()));
    assert_eq!(bus["fields"][0], serde_json::json!({ "name": "name", "kind": "text" }));
    assert_eq!(told[1]["name"], "places");
    assert_eq!(told[1]["tables"][0]["rows"], 1);
    assert_eq!(run(dir.path(), &["inspect", "places.geojson"], None).status.code(), Some(1), "GeoJSON needs a name");
}

#[test]
fn schema_describes_every_input_and_frames() {
    let dir = fixture();
    let output = run(dir.path(), &["schema", "frames"], None);
    ok(&output);
    let schema: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(schema["$ref"], "#/$defs/Frame");
    let frame = &schema["$defs"]["Frame"]["properties"];
    assert_eq!(frame["patch"]["$ref"], "#/$defs/Patches");
    assert!(frame["camera"].to_string().contains("#/$defs/Camera"), "{frame}");
    let all: serde_json::Value = serde_json::from_slice(&run(dir.path(), &["schema"], None).stdout).unwrap();
    assert!(all.get("$ref").is_none() && all["$defs"]["Scene"].is_object());
}

#[test]
fn query_writes_one_json_line_per_row() {
    let dir = fixture();
    let query = r#"{"of":"Bus","sort":[["$x","descending"]],"select":{"name":"$name","twice":{"mul":["$x",2]}}}"#;
    let output = run(dir.path(), &["query", "grid.json", query], None);
    ok(&output);
    let lines: Vec<serde_json::Value> =
        String::from_utf8(output.stdout).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(
        lines,
        [
            serde_json::json!({ "id": 20, "name": "Beta", "twice": 20.0 }),
            serde_json::json!({ "id": 10, "name": "Alpha", "twice": -20.0 }),
        ]
    );
    std::fs::write(dir.path().join("query.json"), r#"{"of":"Bus","filter":{"lt":["$x",0]}}"#).unwrap();
    let output = run(dir.path(), &["query", "-", "query.json"], Some(DATA.as_bytes()));
    ok(&output);
    assert_eq!(String::from_utf8(output.stdout).unwrap().lines().count(), 1);
    let output = run(dir.path(), &["query", "grid.json", r#"{"of":"Nope"}"#], None);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("no such table"));
    // A page of the rows says how many there are in all, for a program to page through them.
    let page = r#"{"of":"Bus","limit":1}"#;
    let output = run(dir.path(), &["--diagnostics", "json", "query", "grid.json", page], None);
    ok(&output);
    assert_eq!(String::from_utf8(output.stdout).unwrap().lines().count(), 1);
    let said: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(said, serde_json::json!({ "type": "rows", "detail": { "rows": 1, "total": 2 } }));
    assert_eq!(run(dir.path(), &["query", "grid.json", page], None).stderr, b"", "silent for people");
}

#[test]
fn a_usage_error_is_a_failure_like_any_other_for_a_program() {
    let dir = fixture();
    let json = |args: &[&str]| {
        let output = run(dir.path(), &[&["--diagnostics", "json"][..], args].concat(), None);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert_eq!(output.stdout, b"", "nothing on stdout");
        let line: serde_json::Value = serde_json::from_slice(&output.stderr).expect("one line of JSON");
        assert_eq!((&line["type"], &line["detail"]["code"]), (&"error".into(), &"invalid".into()), "{line}");
        line["detail"].clone()
    };
    // An argument clap refuses names the argument, and one the checks refuse says why.
    let size = json(&["render", "scene.json", "-o", "out.png", "--size", "0x10"]);
    assert_eq!((&size["path"], &size["steps"]), (&"--size".into(), &serde_json::json!(["--size"])), "{size}");
    assert!(size["reason"].as_str().unwrap().contains("expected positive whole numbers"), "{size}");
    let quality = json(&["render", "scene.json", "-o", "out.png", "--quality", "80"]);
    assert_eq!(quality["path"], "--quality", "{quality}");
    assert!(quality["reason"].as_str().unwrap().starts_with("--quality sets how a JPEG is written"), "{quality}");
    // A command missing an argument names the first it lacks, and one that is no command names none.
    assert_eq!(json(&["render"])["path"], "<SCENE>...");
    assert_eq!(json(&["nonsense"])["path"], "arguments");
    let joined = run(dir.path(), &["--diagnostics=json", "nonsense"], None);
    assert!(serde_json::from_slice::<serde_json::Value>(&joined.stderr).is_ok(), "the option in one word");
    // For people it stays clap's text, and help is no error either way.
    let human = run(dir.path(), &["render", "scene.json", "-o", "out.png", "--size", "0x10"], None);
    assert_eq!(human.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&human.stderr).starts_with("error: invalid value '0x10' for '--size"));
    let help = run(dir.path(), &["--diagnostics", "json", "render", "--help"], None);
    assert_eq!(help.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&help.stdout).contains("Usage:"));
}
