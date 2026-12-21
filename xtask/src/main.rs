//! Repository tasks, run as `cargo xtask <task>`.
//!
//! - `check`: local checks including the native CLI in the workspace tests. The crates package with
//!   uncommitted work, and the browser gate judges frame budgets on the GPU.
//! - `ci <job>`: the steps of one job of `.github/workflows/ci.yml`, which runs each job this way:
//!   - `format`: Prettier over every file. CI's `format` job has no Rust toolchain, so it runs
//!     `pnpm format:check` itself.
//!   - `rust`: formats, lints, tests (with GPU tests required), documents, and packages the crates.
//!     Lints the native build with every feature.
//!   - `native-cli`: tests the CLI's native code, which CI runs on Windows, and on macOS when it
//!     changes.
//!   - `npm`: lints the browser crates, builds the npm package as a release does and holds its WebAssembly to its size
//!     budget, then lints, documents, type-checks, and tests it. Local `check` also runs the
//!     browser gate over that build.
//! - `browser`: the browser gate (`npm/lab/gate/gate.ts`) over a fresh `wasm --dev`. Checks
//!   that every shader variant's pipelines compile in Chrome within budget, and that every example
//!   page draws and responds to the pointer without errors or missed frames. On `SwiftShader`,
//!   which Linux always uses, checks only that every pipeline compiles, since pages and times need
//!   a GPU. Then checks WebGL2 itself (`gate/webgl2*.ts`): integer scans and sorts against a CPU
//!   reference, the package's views, exports, and recovery, and the device through the Rust API.
//! - `bench [--quick] [--only a,b] [--repeats n] [--update] [--software]`: the benchmark
//!   (`benchmark/`) over a release `wasm`. Visits every scenario in Chrome at the few sizes that
//!   draw differently, once each, and again where a time reads slow. Measures each phase's time,
//!   CPU and GPU time per frame, and exact work, and judges them against their allowed growth with
//!   size, the committed work, and this machine's times. A lost device stops the sweep. `--quick`
//!   visits each scenario once at its smallest size. See `benchmark/run.ts`.
//! - `wasm [--dev]`: builds `latkit-js` and the on-demand worker module `latkit-jobs`,
//!   binds them with the `wasm-bindgen` CLI version in `Cargo.lock`, and compiles
//!   the npm wrapper. `--dev` builds faster, without link-time optimization.
//! - `generate`: writes every checked-in file made from another: the CLI's command tree, the npm
//!   schema, colormap catalog and default themes, the npm types, and the reference pages. Run it
//!   after editing API comments, schemas, or CLI help.
//! - `bindgen-version`: prints the `wasm-bindgen` version in `Cargo.lock`. CI installs that version
//!   of the CLI.
//! - `version`: sets the crates' version to the npm package's, as changesets set it.
//! - `package`: builds an isolated, optimized npm tarball, the one `pnpm release` publishes, and
//!   reports its sizes and hashes.
//! - `package-test`: installs the tarball offline, checks its types and Node API, and bundles the consumer.
//! - `package-browser`: draws the bundled consumer from `package-test` in a local browser.
//! - `release`: runs `npm/release.mjs`, which verifies or publishes each artifact, then tags the
//!   release.
//! - `examples [--open]`: `wasm --dev`, then serves the lab at <http://127.0.0.1:5370>.
//!   `--open` opens it in the browser once it is ready.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

fn main() -> ExitCode {
    let task = std::env::args().nth(1).unwrap_or_default();
    let dev = std::env::args().any(|a| a == "--dev");
    let result = match task.as_str() {
        "check" => check(),
        "ci" => ci(&std::env::args().nth(2).unwrap_or_default()),
        "browser" => browser(),
        "bench" => build_wasm(false, "npm", ShaderGate::Skip).and_then(|_| {
            let flags: Vec<String> = std::env::args().skip(2).collect();
            let mut args = vec!["benchmark/run.ts"];
            args.extend(flags.iter().map(String::as_str));
            run("node", &args)
        }),
        "wasm" => build_wasm(dev, "npm", ShaderGate::Skip).map(drop),
        "generate" => generate(),
        "bindgen-version" => bindgen_version().map(|version| println!("{version}")),
        "version" => version(),
        "package" => in_scratch(package),
        "package-test" => in_scratch(package_test),
        "package-browser" => run("node", &["npm/lab/gate/package.ts"]),
        "release" => run("node", &["npm/release.mjs"]),
        "examples" => build_wasm(true, "npm", ShaderGate::Skip).and_then(|_| {
            let mut vite = vec!["--dir", "npm/lab", "exec", "vite"];
            if std::env::args().any(|a| a == "--open") {
                vite.push("--open");
            }
            pnpm(&vite)
        }),
        _ => {
            eprintln!(
                "usage: cargo xtask <check|ci <job>|browser|bench [flags]|wasm [--dev]|generate|bindgen-version|version|package|package-test|package-browser|release|examples [--open]>"
            );
            return ExitCode::FAILURE;
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("xtask {task}: {error}");
            ExitCode::FAILURE
        }
    }
}

type Result<T = ()> = std::result::Result<T, String>;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("xtask is in the workspace root").to_path_buf()
}

fn run(program: &str, args: &[&str]) -> Result {
    run_with(program, args, &[])
}

fn run_with(program: &str, args: &[&str], env: &[(&str, &str)]) -> Result {
    eprintln!("$ {program} {}", args.join(" "));
    let mut command = Command::new(program);
    command.args(args).current_dir(root()).envs(env.iter().copied());
    let status = command.status().map_err(|e| format!("{program}: {e}"))?;
    if status.success() { Ok(()) } else { Err(format!("{program} exited with {status}")) }
}

fn cargo(args: &[&str]) -> Result {
    run(env!("CARGO"), args)
}

fn pnpm(args: &[&str]) -> Result {
    run(if cfg!(windows) { "pnpm.cmd" } else { "pnpm" }, args)
}

/// The jobs of `.github/workflows/ci.yml` that `ci` runs the steps of, in its order.
const JOBS: [&str; 4] = ["format", "rust", "native-cli", "npm"];

/// Runs the CI checks, then uses the same npm build for the local browser checks.
fn check() -> Result {
    ci("format")?;
    // The workspace run already tested the native host, contracts and CLI on this platform.
    rust()?;
    browser_gate(&npm_checks(ShaderGate::Generate)?)
}

/// Runs the steps of CI job `job`.
fn ci(job: &str) -> Result {
    match job {
        "format" => pnpm(&["format:check"]),
        "rust" => rust(),
        "native-cli" => native_cli(),
        "npm" => npm_checks(ShaderGate::Skip).map(drop),
        _ => Err(format!("no CI job {job:?}; the jobs are {}", JOBS.join(", "))),
    }
}

fn rust() -> Result {
    // Lavapipe, CI's Vulkan on the CPU, crashed with tests' devices working on several threads at
    // once, so the tests run one at a time.
    cargo(&["fmt", "--all", "--check"])?;
    cargo(&["clippy", "--locked", "--workspace", "--all-targets", "--all-features", "--", "-D", "warnings"])?;
    cargo(&["check", "--locked", "-p", "latkit", "--no-default-features"])?;
    cargo(&["test", "--locked", "--workspace", "--", "--test-threads=1"])?;
    run_with(
        env!("CARGO"),
        &["doc", "--locked", "-p", "latkit", "--no-deps", "--all-features"],
        &[("RUSTDOCFLAGS", "-D warnings")],
    )?;
    let mut package = vec!["package", "--locked", "-p", "latkit"];
    // CI's tree is clean. Locally, package uncommitted work as is.
    if std::env::var_os("CI").is_none() {
        package.push("--allow-dirty");
    }
    cargo(&package)
}

fn native_cli() -> Result {
    // Both runs resolve the same native crates and features. The host tests need no rendering adapter.
    let native = ["test", "--locked", "-p", "latkit", "-p", "latkit-cli", "--features", "latkit/native"];
    cargo(&[&native[..], &["--lib", "host::"]].concat())?;
    cargo(&[&native[..], &["--bins", "--test", "contracts", "--test", "cli", "--", "--skip", "renderer::"]].concat())
}

const BROWSER_CRATES: &[&str] = &["-p", "latkit-js", "-p", "latkit-jobs", "--target", "wasm32-unknown-unknown"];

#[derive(Clone, Copy)]
enum ShaderGate {
    Skip,
    Generate,
}

fn npm_checks(gate: ShaderGate) -> Result<String> {
    cargo(&[&["clippy", "--locked"][..], BROWSER_CRATES, &["--", "-D", "warnings"]].concat())?;
    // The release build. Its size is checked here, so growth shows before a release. The release
    // packs the tarball and tests it in a consumer, once.
    let shaders = build_wasm(false, "npm", gate)?;
    run("node", &["npm/build.mjs", "budget", "npm"])?;
    pnpm(&["lint"])?;
    run("node", &["npm/docs.mjs", "--check"])?;
    pnpm(&["typecheck"])?;
    pnpm(&["test"])?;
    Ok(shaders)
}

/// Writes each checked-in file made from another, in the order they depend on each other. The
/// tests that hold these files to their sources write them when `LATKIT_BLESS` is set. The
/// reference pages read the declarations the npm build writes, so it runs before them.
fn generate() -> Result {
    let bless = [("LATKIT_BLESS", "1")];
    let cli = ["test", "--locked", "-p", "latkit-cli", "--bin", "latkit", "cli_reference_matches_help"];
    run_with(env!("CARGO"), &cli, &bless)?;
    run_with(env!("CARGO"), &["test", "--locked", "-p", "latkit", "--test", "contracts", "schema::"], &bless)?;
    run("node", &["npm/build.mjs", "schema"])?;
    build_wasm(true, "npm", ShaderGate::Skip)?;
    run("node", &["npm/docs.mjs"])
}

/// Builds the wasm package, then runs the browser gate over the shaders the build linked.
fn browser() -> Result {
    browser_gate(&build_wasm(true, "npm", ShaderGate::Generate)?)
}

/// Runs the browser gate over the reference programs in `shaders`, then checks WebGL2
/// itself: the integer scans and sorts against a CPU reference, the package's views, exports, and
/// recovery, and the WebGL2 device through the Rust API.
fn browser_gate(shaders: &str) -> Result {
    run("node", &["npm/lab/gate/gate.ts", shaders])?;
    run("node", &["npm/lab/gate/webgl2.ts", shaders, "--integer"])?;
    run("node", &["npm/lab/gate/webgl2-runtime.ts"])?;
    run("node", &["npm/lab/gate/webgl2-driver.ts"])
}

/// Builds the npm modules and wrapper. Returns Cargo's output directory; local gate builds
/// also write the complete reference programs there.
fn build_wasm(dev: bool, output: &str, gate: ShaderGate) -> Result<String> {
    let profile = if dev { "wasm-dev" } else { "wasm" };
    let worker_profile = if dev { profile } else { "wasm-jobs" };
    let crates = if dev { BROWSER_CRATES } else { &["-p", "latkit-js", "--target", "wasm32-unknown-unknown"] };
    let args = [&["build", "--locked"][..], crates, &["--profile", profile]].concat();
    eprintln!("$ cargo {}", args.join(" "));
    let built = Command::new(env!("CARGO"))
        .args(args)
        .env(
            "LATKIT_SHADER_GATE",
            match gate {
                ShaderGate::Skip => "0",
                ShaderGate::Generate => "1",
            },
        )
        .arg("--message-format=json-render-diagnostics")
        .current_dir(root())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("cargo: {e}"))?;
    if !built.status.success() {
        return Err(format!("cargo build exited with {}", built.status));
    }
    let shaders = String::from_utf8_lossy(&built.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|message| {
            message["reason"] == "build-script-executed"
                && message["package_id"].as_str().is_some_and(|id| id.contains("/crates/latkit#"))
        })
        .and_then(|message| message["out_dir"].as_str().map(str::to_owned))
        .ok_or("cargo did not report latkit's build output")?;
    if !dev {
        cargo(&[
            "build",
            "--locked",
            "-p",
            "latkit-jobs",
            "--target",
            "wasm32-unknown-unknown",
            "--profile",
            worker_profile,
        ])?;
    }
    let version = bindgen_version()?;
    let installed = Command::new("wasm-bindgen").arg("--version").output().ok();
    let installed = installed.and_then(|o| String::from_utf8(o.stdout).ok()).unwrap_or_default();
    if installed.split_whitespace().nth(1) != Some(version.as_str()) {
        return Err(format!(
            "wasm-bindgen CLI {version} is required (found {:?}); run `cargo install wasm-bindgen-cli --version {version}`",
            installed.trim()
        ));
    }
    let pkg = format!("{output}/pkg");
    for (crate_name, name, profile) in
        [("latkit_js", "latkit", profile), ("latkit_jobs", "latkit_jobs", worker_profile)]
    {
        let wasm = format!("target/wasm32-unknown-unknown/{profile}/{crate_name}.wasm");
        let mut args = vec![wasm.as_str(), "--target", "web", "--weak-refs", "--out-dir", &pkg, "--out-name", name];
        if !dev {
            args.push("--remove-name-section");
        }
        run("wasm-bindgen", &args)?;
    }
    run("node", &["npm/build.mjs", "compile", output])?;
    Ok(shaders)
}

/// Discard the staging tree or isolated install on exit, including after a failed check.
fn in_scratch(task: fn(&str) -> Result) -> Result {
    let output = root().join("target/npm");
    std::fs::create_dir_all(&output).map_err(|e| e.to_string())?;
    let scratch = tempfile::tempdir_in(output).map_err(|e| e.to_string())?;
    task(scratch.path().to_str().ok_or("package path is not UTF-8")?)
}

fn package(stage: &str) -> Result {
    run("node", &["npm/build.mjs", "prepare", stage, env!("CARGO_PKG_VERSION")])?;
    build_wasm(false, stage, ShaderGate::Skip)?;
    run(
        if cfg!(windows) { "npm.cmd" } else { "npm" },
        &["pack", stage, "--ignore-scripts", "--pack-destination", "target/npm"],
    )?;
    run("node", &["npm/build.mjs", "report", stage])
}

fn package_test(consumer: &str) -> Result {
    run("node", &["npm/build.mjs", "consumer", consumer])?;
    let report = std::fs::read_to_string(root().join("target/npm/package.json")).map_err(|e| e.to_string())?;
    let report: serde_json::Value = serde_json::from_str(&report).map_err(|e| e.to_string())?;
    let tarball = report["tarball"].as_str().ok_or("package report has no tarball")?;
    let sha256 = report["sha256"].as_str().ok_or("package report has no tarball digest")?;
    run(
        if cfg!(windows) { "npm.cmd" } else { "npm" },
        &[
            "install",
            "--prefix",
            consumer,
            "--ignore-scripts",
            "--no-audit",
            "--no-fund",
            "--no-package-lock",
            "--offline",
            tarball,
        ],
    )?;
    run("node", &["npm/lab/gate/verify-package.ts", consumer])?;
    run("node", &["npm/build.mjs", "verified", sha256])
}

/// Sets the crates' version to the npm package's, which changesets sets, so everything released
/// together shares one version.
fn version() -> Result {
    let manifest = std::fs::read_to_string(root().join("npm/package.json")).map_err(|e| format!("npm: {e}"))?;
    let manifest: serde_json::Value = serde_json::from_str(&manifest).map_err(|e| format!("npm: {e}"))?;
    let version = manifest["version"].as_str().ok_or("npm/package.json has no version")?;
    let path = root().join("Cargo.toml");
    let toml = std::fs::read_to_string(&path).map_err(|e| format!("Cargo.toml: {e}"))?;
    let mut manifest = toml.parse::<toml_edit::DocumentMut>().map_err(|e| format!("Cargo.toml: {e}"))?;
    manifest["workspace"]["package"]["version"] = toml_edit::value(version);
    manifest["workspace"]["dependencies"]["latkit"]["version"] = toml_edit::value(version);
    std::fs::write(&path, manifest.to_string()).map_err(|e| format!("Cargo.toml: {e}"))?;
    cargo(&["update", "--workspace", "--offline"])
}

/// The `wasm-bindgen` version in `Cargo.lock`, which the `wasm-bindgen` CLI must match.
fn bindgen_version() -> Result<String> {
    let lock = std::fs::read_to_string(root().join("Cargo.lock")).map_err(|e| format!("Cargo.lock: {e}"))?;
    locked_version(&lock, "wasm-bindgen").ok_or_else(|| "wasm-bindgen is not in Cargo.lock".to_owned())
}

/// The version of `package` in a `Cargo.lock`.
fn locked_version(lock: &str, package: &str) -> Option<String> {
    let mut lines = lock.lines();
    while let Some(line) = lines.next() {
        if line == format!("name = \"{package}\"") {
            let version = lines.next()?.strip_prefix("version = \"")?.strip_suffix('"')?;
            return Some(version.to_owned());
        }
    }
    None
}
