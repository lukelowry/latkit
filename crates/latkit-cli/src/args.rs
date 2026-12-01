//! Command-line arguments of `render`, `validate`, `inspect`, `query`, `tile`, and `schema`, and
//! the checks that report usage errors before any input is read.

use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use latkit::{Error, ImageFormat, Pixels, Shot, Step};

#[derive(Parser)]
#[command(name = "latkit", version, about = "Render scenes of JSON or binary data to images and videos")]
pub(crate) struct Cli {
    /// Format of errors and render progress on stderr
    #[arg(long, global = true, value_enum, default_value = "human")]
    pub(crate) diagnostics: Diagnostics,
    #[command(subcommand)]
    pub(crate) command: Command,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum Diagnostics {
    /// Lines of text, for people
    Human,
    /// One JSON object per line, for programs
    Json,
}

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Draw scenes of datasets into an image, image sequence, raw frames, or a video
    Render(Job),
    /// Check every input render reads, including frames, without a GPU
    Validate(Job),
    /// Describe datasets as JSON: tables, row counts, fields with kinds, and the axis and its span
    Inspect {
        /// Dataset files, each `[NAME=]FILE` (`-` reads stdin)
        #[arg(required = true, value_name = "[NAME=]FILE")]
        data: Vec<Source>,
        /// The longest a dataset may take to load, in seconds
        #[arg(long, default_value = "30", value_parser = deadline)]
        deadline: Duration,
    },
    /// Print the JSON Schema of every input latkit reads, or of one input
    Schema {
        /// Print only this input's schema
        #[arg(value_enum)]
        input: Option<Input>,
    },
    /// Print the rows a query selects, sorted and paged, as JSON Lines with one object per row
    Query {
        /// The dataset, `[NAME=]FILE` (`-` reads stdin)
        #[arg(value_name = "[NAME=]FILE")]
        data: Source,
        /// The query: JSON, such as `{"of":"Branch","filter":{"gt":["$loading",90]}}`, or a file of
        /// it (`-` reads stdin)
        #[arg(value_name = "QUERY")]
        query: String,
        /// The longest the dataset may take to load, in seconds
        #[arg(long, default_value = "30", value_parser = deadline)]
        deadline: Duration,
    },
    /// Write a dataset as time tiles: `frames.json` (which `--tiles` opens), the dataset without
    /// the histories of its sampled fields, and those histories in spans at every level of detail
    Tile {
        /// The dataset, `[NAME=]FILE` (`-` reads stdin)
        #[arg(value_name = "[NAME=]FILE")]
        data: Source,
        /// Directory to write the tiles to
        #[arg(short, long, value_name = "DIR")]
        output: PathBuf,
        /// Entries per span: frames at full detail, buckets at coarser levels. A multiple of 8
        #[arg(long, default_value = "256")]
        chunk: u32,
        /// The longest the dataset may take to load, in seconds
        #[arg(long, default_value = "30", value_parser = deadline)]
        deadline: Duration,
    },
}

/// The inputs and output of `render` and `validate`.
#[derive(Args)]
pub(crate) struct Job {
    /// Scene JSON files, one per panel (`-` reads stdin)
    #[arg(required = true, value_name = "SCENE")]
    pub(crate) scenes: Vec<PathBuf>,
    /// A dataset file: a JSON document, latkit bytes, or GeoJSON. `NAME=` sets its name, which
    /// GeoJSON requires
    #[arg(short, long, value_name = "[NAME=]FILE")]
    pub(crate) data: Vec<Source>,
    /// Tiles every view fetches as dataset `NAME`: a time tiles `frames.json`, or a vector tiles
    /// PMTiles file, TileJSON, or `{z}/{x}/{y}` template
    #[arg(long, value_name = "NAME=FILE")]
    pub(crate) tiles: Vec<Source>,
    /// Output file, `%d` pattern for an image sequence, or `-` for stdout
    #[arg(short, long, value_name = "FILE")]
    pub(crate) output: Option<PathBuf>,
    /// Output format. Defaults to the format of the output's extension, or PNG
    #[arg(long, value_enum)]
    pub(crate) format: Option<Format>,
    /// JPEG quality, from 1 (smallest) to 100 (sharpest). Defaults to 90
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=100))]
    pub(crate) quality: Option<u8>,
    /// The picture's width and height in pixels, such as `1920x1080`. With one side, as `1920x`
    /// or `x1080`, the other follows what the scene's fit frames, with the same room around it. A
    /// video rounds its width down to a multiple of 4 and its height to an even number
    #[arg(long, default_value = "1600x900", value_parser = size)]
    pub(crate) size: [Option<u32>; 2],
    /// Pixels per CSS pixel. Views lay out size / scale CSS pixels, so 2 draws twice as sharp
    #[arg(long, default_value = "1", value_parser = scale)]
    pub(crate) scale: f32,
    /// A scene's panel of the picture: its x, y, width, and height, as fractions. Give one per
    /// scene, in order
    #[arg(long, value_name = "X,Y,W,H", value_parser = panel)]
    pub(crate) panel: Vec<[f32; 4]>,
    /// Keep alpha where the themes' backgrounds would be
    #[arg(long)]
    pub(crate) transparent: bool,
    /// The longest a picture or video frame may take, in seconds
    #[arg(long, default_value = "30", value_parser = deadline)]
    pub(crate) deadline: Duration,
    /// A TTF, OTF, or TTC font file. Repeat for fallbacks. Replaces the system fonts
    #[arg(long, value_name = "FILE")]
    pub(crate) font: Vec<PathBuf>,
    /// A camera per scene, in scene order: JSON, or a file of it (`-` reads stdin). Views without
    /// one use `--fit`
    #[arg(long, value_name = "CAMERA")]
    pub(crate) camera: Vec<String>,
    /// What views without a camera frame: `all`, or a fit as JSON
    #[arg(long, default_value = "all", value_name = "FIT")]
    pub(crate) fit: String,
    /// CSS pixels to keep clear at the top, right, bottom, and left
    #[arg(long, value_name = "T,R,B,L", value_parser = insets)]
    pub(crate) insets: Option<[f32; 4]>,
    /// The axis coordinate to render. Marks interpolate between samples by default
    #[arg(long, value_parser = finite, allow_hyphen_values = true)]
    pub(crate) at: Option<f64>,
    /// A still's fixed effect time in seconds, for elapsed-time expressions and flowing comets
    #[arg(long, value_parser = seconds, conflicts_with = "frames")]
    pub(crate) elapsed: Option<Duration>,
    /// Frames as JSON Lines (`-` reads stdin): one per output frame, or with `--span`, at their `at`
    #[arg(long, value_name = "FILE")]
    pub(crate) frames: Option<PathBuf>,
    /// The axis interval to play. A video or image sequence without `--frames` plays the datasets'
    /// span
    #[arg(long, value_name = "FROM,TO", value_parser = span, allow_hyphen_values = true)]
    pub(crate) span: Option<[f64; 2]>,
    /// Axis units played per second. Defaults to 1
    #[arg(long, value_parser = positive)]
    pub(crate) rate: Option<f64>,
    /// Output frames per second
    #[arg(long, default_value = "60", value_parser = fps)]
    pub(crate) fps: f64,
    /// MP4 bitrate in bits per second. Defaults to about 0.15 bits per pixel per frame
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) bitrate: Option<u32>,
}

/// An input whose schema `schema` prints.
#[derive(Clone, Copy, PartialEq, Eq, Debug, ValueEnum)]
pub(crate) enum Input {
    /// A scene
    Scene,
    /// A dataset's JSON document
    Data,
    /// A patch
    Patch,
    /// A query for `latkit query`
    Query,
    /// A camera for `--camera`
    Camera,
    /// A fit for `--fit`
    Fit,
    /// One line of a `--frames` file
    Frames,
}

/// An output format.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum Format {
    /// PNG, lossless with alpha. One picture, or one per frame with a `%d` output pattern
    Png,
    /// JPEG at `--quality`, without alpha. One picture, or one per frame
    Jpeg,
    /// Lossless WebP with alpha. One picture, or one per frame
    Webp,
    /// Raw RGBA with straight alpha, frames back to back
    Rgba,
    /// YUV4MPEG2 (4:2:0, BT.709 limited range), which any encoder reads
    Y4m,
    /// H.264 in fragmented MP4, from the platform's encoder
    Mp4,
}

/// A dataset or tiles argument: `[NAME=]FILE`.
#[derive(Clone, Debug)]
pub(crate) struct Source {
    pub(crate) name: Option<String>,
    pub(crate) path: PathBuf,
}

impl std::str::FromStr for Source {
    type Err = String;
    fn from_str(value: &str) -> Result<Source, String> {
        let named = value.split_once('=').filter(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
        });
        Ok(match named {
            Some((name, path)) if !path.is_empty() => Source { name: Some(name.into()), path: path.into() },
            Some(_) => return Err("expected a file after NAME=".into()),
            None => Source { name: None, path: value.into() },
        })
    }
}

impl Format {
    /// The format a file `extension` names, ignoring case: an image's (see
    /// [`ImageFormat::of_extension`]), or `mp4`, `y4m`, or `rgba`.
    fn of_extension(extension: &str) -> Option<Format> {
        Some(match extension.to_ascii_lowercase().as_str() {
            "mp4" => Format::Mp4,
            "y4m" => Format::Y4m,
            "rgba" => Format::Rgba,
            _ => match ImageFormat::of_extension(extension)? {
                ImageFormat::Png => Format::Png,
                ImageFormat::Jpeg { .. } => Format::Jpeg,
                ImageFormat::WebP => Format::Webp,
            },
        })
    }

    /// Whether it is a video: MP4 or YUV4MPEG2.
    pub(crate) fn video(self) -> bool {
        matches!(self, Format::Mp4 | Format::Y4m)
    }

    /// The pixel layout its pictures compose into.
    pub(crate) fn pixels(self) -> Pixels {
        match self {
            Format::Mp4 | Format::Y4m => Pixels::Nv12,
            Format::Png | Format::Jpeg | Format::Webp | Format::Rgba => Pixels::Rgba,
        }
    }

    /// The image format it writes, with `quality` for JPEG, or the library's when none is given.
    /// `None` for raw frames and video.
    pub(crate) fn image(self, quality: Option<u8>) -> Option<ImageFormat> {
        match self {
            Format::Png => Some(ImageFormat::Png),
            Format::Jpeg => Some(ImageFormat::Jpeg { quality: quality.unwrap_or(ImageFormat::JPEG_QUALITY) }),
            Format::Webp => Some(ImageFormat::WebP),
            Format::Rgba | Format::Y4m | Format::Mp4 => None,
        }
    }
}

impl Job {
    /// The format the output's extension names, if it names one.
    fn named(&self) -> Option<Format> {
        self.output.as_deref().and_then(Path::extension).and_then(|e| e.to_str()).and_then(Format::of_extension)
    }

    /// The output format: `--format`, else the one the output's extension names, else PNG.
    pub(crate) fn format(&self) -> Format {
        self.format.or_else(|| self.named()).unwrap_or(Format::Png)
    }

    /// The job's shot of `size` pixels: its scale, panels, transparency, and deadline.
    pub(crate) fn shot(&self, size: [u32; 2]) -> Shot {
        let shot = Shot::new(size).scale(self.scale).deadline(Some(self.deadline)).panels(self.panel.clone());
        if self.transparent { shot.transparent() } else { shot }
    }

    /// Whether the output is a `%d` or `%0Nd` pattern that names one file per frame.
    pub(crate) fn sequence(&self) -> bool {
        self.output.as_deref().is_some_and(|p| pattern(p).is_some())
    }

    /// Whether the render plays a span: `--span`, or a video or image sequence without `--frames`,
    /// which plays the datasets' span.
    pub(crate) fn plays(&self) -> bool {
        self.span.is_some() || (self.frames.is_none() && (self.format().video() || self.sequence()))
    }
}

/// The byte range of the `%d` or `%0Nd` at the last `%` in `path`, and its zero-padded width (0
/// for `%d`).
pub(crate) fn pattern(path: &Path) -> Option<(std::ops::Range<usize>, usize)> {
    let text = path.to_str()?;
    let at = text.rfind('%')?;
    let rest = &text[at + 1..];
    let digits = rest.find('d')?;
    let width = &rest[..digits];
    if !width.chars().all(|c| c.is_ascii_digit()) || width.len() > 2 {
        return None;
    }
    Some((at..at + digits + 2, width.parse().unwrap_or(0)))
}

impl Cli {
    /// Checks clap cannot express, reported as usage errors: at most one input reads stdin, the
    /// output is one a render can write, and each scene has a panel. A validation is checked as its
    /// render would be, as far as its arguments say what is written.
    pub(crate) fn check(&self) -> clap::error::Result<()> {
        // A usage error at `flag`, the argument JSON diagnostics name as the one at fault.
        let refused = |kind: ErrorKind, flag: &str, message: &str| {
            let mut error = Self::command().error(kind, message);
            error.insert(ContextKind::InvalidArg, ContextValue::String(flag.into()));
            error
        };
        let invalid = |flag: &str, message: &str| refused(ErrorKind::InvalidValue, flag, message);
        let stdin = || Self::command().error(ErrorKind::ArgumentConflict, "only one input can read stdin");
        let job = match &self.command {
            Command::Render(job) | Command::Validate(job) => job,
            Command::Inspect { data, .. } => {
                if data.iter().filter(|s| is_stdio(&s.path)).count() > 1 {
                    return Err(stdin());
                }
                return Ok(());
            }
            Command::Schema { .. } | Command::Tile { .. } => return Ok(()),
            Command::Query { data, query, .. } => {
                if is_stdio(&data.path) && query == "-" {
                    return Err(stdin());
                }
                return Ok(());
            }
        };
        let files = job.scenes.iter().chain(job.data.iter().map(|s| &s.path)).chain(&job.frames).map(PathBuf::as_path);
        if files.chain(job.camera.iter().map(Path::new)).filter(|path| is_stdio(path)).count() > 1 {
            return Err(stdin());
        }
        if job.tiles.iter().any(|t| t.name.is_none()) {
            return Err(invalid("--tiles", "--tiles takes NAME=FILE"));
        }
        if job.scenes.len() > 1 && job.panel.len() != job.scenes.len() {
            return Err(invalid("--panel", "several scenes need one --panel each"));
        }
        if job.scenes.len() == 1 && job.panel.len() > 1 {
            return Err(invalid("--panel", "one scene takes at most one --panel"));
        }
        if job.camera.len() > job.scenes.len() {
            return Err(invalid("--camera", "at most one --camera per scene"));
        }
        if job.size.contains(&None) {
            if job.scenes.len() > 1 {
                return Err(invalid("--size", "a --size with one side takes one scene"));
            }
            if !job.camera.is_empty() {
                return Err(invalid("--size", "a --size with one side follows a fit, so it takes no --camera"));
            }
        }
        if job.output.is_none() {
            if matches!(self.command, Command::Render(_)) {
                return Err(refused(ErrorKind::MissingRequiredArgument, "--output", "render takes --output"));
            }
            // A validation that names no format either says nothing of what is written, so the
            // options that depend on it have nothing to be checked against.
            if job.format.is_none() {
                return Ok(());
            }
        }
        let format = job.format();
        if job.format.is_none() && job.named().is_none() && !job.output.as_deref().is_some_and(is_stdio) {
            let message = "--output must end in .png, .jpg, .webp, .mp4, .y4m, or .rgba, unless --format is set";
            return Err(invalid("--output", message));
        }
        // An option that would change nothing is a mistake about what is written, as `--rate` is
        // below, so it is refused rather than left out silently.
        if job.quality.is_some() && format != Format::Jpeg {
            let message = "--quality sets how a JPEG is written: give a .jpg output, or --format jpeg";
            return Err(invalid("--quality", message));
        }
        if job.bitrate.is_some() && format != Format::Mp4 {
            let message = "--bitrate sets how an MP4 is written: give an .mp4 output, or --format mp4";
            return Err(invalid("--bitrate", message));
        }
        if job.span.is_some() && !(format.video() || job.sequence() || format == Format::Rgba) {
            return Err(invalid("--span", "--span plays a video, an image sequence, or raw frames"));
        }
        if job.plays() && (job.at.is_some() || job.elapsed.is_some()) {
            let flag = if job.at.is_some() { "--at" } else { "--elapsed" };
            let message = "a span sets each frame's axis coordinate and time, so it takes no --at or --elapsed";
            return Err(refused(ErrorKind::ArgumentConflict, flag, message));
        }
        if job.rate.is_some() && !job.plays() {
            return Err(invalid("--rate", "--rate sets how fast a span plays: give --span, or no --frames"));
        }
        // A pattern is a file's name, so it is never stdout.
        if job.sequence() && format.image(job.quality).is_none() {
            return Err(invalid("--output", "a %d pattern needs an image format: png, jpeg, or webp"));
        }
        // A size with one side is checked once the render knows the other.
        let [Some(width), Some(height)] = job.size else { return Ok(()) };
        job.shot([width, height]).check(format.pixels()).map_err(|error| {
            // The shot names its option at fault, and each has a flag.
            let option = match &error {
                Error::Invalid { path, .. } => path.0.first(),
                _ => None,
            };
            let flag = match option {
                Some(Step::Name(option)) if &**option == "panels" => "--panel",
                Some(Step::Name(option)) if &**option == "scale" => "--scale",
                Some(Step::Name(option)) if &**option == "transparent" => "--transparent",
                _ => "--size",
            };
            invalid(flag, &error.to_string())
        })
    }
}

pub(crate) fn is_stdio(path: &Path) -> bool {
    path == Path::new("-")
}

fn finite(value: &str) -> Result<f64, String> {
    value.parse::<f64>().ok().filter(|n| n.is_finite()).ok_or_else(|| "expected a finite number".into())
}

fn positive(value: &str) -> Result<f64, String> {
    finite(value).and_then(|n| if n > 0.0 { Ok(n) } else { Err("expected a positive number".into()) })
}

fn scale(value: &str) -> Result<f32, String> {
    let n = positive(value)? as f32;
    if n.is_finite() { Ok(n) } else { Err("expected a positive number".into()) }
}

fn span(value: &str) -> Result<[f64; 2], String> {
    let (from, to) = value.split_once(',').ok_or("expected FROM,TO")?;
    let [from, to] = [finite(from.trim())?, finite(to.trim())?];
    if to > from { Ok([from, to]) } else { Err("expected TO greater than FROM".into()) }
}

fn seconds(value: &str) -> Result<Duration, String> {
    Duration::try_from_secs_f64(finite(value)?).map_err(|_| "expected nonnegative seconds".into())
}

fn deadline(value: &str) -> Result<Duration, String> {
    seconds(value).and_then(|d| if d.is_zero() { Err("expected more than zero seconds".into()) } else { Ok(d) })
}

fn fps(value: &str) -> Result<f64, String> {
    finite(value).and_then(|f| if (1.0..=240.0).contains(&f) { Ok(f) } else { Err("expected 1 to 240 fps".into()) })
}

fn size(value: &str) -> Result<[Option<u32>; 2], String> {
    let (w, h) = value.split_once(['x', 'X']).ok_or("expected WIDTHxHEIGHT, WIDTHx, or xHEIGHT")?;
    let side = |v: &str| match v.trim() {
        "" => Ok(None),
        v => v.parse::<u32>().ok().filter(|n| *n > 0).map(Some).ok_or("expected positive whole numbers"),
    };
    match [side(w)?, side(h)?] {
        [None, None] => Err("expected a width, a height, or both".into()),
        sides => Ok(sides),
    }
}

fn numbers<const N: usize>(value: &str) -> Result<[f32; N], String> {
    let parts: Vec<f32> = value.split(',').map(|v| finite(v.trim()).map(|n| n as f32)).collect::<Result<_, _>>()?;
    parts.try_into().map_err(|_| format!("expected {N} numbers separated by commas"))
}

fn panel(value: &str) -> Result<[f32; 4], String> {
    numbers::<4>(value)
}

fn insets(value: &str) -> Result<[f32; 4], String> {
    numbers::<4>(value)
        .and_then(|n| if n.iter().all(|v| *v >= 0.0) { Ok(n) } else { Err("expected nonnegative insets".into()) })
}

#[cfg(test)]
mod tests {
    use clap::ArgAction;
    use serde_json::{Value, json};

    use super::*;

    /// The command tree as JSON, which `npm/docs.mjs` renders as the command reference: each
    /// command's name, usage, and description, then its arguments and options. Clap's own `help`
    /// command and its help and version flags are left out, and a command's copies of global
    /// options too.
    fn commands() -> Value {
        let mut cli = Cli::command();
        cli.build();
        let command = |command: &clap::Command, name: String, top: bool| {
            let shown = |arg: &&clap::Arg| {
                let clap = matches!(
                    arg.get_action(),
                    ArgAction::Help | ArgAction::HelpShort | ArgAction::HelpLong | ArgAction::Version
                );
                !clap && !arg.is_hide_set() && (top || !arg.is_global_set())
            };
            let usage = command.clone().bin_name(&name).render_usage().to_string();
            let usage = usage.strip_prefix("Usage: ").expect("clap's usage").to_owned();
            assert!(!usage.contains('\n'), "{name}: one line of usage");
            let text = |s: Option<&clap::builder::StyledStr>| s.map(ToString::to_string).unwrap_or_default();
            let args: Vec<Value> = command
                .get_arguments()
                .filter(shown)
                .map(|arg| {
                    let takes = arg.get_action().takes_values();
                    let values: Vec<Value> = if takes { arg.get_possible_values() } else { Vec::new() }
                        .iter()
                        .filter(|v| !v.is_hide_set())
                        .map(|v| json!({ "name": v.get_name(), "help": text(v.get_help()) }))
                        .collect();
                    json!({
                        "id": arg.get_id().as_str(),
                        "long": arg.get_long(),
                        "short": arg.get_short().map(String::from),
                        "value": takes.then(|| {
                            let name = arg.get_value_names().and_then(|names| names.first());
                            name.map_or_else(|| arg.get_id().as_str().to_uppercase(), ToString::to_string)
                        }),
                        "positional": arg.is_positional(),
                        "required": arg.is_required_set(),
                        "many": arg.get_num_args().is_some_and(|n| n.max_values() > 1),
                        "global": arg.is_global_set(),
                        "help": text(arg.get_long_help().or(arg.get_help())),
                        "defaults": if takes { arg.get_default_values().iter().map(|v| v.to_string_lossy()).collect() } else { Vec::new() },
                        "values": values,
                    })
                })
                .collect();
            let about = text(command.get_long_about().or(command.get_about()));
            json!({ "name": name, "usage": usage, "about": about, "args": args })
        };
        let mut all = vec![command(&cli, "latkit".into(), true)];
        for sub in cli.get_subcommands().filter(|c| c.get_name() != "help") {
            all.push(command(sub, format!("latkit {}", sub.get_name()), false));
        }
        Value::Array(all)
    }

    #[test]
    fn cli_reference_matches_help() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        // This checks repository documentation, which is not part of the published CLI crate.
        if !root.join(".readthedocs.yaml").exists() {
            return;
        }
        let text = format!("{}\n", serde_json::to_string_pretty(&commands()).unwrap());
        let path = root.join("docs/reference/cli.json");
        if std::env::var_os("LATKIT_BLESS").is_some() {
            std::fs::write(&path, &text).unwrap();
        }
        let message = "run with LATKIT_BLESS=1, then node npm/docs.mjs";
        assert_eq!(std::fs::read_to_string(path).unwrap().replace("\r\n", "\n"), text, "{message}");
    }

    #[test]
    fn sources_patterns_and_sizes_parse() {
        let named: Source = "states=data/usa.geojson".parse().unwrap();
        assert_eq!((named.name.as_deref(), named.path), (Some("states"), PathBuf::from("data/usa.geojson")));
        let plain: Source = "C:\\data\\a=b.json".parse().unwrap();
        assert_eq!((plain.name, plain.path), (None, PathBuf::from("C:\\data\\a=b.json")));
        assert_eq!(pattern(Path::new("out/frame-%04d.png")), Some((10..14, 4)));
        assert_eq!(pattern(Path::new("out/%d.png")), Some((4..6, 0)));
        assert_eq!(pattern(Path::new("out/100%.png")), None);
        assert_eq!(size("1920x1080"), Ok([Some(1920), Some(1080)]));
        assert_eq!((size("1920x"), size("x1080")), (Ok([Some(1920), None]), Ok([None, Some(1080)])));
        assert!(size("x").is_err());
        assert!(size("0x10").is_err());
        assert_eq!(panel("0,0.5,1,0.5"), Ok([0.0, 0.5, 1.0, 0.5]));
        assert!(insets("1,2,3").is_err());
    }
}
