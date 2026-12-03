//! Datasets: a `Data` changed in place, a `Snapshot` of one version, and the sources views draw.
//! `Data` and `Snapshot` share the same read methods: description, values, queries, envelopes, and
//! bytes.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use wasm_bindgen::prelude::*;

use crate::pending::{Task, task};
use crate::{Error, convert, json, to_json};

/// Columns collected for one scene, including references to tables declared later.
#[wasm_bindgen]
#[derive(Default)]
pub struct TableBatch(Vec<latkit::Table>);

#[wasm_bindgen]
impl TableBatch {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn write(
        &mut self,
        name: &str,
        base: &JsValue,
        names: Vec<String>,
        columns: Vec<JsValue>,
    ) -> Result<(), Error> {
        self.0.push(read_table(name, base, names, columns)?);
        Ok(())
    }
}

pub(crate) fn scene(text: &str, tables: Option<TableBatch>) -> Result<latkit::Scene, Error> {
    // A scene's paths start at the scene, as those of its failures do: `marks[2].color`.
    let scene = latkit::from_json(text)?;
    match tables {
        Some(batch) => Ok(latkit::web::with_tables(scene, batch.0)?),
        None => Ok(scene),
    }
}

/// The base holds the row count, explicit numeric ids, or a table body with ids and general fields.
fn read_table(name: &str, base: &JsValue, names: Vec<String>, columns: Vec<JsValue>) -> Result<latkit::Table, Error> {
    let mut table = if let Some(count) = base.as_f64() {
        latkit::Table::new(name, latkit::Ids::count(count as u32))
    } else if let Some(ids) = base.dyn_ref::<js_sys::Uint32Array>() {
        latkit::Table::new(name, ids.to_vec())
    } else if let Some(bytes) = base.dyn_ref::<js_sys::Uint8Array>() {
        latkit::web::read_table(&bytes.to_vec())?
    } else {
        return Err(latkit::Error::invalid("expected a row count, ids, or an encoded table").into());
    };
    for (name, column) in names.into_iter().zip(columns) {
        table = table.field(name, convert::numbers(&column)?);
    }
    Ok(table)
}

/// A dataset changed in place. Clones share it.
#[wasm_bindgen]
pub struct Data(pub(crate) latkit::Data);

#[wasm_bindgen]
impl Data {
    #[wasm_bindgen(constructor)]
    pub fn new(name: &str) -> Data {
        Data(latkit::Data::new(name))
    }

    /// Reads the dataset in `bytes`, named `name` if given. `bytes` hold latkit bytes, GeoJSON
    /// (parsed in a worker, and only with a `name`), or a JSON document whose file slices are
    /// fetched relative to `base`.
    pub fn read(bytes: Vec<u8>, name: Option<String>, base: String) -> Task {
        task(async move { Ok(Data(latkit::host::read(&latkit::host::Browser, &bytes, name.as_deref(), &base).await?)) })
    }

    #[wasm_bindgen(getter)]
    pub fn name(&self) -> String {
        self.0.name().to_string()
    }

    /// Applies the patch in `bytes`: every change, or none if any is invalid.
    pub fn apply(&self, bytes: &[u8]) -> Result<(), Error> {
        let applied = self.0.apply(latkit::Patch::from_bytes(bytes)?);
        latkit::web::keep_room();
        Ok(applied?)
    }

    /// Applies a single table replacement or update.
    pub fn write(
        &self,
        replace: bool,
        table: &str,
        base: &JsValue,
        names: Vec<String>,
        columns: Vec<JsValue>,
    ) -> Result<(), Error> {
        let rows = read_table(table, base, names, columns)?;
        let patch = latkit::Patch::new();
        let applied = self.0.apply(if replace { patch.replace(rows) } else { patch.set(rows) });
        latkit::web::keep_room();
        Ok(applied?)
    }

    /// The current version, taken in O(1) and sharing every page.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        Snapshot(self.0.snapshot())
    }

    /// Makes `snapshot`, a version of this dataset, the current version.
    pub fn restore(&self, snapshot: &Snapshot) -> Result<(), Error> {
        Ok(self.0.restore(&snapshot.0)?)
    }

    /// A source for views that follows the dataset's changes.
    pub fn source(&self) -> Source {
        Source(latkit::Source::from(&self.0))
    }
}

impl Data {
    fn version(&self) -> latkit::Snapshot {
        self.0.snapshot()
    }
}

/// One version of a dataset.
#[wasm_bindgen]
pub struct Snapshot(pub(crate) latkit::Snapshot);

#[wasm_bindgen]
impl Snapshot {
    #[wasm_bindgen(getter)]
    pub fn name(&self) -> String {
        self.0.name().to_string()
    }

    /// A source for views that draws this version unchanged.
    pub fn source(&self) -> Source {
        Source(latkit::Source::from(&self.0))
    }
}

impl Snapshot {
    fn version(&self) -> latkit::Snapshot {
        self.0.clone()
    }
}

/// Calls `write` with a file's path and bytes. A throw fails the write with an `io` error.
fn written(write: &js_sys::Function, path: &str, bytes: &[u8]) -> latkit::Result<()> {
    write
        .call2(&JsValue::NULL, &path.into(), &js_sys::Uint8Array::from(bytes))
        .map(drop)
        .map_err(|thrown| latkit::Error::Io(format!("writing {path} failed: {thrown:?}").into()))
}

/// Adds the read methods to each class that holds a dataset version.
macro_rules! reads {
    ($class:ident) => {
        #[wasm_bindgen]
        impl $class {
            /// The dataset's description, as JSON.
            pub fn describe(&self) -> String {
                to_json(&self.version().describe())
            }

            /// The value of `field` for the row `id` in `table`, at axis coordinate `at` if given,
            /// as JSON. `null` if missing.
            pub fn get(&self, table: &str, id: &JsValue, field: &str, at: Option<f64>) -> Result<String, Error> {
                Ok(to_json(&self.version().get(table, convert::id(id)?, field, at)))
            }

            /// The rows `query` (JSON) selects, as `{ table, ids, fields, total }`. Fields are in
            /// the forms a patch writes, and `total` counts the selected rows before paging.
            pub fn query(&self, query: &str) -> Result<JsValue, Error> {
                Ok(convert::query_result(&self.version().query(&json("query", query)?)?))
            }

            /// Each row's least and greatest value of a sampled field over equal spans of the axis,
            /// per `request` (JSON), as `{ at, least, greatest }`.
            pub fn envelope(&self, request: &str) -> Result<JsValue, Error> {
                let envelope = self.version().envelope(&json("request", request)?)?;
                Ok(convert::object(&[
                    ("at", js_sys::Float64Array::from(&envelope.at[..]).into()),
                    ("least", js_sys::Float32Array::from(&envelope.least[..]).into()),
                    ("greatest", js_sys::Float32Array::from(&envelope.greatest[..]).into()),
                ]))
            }

            /// The dataset as latkit bytes: the patch that recreates it.
            #[wasm_bindgen(js_name = toBytes)]
            pub fn to_bytes(&self) -> Vec<u8> {
                self.version().to_bytes()
            }
        }
    };
}

reads!(Data);
reads!(Snapshot);

/// A source a view draws a dataset from.
#[wasm_bindgen]
pub struct Source(pub(crate) latkit::Source);

#[wasm_bindgen]
impl Source {
    /// The URL of `file`, a path relative to the index at `index`, as span paths resolve.
    pub fn resolve(index: &str, file: &str) -> String {
        latkit::resource::resolve(index, file)
    }

    /// The tiles of a live recording, drawn as dataset `name`, opened from checkpoint `base` with
    /// `metadata` (see `Recording::open`). Archived spans are at `template`, resolved against `url`.
    pub fn live(
        name: &str,
        url: &str,
        template: String,
        base: &[u8],
        metadata: &str,
        fetch: Option<js_sys::Function>,
    ) -> Result<Source, Error> {
        let recording = latkit::Recording::open(base, metadata)?;
        let tiles = latkit::Tiles::live(name, url, recording, template);
        Ok(Source(
            match fetch {
                Some(f) => tiles.fetch(fetcher(f)),
                None => tiles,
            }
            .into(),
        ))
    }

    /// Appends batch `seq`, a patch in `bytes`, where no worker builds it.
    pub fn append(&self, seq: u64, bytes: &[u8], ends: Option<String>, terminal: Option<bool>) -> Result<bool, Error> {
        let tiles = self.tiles_ref()?;
        let patch = latkit::Patch::from_bytes(bytes)?;
        if let Some(ends) = ends {
            return Ok(tiles.append_published(
                seq,
                patch,
                &latkit::Recording::published_ends(&ends)?,
                terminal.unwrap_or(false),
            )?);
        }
        tiles.append(seq, patch)?;
        Ok(true)
    }

    /// Takes a batch the recording's worker appended (see `Recording::install`).
    pub fn install(&self, bytes: &[u8], ends: Option<String>, terminal: Option<bool>) -> Result<bool, Error> {
        let tiles = self.tiles_ref()?;
        if let Some(ends) = ends {
            return Ok(tiles.install_published(
                bytes,
                &latkit::Recording::published_ends(&ends)?,
                terminal.unwrap_or(false),
            )?);
        }
        tiles.install(bytes)?;
        Ok(true)
    }

    /// Releases the entries a publication archived: `ends` as JSON (see `Recording::publish`).
    pub fn publish(&self, seq: u64, ends: &str, terminal: bool) -> Result<(), Error> {
        Ok(self.tiles_ref()?.publish(seq, latkit::Recording::published_ends(ends)?, terminal)?)
    }

    /// The recording's checkpoint, or with `base`, the base of its archive.
    pub fn checkpoint(&self, base: bool) -> Result<Vec<u8>, Error> {
        let recording = self.tiles_ref()?.recording()?;
        Ok(if base { recording.base_bytes() } else { recording.snapshot().to_bytes() })
    }

    /// `{ archived, last }` as JSON: the ends of the entries complete spans hold, or with `terminal`,
    /// of all, and each field's last coordinate.
    pub fn progress(&self, terminal: bool) -> Result<String, Error> {
        let recording = self.tiles_ref()?.recording()?;
        Ok(format!(r#"{{"archived":{},"last":{}}}"#, recording.ends_json(terminal), to_json(&recording.last())))
    }

    /// Calls `write(path, bytes)` for each span to archive (see `Recording::write_spans`).
    pub fn spans(&self, terminal: bool, write: &js_sys::Function) -> Result<(), Error> {
        Ok(self.tiles_ref()?.recording()?.write_spans(terminal, |p, b| written(write, p, b))?)
    }

    /// The `frames.json` of the recording's archive (see `Recording::manifest`).
    pub fn manifest(&self, base: &str, template: &str) -> Result<String, Error> {
        Ok(self.tiles_ref()?.recording()?.manifest(base, template))
    }

    /// Tiles at `url`, drawn as dataset `name`. If given, `fetch(url, range)` fetches their files in
    /// place of the browser: `range` is `[start, end]` or undefined, and it returns a promise of a
    /// `Uint8Array`.
    pub fn tiles(name: &str, url: &str, fetch: Option<js_sys::Function>) -> Source {
        let tiles = latkit::Tiles::new(name, url);
        Source(latkit::Source::from(match fetch {
            Some(fetch) => tiles.fetch(fetcher(fetch)),
            None => tiles,
        }))
    }

    /// The same source, sharing what views fetched for it.
    #[must_use]
    pub fn copy(&self) -> Source {
        Source(self.0.clone())
    }

    /// Fetches the tiles' index again (see `Tiles::refresh`).
    pub fn refresh(&self) {
        if let latkit::Source::Tiles(tiles) = &self.0 {
            tiles.refresh();
        }
    }

    /// Resolves to what the tiles' source holds, read from its index, as a JSON description. Only
    /// tiles have a source to describe.
    pub fn describe(&self) -> Task {
        let source = self.0.clone();
        task(async move {
            let latkit::Source::Tiles(tiles) = &source else {
                return Err(latkit::Error::invalid("only tiles describe their source"));
            };
            Ok(JsValue::from_str(&to_json(&tiles.describe(&latkit::host::Browser).await?)))
        })
    }
}

impl Source {
    /// The tiles this source draws, or an error for a dataset.
    fn tiles_ref(&self) -> Result<&latkit::Tiles, Error> {
        match &self.0 {
            latkit::Source::Tiles(tiles) => Ok(tiles),
            _ => Err(latkit::Error::invalid("expected time tiles").into()),
        }
    }
}

thread_local! {
    /// The page's tile fetch functions, by id.
    static FETCHES: RefCell<HashMap<u32, js_sys::Function>> = RefCell::new(HashMap::new());
}

/// A page's tile fetch function, kept in [`FETCHES`] while any tiles hold it. A tile fetch must be
/// `Send`, so this holds only the id.
struct PageFetch(u32);

impl PageFetch {
    fn new(fetch: js_sys::Function) -> PageFetch {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        FETCHES.with(|all| all.borrow_mut().insert(id, fetch));
        PageFetch(id)
    }

    /// Calls the function for `url` and `range`, and resolves to the bytes it returns. A rejection
    /// with an `AbortError`, as when the page aborts its fetch, cancels it rather than failing it.
    async fn call(&self, url: &str, range: Option<Range<u64>>) -> latkit::Result<Vec<u8>> {
        let failed = |error: &JsValue| {
            let name = js_sys::Reflect::get(error, &"name".into()).ok().and_then(|n| n.as_string());
            if name.as_deref() == Some("AbortError") {
                return latkit::Error::Cancelled;
            }
            let message = js_sys::Reflect::get(error, &"message".into()).ok().and_then(|m| m.as_string());
            let message = message.or_else(|| error.as_string()).unwrap_or_default();
            latkit::Error::Io(format!("{url} could not be fetched: {message}").into())
        };
        // Cloned out, so the function runs with no borrow held and may create tiles of its own.
        let Some(fetch) = FETCHES.with(|all| all.borrow().get(&self.0).cloned()) else {
            return Err(latkit::Error::Io(format!("{url} could not be fetched: its fetch was released").into()));
        };
        let range = range.map_or(JsValue::UNDEFINED, |r| {
            js_sys::Array::of2(&(r.start as f64).into(), &(r.end as f64).into()).into()
        });
        let promise = fetch.call2(&JsValue::NULL, &url.into(), &range).map_err(|error| failed(&error))?;
        let bytes = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::resolve(&promise)).await;
        bytes.map(|b| js_sys::Uint8Array::new(&b).to_vec()).map_err(|error| failed(&error))
    }
}

impl Drop for PageFetch {
    fn drop(&mut self) {
        FETCHES.with(|all| all.borrow_mut().remove(&self.0));
    }
}

/// A tile fetch that calls the page's `fetch`. The function stays registered while any tiles hold
/// the closure.
fn fetcher(fetch: js_sys::Function) -> impl Fn(&latkit::host::Request) -> latkit::Pending<Vec<u8>> + Send + Sync {
    let fetch = Arc::new(PageFetch::new(fetch));
    move |request| {
        let (pending, resolver) = latkit::Pending::new();
        let (fetch, url, range) = (fetch.clone(), request.url.clone(), request.range.clone());
        // The page's function runs in a microtask, after the frame that asked, so it may call latkit.
        wasm_bindgen_futures::spawn_local(async move { resolver.resolve(fetch.call(&url, range).await) });
        pending
    }
}

/// Reads the patch in `bytes`, as latkit bytes or JSON, and returns it as latkit bytes. File slices
/// are fetched relative to `base`.
#[wasm_bindgen(js_name = readPatch)]
pub fn read_patch(bytes: Vec<u8>, base: String) -> Task {
    task(async move {
        let reading = latkit::Reading { base: &base, host: Some(&latkit::host::Browser), name: None };
        let patch = latkit::Patch::read(&bytes, reading).await?;
        Ok(js_sys::Uint8Array::from(&patch.to_bytes()[..]))
    })
}
