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

/// A live recording's session in a worker (see `latkit::RecordingSession`): it appends each batch,
/// encodes the spans to archive, and says what the page stores and publishes.
#[wasm_bindgen]
pub struct Session(latkit::RecordingSession);

#[wasm_bindgen]
impl Session {
    /// Opens the session of the recording `index` describes, the JSON of its `live.json`, from
    /// the dataset in `base`: its checkpoint's, or the one `at` describes, a head captured since.
    #[wasm_bindgen(constructor)]
    #[expect(clippy::needless_pass_by_value, reason = "wasm-bindgen passes an optional string owned")]
    pub fn new(base: &[u8], index: &str, at: Option<String>) -> Result<Session, JsValue> {
        latkit::RecordingSession::open(base, index.as_bytes(), at.as_deref()).map(Session).map_err(failure)
    }

    /// The `live.json` of a new recording named `recording`, whose spans hold `chunk` entries, or
    /// each field's own without one, with at most `limit` bytes of entries not yet archived.
    pub fn index(recording: &str, chunk: Option<f64>, limit: f64) -> Result<Vec<u8>, JsValue> {
        // A count that is not a whole number is refused as zero is.
        let whole = |n: f64| if n.fract() == 0.0 { n as u64 } else { 0 };
        let chunk = chunk.map(|chunk| u32::try_from(whole(chunk)).unwrap_or(0));
        latkit::LiveIndex::new(recording, chunk, whole(limit)).map(|index| index.to_bytes()).map_err(failure)
    }

    /// The name of the recording's dataset.
    pub fn name(&self) -> String {
        self.0.name()
    }

    /// Runs `command`, a `RecordingCommand`, with `input` the bytes beside it. Answers `reply`, a
    /// `RecordingReply`, and what the page stores, in this order: `files` to put, documents to
    /// `publish`, then `index`, the next `live.json`. Each file is a path and its bytes. `packets`
    /// holds each taker's copy of an appended batch, and `bytes` a captured head.
    ///
    /// The command and the reply cross as objects. Reading the command's few properties takes
    /// less of the module than a JSON reader for it.
    #[expect(clippy::needless_pass_by_value, reason = "wasm-bindgen passes optional bytes owned")]
    pub fn run(&mut self, command: &JsValue, input: Option<Vec<u8>>) -> Result<JsValue, JsValue> {
        let command = read(command)
            .ok_or_else(|| failure(latkit::Error::invalid("the recording's command is not one of its steps")))?;
        let answer = self.0.run(command, input.as_deref()).map_err(failure)?;
        let bytes = |bytes: &[u8]| JsValue::from(js_sys::Uint8Array::from(bytes));
        let files = |files: &[(String, Vec<u8>)]| -> JsValue {
            let list = js_sys::Array::new();
            for (path, file) in files {
                list.push(&js_sys::Array::of2(&path.as_str().into(), &bytes(file)));
            }
            list.into()
        };
        let packets = js_sys::Array::new();
        for packet in &answer.packets {
            packets.push(&bytes(packet));
        }
        let out = js_sys::Object::new();
        set(&out, "reply", &reply(&answer.reply));
        set(&out, "packets", &packets);
        set(&out, "files", &files(&answer.files));
        set(&out, "publish", &files(&answer.publish));
        if let Some(index) = &answer.index {
            set(&out, "index", &bytes(index));
        }
        if let Some(head) = &answer.bytes {
            set(&out, "bytes", &bytes(head));
        }
        Ok(out.into())
    }
}

fn set(object: &js_sys::Object, key: &str, value: &JsValue) {
    let _ = js_sys::Reflect::set(object, &key.into(), value);
}

fn get(object: &JsValue, key: &str) -> JsValue {
    js_sys::Reflect::get(object, &key.into()).unwrap_or(JsValue::UNDEFINED)
}

/// `value` as a list, each item through `item`: nothing for a missing one, and `Err` for
/// anything else.
fn list<T>(value: &JsValue, item: impl Fn(JsValue) -> Option<T>) -> Result<Option<Vec<T>>, ()> {
    if value.is_undefined() || value.is_null() {
        return Ok(None);
    }
    let items = js_sys::Array::is_array(value).then(|| js_sys::Array::from(value)).ok_or(())?;
    items.iter().map(item).collect::<Option<Vec<T>>>().map(Some).ok_or(())
}

/// The command in `value`, unless it is not a `RecordingCommand`.
fn read(value: &JsValue) -> Option<latkit::RecordingCommand> {
    use latkit::RecordingCommand as Command;
    let name = |value: JsValue| value.as_string().map(latkit::Name::from);
    let taker = |taker: JsValue| {
        let names = list(&get(&taker, "names"), |pair| Some((name(get(&pair, "0"))?, name(get(&pair, "1"))?)));
        let held = list(&get(&taker, "held"), |file| file.as_f64().map(|file| file as u32));
        Some(latkit::LiveTaker { names: names.ok()?, held: held.ok()? })
    };
    Some(match get(value, "kind").as_string()?.as_str() {
        "append" => {
            Command::Append { seq: get(value, "seq").as_string()?, takers: list(&get(value, "takers"), taker).ok()? }
        }
        "capture" => Command::Capture,
        "archive" => Command::Archive { terminal: get(value, "final").as_bool()? },
        "next" => Command::Next { bytes: get(value, "bytes").as_f64()? as u64 },
        "publish" => Command::Publish,
        "unpin" => Command::Unpin,
        "checkpoint" => Command::Checkpoint,
        "end" => Command::End,
        "adopt" => Command::Adopt,
        _ => return None,
    })
}

/// `reply` as the page reads it.
fn reply(reply: &latkit::RecordingReply) -> JsValue {
    let out = js_sys::Object::new();
    if let Some(ready) = reply.ready {
        set(&out, "ready", &ready.into());
    }
    if let Some(fields) = &reply.fields {
        let list = js_sys::Array::new();
        for field in fields {
            let item = js_sys::Object::new();
            set(&item, "table", &field.table.as_str().into());
            set(&item, "field", &field.field.as_str().into());
            set(&item, "chunk", &field.chunk.into());
            list.push(&item);
        }
        set(&out, "fields", &list);
    }
    if let Some(takers) = &reply.takers {
        let list = js_sys::Array::new();
        for taker in takers {
            let item = js_sys::Object::new();
            if let Some(names) = &taker.names {
                let pairs = js_sys::Array::new();
                for (table, field) in names {
                    pairs.push(&js_sys::Array::of2(&table.as_str().into(), &field.as_str().into()));
                }
                set(&item, "names", &pairs);
            }
            if let Some(held) = &taker.held {
                set(&item, "held", &held.iter().map(|&file| JsValue::from(file)).collect::<js_sys::Array>());
            }
            list.push(&item);
        }
        set(&out, "takers", &list);
    }
    if let Some(at) = &reply.at {
        set(&out, "at", &at.as_str().into());
    }
    if let Some(next) = reply.next_bytes {
        set(&out, "nextBytes", &(next as f64).into());
    }
    out.into()
}

/// `e` as the worker posts it: its `code` and `message`.
#[expect(clippy::needless_pass_by_value, reason = "Result::map_err passes ownership to this callback")]
fn failure(e: latkit::Error) -> JsValue {
    let out = js_sys::Object::new();
    set(&out, "code", &e.code().into());
    set(&out, "message", &e.to_string().into());
    out.into()
}
