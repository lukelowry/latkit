//! The npm package's jobs module: the work views hand to the page's workers. It lays out graphs,
//! assigns edge lanes, triangulates areas, groups rows into tiles, decodes vector tiles and GeoJSON,
//! and builds a live recording's levels of detail. The module that draws carries none of that
//! code. A page loads this one the first time a view or dataset has a job, and its workers run it.

#![cfg(target_arch = "wasm32")]
#![allow(unsafe_code, reason = "wasm-bindgen's generated glue")]

use wasm_bindgen::prelude::*;

/// Runs the job in `bytes` and returns its answer's bytes: its result, or why it failed, which the
/// module that draws reads back. The job's bytes come in once, owned, rather than borrowed and
/// copied again.
#[wasm_bindgen]
pub fn job(bytes: Vec<u8>) -> Vec<u8> {
    latkit::host::Job::from_bytes(bytes).answer()
}

/// A live recording's copy in a worker, which appends each batch and encodes the spans to archive,
/// so the page only installs what it returns.
#[wasm_bindgen]
pub struct Ingest(latkit::Recording);

#[wasm_bindgen]
impl Ingest {
    /// The recording from checkpoint `base` (see `Recording::open`).
    #[wasm_bindgen(constructor)]
    pub fn new(base: &[u8], metadata: &str) -> Result<Ingest, JsValue> {
        latkit::Recording::open(base, metadata).map(Ingest).map_err(failure)
    }

    /// Appends batch `seq` and returns the entries it added (see `Recording::prepare`).
    pub fn append(&mut self, seq: u64, bytes: &[u8]) -> Result<Vec<u8>, JsValue> {
        let patch = latkit::Patch::from_bytes(bytes).map_err(failure)?;
        self.0.prepare(seq, patch).map_err(failure)
    }

    /// Releases the entries a publication archived (see `Recording::publish`).
    pub fn publish(&mut self, seq: u64, ends: &str, terminal: bool) -> Result<(), JsValue> {
        self.0.publish(seq, latkit::Recording::published_ends(ends).map_err(failure)?, terminal).map_err(failure)
    }

    /// Calls `write(path, bytes)` for each span to archive (see `Recording::write_spans`).
    pub fn spans(&self, terminal: bool, write: &js_sys::Function) -> Result<(), JsValue> {
        self.0
            .write_spans(terminal, |p, b| {
                write
                    .call2(&JsValue::NULL, &p.into(), &js_sys::Uint8Array::from(b))
                    .map(drop)
                    .map_err(|_| latkit::Error::Io("could not collect archive span".into()))
            })
            .map_err(failure)
    }
}

/// `e` as the worker posts it: `code|message`.
#[expect(clippy::needless_pass_by_value, reason = "Result::map_err passes ownership to this callback")]
fn failure(e: latkit::Error) -> JsValue {
    JsValue::from_str(&format!("{}|{}", e.code(), e))
}
