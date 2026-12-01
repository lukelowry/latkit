//! Shared helpers for GPU tests: a device, headless frames rendered on a test-stepped clock and
//! read back, and plain scenes.

#![allow(dead_code, unreachable_pub, reason = "each test file uses some")]

use std::cell::Cell;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use latkit::host::{Host, Job, Raster, TextRun};
use latkit::{Camera, Color, Frame, Gpu, Grid, Pending, Plane, Theme, View};

/// Seconds each frame advances the test clock, so frames run at display rate regardless of draw
/// speed.
pub const TICK: f64 = 1.0 / 60.0;

thread_local! {
    /// The test clock. Every frame advances it, and inputs read it.
    static NOW: Cell<f64> = const { Cell::new(0.0) };
}

/// The test clock's time, for inputs.
pub fn now() -> f64 {
    NOW.with(Cell::get)
}

/// Advances the test clock by `seconds` without drawing.
pub fn wait(seconds: f64) {
    NOW.with(|now| now.set(now.get() + seconds));
}

pub const SIZE: u32 = 128;
pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// A device, or `None` if the machine has no adapter. With `LATKIT_REQUIRE_GPU` set, a missing
/// adapter panics instead.
/// A host that runs jobs on separate threads, finishing frames later, as a page's workers do.
pub struct Threads;

impl Host for Threads {
    fn rasterize(&self, _: &TextRun) -> latkit::Result<Raster> {
        Err(latkit::Error::Unsupported("these views draw no text".into()))
    }

    /// The job crosses to its thread and its answer back as bytes, as with a page's workers.
    fn spawn(&self, job: Job) -> Pending<Vec<u8>> {
        let (pending, resolver) = Pending::new();
        let bytes = job.into_bytes();
        std::thread::spawn(move || resolver.resolve(Job::answered(Job::from_bytes(bytes).answer())));
        pending
    }
}

pub fn gpu() -> Option<Gpu> {
    match pollster::block_on(Gpu::new()) {
        Ok(gpu) => Some(gpu),
        Err(error) if std::env::var_os("LATKIT_REQUIRE_GPU").is_some() => panic!("GPU required: {error}"),
        Err(error) => {
            eprintln!("skipping GPU test: {error}");
            None
        }
    }
}

/// The longest the GPU may take to finish a frame in these tests.
pub const DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);
/// The most frames a view may take to settle: uploads, probes, and a two-second transition.
pub const SETTLE: u32 = 600;

/// Renders frames until `pending` resolves, within `SETTLE` frames.
pub fn answer<T>(gpu: &Gpu, view: &mut View, pending: impl Future<Output = latkit::Result<T>>) -> T {
    let mut pending = pin!(pending);
    let mut context = Context::from_waker(Waker::noop());
    for _ in 0..SETTLE {
        if let Poll::Ready(value) = pending.as_mut().poll(&mut context) {
            return value.expect("an answer");
        }
        step(gpu, view);
    }
    panic!("the query answers within {SETTLE} frames");
}

pub fn finish(gpu: &Gpu) {
    let wait = wgpu::PollType::Wait { submission_index: None, timeout: Some(DEADLINE) };
    gpu.device().poll(wait).expect("the GPU finishes within the deadline");
}

/// Renders frames until the view settles, including transitions, then returns the target's pixels.
pub fn frame(gpu: &Gpu, view: &mut View) -> Vec<[u8; 4]> {
    let mut pixels = step(gpu, view);
    for _ in 0..SETTLE {
        if !view.needs_render() {
            return pixels;
        }
        pixels = step(gpu, view);
    }
    panic!("the view settles within {SETTLE} frames");
}

/// Renders frames until the view is complete and settled, including work that lands later, such as
/// a layout job on another thread, within `DEADLINE`. Returns the last frame's pixels.
pub fn settle(gpu: &Gpu, view: &mut View) -> Vec<[u8; 4]> {
    let started = std::time::Instant::now();
    let mut pixels = frame(gpu, view);
    while !view.complete() {
        assert!(started.elapsed() < DEADLINE, "the view completes within the deadline, waiting on {}", view.waiting());
        std::thread::sleep(std::time::Duration::from_millis(1));
        pixels = frame(gpu, view);
    }
    pixels
}

/// Advances the test clock one tick, renders one frame, and returns the target's pixels.
pub fn step(gpu: &Gpu, view: &mut View) -> Vec<[u8; 4]> {
    wait(TICK);
    let device = gpu.device();
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("target"),
        size: wgpu::Extent3d { width: SIZE, height: SIZE, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let frame = Frame { target: &target_view, format: FORMAT, size: [SIZE, SIZE], pixel_ratio: 1.0, time: now() };
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    view.render(&mut encoder, &frame);
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: u64::from(SIZE * SIZE * 4),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(SIZE * 4),
                rows_per_image: Some(SIZE),
            },
        },
        wgpu::Extent3d { width: SIZE, height: SIZE, depth_or_array_layers: 1 },
    );
    gpu.queue().submit([encoder.finish()]);
    let slice = readback.slice(..);
    slice.map_async(wgpu::MapMode::Read, |result| result.expect("mapped"));
    finish(gpu);
    bytemuck::cast_slice::<u8, [u8; 4]>(&slice.get_mapped_range().expect("mapped")).to_vec()
}

/// The errors a view reported since its events were last drained. Other events are discarded.
pub fn errors(view: &mut View) -> Vec<latkit::Error> {
    view.events().filter_map(|e| if let latkit::Event::Error(e) = e { Some(e) } else { None }).collect()
}

/// The failures the view reported since the last call, if they changed.
pub fn failures(view: &mut View) -> Option<Vec<latkit::Error>> {
    view.events().filter_map(|e| if let latkit::Event::Failures(f) = e { Some(f) } else { None }).last()
}

pub fn at(pixels: &[[u8; 4]], x: u32, y: u32) -> [u8; 4] {
    pixels[(y * SIZE + x) as usize]
}

/// Renders frames for as long as comets, which rest while the camera moves, take to come back
/// once it holds still: four tenths of a second. Returns the last frame's pixels.
pub fn rest(gpu: &Gpu, view: &mut View) -> Vec<[u8; 4]> {
    (0..24).map(|_| step(gpu, view)).last().expect("frames")
}

/// Where comet heads lie along the screen polyline through `points`, in pixels along it from the
/// first: the reddest pixel of each run of red, stepping a pixel at a time.
pub fn heads_along(pixels: &[[u8; 4]], points: &[[f32; 2]]) -> Vec<u32> {
    let mut reds = Vec::new();
    for piece in points.windows(2) {
        let [a, b] = [piece[0], piece[1]];
        let steps = (b[0] - a[0]).hypot(b[1] - a[1]).round().max(1.0) as u32;
        // Each piece starts where the last ended.
        let first = u32::from(!reds.is_empty());
        reds.extend((first..=steps).map(|i| {
            let t = i as f32 / steps as f32;
            let [x, y] = [0, 1].map(|k| (a[k] + (b[k] - a[k]) * t).round().clamp(0.0, (SIZE - 1) as f32) as u32);
            at(pixels, x, y)[0]
        }));
    }
    let mut heads = Vec::new();
    let mut i = 0;
    while i < reds.len() {
        if reds[i] <= 60 {
            i += 1;
            continue;
        }
        let start = i;
        while i < reds.len() && reds[i] > 60 {
            i += 1;
        }
        heads.extend((start..i).max_by_key(|&i| reds[i]).map(|i| i as u32));
    }
    heads
}

pub fn close(a: [u8; 4], b: [u8; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 3)
}

pub fn plain_theme() -> Theme {
    Theme { background: Color::BLACK, ..Theme::dark() }
}

/// The plain theme with green edges.
pub fn green_edges() -> Theme {
    let plain = plain_theme();
    Theme { edge: latkit::EdgeTheme { color: Some(Color::rgb(0.0, 1.0, 0.0)), ..plain.edge }, ..plain }
}

/// The plain theme with label halos off.
pub fn haloless() -> Theme {
    let plain = plain_theme();
    Theme { text: latkit::TextTheme { halo: 0.0.into(), ..plain.text.clone() }, ..plain }
}

pub fn plane() -> Plane {
    Plane { grid: Grid::Off, ..Plane::default() }
}

pub fn camera() -> Camera {
    Camera::Map { center: [0.0; 3], zoom: 0.0, pitch: 0.0, bearing: 0.0 }
}
