//! Geography: GeoJSON and vector tiles read as data, polygon triangulation, lines given extra
//! points so they follow the globe, and Web Mercator.

#[cfg(feature = "gpu")]
mod earcut;
mod geojson;
#[cfg(feature = "gpu")]
pub(crate) mod mercator;
#[cfg(feature = "gpu")]
pub(crate) mod mvt;
#[cfg(feature = "gpu")]
pub(crate) mod pmtiles;
#[cfg(feature = "gpu")]
pub(crate) mod shapes;
#[cfg(feature = "gpu")]
pub(crate) mod tiles;

use std::borrow::Cow;
use std::io::Read;

pub(crate) use geojson::geojson;
#[cfg(feature = "gpu")]
pub(crate) use geojson::geojson_patch;

use crate::{Error, Result};

/// Twice the signed area of closed `ring`: positive when it turns from +x toward +y.
#[cfg(feature = "gpu")]
fn ring_area(ring: &[[f64; 2]]) -> f64 {
    let Some(&last) = ring.last() else { return 0.0 };
    let mut sum = 0.0;
    let mut a = last;
    for &b in ring {
        sum += (a[0] - b[0]) * (b[1] + a[1]);
        a = b;
    }
    sum
}

/// Whether a ray from `p` toward +x crosses the edge from `a` to `b`. A point is inside a closed
/// ring when the ray crosses an odd number of its edges.
#[cfg(feature = "gpu")]
fn crosses(a: [f64; 2], b: [f64; 2], p: [f64; 2]) -> bool {
    (a[1] > p[1]) != (b[1] > p[1]) && p[0] < a[0] + (p[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1])
}

/// Decompresses `bytes` if they start with the gzip magic number, else returns them unchanged.
/// Errors if the gzip stream is corrupt.
pub(crate) fn gunzipped(bytes: &[u8]) -> Result<Cow<'_, [u8]>> {
    if !bytes.starts_with(&[0x1f, 0x8b]) {
        return Ok(Cow::Borrowed(bytes));
    }
    let mut out = Vec::with_capacity(bytes.len() * 4);
    flate2::read::MultiGzDecoder::new(bytes)
        .read_to_end(&mut out)
        .map_err(|e| Error::invalid(format!("the gzip-compressed bytes are corrupt: {e}")))?;
    Ok(Cow::Owned(out))
}
