//! Shared helpers for GPU tests: a device, headless frames rendered on a test-stepped clock and
//! read back, and plain scenes.

use std::cell::Cell;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use latkit::host::{Host, Job, Raster, TextRun};
use latkit::{Camera, Color, Frame, Gpu, Grid, Pending, Plane, Theme, View};

#[path = "../../src/gpu/testing.rs"]
mod testing;
pub(super) use testing::gpu;

/// Seconds each frame advances the test clock, so frames run at display rate regardless of draw
/// speed.
pub(super) const TICK: f64 = 1.0 / 60.0;

thread_local! {
    /// The test clock. Every frame advances it, and inputs read it.
    static NOW: Cell<f64> = const { Cell::new(0.0) };
}

/// The test clock's time, for inputs.
pub(super) fn now() -> f64 {
    NOW.with(Cell::get)
}

/// Advances the test clock by `seconds` without drawing.
pub(super) fn wait(seconds: f64) {
    NOW.with(|now| now.set(now.get() + seconds));
}

pub(super) const SIZE: u32 = 128;
pub(super) const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// A host that runs jobs on separate threads, finishing frames later, as a page's workers do.
pub(super) struct Threads;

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

/// The longest the GPU may take to finish a frame in these tests.
pub(super) const DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);
/// The most frames a view may take to settle: uploads, probes, and a two-second transition.
pub(super) const SETTLE: u32 = 600;

/// Renders frames until `pending` resolves, within `SETTLE` frames.
pub(super) fn answer<T>(gpu: &Gpu, view: &mut View, pending: impl Future<Output = latkit::Result<T>>) -> T {
    let target = Target::new(gpu);
    let mut pending = pin!(pending);
    let mut context = Context::from_waker(Waker::noop());
    for _ in 0..SETTLE {
        if let Poll::Ready(value) = pending.as_mut().poll(&mut context) {
            return value.expect("an answer");
        }
        target.draw(view);
    }
    panic!("the query answers within {SETTLE} frames");
}

pub(super) fn finish(gpu: &Gpu) {
    let wait = wgpu::PollType::Wait { submission_index: None, timeout: Some(DEADLINE) };
    gpu.device().poll(wait).expect("the GPU finishes within the deadline");
}

/// A rendered test target. Only pixel assertions copy its contents back to the CPU.
pub(super) struct Target<'a> {
    gpu: &'a Gpu,
    texture: wgpu::Texture,
    attachment: wgpu::TextureView,
}

impl<'a> Target<'a> {
    pub(super) fn new(gpu: &'a Gpu) -> Self {
        let device = gpu.device();
        #[expect(clippy::disallowed_methods, reason = "a test target")]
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
        Self { gpu, texture, attachment: target_view }
    }

    pub(super) fn draw(&self, view: &mut View) {
        wait(TICK);
        let frame =
            Frame { target: &self.attachment, format: FORMAT, size: [SIZE, SIZE], pixel_ratio: 1.0, time: now() };
        let mut encoder = self.gpu.device().create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        view.render(&mut encoder, &frame);
        self.gpu.queue().submit([encoder.finish()]);
        finish(self.gpu);
    }

    fn draw_until_settled(&self, view: &mut View) {
        self.draw(view);
        for _ in 0..SETTLE {
            if !view.needs_render() {
                return;
            }
            self.draw(view);
        }
        panic!("the view settles within {SETTLE} frames");
    }

    #[must_use]
    pub(super) fn pixels(&self) -> Vec<[u8; 4]> {
        let device = self.gpu.device();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        #[expect(clippy::disallowed_methods, reason = "a test readback")]
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: u64::from(SIZE * SIZE * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            self.texture.as_image_copy(),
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
        self.gpu.queue().submit([encoder.finish()]);
        let slice = readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, |result| result.expect("mapped"));
        finish(self.gpu);
        bytemuck::cast_slice::<u8, [u8; 4]>(&slice.get_mapped_range().expect("mapped")).to_vec()
    }
}

/// Advances one tick and renders one frame.
pub(super) fn step<'a>(gpu: &'a Gpu, view: &mut View) -> Target<'a> {
    let target = Target::new(gpu);
    target.draw(view);
    target
}

/// Renders until the view settles, including transitions.
pub(super) fn frame<'a>(gpu: &'a Gpu, view: &mut View) -> Target<'a> {
    let target = Target::new(gpu);
    target.draw_until_settled(view);
    target
}

/// Also waits for work that can arrive later, such as a layout on another thread.
pub(super) fn settle<'a>(gpu: &'a Gpu, view: &mut View) -> Target<'a> {
    let started = std::time::Instant::now();
    let target = frame(gpu, view);
    while !view.complete() {
        assert!(started.elapsed() < DEADLINE, "the view completes within the deadline, waiting on {}", view.waiting());
        std::thread::sleep(std::time::Duration::from_millis(1));
        target.draw_until_settled(view);
    }
    target
}

/// The errors a view reported since its events were last drained. Other events are discarded.
pub(super) fn errors(view: &mut View) -> Vec<latkit::Error> {
    view.events().filter_map(|e| if let latkit::Event::Error(e) = e { Some(e) } else { None }).collect()
}

/// The failures the view reported since the last call, if they changed.
pub(super) fn failures(view: &mut View) -> Option<Vec<latkit::Error>> {
    view.events().filter_map(|e| if let latkit::Event::Failures(f) = e { Some(f) } else { None }).last()
}

pub(super) fn at(pixels: &[[u8; 4]], x: u32, y: u32) -> [u8; 4] {
    pixels[(y * SIZE + x) as usize]
}

/// Renders frames for as long as comets, which rest while the camera moves, take to come back
/// once it holds still: four tenths of a second.
pub(super) fn rest<'a>(gpu: &'a Gpu, view: &mut View) -> Target<'a> {
    let target = Target::new(gpu);
    for _ in 0..24 {
        target.draw(view);
    }
    target
}

/// Where comet heads lie along the screen polyline through `points`, in pixels along it from the
/// first: the middle of the reddest pixels of each run of red, stepping a pixel at a time. A head is
/// as red all the way across, so its reddest pixels are several.
pub(super) fn heads_along(pixels: &[[u8; 4]], points: &[[f32; 2]]) -> Vec<u32> {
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
        let peak = reds[start..i].iter().max().map_or(0, |&red| red.saturating_sub(8));
        let reddest = |&at: &usize| reds[at] >= peak;
        let ends = (start..i).find(reddest).zip((start..i).rfind(reddest));
        heads.extend(ends.map(|(first, last)| usize::midpoint(first, last) as u32));
    }
    heads
}

pub(super) fn close(a: [u8; 4], b: [u8; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 3)
}

pub(super) fn plain_theme() -> Theme {
    Theme { background: Color::BLACK, ..Theme::dark() }
}

/// The plain theme with green edges.
pub(super) fn green_edges() -> Theme {
    let plain = plain_theme();
    Theme { edge: latkit::EdgeTheme { color: Some(Color::rgb(0.0, 1.0, 0.0)), ..plain.edge }, ..plain }
}

/// The plain theme with label halos off.
pub(super) fn haloless() -> Theme {
    let plain = plain_theme();
    Theme { text: latkit::TextTheme { halo: 0.0.into(), ..plain.text.clone() }, ..plain }
}

pub(super) fn plane() -> Plane {
    Plane { grid: Grid::Off, ..Plane::default() }
}

pub(super) fn camera() -> Camera {
    Camera::Map { center: [0.0; 2], zoom: 0.0, pitch: 0.0, bearing: 0.0 }
}
