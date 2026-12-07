//! Playheads, which move the axis coordinate the views that follow them show.

use wasm_bindgen::prelude::*;

use crate::convert::fixed;
use crate::{Error, Listener};

/// A playhead views follow.
#[wasm_bindgen]
pub struct Playhead(pub(crate) latkit::web::Playhead);

#[wasm_bindgen]
impl Playhead {
    /// A paused playhead at `at`.
    #[wasm_bindgen(constructor)]
    pub fn new(at: f64) -> Playhead {
        Playhead(latkit::web::Playhead::new(at))
    }

    #[wasm_bindgen(getter)]
    pub fn at(&self) -> f64 {
        self.0.at()
    }

    /// Moves it, and every view that follows it, to `at`.
    pub fn seek(&self, at: f64) {
        self.0.seek(at);
    }

    #[wasm_bindgen(getter)]
    pub fn rate(&self) -> f64 {
        self.0.rate()
    }

    #[wasm_bindgen(getter)]
    pub fn playing(&self) -> bool {
        self.0.playing()
    }

    /// Plays at `rate` axis units per second.
    pub fn play(&self, rate: f64) {
        self.0.play(rate);
    }

    pub fn pause(&self) {
        self.0.pause();
    }

    /// The coordinates it stays between, or `undefined`.
    #[wasm_bindgen(getter)]
    pub fn span(&self) -> Option<Vec<f64>> {
        self.0.span().map(Vec::from)
    }

    /// Keeps it between two coordinates, or anywhere with `undefined`.
    #[wasm_bindgen(setter)]
    pub fn set_span(&self, span: Option<Vec<f64>>) -> Result<(), Error> {
        let span = span.map(|span| fixed::<_, 2>(&span, "span")).transpose()?;
        self.0.set_span(span);
        Ok(())
    }

    /// Whether it plays along the end of its span as the span grows.
    #[wasm_bindgen(getter)]
    pub fn live(&self) -> bool {
        self.0.live()
    }

    #[wasm_bindgen(setter)]
    pub fn set_live(&self, live: bool) {
        self.0.set_live(live);
    }

    /// What it does at the end of its span: `stop`, `loop`, or `wait`.
    #[wasm_bindgen(getter, js_name = atEnd)]
    pub fn at_end(&self) -> String {
        use latkit::web::AtEnd;
        match self.0.at_end() {
            AtEnd::Stop => "stop",
            AtEnd::Loop => "loop",
            AtEnd::Wait => "wait",
        }
        .into()
    }

    #[wasm_bindgen(setter, js_name = atEnd)]
    pub fn set_at_end(&self, at_end: &str) -> Result<(), Error> {
        use latkit::web::AtEnd;
        self.0.set_at_end(match at_end {
            "stop" => AtEnd::Stop,
            "loop" => AtEnd::Loop,
            "wait" => AtEnd::Wait,
            _ => return Err(latkit::Error::invalid("expected `stop`, `loop`, or `wait`").at("atEnd").into()),
        });
        Ok(())
    }

    /// Calls `listener` with the coordinate whenever it moves, for `at`, or with whether it plays
    /// whenever that changes, for `playing`. Freeing the listener stops it.
    pub fn on(&self, kind: &str, listener: js_sys::Function) -> Result<Listener, Error> {
        use latkit::web::PlayheadEvent;
        let at = match kind {
            "at" => true,
            "playing" => false,
            _ => return Err(latkit::Error::invalid("expected `at` or `playing`").at("type").into()),
        };
        Ok(Listener(self.0.on(move |event| {
            let value = match event {
                PlayheadEvent::At(coordinate) if at => JsValue::from(coordinate),
                PlayheadEvent::Playing(playing) if !at => JsValue::from(playing),
                _ => return,
            };
            let _ = listener.call1(&JsValue::NULL, &value);
        })))
    }
}
