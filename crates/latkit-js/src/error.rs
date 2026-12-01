//! latkit errors thrown as JavaScript `Error`s, with latkit's message, a `code` (`invalid`,
//! `unsupported`, `limit`, `io`, `device-lost`, `cancelled`, or `timeout`), the `reason` alone,
//! and, for invalid input, the `path` to the invalid part and its `steps`. These are the fields a
//! failure serializes, so an error thrown and one listed in a view's failures read the same.

use js_sys::Reflect;
use wasm_bindgen::JsValue;

/// A latkit error, thrown as a JavaScript `Error`.
pub struct Error(JsValue);

impl From<latkit::Error> for Error {
    fn from(error: latkit::Error) -> Error {
        let thrown = js_sys::Error::new(&error.to_string());
        let _ = Reflect::set(&thrown, &"code".into(), &error.code().into());
        let _ = Reflect::set(&thrown, &"reason".into(), &JsValue::from_str(&error.reason()));
        if let latkit::Error::Invalid { path, .. } = &error {
            let steps: js_sys::Array = (path.0.iter())
                .map(|step| match step {
                    latkit::Step::Name(name) => JsValue::from_str(name),
                    latkit::Step::Index(index) => JsValue::from_f64(*index as f64),
                })
                .collect();
            let _ = Reflect::set(&thrown, &"path".into(), &path.to_string().into());
            let _ = Reflect::set(&thrown, &"steps".into(), &steps);
        }
        Error(thrown.into())
    }
}

impl From<Error> for JsValue {
    fn from(error: Error) -> JsValue {
        error.0
    }
}
