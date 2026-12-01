use std::borrow::Cow;
use std::fmt;

use crate::Name;

/// Everything that can go wrong in latkit.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// An input is invalid. `path` names the invalid part, such as `marks[2].color`.
    #[error("{path}: {reason}")]
    Invalid {
        /// Location of the problem in the input.
        path: Path,
        /// Why that part is invalid.
        reason: Cow<'static, str>,
    },
    /// The platform or device does not support the request.
    #[error("unsupported: {0}")]
    Unsupported(Cow<'static, str>),
    /// A budget or device limit would be exceeded.
    #[error("over limit: {0}")]
    Limit(Cow<'static, str>),
    /// Reading or writing external bytes failed, such as a fetch, file, worker, or encoder.
    #[error("io: {0}")]
    Io(Cow<'static, str>),
    /// The operation did not complete before its deadline.
    #[error("operation timed out")]
    Timeout,
    /// The GPU device was lost. Create a new `Gpu` and [move](crate::View::move_to) the views to it.
    #[error("GPU device lost")]
    DeviceLost,
    /// The owner of pending work was dropped before the work finished.
    #[error("operation cancelled")]
    Cancelled,
}

/// A `Result` whose error is [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    /// Every kind's [`code`](Error::code).
    const CODES: [&'static str; 7] = ["invalid", "unsupported", "limit", "io", "device-lost", "cancelled", "timeout"];

    /// An [`Error::Invalid`] at the root of the input.
    pub fn invalid(reason: impl Into<Cow<'static, str>>) -> Error {
        Error::Invalid { path: Path::default(), reason: reason.into() }
    }

    /// A short, stable name for the kind of error: `invalid`, `unsupported`, `limit`, `io`,
    /// `device-lost`, `cancelled`, or `timeout`.
    pub fn code(&self) -> &'static str {
        match self {
            Error::Invalid { .. } => "invalid",
            Error::Unsupported(_) => "unsupported",
            Error::Limit(_) => "limit",
            Error::Io(_) => "io",
            Error::DeviceLost => "device-lost",
            Error::Cancelled => "cancelled",
            Error::Timeout => "timeout",
        }
    }

    /// Why it failed, without the path of an invalid input or the name of its kind: what its
    /// message says after them. It reads well beside the input the path names.
    ///
    /// ```
    /// let error = latkit::Error::invalid("not a number").at("color").at(2).at("marks");
    /// assert_eq!(error.to_string(), "marks[2].color: not a number");
    /// assert_eq!(error.reason(), "not a number");
    /// ```
    pub fn reason(&self) -> Cow<'_, str> {
        match self {
            Error::Invalid { reason, .. } => Cow::Borrowed(reason),
            Error::Unsupported(message) | Error::Limit(message) | Error::Io(message) => Cow::Borrowed(message),
            Error::Timeout | Error::DeviceLost | Error::Cancelled => Cow::Owned(self.to_string()),
        }
    }

    /// Prefixes the path of an [`Error::Invalid`] with `step`. Returns other errors unchanged.
    #[must_use]
    #[cold]
    #[inline(never)]
    pub fn at(self, step: impl Into<Step>) -> Error {
        match self {
            Error::Invalid { mut path, reason } => {
                path.0.insert(0, step.into());
                Error::Invalid { path, reason }
            }
            other => other,
        }
    }

    /// This error, of the same kind, with `source` named as where it happened. `source` becomes the
    /// first step of an invalid input's path, or the start of another error's message.
    #[cfg(feature = "gpu")]
    #[must_use]
    pub(crate) fn within(self, source: &str) -> Error {
        let named = |message: Cow<'static, str>| Cow::Owned(format!("{source}: {message}"));
        match self {
            Error::Invalid { .. } => self.at(source),
            Error::Unsupported(message) => Error::Unsupported(named(message)),
            Error::Limit(message) => Error::Limit(named(message)),
            Error::Io(message) => Error::Io(named(message)),
            other => other,
        }
    }
}

/// An error as bytes, for one that crosses from where a job ran. It reads back as the same error.
#[cfg(feature = "gpu")]
impl Error {
    /// Writes the error to `out`: its kind, as its place among the codes, then what the kind holds.
    pub(crate) fn write(&self, out: &mut crate::wire::Out) {
        let kind = Error::CODES.iter().position(|code| *code == self.code()).expect("every kind has a code");
        out.u8(kind as u8);
        match self {
            Error::Invalid { path, reason } => {
                out.len(path.0.len());
                for step in &path.0 {
                    match step {
                        Step::Name(name) => {
                            out.u8(0);
                            out.str(name);
                        }
                        Step::Index(index) => {
                            out.u8(1);
                            out.u64(*index as u64);
                        }
                    }
                }
                out.str(reason);
            }
            Error::Unsupported(message) | Error::Limit(message) | Error::Io(message) => out.str(message),
            Error::Timeout | Error::DeviceLost | Error::Cancelled => {}
        }
    }

    /// Reads an error [`write`](Error::write) wrote. `None` if the bytes are not one.
    pub(crate) fn read(input: &mut crate::wire::In<'_>) -> Option<Error> {
        let message = |input: &mut crate::wire::In<'_>| Some(Cow::Owned(input.str()?.to_owned()));
        Some(match *Error::CODES.get(usize::from(input.u8()?))? {
            "invalid" => {
                let steps = (0..input.u32()?).map(|_| match input.u8()? {
                    0 => Some(Step::Name(input.str()?.into())),
                    1 => Some(Step::Index(usize::try_from(input.u64()?).ok()?)),
                    _ => None,
                });
                Error::Invalid { path: Path(steps.collect::<Option<_>>()?), reason: message(input)? }
            }
            "unsupported" => Error::Unsupported(message(input)?),
            "limit" => Error::Limit(message(input)?),
            "io" => Error::Io(message(input)?),
            "device-lost" => Error::DeviceLost,
            "cancelled" => Error::Cancelled,
            _ => Error::Timeout,
        })
    }
}

/// Serializes as `{ code, message, reason, path?, steps? }`, the shape of the npm package's
/// `LatkitError`. The command line, a view's failures, and a thrown error all report this one form.
impl serde::Serialize for Error {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("code", self.code())?;
        map.serialize_entry("message", &self.to_string())?;
        map.serialize_entry("reason", &self.reason())?;
        if let Error::Invalid { path, .. } = self {
            map.serialize_entry("path", &path.to_string())?;
            map.serialize_entry("steps", path)?;
        }
        map.end()
    }
}

/// Serializes as its steps, each a name or an index: `["marks", 2, "color"]`.
impl serde::Serialize for Path {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(&self.0)
    }
}

impl serde::Serialize for Step {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Step::Name(name) => serializer.serialize_str(name),
            Step::Index(index) => serializer.serialize_u64(*index as u64),
        }
    }
}

/// Schema of the serialized error, named `Failure`.
impl schemars::JsonSchema for Error {
    fn schema_name() -> Cow<'static, str> {
        "Failure".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "A failure as JSON, in the same form as the npm package's `LatkitError`.",
            "type": "object",
            "properties": {
                "code": {
                    "description": "The kind of failure. See `LatkitError.code`.",
                    "enum": Error::CODES,
                },
                "message": {
                    "description": "A description of what failed, starting with the path of an invalid input.",
                    "type": "string",
                },
                "reason": {
                    "description": "Why it failed, without the path or the kind of failure: what to show beside the input at `path`.",
                    "type": "string",
                },
                "path": {
                    "description": "For `invalid` failures, the path of the invalid input, such as `marks[2].color`.",
                    "type": "string",
                },
                "steps": {
                    "description": "For `invalid` failures, the path as its steps, each a name or an index into a list, such as `[\"marks\", 2, \"color\"]`.",
                    "type": "array",
                    "items": { "anyOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] },
                },
            },
            "required": ["code", "message", "reason"],
        })
    }
}

/// Where in an input an [`Error::Invalid`] occurred.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Path(pub Vec<Step>);

/// One step of a [`Path`]: a named part or a list index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// A named part, such as a table, field, or option.
    Name(Name),
    /// An index into a list.
    Index(usize),
}

impl From<&str> for Step {
    fn from(name: &str) -> Step {
        Step::Name(name.into())
    }
}

impl From<&Name> for Step {
    fn from(name: &Name) -> Step {
        Step::Name(name.clone())
    }
}

impl From<Name> for Step {
    fn from(name: Name) -> Step {
        Step::Name(name)
    }
}

impl From<usize> for Step {
    fn from(index: usize) -> Step {
        Step::Index(index)
    }
}

impl fmt::Display for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return f.write_str("input");
        }
        for (i, step) in self.0.iter().enumerate() {
            match step {
                Step::Name(name) if i == 0 => write!(f, "{name}")?,
                Step::Name(name) => write!(f, ".{name}")?,
                Step::Index(index) => write!(f, "[{index}]")?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_read_like_access_expressions() {
        let error = Error::invalid("not a number").at("color").at(2).at("marks");
        assert_eq!(error.to_string(), "marks[2].color: not a number");
    }

    #[test]
    fn a_failure_serializes_its_reason_and_the_steps_of_its_path() {
        let error = Error::invalid("not a number").at("color").at(2).at("marks");
        let json = serde_json::json!({
            "code": "invalid",
            "message": "marks[2].color: not a number",
            "reason": "not a number",
            "path": "marks[2].color",
            "steps": ["marks", 2, "color"],
        });
        assert_eq!(serde_json::to_value(&error).unwrap(), json);
        let io = serde_json::to_value(Error::Io("the file ended early".into())).unwrap();
        let json = serde_json::json!({ "code": "io", "message": "io: the file ended early", "reason": "the file ended early" });
        assert_eq!(io, json);
        assert_eq!(Error::Timeout.reason(), "operation timed out");
    }

    #[test]
    fn only_invalid_errors_take_steps() {
        assert_eq!(Error::DeviceLost.at("marks"), Error::DeviceLost);
    }

    #[test]
    fn the_schema_lists_every_code() {
        let every = [
            Error::invalid(""),
            Error::Unsupported("".into()),
            Error::Limit("".into()),
            Error::Io("".into()),
            Error::DeviceLost,
            Error::Cancelled,
            Error::Timeout,
        ];
        assert_eq!(every.map(|e| e.code()), Error::CODES);
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn an_error_written_as_bytes_reads_back_the_same() {
        let every = [
            Error::invalid("not a number").at("color").at(2).at("marks"),
            Error::invalid("not GeoJSON"),
            Error::Unsupported("no such encoder".into()),
            Error::Limit("too many rows".into()),
            Error::Io("the file ended early".into()),
            Error::DeviceLost,
            Error::Cancelled,
            Error::Timeout,
        ];
        for error in every {
            let mut out = crate::wire::Out::default();
            error.write(&mut out);
            assert_eq!(Error::read(&mut crate::wire::In::new(&out.0)), Some(error));
        }
        assert_eq!(Error::read(&mut crate::wire::In::new(&[0, 9])), None, "bytes that end early");
        assert_eq!(Error::read(&mut crate::wire::In::new(&[200])), None, "no such kind");
    }
}
