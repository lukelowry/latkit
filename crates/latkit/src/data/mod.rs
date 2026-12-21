//! Datasets: named tables of immutable, paged columns. Only patches change a dataset, and each
//! version is a snapshot.

mod bits;
mod buffer;
mod bytes;
mod column;
mod describe;
mod forms;
mod frames;
mod geometry;
mod ids;
mod json;
mod live;
mod name;
mod ordered;
mod patch;
mod query;
mod samples;
mod snapshot;
mod source;
mod table;
mod text;
mod values;

pub use bytes::DecodeLimits;
#[cfg(all(feature = "web", target_arch = "wasm32"))]
pub use bytes::read_table;
pub use describe::{Description, Envelope, EnvelopeRequest, FieldDescription, TableDescription};
#[cfg(feature = "gpu")]
pub(crate) use forms::LocalTable;
#[cfg(test)]
pub(crate) use frames::Anchor;
pub use ids::Ids;
pub use json::{Patches, Reading};
pub use live::{
    Appended, Archive, LiveCheckpoint, LiveCoverage, LiveField, LiveIndex, LiveTaker, Recording, RecordingAnswer,
    RecordingCommand, RecordingHead, RecordingReply, RecordingSession,
};
pub use name::{Id, Name, Row, Rows};
#[cfg(feature = "gpu")]
pub(crate) use name::{Keyed, Named};
pub use patch::{FrameRun, Patch};
pub use query::{Order, Query, QueryResult};
pub use samples::BucketInfo;
pub use snapshot::Snapshot;
pub use source::Data;
#[cfg(feature = "gpu")]
pub use source::Source;
pub use table::{Columns, Table};
pub use values::{Kind, Value, Values};

pub(crate) use {
    geometry::Geometry,
    samples::{SamplePoint, Samples},
    table::{Field, Reference},
};

#[cfg(all(test, feature = "gpu"))]
pub(crate) use column::Writes;
// Data internals the GPU side uses.
#[cfg(feature = "gpu")]
pub(crate) use {
    buffer::Buffer,
    bytes::{read_values, values_bytes, write_values},
    column::{Column, PAGE_ROWS, Page, Runs},
    frames::{FieldIndex, FrameSchema, Levels, Listed, Manifest},
    geometry::GeometryBuilder,
    ids::RowIds,
    json::{geojson, geojson_name, read_own},
    name::{PageId, Version},
    patch::Op,
    samples::{
        FRAME_PAGE_WORDS, FramePage, Log, MAX_LEVEL, NO_EXTENT, Run, TraceAxis, bucket_frames, coordinates, detail,
        join, sides, widen,
    },
    table::{Inverse, UNWIRED},
    values::Array,
};

#[cfg(test)]
mod tests;
