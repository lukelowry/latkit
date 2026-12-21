//! Shots: pictures of views at their own size.
//!
//! A shot draws each view into its panel of the picture, with its own frames and clock, until every
//! view is complete. Opaque panels copy directly into their final RGBA rows. Raster passes handle
//! transparency, uncovered background, and NV12 conversion for a video encoder. A buffer copy
//! reads the bytes back, so no pixel is processed on the CPU.
//!
//! A view draws at one size at a time, so nothing else draws it during a shot. Natively the shot
//! borrows the view. In a browser, the view's canvas keeps its last frame. A picture draws each
//! view's data as of when the picture began. A video's frames follow data changes.

use std::sync::Arc;
use std::task::Waker;
use std::time::Duration;

use web_time::Instant;

use crate::gpu::pipelines::{Asked, Variant};
use crate::gpu::readback::{ImagePlane, Readback};
use crate::gpu::{FORMAT, Gpu};
use crate::panels::Rect;
use crate::shader::{self as wgsl, Shader};
use crate::time::Notify;
use crate::view::Signal;
use crate::{Error, Frame, Image, Panels, Pixels, Result, View};

/// Seconds a picture advances its views' clocks per step while they ease to their targets.
pub(crate) const TICK: f64 = 1.0 / 60.0;
/// The longest a picture waits for work to arrive before drawing again.
const FRAME: Duration = Duration::from_millis(16);

/// A picture of views, taken when they are complete, as its [`Capture`] says. Each view draws into
/// its panel of a `size`-pixel picture, at `scale` pixels per CSS pixel. A shot is plain data, like
/// a scene.
///
/// ```no_run
/// # async fn example(view: &mut latkit::View) -> latkit::Result<()> {
/// use latkit::Shot;
/// let image = Shot::new([3840, 2160]).scale(2.0).image(&mut [view]).await?;
/// std::fs::write("view.png", image.encode(latkit::ImageFormat::Png)?).expect("written");
/// # Ok(()) }
/// ```
#[derive(Clone, PartialEq, Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Shot {
    /// Width and height in pixels.
    size: [u32; 2],
    /// Pixels per CSS pixel. Views lay out `size / scale` CSS pixels. Defaults to 1.
    #[serde(default = "one")]
    scale: f32,
    /// Each view's panel, `[x, y, width, height]` as fractions of the picture. Defaults to one view
    /// filling it.
    #[serde(default)]
    panels: Panels,
    /// Whether the picture keeps alpha where the themes' backgrounds would be.
    #[serde(default)]
    transparent: bool,
    /// When the picture is taken: once its views are complete and still, or as they are now.
    #[serde(default)]
    capture: Capture,
    /// The longest a picture or video frame may take. Defaults to 30 seconds. `None` waits as long
    /// as the caller does.
    #[serde(skip, default = "thirty")]
    deadline: Option<Duration>,
    /// Fixed effect time in seconds for elapsed-time expressions and flowing comets. `None` follows
    /// the view's clock.
    #[serde(default, deserialize_with = "some_seconds")]
    #[schemars(with = "Option<f64>")]
    elapsed: Option<Duration>,
}

fn one() -> f32 {
    1.0
}

#[expect(clippy::unnecessary_wraps, reason = "serde default for an optional deadline that callers may remove")]
fn thirty() -> Option<Duration> {
    Some(Duration::from_secs(30))
}

/// When a picture is taken.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Capture {
    /// Once every view is complete and still. Transitions, camera flights, and tile fades advance
    /// 1/60 s per step until they finish.
    #[default]
    Still,
    /// Once every view is complete, as it is now. Anything in motion is captured where it is.
    Now,
}

fn some_seconds<'de, D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Option<Duration>, D::Error> {
    crate::scene::seconds(deserializer).map(Some)
}

impl Shot {
    /// A picture of `size` pixels, with one view filling it at one pixel per CSS pixel.
    pub fn new(size: [u32; 2]) -> Shot {
        Shot {
            size,
            scale: 1.0,
            panels: Panels::default(),
            transparent: false,
            capture: Capture::Still,
            deadline: thirty(),
            elapsed: None,
        }
    }

    /// Sets pixels per CSS pixel. A view lays out `size / scale` CSS pixels, so 2 draws the same
    /// content twice as sharp.
    #[must_use]
    pub fn scale(mut self, scale: f32) -> Shot {
        self.scale = scale;
        self
    }

    /// Sets each view's panel in the picture, one per view, in order. Defaults to one view filling
    /// the picture.
    #[must_use]
    pub fn panels(mut self, panels: impl Into<Panels>) -> Shot {
        self.panels = panels.into();
        self
    }

    /// Keeps the picture's alpha. Views clear to transparent instead of their themes' backgrounds.
    #[must_use]
    pub fn transparent(mut self) -> Shot {
        self.transparent = true;
        self
    }

    /// Sets when the picture is taken: once its views are complete and still, or as they are now.
    /// Defaults to [`Capture::Still`].
    #[must_use]
    pub fn capture(mut self, capture: Capture) -> Shot {
        self.capture = capture;
        self
    }

    /// Sets the longest real time a picture or video frame may take, including GPU readback.
    /// Defaults to 30 seconds. `None` waits until the caller drops the future. A picture still
    /// incomplete at the deadline fails with [`Error::Timeout`].
    #[must_use]
    pub fn deadline(mut self, deadline: Option<Duration>) -> Shot {
        self.deadline = deadline;
        self
    }

    /// Fixes elapsed-time expressions and animated drawing effects at `elapsed`, while finite
    /// transitions still settle. Defaults to following the view's clock.
    #[must_use]
    pub fn elapsed(mut self, elapsed: Duration) -> Shot {
        self.elapsed = Some(elapsed);
        self
    }

    /// The picture's width and height in pixels.
    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    /// Checks without a GPU that the shot's pictures can compose into `pixels`. Requires a positive
    /// scale, a size of at least one whole block of `pixels` (4×2 for NV12), and panels that cover
    /// pixels. NV12 also requires no transparency.
    pub fn check(&self, pixels: Pixels) -> Result<()> {
        if !(self.scale.is_finite() && self.scale > 0.0) {
            return Err(Error::invalid("a shot's scale must be positive").at("scale"));
        }
        let size = self.rounded(pixels).size;
        if size.contains(&0) {
            let [width, height] = align(pixels);
            return Err(Error::invalid(format!("must be at least {width}×{height} pixels")).at("size"));
        }
        self.panels.rects(size, align(pixels))?;
        if pixels == Pixels::Nv12 && self.transparent {
            return Err(Error::invalid("a video has no alpha channel, so it cannot be transparent").at("transparent"));
        }
        Ok(())
    }

    /// This shot with its size rounded down to whole blocks of `pixels`: for NV12, a width that is
    /// a multiple of 4 and an even height.
    pub(crate) fn rounded(&self, pixels: Pixels) -> Shot {
        let block = align(pixels);
        Shot { size: [0, 1].map(|i| self.size[i] - self.size[i] % block[i]), ..self.clone() }
    }

    /// Takes the picture of `views`, one per panel, once every view is complete as the [`Capture`]
    /// says. Each view draws its data as of when the picture began.
    ///
    /// Each view draws as it does on screen, its [failures](View::failures) included. Fails on an
    /// [`Error`](crate::Event::Error) event, including one still queued in [`View::events`], or at
    /// the deadline. Events stay available to the caller, and the views are given back even if the
    /// future is dropped.
    pub async fn image(&self, views: &mut [&mut View]) -> Result<Image> {
        self.image_of(&mut Borrowed(views)).await
    }

    /// Takes the picture of the views `views` lends.
    pub(crate) async fn image_of(&self, views: &mut impl Views) -> Result<Image> {
        let mut drawing = Drawing::later(self.clone(), Pixels::Rgba, true);
        let movable = views.movable();
        views.lend(|views| drawing.begin(views, movable))?;
        let still = self.capture == Capture::Still;
        let mut time = 0.0;
        loop {
            match views.lend(|views| drawing.step(views, time, still))? {
                Step::Done(readback) => {
                    let bytes: Arc<[u8]> = match drawing.read(&readback).await {
                        // The device went before the bytes came back. The views move to a new
                        // device and draw the picture again there.
                        Err(Error::DeviceLost) if movable => continue,
                        read => read?,
                    };
                    views.lend(|views| {
                        for view in views {
                            if let Some(error) = view.shot_error() {
                                return Err(error);
                            }
                        }
                        Ok(())
                    })?;
                    return Image::new(self.size, bytes);
                }
                Step::Easing => time += TICK,
                Step::Waiting => drawing.wait().await,
                #[cfg(target_arch = "wasm32")]
                Step::Shown(_) => {
                    return Err(Error::invalid("a picture's pixels are read back, never left on the GPU"));
                }
            }
        }
    }
}

/// Lends a drawing its views for one step at a time. Natively these are borrowed views. In a
/// browser they are canvases' views, which the page may use between steps.
pub(crate) trait Views {
    /// Calls `f` with the views, one per panel.
    fn lend<R>(&mut self, f: impl FnOnce(&mut [&mut View]) -> R) -> R;

    /// Whether the views can move to a new device between steps, as a page's views do when their
    /// device is lost. A drawing of such views waits for the move instead of failing.
    fn movable(&self) -> bool;
}

/// Views borrowed for the whole drawing, which nothing can move meanwhile.
pub(crate) struct Borrowed<'a, 'b>(pub(crate) &'a mut [&'b mut View]);

impl Views for Borrowed<'_, '_> {
    fn lend<R>(&mut self, f: impl FnOnce(&mut [&mut View]) -> R) -> R {
        f(self.0)
    }

    fn movable(&self) -> bool {
        false
    }
}

/// One view's panel of a picture: its target texture, its size, and its compose bind group.
struct Panel {
    target: wgpu::TextureView,
    size: [u32; 2],
    group: wgpu::BindGroup,
    origin: [u32; 2],
}

/// A picture and the submission that fills its readback buffer.
pub(crate) struct Submitted {
    readback: Readback,
    index: wgpu::SubmissionIndex,
}

/// The outcome of one drawing step.
pub(crate) enum Step {
    /// Every view was complete. Holds the readback of the picture's bytes.
    Done(Submitted),
    /// Every view was complete, and the picture is drawn at the top left of the GPU's canvas, which
    /// this holds. Nothing is read back (see [`Drawing::on_canvas`]).
    #[cfg(target_arch = "wasm32")]
    Shown(wasm_bindgen::JsValue),
    /// Views are still easing. Draw again one step later.
    Easing,
    /// Views wait for pending work. Draw again when it arrives, which wakes the drawing.
    Waiting,
}

/// A shot's pictures in progress, composed into `pixels`. The views come with the first picture.
pub(crate) struct Drawing {
    shot: Shot,
    pixels: Pixels,
    /// The textures and buffer the pictures draw into, created once the views are known.
    picture: Option<Picture>,
    notify: Arc<Notify>,
    waker: Waker,
    /// The signals of the views lent to the drawing, given back when it is dropped.
    lent: Vec<Arc<Signal>>,
    /// Whether views draw their data as of when the drawing began, as pictures do. A video's views
    /// follow their data from frame to frame.
    holding: bool,
    /// Whether the views can move to a new device between steps. See [`Views::movable`].
    movable: bool,
    /// When the current picture began, for its deadline.
    started: Option<Instant>,
    /// Whether pictures stay on the GPU, drawn on its canvas for a browser's video encoder to take,
    /// rather than read back (see [`Drawing::on_canvas`]).
    #[cfg(target_arch = "wasm32")]
    canvas: bool,
}

/// The GPU resources a drawing's pictures draw into: one texture per view, and the buffer they
/// compose into.
struct Picture {
    gpu: Gpu,
    panels: Vec<Panel>,
    /// The composed picture's bytes, and their count.
    output: Vec<wgpu::Texture>,
    /// Fills the background where no panel draws. Present when the panels may leave gaps.
    fill: Option<wgpu::BindGroup>,
    /// The panels' textures and the composing uniforms, retired with the buffer when the picture
    /// is done.
    textures: Vec<wgpu::Texture>,
    uniforms: Vec<wgpu::Buffer>,
}

impl Drop for Picture {
    fn drop(&mut self) {
        let retired = self.gpu.0.queue.retired();
        for texture in self.output.drain(..) {
            retired.retire(texture);
        }
        for texture in self.textures.drain(..) {
            retired.retire(texture);
        }
        for uniform in self.uniforms.drain(..) {
            retired.retire(uniform);
        }
        // In a page, the next animation frame destroys them, even when no view draws then.
        self.gpu.wake();
    }
}

impl Drawing {
    /// A drawing of `shot`'s pictures, composed into `pixels`. The first picture is given the
    /// views. With `holding`, views draw their data as of when they were given.
    pub(crate) fn later(shot: Shot, pixels: Pixels, holding: bool) -> Drawing {
        let notify = Arc::new(Notify::default());
        let waker = Waker::from(notify.clone());
        Drawing {
            shot,
            pixels,
            picture: None,
            notify,
            waker,
            lent: Vec::new(),
            holding,
            movable: false,
            started: None,
            #[cfg(target_arch = "wasm32")]
            canvas: false,
        }
    }

    /// The same drawing, its pictures drawn on the GPU's canvas, opaque, rather than read back, so
    /// a browser's video encoder takes them there: each step that completes a picture returns
    /// [`Step::Shown`]. The panels are copied there as they are, or composed first where the
    /// picture has gaps between them.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn on_canvas(mut self) -> Drawing {
        (self.pixels, self.canvas) = (Pixels::Rgba, true);
        self
    }

    /// Begins a picture of `views`, one per panel, which can move to a new device between steps if
    /// `movable`. The first call takes the views: until the drawing is dropped, their wakers wake
    /// the drawing and nothing else draws them. Fails if the view count differs from the panel
    /// count, a view is already lent, or the views use different GPUs.
    pub(crate) fn begin(&mut self, views: &[&mut View], movable: bool) -> Result<()> {
        self.started = Some(Instant::now());
        self.movable = movable;
        let expected = self.shot.panels.len();
        if views.len() != expected {
            return Err(Error::invalid(format!("a shot of {expected} panels was given {} views", views.len())));
        }
        if self.picture.is_some() {
            if self.lent.iter().zip(views).any(|(lent, view)| !Arc::ptr_eq(lent, view.signal())) {
                return Err(Error::invalid("each video frame needs the same views in panel order"));
            }
        } else {
            for (i, view) in views.iter().enumerate() {
                if view.lent() || views[..i].iter().any(|other| Arc::ptr_eq(other.signal(), view.signal())) {
                    return Err(Error::invalid("a view is listed twice or already in use by a shot or video"));
                }
                if !Arc::ptr_eq(&views[0].gpu().0, &view.gpu().0) {
                    return Err(Error::invalid("all views must use the same GPU"));
                }
            }
            self.picture = Some(Picture::new(&self.shot, views, self.pixels)?);
            self.lent = views
                .iter()
                .map(|view| {
                    let signal = view.signal().clone();
                    let elapsed = self.shot.elapsed.map(|elapsed| elapsed.as_secs_f64());
                    signal.lend(self.waker.clone(), elapsed, self.shot.transparent, self.holding);
                    signal
                })
                .collect();
        }
        Ok(())
    }
}

impl Picture {
    /// Creates the textures and buffer for pictures of `shot` from `views`, one per panel, composed
    /// into `pixels`. Fails if the picture exceeds the GPU's limits.
    fn new(shot: &Shot, views: &[&mut View], pixels: Pixels) -> Result<Picture> {
        shot.check(pixels)?;
        let rects = shot.panels.rects(shot.size, align(pixels))?;
        let [width, height] = shot.size;
        let gpu = views[0].gpu().clone();
        let device = gpu.device();
        let limits = device.limits();
        if width == 0 || height == 0 || width.max(height) > limits.max_texture_dimension_2d {
            return Err(Error::Limit(
                format!(
                    "a picture of {width}×{height} pixels exceeds this GPU's limit of {0}×{0}",
                    limits.max_texture_dimension_2d
                )
                .into(),
            ));
        }
        // Gaps get the first view's background, as a canvas's do, or stay clear in a transparent
        // picture.
        let background = if shot.transparent { [0.0; 4] } else { views[0].scene().theme.background.to_array() };
        let layout = gpu.0.lock().pipelines.pass_layout(device, Shader::Compose);
        let uniform = |origin: [u32; 2]| {
            let compose = wgsl::Compose { origin, alpha: u32::from(shot.transparent), padding: 0, background };
            let uniform = gpu.0.queue.retired().buffer(
                device,
                &wgpu::BufferDescriptor {
                    label: Some("latkit compose"),
                    size: size_of::<wgsl::Compose>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
            );
            gpu.0.queue.write_buffer(&uniform, 0, bytemuck::bytes_of(&compose));
            uniform
        };
        let group = |target: &wgpu::TextureView, uniform: &wgpu::Buffer| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("latkit compose"),
                layout: &layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(target) },
                    wgpu::BindGroupEntry { binding: 2, resource: uniform.as_entire_binding() },
                ],
            })
        };
        let (mut panels, mut textures, mut uniforms) = (Vec::new(), Vec::new(), Vec::new());
        for &Rect { origin, size } in &rects {
            let texture = gpu.0.queue.retired().texture(
                device,
                &wgpu::TextureDescriptor {
                    label: Some("latkit panel"),
                    size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                },
            );
            let target = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let composing = uniform(origin);
            panels.push(Panel { group: group(&target, &composing), target, origin, size });
            textures.push(texture);
            uniforms.push(composing);
        }
        let fill = crate::panels::gaps(&rects, shot.size).then(|| {
            let composing = uniform([0, 0]);
            let fill = group(&panels[0].target, &composing);
            uniforms.push(composing);
            fill
        });
        Ok(Picture { gpu: gpu.clone(), panels, output: Vec::new(), fill, textures, uniforms })
    }
}

impl Drawing {
    /// Draws every view into its panel once, at `time`. When every view is complete, and none is
    /// easing if `still`, composes the panels and starts the readback, or for a drawing on the GPU's
    /// canvas, draws the picture there. Until the views' pipelines
    /// have compiled, draws nothing and returns [`Step::Waiting`], even while views are easing.
    ///
    /// Views that can move wait while their device is lost, and the picture follows them to their
    /// new device. Only a move that never comes, by the deadline, fails the picture.
    pub(crate) fn step(&mut self, views: &mut [&mut View], time: f64, still: bool) -> Result<Step> {
        let drawn = self.picture.as_ref().ok_or_else(|| Error::invalid("a picture must begin before it draws"))?;
        let gpu = views.first().map_or_else(|| drawn.gpu.clone(), |view| view.gpu().clone());
        if gpu.lost() {
            if !self.movable {
                return Err(Error::DeviceLost);
            }
            self.check_deadline().map_err(|_| Error::DeviceLost)?;
            return Ok(Step::Waiting);
        }
        if !Arc::ptr_eq(&drawn.gpu.0, &gpu.0) {
            // The views moved to a new device. A video keeps its encoder, its time, and its frames.
            self.picture = Some(Picture::new(&self.shot, views, self.pixels)?);
        }
        let picture = self.picture.as_ref().ok_or_else(|| Error::invalid("a picture must begin before it draws"))?;
        self.check_deadline()?;
        let scale = self.shot.scale;
        let mut ready = true;
        for view in views.iter_mut() {
            ready &= view.ready_for(FORMAT, scale, false);
        }
        if !ready {
            // A view that can never draw, because the browser refused a pipeline it needs, fails
            // the picture now instead of at its deadline.
            if let Some(error) = views.iter().find_map(|view| view.refused().cloned()) {
                return Err(error);
            }
            return Ok(Step::Waiting);
        }
        let device = gpu.device();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("latkit shot") });
        for (view, panel) in views.iter_mut().zip(&picture.panels) {
            let frame = Frame { target: &panel.target, format: FORMAT, size: panel.size, pixel_ratio: scale, time };
            view.render_picture(&mut encoder, &frame);
        }
        let complete = views.iter().all(|v| v.complete());
        let easing = still && views.iter().any(|v| v.easing());
        if let Some(error) = views.iter_mut().find_map(|view| view.shot_error()) {
            picture.gpu.queue().submit([encoder.finish()]);
            return Err(error);
        }
        self.check_deadline()?;
        // Opaque panels that tile the picture already contain its final RGBA bytes. Copy each
        // into the readback's rows, avoiding an intermediate full-size texture and render pass.
        // Check current backgrounds: a video's scenes can change between pictures.
        let direct = matches!(self.pixels, Pixels::Rgba)
            && !self.shot.transparent
            && picture.fill.is_none()
            && views.iter().all(|view| view.scene().theme.background.to_array()[3] == 1.0);
        let composes = direct || picture.composes(self.pixels, &self.waker)?;
        if complete && !easing && composes {
            let picture = self.picture.as_mut().expect("the picture being drawn");
            if !direct {
                picture.output(self.pixels, self.shot.size);
                picture.compose(&mut encoder, self.pixels);
            }
            // A picture for the GPU's canvas is drawn there now, once the frame's commands run.
            #[cfg(target_arch = "wasm32")]
            if self.canvas {
                gpu.queue().submit([encoder.finish()]);
                let parts: Vec<([u32; 2], &wgpu::Texture)> = if direct {
                    picture
                        .panels
                        .iter()
                        .zip(&picture.textures)
                        .map(|(panel, texture)| (panel.origin, texture))
                        .collect()
                } else {
                    picture.output.iter().take(1).map(|texture| ([0, 0], texture)).collect()
                };
                let mut browser = picture.gpu.0.browser.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let browser = browser.as_mut().ok_or_else(|| Error::Unsupported("no WebGL2 context".into()))?;
                return browser.picture(gpu.queue(), &parts, self.shot.size).map(Step::Shown);
            }
            let inner = picture.gpu.0.lock();
            let planes = if direct {
                vec![ImagePlane {
                    size: self.shot.size,
                    regions: picture
                        .panels
                        .iter()
                        .zip(&picture.textures)
                        .map(|(panel, texture)| (panel.origin, texture))
                        .collect(),
                }]
            } else {
                picture
                    .output
                    .iter()
                    .map(|texture| ImagePlane {
                        size: [texture.width(), texture.height()],
                        regions: vec![([0, 0], texture)],
                    })
                    .collect()
            };
            let readback = Readback::images(&inner.readbacks, device, &mut encoder, &planes, &self.waker);
            drop(inner);
            let index = gpu.queue().submit([encoder.finish()]);
            return Ok(Step::Done(Submitted { readback, index }));
        }
        gpu.queue().submit([encoder.finish()]);
        Ok(if easing { Step::Easing } else { Step::Waiting })
    }

    /// Returns `readback`'s bytes once the GPU has written them. Fails at the deadline or when the
    /// device is lost.
    pub(crate) async fn read<T: for<'a> From<&'a [u8]> + From<Vec<u8>>>(&self, submitted: &Submitted) -> Result<T> {
        #[cfg(target_arch = "wasm32")]
        let mut backoff = crate::time::Backoff::default();
        loop {
            self.check_deadline()?;
            if let Some(bytes) = submitted.readback.take_into() {
                return bytes;
            }
            // Later frames may still be drawing. Wait only for this picture.
            self.finish(Some(submitted.index.clone()));
            self.check_deadline()?;
            if let Some(bytes) = submitted.readback.take_into() {
                return bytes;
            }
            if self.picture.as_ref().is_some_and(|p| p.gpu.lost()) {
                return Err(Error::DeviceLost);
            }
            #[cfg(target_arch = "wasm32")]
            backoff.missed().await;
            #[cfg(not(target_arch = "wasm32"))]
            self.notify.wait(FRAME).await;
        }
    }

    /// Whether the views can move to a new device between steps. See [`Views::movable`].
    pub(crate) fn movable(&self) -> bool {
        self.movable
    }

    /// Waits until work a view depends on arrives, or one frame's time passes.
    pub(crate) async fn wait(&self) {
        self.finish(None);
        self.notify.wait(FRAME).await;
    }

    fn check_deadline(&self) -> Result<()> {
        if let (Some(started), Some(deadline)) = (self.started, self.shot.deadline)
            && started.elapsed() >= deadline
        {
            return Err(Error::Timeout);
        }
        Ok(())
    }

    /// Advances readbacks even while an export has borrowed every page view.
    fn finish(&self, submission_index: Option<wgpu::SubmissionIndex>) {
        let Some(picture) = &self.picture else { return };
        let mode = if cfg!(target_arch = "wasm32") {
            wgpu::PollType::Poll
        } else {
            let remaining = match (self.started, self.shot.deadline) {
                (Some(started), Some(deadline)) => deadline.saturating_sub(started.elapsed()),
                _ => FRAME,
            };
            wgpu::PollType::Wait { submission_index, timeout: Some(FRAME.min(remaining)) }
        };
        let _ = picture.gpu.device().poll(mode);
    }
}

/// The compose passes for `pixels`: the background fill and the per-panel pass, plus the pixel
/// block each thread writes.
fn composing(pixels: Pixels) -> Vec<(Variant, Variant, [u32; 2])> {
    let pass = |entry| Variant::pass(Shader::Compose, entry, wgpu::TextureFormat::Rgba8Unorm);
    match pixels {
        Pixels::Rgba => vec![(pass("fill_rgba"), pass("rgba"), [1, 1])],
        Pixels::Nv12 => vec![(pass("fill_yuv"), pass("yuv"), [4, 1]), (pass("fill_yuv"), pass("yuv"), [4, 2])],
    }
}

impl Picture {
    /// Allocate composition targets only when a picture needs composition or color conversion.
    fn output(&mut self, pixels: Pixels, [width, height]: [u32; 2]) {
        if !self.output.is_empty() {
            return;
        }
        let sizes = match pixels {
            Pixels::Rgba => vec![[width, height]],
            Pixels::Nv12 => vec![[width / 4, height], [width / 4, height / 2]],
        };
        self.output = sizes
            .into_iter()
            .map(|[width, height]| {
                self.gpu.0.queue.retired().texture(
                    self.gpu.device(),
                    &wgpu::TextureDescriptor {
                        label: Some("latkit shot bytes"),
                        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                        view_formats: &[],
                    },
                )
            })
            .collect();
    }

    fn composes(&self, pixels: Pixels, waker: &Waker) -> Result<bool> {
        let needs: Vec<Asked> = composing(pixels)
            .into_iter()
            .flat_map(|(fill, each, _)| self.fill.as_ref().map(|_| fill).into_iter().chain([each]))
            .map(Asked::Shader)
            .collect();
        let mut inner = self.gpu.0.lock();
        inner.pipelines.ask(self.gpu.device(), &needs, crate::gpu::pipelines::Urgency::Draw, waker);
        if let Some(error) = inner.pipelines.refused(&needs) {
            return Err(error);
        }
        Ok(inner.pipelines.ready(&needs))
    }

    /// Compose each byte plane in drawing order. The scissor selects a panel's rectangle; pixels
    /// outside it retain the previous panel or background, including at unaligned RGBA edges.
    fn compose(&self, encoder: &mut wgpu::CommandEncoder, pixels: Pixels) {
        let device = self.gpu.device();
        let mut inner = self.gpu.0.lock();
        for (plane, ((fill, each, block), output)) in composing(pixels).into_iter().zip(&self.output).enumerate() {
            let instances = plane as u32..plane as u32 + 1;
            let target = output.create_view(&wgpu::TextureViewDescriptor::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("latkit compose"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &inner.pipelines.empty, &[]);
            pass.set_bind_group(1, &inner.pipelines.empty, &[]);
            if let Some(group) = &self.fill {
                pass.set_pipeline(&inner.pipelines.render(device, fill));
                pass.set_bind_group(2, group, &[]);
                pass.draw(0..3, instances.clone());
            }
            pass.set_pipeline(&inner.pipelines.render(device, each));
            for panel in &self.panels {
                pass.set_bind_group(2, &panel.group, &[]);
                pass.set_scissor_rect(
                    panel.origin[0] / block[0],
                    panel.origin[1] / block[1],
                    panel.size[0] / block[0],
                    panel.size[1] / block[1],
                );
                pass.draw(0..3, instances.clone());
            }
        }
    }
}

impl Drop for Drawing {
    /// Gives each view back to its home, which draws it again: the same home it had, or the one it
    /// moved to meanwhile.
    fn drop(&mut self) {
        for signal in self.lent.drain(..) {
            signal.give_back();
        }
    }
}

/// The pixel block a picture in `pixels` is made of: one pixel, or NV12's 4×2 block of luma with
/// shared chroma.
fn align(pixels: Pixels) -> [u32; 2] {
    match pixels {
        Pixels::Rgba => [1, 1],
        Pixels::Nv12 => [4, 2],
    }
}
