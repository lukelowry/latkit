//! The GPU, which creates views and canvases and reports its frames, budget, and work.

use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

use crate::canvas::{Canvas, Handle, layout};
use crate::pending::{Task, task};
use crate::view::View;
use crate::{Error, json, to_json};

/// The GPU device views draw with.
#[wasm_bindgen]
pub struct Gpu(pub(crate) latkit::Gpu);

#[wasm_bindgen]
impl Gpu {
    /// Creates a WebGL2 device: `canvas`'s when given one, with the context the canvas has, else
    /// one on a canvas of its own.
    pub async fn create(canvas: Option<web_sys::OffscreenCanvas>) -> Result<Gpu, Error> {
        Ok(Gpu(match canvas {
            Some(canvas) => latkit::Gpu::from_canvas(canvas).await?,
            None => latkit::Gpu::new().await?,
        }))
    }

    /// Creates a view of `scene` (JSON) that sends its events to `tell` from the start, each batch
    /// as a JSON array of `{ type, detail }`. A canvas shows it. A shot draws it with or without
    /// a canvas.
    pub fn view(&self, scene: &str, tell: js_sys::Function, tables: Option<crate::TableBatch>) -> Result<View, Error> {
        Ok(telling(latkit::View::new(&self.0, crate::data::scene(scene, tables)?), tell))
    }

    /// Loses the device, as a GPU reset does, so its views move to a new device.
    pub fn lose(&self) {
        self.0.lose();
    }

    /// Creates a canvas showing `views` in `target`, each at its four fractions of `at`. `target`
    /// is a `<canvas>` element, or an `OffscreenCanvas` at `pixel_ratio` pixels per CSS pixel
    /// (default 1).
    pub fn canvas(
        &self,
        target: &JsValue,
        views: Vec<Handle>,
        at: &[f32],
        pixel_ratio: Option<f32>,
        interactive_pixel_ratio: Option<f32>,
    ) -> Result<Canvas, Error> {
        let layout = layout(views, at)?;
        let canvas = if let Some(element) = target.dyn_ref::<web_sys::HtmlCanvasElement>() {
            latkit::web::Canvas::new(&self.0, element, layout)?
        } else if let Some(offscreen) = target.dyn_ref::<web_sys::OffscreenCanvas>() {
            latkit::web::Canvas::offscreen(&self.0, offscreen, layout, pixel_ratio.unwrap_or(1.0))?
        } else {
            return Err(latkit::Error::invalid("the target must be a <canvas> or an OffscreenCanvas").into());
        };
        canvas.set_interactive_pixel_ratio(interactive_pixel_ratio)?;
        Ok(Canvas(canvas))
    }

    /// Calls `listener` with the frame's timestamp every animation frame, before the views draw.
    #[wasm_bindgen(js_name = onFrame)]
    pub fn on_frame(&self, listener: js_sys::Function) -> Listener {
        Listener(latkit::web::on_frame(&self.0, move |now| {
            let _ = listener.call1(&JsValue::NULL, &now.into());
        }))
    }

    /// Whether the device was lost.
    #[wasm_bindgen(getter)]
    pub fn lost(&self) -> bool {
        self.0.lost()
    }

    /// The GPU's budget, as JSON `{ bytes, uploadPerFrame, tiles, drawPerFrame }`.
    #[wasm_bindgen(getter)]
    pub fn budget(&self) -> String {
        to_json(&self.0.budget())
    }

    /// Sets the GPU's budget from JSON `{ bytes, uploadPerFrame, tiles, drawPerFrame }`, each
    /// option left out at its default.
    #[wasm_bindgen(js_name = setBudget)]
    pub fn set_budget(&self, budget: &str) -> Result<(), Error> {
        self.0.set_budget(json("budget", budget)?);
        Ok(())
    }

    /// Takes the budget `from` was set, and the memory its device could not give.
    #[wasm_bindgen(js_name = adoptBudget)]
    pub fn adopt_budget(&self, from: &Gpu) {
        self.0.adopt_budget(&from.0);
    }

    /// Exact counts of the GPU's work since it was created, as JSON.
    #[wasm_bindgen(getter)]
    pub fn work(&self) -> String {
        to_json(&self.0.work())
    }

    /// Bytes resident on the GPU that its views draw from.
    #[wasm_bindgen(getter)]
    pub fn resident(&self) -> f64 {
        self.0.resident() as f64
    }

    /// Bytes latkit holds on the GPU: every buffer and texture it made and has not destroyed.
    #[wasm_bindgen(getter)]
    pub fn held(&self) -> f64 {
        self.0.held() as f64
    }

    /// Bytes waiting to upload, across all its views.
    #[wasm_bindgen(getter)]
    pub fn uploading(&self) -> f64 {
        self.0.uploading() as f64
    }

    /// Draws one frame immediately, with `now` as its timestamp in milliseconds. Resolves once the
    /// GPU has finished it and its readbacks have arrived. After the first call, no animation frames
    /// are requested.
    pub fn step(&self, now: f64) -> Task {
        latkit::web::step(&self.0, now);
        let gpu = self.0.clone();
        task(async move {
            latkit::web::finished(&gpu).await;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// Resolves once the GPU has finished the work submitted before the call, with the readbacks it
    /// copies, and every requested pipeline has compiled.
    pub fn done(&self) -> Task {
        let gpu = self.0.clone();
        task(async move {
            latkit::web::done(&gpu).await;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// Resolves when work a view depends on arrives after this call, or a view requests a frame.
    pub fn landed(&self) -> Task {
        let landed = latkit::web::landed(&self.0);
        task(async move {
            landed.await;
            Ok(JsValue::UNDEFINED)
        })
    }
}

/// `view` for the page, sending its events to `tell`, each batch as a JSON array.
fn telling(view: latkit::View, tell: js_sys::Function) -> View {
    let view = latkit::web::PageView::new(view);
    let telling = view.on(move |events| {
        let _ = tell.call1(&JsValue::NULL, &JsValue::from_str(&to_json(&events)));
    });
    View { view, _telling: telling }
}

/// A frame or playhead listener. Freeing it stops it.
#[wasm_bindgen]
pub struct Listener(#[expect(dead_code, reason = "kept until freed")] pub(crate) latkit::web::Listener);
