use super::{COMMON, fixture, frames, ok, run};
use latkit::Image;

#[test]
fn a_tiled_history_draws_the_same_as_the_whole_dataset() {
    let dir = tempfile::tempdir().unwrap();
    let at: Vec<String> = (0..2000).map(|t| t.to_string()).collect();
    let v: Vec<String> = (0..2000).map(|t| format!("{:.4}", 0.5 + 0.4 * (f64::from(t) / 40.0).sin())).collect();
    let data = format!(
        r#"{{"name":"signals","patch":[{{"axis":{{"name":"time","unit":"s"}}}},{{"replace":{{"table":"Signal","ids":{{"count":1}}}}}},{{"append":{{"at":[{}],"table":"Signal","fields":{{"v":[{}]}}}}}}]}}"#,
        at.join(","),
        v.join(",")
    );
    std::fs::write(dir.path().join("signals.json"), data).unwrap();
    let scene = r##"{"space":"plot","ease":0,"marks":[{"lines":["signals","Signal"],"trace":"v","color":"#ff0000","width":2}]}"##;
    std::fs::write(dir.path().join("plot.json"), scene).unwrap();
    std::fs::write(dir.path().join("camera.json"), r#"{"x":[100,300],"y":[0,1]}"#).unwrap();
    ok(&run(dir.path(), &["tile", "signals.json", "-o", "tiles", "--chunk", "64"], None));
    for file in ["tiles/frames.json", "tiles/base.latk", "tiles/0/0/0.latk", "tiles/0/1/3.latk"] {
        assert!(dir.path().join(file).is_file(), "{file}");
    }
    assert_eq!(run(dir.path(), &["tile", "signals.json", "-o", "tiles", "--chunk", "12"], None).status.code(), Some(1));
    let render = |source: [&str; 2]| {
        let args = ["render", "plot.json", source[0], source[1], "--camera", "camera.json", "--size", "96x64"];
        run(dir.path(), &[&args[..], &["--format", "rgba", "-o", "-"]].concat(), None)
    };
    let whole = render(["-d", "signals.json"]);
    ok(&whole);
    let tiled = render(["--tiles", "signals=tiles/frames.json"]);
    ok(&tiled);
    assert_eq!(whole.stdout.len(), 96 * 64 * 4, "whole RGBA image");
    assert_eq!(tiled.stdout.len(), whole.stdout.len(), "tiled RGBA image");
    let whole = whole.stdout.as_chunks::<4>().0;
    let tiled = tiled.stdout.as_chunks::<4>().0;
    let differing = whole.iter().zip(tiled).filter(|(a, b)| a.iter().zip(*b).any(|(x, y)| x.abs_diff(*y) > 8)).count();
    assert!(differing < 32, "{differing} pixels differ");
    assert!(tiled.iter().any(|p| p[0] > 200 && p[1] < 60), "the trace is drawn");
}

#[test]
fn a_labeled_still_renders_to_a_file_and_to_stdout() {
    let dir = fixture();
    let scene = r#"{"space":"plane","layout":{"layered":{}},"title":"Grid","marks":[{"vertices":["grid","Bus"],"label":"$name"}]}"#;
    std::fs::write(dir.path().join("scene.json"), scene).unwrap();
    std::fs::write(dir.path().join("out.png"), b"replace me").unwrap();
    let args = ["render", "scene.json", "-d", "grid.json", "-o", "out.png", "--size", "127x129", "--transparent"];
    let output = run(dir.path(), &args, None);
    ok(&output);
    assert_eq!(output.stdout, b"");
    let image = Image::from_png(&std::fs::read(dir.path().join("out.png")).unwrap()).unwrap();
    assert_eq!(image.size, [127, 129]);
    assert!(image.rgba.as_chunks::<4>().0.iter().any(|p| p[3] > 0));
    assert!(image.rgba.as_chunks::<4>().0.iter().any(|p| p[3] == 0));
    let mut args = args.to_vec();
    args[5] = "-";
    let stdout = run(dir.path(), &args, None);
    ok(&stdout);
    assert_eq!(Image::from_png(&stdout.stdout).unwrap(), image);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 4, "no temporary output left behind");
    for (file, starts) in [("out.jpg", &[0xff, 0xd8, 0xff][..]), ("out.webp", &b"RIFF"[..])] {
        args[5] = file;
        ok(&run(dir.path(), &args, None));
        assert!(std::fs::read(dir.path().join(file)).unwrap().starts_with(starts), "{file} has its format's signature");
    }
}

#[test]
fn panels_draw_a_scene_each() {
    let dir = fixture();
    let plot = r#"{"space":"plot","marks":[]}"#;
    std::fs::write(dir.path().join("plot.json"), plot).unwrap();
    let args = [
        "render",
        "scene.json",
        "plot.json",
        "-d",
        "grid.json",
        "--panel",
        "0,0,0.5,1",
        "--panel",
        "0.5,0,0.5,1",
        "--size",
        "128x64",
        "--format",
        "rgba",
        "-o",
        "-",
    ];
    let output = run(dir.path(), &args, None);
    ok(&output);
    assert_eq!(output.stdout.len(), 128 * 64 * 4);
}

#[test]
fn a_frame_stream_writes_every_output_and_repeats_unchanged_frames() {
    let dir = fixture();
    // The third frame changes nothing, so it is held and the raw stream repeats the second.
    frames(dir.path(), &[[-4.0, 4.0], [0.0, 8.0], [0.0, 8.0]]);
    let mut args = COMMON.to_vec();
    args.extend(["--format", "rgba", "-o", "-"]);
    let output = run(dir.path(), &args, None);
    ok(&output);
    let frame = 64 * 64 * 4;
    assert_eq!(output.stdout.len(), frame * 3);
    let [first, second, third] = [0, 1, 2].map(|i| &output.stdout[i * frame..(i + 1) * frame]);
    assert_ne!(first, second);
    assert_eq!(second, third);

    // Several frames to a single PNG fail, and the existing file stays intact.
    std::fs::write(dir.path().join("out.png"), b"keep").unwrap();
    let mut args = COMMON.to_vec();
    args.extend(["-o", "out.png"]);
    assert_eq!(run(dir.path(), &args, None).status.code(), Some(1));
    assert_eq!(std::fs::read(dir.path().join("out.png")).unwrap(), b"keep");

    let mut args = COMMON.to_vec();
    args.extend(["-o", "pngs/frame-%03d.png"]);
    std::fs::create_dir(dir.path().join("pngs")).unwrap();
    ok(&run(dir.path(), &args, None));
    let names: Vec<String> = std::fs::read_dir(dir.path().join("pngs"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names.len(), 3, "{names:?}");
    let png =
        |n: u32| Image::from_png(&std::fs::read(dir.path().join(format!("pngs/frame-{n:03}.png"))).unwrap()).unwrap();
    assert_eq!(&png(0).rgba[..], first);
    assert_eq!(png(1), png(2));
    // A file that cannot be written is named in the error, which is not the frames file's fault.
    let mut args = [&["--diagnostics", "json"][..], &COMMON].concat();
    args.extend(["-o", "absent/frame-%03d.png"]);
    let stderr = String::from_utf8(run(dir.path(), &args, None).stderr).unwrap();
    let told: serde_json::Value = serde_json::from_str(stderr.lines().last().unwrap()).unwrap();
    assert_eq!((&told["detail"]["code"], &told["detail"]["source"]), (&"io".into(), &serde_json::Value::Null));
    assert!(told["detail"]["message"].as_str().unwrap().contains("absent/frame-000.png"), "{told}");

    let mut args = COMMON.to_vec();
    args.extend(["-o", "out.y4m"]);
    ok(&run(dir.path(), &args, None));
    let y4m = std::fs::read(dir.path().join("out.y4m")).unwrap();
    let header = b"YUV4MPEG2 W64 H64 F60:1 Ip A1:1 C420jpeg XCOLORRANGE=LIMITED\n";
    assert!(y4m.starts_with(header));
    assert_eq!(y4m.len(), header.len() + 3 * (6 + 64 * 64 * 3 / 2));
    // A video rounds its size down to whole 4×2 blocks.
    args[8] = "--size=67x65";
    args[10] = "odd.y4m";
    ok(&run(dir.path(), &args, None));
    assert!(std::fs::read(dir.path().join("odd.y4m")).unwrap().starts_with(header));

    #[cfg(windows)]
    {
        let mut args = COMMON.to_vec();
        args.extend(["-o", "out.mp4"]);
        ok(&run(dir.path(), &args, None));
        let mp4 = std::fs::read(dir.path().join("out.mp4")).unwrap();
        assert_eq!(&mp4[4..8], b"ftyp");
        assert!(mp4.windows(4).any(|w| w == b"moov") && mp4.windows(4).any(|w| w == b"moof"));
        let absent = "{\"at\":0}\n{\"at\":0,\"patch\":{\"absent\":[]}}";
        std::fs::write(dir.path().join("sequence/frames.jsonl"), absent).unwrap();
        assert_eq!(run(dir.path(), &args, None).status.code(), Some(1));
        assert_eq!(std::fs::read(dir.path().join("out.mp4")).unwrap(), mp4, "a failed video leaves the file intact");
    }
}

#[test]
fn a_span_plays_frames_at_their_at_and_flies_between_their_cameras() {
    let dir = fixture();
    let camera = |x: f64| format!(r#"{{"center":[{x},0],"zoom":2,"pitch":0,"bearing":0}}"#);
    let lines =
        [format!(r#"{{"at":0,"camera":{}}}"#, camera(0.0)), format!(r#"{{"at":0.05,"camera":{}}}"#, camera(8.0))];
    std::fs::write(dir.path().join("span.jsonl"), lines.join("\n")).unwrap();
    let common = ["scene.json", "-d", "grid.json", "--size=64x64", "--format", "rgba", "-o", "-"];
    let args = [&["render", "--frames", "span.jsonl", "--span", "0,0.05"][..], &common].concat();
    let output = run(dir.path(), &args, None);
    ok(&output);
    // 0.05 axis units at the default rate of 1 and 60 fps: frames at 0, 1/60, 2/60, and 3/60.
    let size = 64 * 64 * 4;
    let frames: Vec<&[u8]> = output.stdout.chunks(size).collect();
    assert_eq!(frames.len(), 4);
    assert!(frames[0] != frames[1] && frames[1] != frames[2], "the camera flies between the lines");
    // The last frame reaches the last line, so it shows that line's camera, as a still with it does.
    let last = camera(8.0);
    let still = run(dir.path(), &[&["render", "--camera", last.as_str()][..], &common].concat(), None);
    ok(&still);
    assert_eq!(frames[3], &still.stdout[..], "arrives on the last line");

    // Each line needs `at`, in order, and its patches name datasets that exist.
    for (lines, path) in [
        ([r#"{"at":0}"#, r#"{"orbit":1}"#], "frames[1].at"),
        ([r#"{"at":0.02}"#, r#"{"at":0.01}"#], "frames[1].at"),
        ([r#"{"at":0}"#, r#"{"at":0.01,"patch":{"absent":[]}}"#], "frames[1].patch"),
    ] {
        std::fs::write(dir.path().join("bad.jsonl"), lines.join("\n")).unwrap();
        let args =
            ["validate", "scene.json", "-d", "grid.json", "--frames", "bad.jsonl", "--span", "0,1", "-o", "x.y4m"];
        let output = run(dir.path(), &args, None);
        assert_eq!(output.status.code(), Some(1));
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(path),
            "{path}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn a_video_without_frames_plays_the_datasets_span_at_its_rate() {
    let dir = fixture();
    let sampled = r#"{"name":"grid","patch":[
        {"replace":{"table":"Bus","ids":[10,20],"fields":{"x":[-10,10],"y":[0,0]}}},
        {"axis":{"name":"time","unit":"s"}},
        {"append":{"table":"Bus","at":[0,0.05],"fields":{"v":[1,2,3,4]}}}]}"#;
    std::fs::write(dir.path().join("sampled.json"), sampled).unwrap();
    let header = b"YUV4MPEG2 W64 H64 F60:1 Ip A1:1 C420jpeg XCOLORRANGE=LIMITED\n";
    let frames = |extra: &[&str]| {
        let args =
            [&["render", "scene.json", "-d", "sampled.json", "--size=64x64", "-o", "out.y4m"][..], extra].concat();
        let output = run(dir.path(), &args, None);
        ok(&output);
        let y4m = std::fs::read(dir.path().join("out.y4m")).unwrap();
        (y4m.len() - header.len()) / (6 + 64 * 64 * 3 / 2)
    };
    // The span is 0 to 0.05: four frames at a rate of 1, and seven at half that.
    assert_eq!(frames(&[]), 4);
    assert_eq!(frames(&["--rate", "0.5"]), 7);
    // Without a span, a video has nothing to play.
    let output = run(dir.path(), &["render", "scene.json", "-d", "grid.json", "--size=64x64", "-o", "none.y4m"], None);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("nothing to play"));
}
