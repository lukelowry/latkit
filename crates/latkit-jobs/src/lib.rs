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

    /// Accepts raw input once. With `frames` it returns the batch as readers install it: the
    /// fields `fields` names by file, or every field without it, and the heads of the fields
    /// `heads` names (see `Appended::encode_fields`).
    #[expect(clippy::needless_pass_by_value, reason = "wasm-bindgen passes an optional list owned")]
    pub fn append(
        &mut self,
        seq: u64,
        bytes: &[u8],
        frames: bool,
        fields: Option<Vec<u32>>,
        heads: &[u32],
    ) -> Result<Option<Vec<u8>>, JsValue> {
        let patch = latkit::Patch::from_bytes(bytes).map_err(failure)?;
        let accepted = self.0.append(seq, patch).map_err(failure)?;
        Ok(frames.then(|| accepted.encode_fields(fields.as_deref(), heads)))
    }

    /// Drops spans made durable. False for a publication of a batch yet to be appended, which
    /// drops what the batches so far hold of it.
    pub fn publish(&mut self, seq: u64, ends: &str, terminal: bool) -> Result<bool, JsValue> {
        self.0.publish(seq, &latkit::RecordingHead::published_ends(ends).map_err(failure)?, terminal).map_err(failure)
    }

    /// How many fields have joined the recording.
    pub fn count(&self) -> usize {
        self.0.field_count()
    }
    /// The fields, in file order, as `live.json` lists them.
    pub fn fields(&self) -> String {
        self.0.fields_json()
    }
    /// Dataset name embedded in the base.
    pub fn name(&self) -> String {
        self.0.snapshot().name().to_string()
    }
    /// The current restorable head.
    pub fn checkpoint(&self) -> Vec<u8> {
        self.0.snapshot().to_bytes()
    }
    /// Sequence, timestamps and durable coverage of the head.
    pub fn frontier(&self) -> String {
        self.0.frontier()
    }
    /// Whether archiving can publish a complete span.
    pub fn ready(&self) -> bool {
        self.0.has_spans()
    }

    /// Pins a cursor to the currently publishable spans.
    pub fn archive(&self, terminal: bool) -> Spans {
        Spans(self.0.archive(terminal))
    }
}

/// A page-sharing archive snapshot; files are encoded as storage accepts them.
#[wasm_bindgen]
pub struct Spans(latkit::Archive);

#[wasm_bindgen]
impl Spans {
    /// Coverage at the pinned sequence.
    pub fn coverage(&self, terminal: bool) -> String {
        self.0.head().ends_json(terminal)
    }
    /// Sequence, timestamps and durable coverage of the head.
    pub fn frontier(&self) -> String {
        self.0.head().frontier()
    }
    /// Final archive base at the pinned cursor.
    pub fn base(&self) -> Vec<u8> {
        self.0.head().base_bytes()
    }
    /// Archive index for the pinned head.
    pub fn manifest(&self, base: &str, template: &str) -> String {
        self.0.head().manifest(base, template)
    }
    /// Reserves space for the next encoded file before it is materialized, or zero at the end.
    #[wasm_bindgen(js_name = nextBytes)]
    pub fn next_bytes(&mut self) -> usize {
        self.0.next_bytes()
    }

    /// Encodes the next immutable file, or returns false at the end.
    pub fn next(&mut self, write: &js_sys::Function) -> Result<bool, JsValue> {
        let Some((path, bytes)) = self.0.next() else { return Ok(false) };
        write.call2(&JsValue::NULL, &path.into(), &js_sys::Uint8Array::from(bytes.as_slice()))?;
        Ok(true)
    }
}

/// `e` as the worker posts it: `code|message`.
#[expect(clippy::needless_pass_by_value, reason = "Result::map_err passes ownership to this callback")]
fn failure(e: latkit::Error) -> JsValue {
    JsValue::from_str(&format!("{}|{}", e.code(), e))
}
