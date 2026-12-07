//! Time tiles: a dataset written as files, from which a view fetches the history of sampled fields
//! in spans, on demand. A span at level `k` holds `chunk` entries of that level. The entries are
//! frames at level 0 and buckets of `8^k` frames above it. One span covers the same frames as eight
//! spans of the level below, as one map tile covers four tiles one zoom level in. While a span
//! loads, the view draws the nearest coarser span that has arrived.
//!
//! | File          | Contents                                                                     |
//! | ------------- | ---------------------------------------------------------------------------- |
//! | `frames.json` | the manifest: `data`, `url`, and `frames`, which lists each sampled field's  |
//! |               | `table`, `field`, `chunk`, `levels` (highest level stored), and `frames`     |
//! |               | (`[first, end]`)                                                             |
//! | `base.latk`   | the dataset with each sampled field's frame range but none of its entries    |
//! | spans         | at `url`, with `{field}` the field's index in `frames`: a patch with one     |
//! |               | `frames` change per run of the span's entries                                |

use std::ops::Range;

use super::name::Name;
use super::patch::{Op, Patch};
use super::samples::{LEVELS, NO_EXTENT, Run, Samples, bucket_frames, widen};
use super::snapshot::Snapshot;
use super::table::Field;
use crate::{Error, Result};

/// The manifest's file name.
pub(crate) const MANIFEST: &str = "frames.json";
/// The file name of the dataset without its sampled fields' entries.
const BASE: &str = "base.latk";
/// The path template of each span, relative to the manifest.
const URL: &str = "{field}/{level}/{index}.latk";

/// A sampled field listed in a manifest: its table and name, the entries per span (`chunk`), its
/// highest stored level, and the frames it covers, written `[first, end]`.
#[derive(Clone, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Listed {
    pub(crate) table: Name,
    pub(crate) field: Name,
    pub(crate) chunk: u32,
    pub(crate) levels: u32,
    #[serde(with = "range")]
    pub(crate) frames: Range<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) index: Option<std::sync::Arc<FieldIndex>>,
}

/// Exact whole-field bounds and a bounded directory into the existing pages of timestamps.
/// Anchor i is the first coordinate of raw tile i * stride. Doubling the stride keeps the
/// directory bounded for recordings of any duration. The tile pyramid resolves the interval.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct FieldIndex {
    pub(crate) domain: Option<[f32; 2]>,
    pub(crate) stride: u64,
    #[serde(deserialize_with = "coordinates::anchors")]
    pub(crate) anchors: Vec<f64>,
    #[serde(default, deserialize_with = "coordinates::last")]
    pub(crate) last: Option<f64>,
}

/// A recording compares its JSON coordinates with binary frame times. Read the original number
/// with the platform's decimal parser so that it rounds back to the binary value written.
pub(super) mod coordinates {
    use serde::{Deserialize, Deserializer, de::Error};
    use serde_json::value::RawValue;

    struct Coordinate(f64);

    impl<'de> Deserialize<'de> for Coordinate {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            let raw = <&RawValue>::deserialize(d)?;
            #[cfg(all(target_arch = "wasm32", feature = "web"))]
            let at = js_sys::parse_float(raw.get());
            #[cfg(not(all(target_arch = "wasm32", feature = "web")))]
            let at = raw.get().parse::<f64>().map_err(D::Error::custom)?;
            if at.is_finite() { Ok(Self(at)) } else { Err(D::Error::custom("expected a finite coordinate")) }
        }
    }

    pub(super) fn anchors<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<f64>, D::Error> {
        Ok(Vec::<Coordinate>::deserialize(d)?.into_iter().map(|c| c.0).collect())
    }

    pub(super) fn last<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
        Ok(Option::<Coordinate>::deserialize(d)?.map(|c| c.0))
    }

    pub(in crate::data) fn last_per_field<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Option<f64>>, D::Error> {
        Ok(Vec::<Option<Coordinate>>::deserialize(d)?.into_iter().map(|at| at.map(|c| c.0)).collect())
    }
}

impl FieldIndex {
    const CAP: usize = 128;

    pub(super) fn empty() -> Self {
        Self { domain: None, stride: 1, anchors: Vec::new(), last: None }
    }

    /// Extend an index of a contiguous recording with the newly accepted frames.
    pub(super) fn extend(&mut self, samples: &Samples, first: u64, chunk: u32) -> Option<()> {
        let end = samples.end();
        if first == end {
            return Some(());
        }
        let chunk = u64::from(chunk);
        let tiles = end.div_ceil(chunk);
        while tiles.div_ceil(self.stride) > Self::CAP as u64 {
            let mut take = true;
            self.anchors.retain(|_| {
                let kept = take;
                take = !take;
                kept
            });
            self.stride *= 2;
        }
        while (self.anchors.len() as u64) < tiles.div_ceil(self.stride) {
            let at = self.anchors.len() as u64 * self.stride * chunk;
            self.anchors.push(samples.at(at)?);
        }
        self.last = Some(samples.at(end - 1)?);
        self.widen(samples.value_extent(&Run { level: 0, entries: first..end }))
    }

    /// Widens the field's bounds by `extent`, the bounds of entries added. `None` for bounds
    /// that are not finite.
    fn widen(&mut self, extent: [f32; 2]) -> Option<()> {
        if extent != NO_EXTENT {
            if !extent.iter().all(|n| n.is_finite()) {
                return None;
            }
            self.domain = Some(self.domain.map_or(extent, |prior| widen(prior, extent)));
        }
        Some(())
    }

    /// The index of a field that joins a recording holding the end of its history: each level's
    /// entries from a span boundary on. Its anchors come from the entries that begin at their
    /// frames, at the least stride whose anchors are all held, and its bounds from every entry
    /// held, which between them cover every frame. `None` when no entry begins at the first frame.
    pub(super) fn joined(samples: &Samples, chunk: u32) -> Option<Self> {
        let (end, chunk) = (samples.end(), u64::from(chunk));
        let tiles = end.div_ceil(chunk);
        let first = |frame: u64| {
            let levels = (0..=LEVELS).filter(|&level| frame.is_multiple_of(bucket_frames(level)));
            levels.into_iter().find_map(|level| samples.coordinate(level, frame / bucket_frames(level), 0))
        };
        let mut index = Self::empty();
        index.stride = tiles.div_ceil(Self::CAP as u64).max(1).next_power_of_two();
        index.anchors = loop {
            let anchors = (0..tiles.div_ceil(index.stride)).map(|i| first(i * index.stride * chunk));
            match anchors.collect::<Option<Vec<f64>>>() {
                Some(anchors) => break anchors,
                None if index.stride < tiles => index.stride *= 2,
                None => return None,
            }
        };
        index.last = end.checked_sub(1).and_then(|frame| samples.at(frame));
        for run in samples.runs() {
            index.widen(samples.value_extent(&run))?;
        }
        Some(index)
    }

    pub(super) fn build(samples: &Samples, chunk: u32) -> Option<Self> {
        if samples.start() != 0
            || (samples.end() > 0 && !samples.contains_run(&Run { level: 0, entries: 0..samples.end() }))
        {
            return None;
        }
        let mut index = Self::empty();
        index.extend(samples, 0, chunk)?;
        Some(index)
    }

    pub(super) fn valid(&self, frames: &Range<u64>, chunk: u32) -> bool {
        let tiles = frames.end.div_ceil(u64::from(chunk));
        frames.start == 0
            && self.stride.is_power_of_two()
            && self.anchors.len() <= Self::CAP
            && tiles.div_ceil(self.stride) == self.anchors.len() as u64
            && self.anchors.iter().all(|t| t.is_finite())
            && self.anchors.windows(2).all(|w| w[0] <= w[1])
            && match (self.last, self.anchors.last()) {
                (None, None) => true,
                (Some(last), Some(&anchor)) => last.is_finite() && last >= anchor,
                _ => false,
            }
            && self.domain.is_none_or(|[lo, hi]| lo.is_finite() && hi.is_finite() && lo <= hi)
    }
}

/// The contents of `frames.json`: the path of the base dataset (`data`), the span path template
/// (`url`), and the listed fields.
#[derive(Clone, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Manifest {
    pub(crate) data: String,
    pub(crate) url: String,
    #[serde(rename = "frames")]
    pub(crate) fields: Vec<Listed>,
}

/// Serializes frames `first..end` as `[first, end]`.
mod range {
    use std::ops::Range;

    use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

    pub(super) fn serialize<S: Serializer>(frames: &Range<u64>, s: S) -> Result<S::Ok, S::Error> {
        [frames.start, frames.end].serialize(s)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Range<u64>, D::Error> {
        match <[u64; 2]>::deserialize(d)? {
            [first, end] if first <= end => Ok(first..end),
            _ => Err(de::Error::custom("frames must be [first, end] with first at most end")),
        }
    }
}

impl Manifest {
    /// Parses a manifest. Returns `None` when `bytes` are not a JSON object with a `frames` list,
    /// so other tile formats can be tried. Returns an error when they are such an object but it is
    /// invalid.
    pub(crate) fn from_bytes(bytes: &[u8]) -> Option<Result<Manifest>> {
        /// The key every manifest has, used to recognize one.
        #[derive(serde::Deserialize)]
        struct Listing {
            #[serde(rename = "frames")]
            _frames: Vec<serde::de::IgnoredAny>,
        }
        crate::json::from_bytes::<Listing>(bytes).ok()?;
        let manifest = crate::json::from_bytes::<Manifest>(bytes).and_then(|m| {
            // Without these, different spans would share a URL, and draw each other's entries.
            let names = |part: &str| m.url.contains(part);
            if !(names("{level}") && names("{index}")) || (m.fields.len() > 1 && !names("{field}")) {
                return Err(Error::invalid(
                    "the span template must name {level} and {index}, and {field} when several fields are listed",
                )
                .at("url"));
            }
            for (i, field) in m.fields.iter().enumerate() {
                if !chunks(field.chunk) {
                    return Err(Error::invalid("a span must hold a multiple of 8 entries, from 8 to 2^20")
                        .at("chunk")
                        .at(i)
                        .at("frames"));
                }
                if field.index.as_ref().is_some_and(|index| !index.valid(&field.frames, field.chunk)) {
                    return Err(Error::invalid("invalid recording field index").at(i).at("frames"));
                }
                if field.levels > super::samples::MAX_LEVEL {
                    return Err(Error::invalid("sample levels must be from 0 to 21").at("levels").at(i).at("frames"));
                }
            }
            Ok(m)
        });
        Some(manifest.map_err(|e| e.at(MANIFEST)))
    }

    /// The path of span `index` at `level` of the field at index `field` in the manifest, from
    /// template `url`.
    pub(crate) fn span(url: &str, field: usize, level: u32, index: u64) -> String {
        url.replace("{field}", &field.to_string())
            .replace("{level}", &level.to_string())
            .replace("{index}", &index.to_string())
    }
}

/// Whether `chunk` is a valid number of entries per span. It must be from 8 to 2^20 and a multiple
/// of 8, so a bucket one level up never straddles two spans.
pub(super) fn chunks(chunk: u32) -> bool {
    (8..=1 << 20).contains(&chunk) && chunk.is_multiple_of(8)
}

impl Snapshot {
    /// Writes the dataset as time tiles, passing each file's path and bytes to `write`:
    ///
    /// - `frames.json`, the manifest.
    /// - `base.latk`, the dataset with each sampled field's frame range but none of its entries.
    /// - `{field}/{level}/{index}.latk`, a patch for each span of `chunk` entries, for every level
    ///   of every sampled field that has entries there.
    ///
    /// A view given the manifest as [`Tiles`](crate::Tiles) fetches the spans its lines draw, at
    /// the level of detail the plot window needs. It also fetches the frames around the coordinate
    /// it shows. Until a span arrives, the view draws the coarser span above it.
    ///
    /// The manifest is written last, so a reader that finds it finds every file it names. Returns
    /// an error if
    /// `chunk` is not a multiple of 8 from 8 to 2^20, or if `write` fails.
    pub fn to_tiles(&self, chunk: u32, mut write: impl FnMut(&str, &[u8]) -> Result<()>) -> Result<()> {
        if !chunks(chunk) {
            return Err(Error::invalid("a span must hold a multiple of 8 entries, from 8 to 2^20").at("chunk"));
        }
        let entries_per_span = u64::from(chunk);
        let mut base = self.clone();
        let mut fields = Vec::new();
        for table in self.tables() {
            for (name, field) in &table.fields {
                let Field::Sampled(samples, _) = field else { continue };
                let place = fields.len();
                fields.push(Listed {
                    table: table.name.clone(),
                    field: name.clone(),
                    chunk,
                    levels: samples.levels(),
                    frames: samples.start()..samples.end(),
                    index: FieldIndex::build(samples, chunk).map(Into::into),
                });
                // Runs come level by level in entry order, so a span is complete once the next one
                // begins.
                let mut span: Option<((u32, u64), Vec<Run>)> = None;
                let mut emit = |(level, index), runs| {
                    let bytes = span_bytes(self.name(), &table.name, name, samples, table.len(), runs);
                    write(&Manifest::span(URL, place, level, index), &bytes)
                };
                for run in samples.runs() {
                    for index in run.entries.start / entries_per_span..run.entries.end.div_ceil(entries_per_span) {
                        let entries = run.entries.start.max(index * entries_per_span)
                            ..run.entries.end.min((index + 1).saturating_mul(entries_per_span));
                        let part = Run { level: run.level, entries };
                        if span.as_ref().is_some_and(|(key, _)| *key != (part.level, index))
                            && let Some((key, runs)) = span.take()
                        {
                            emit(key, runs)?;
                        }
                        span.get_or_insert_with(|| ((part.level, index), Vec::new())).1.push(part);
                    }
                }
                if let Some((key, runs)) = span {
                    emit(key, runs)?;
                }
            }
        }
        // The manifest comes last, so a reader that finds it finds every file it names.
        for listed in &fields {
            base.sampled(&listed.table, &listed.field, |samples| {
                *samples = Samples::over(listed.frames.clone());
                true
            });
        }
        write(BASE, &base.to_bytes())?;
        let manifest = Manifest { data: BASE.to_owned(), url: URL.to_owned(), fields };
        write(MANIFEST, serde_json::to_string_pretty(&manifest).expect("JSON").as_bytes())
    }
}

/// The bytes of span `run` of field `field` of `table` in a recording named `name`: a patch of one
/// `frames` change holding every row, as [`Snapshot::to_tiles`] writes it.
pub(super) fn span_bytes(
    name: &Name,
    table: &Name,
    field: &Name,
    samples: &Samples,
    rows: usize,
    runs: impl IntoIterator<Item = Run>,
) -> Vec<u8> {
    let mut patch = Patch::to(name.clone());
    for run in runs {
        let (at, values) = samples.read_all(&run, rows);
        patch.ops.push(Op::frames(table.clone(), field.clone(), run.level, run.entries.start, at, values));
    }
    patch.to_bytes()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::{Data, Ids, Table};

    #[test]
    fn a_history_writes_as_spans_listed_in_a_manifest() {
        let grid = Data::new("grid");
        grid.apply(
            Patch::new().axis("time", "s").replace(Table::new("Bus", Ids::count(2)).field("kv", vec![1.0, 2.0])),
        )
        .expect("rows");
        let at: Vec<f64> = (0..100).map(f64::from).collect();
        let values: Vec<f64> = (0..200).map(|v| f64::from(v % 7)).collect();
        grid.apply(Patch::new().append("Bus", &at, [("vm", values)])).expect("frames");
        let data = grid.snapshot();
        let mut files = BTreeMap::new();
        data.to_tiles(16, |path, bytes| {
            files.insert(path.to_owned(), bytes.to_vec());
            Ok(())
        })
        .expect("tiles");
        let manifest = Manifest::from_bytes(&files[MANIFEST]).expect("a manifest").expect("valid");
        let [listed] = &manifest.fields[..] else { panic!("one indexed field") };
        assert_eq!((&*listed.table, &*listed.field, listed.levels, &listed.frames), ("Bus", "vm", 2, &(0..100)));
        let index = listed.index.as_ref().unwrap();
        assert_eq!(index.domain, Some([0., 6.]));
        assert_eq!(index.anchors, [0., 16., 32., 48., 64., 80., 96.]);
        // 100 frames: 7 spans of 16 at level 0, 12 buckets of 8 in 1 span at level 1, and 1 bucket
        // of 64 at level 2.
        let spans: Vec<&str> = files
            .keys()
            .map(String::as_str)
            .filter(|p| std::path::Path::new(p).extension().is_some_and(|e| e == "latk") && *p != BASE)
            .collect();
        assert_eq!(spans.len(), 7 + 1 + 1);
        let back = Data::from(Snapshot::from_bytes(&files[BASE]).expect("the base"));
        assert_eq!(back.snapshot().describe().span, None, "the base holds no entries");
        for path in &spans {
            back.apply(Patch::from_bytes(&files[*path]).expect("a span")).expect("each span applies once");
        }
        assert_eq!(back.snapshot().to_bytes(), data.to_bytes(), "applying every span rebuilds the history");
        assert!(Manifest::from_bytes(br#"{"tiles": []}"#).is_none(), "TileJSON is not a manifest");
        let backwards = br#"{"data": "b", "url": "u", "frames": [{"table": "t", "field": "f", "chunk": 16, "levels": 0, "frames": [3, 1]}]}"#;
        let error = Manifest::from_bytes(backwards).expect("a manifest").unwrap_err();
        assert!(error.to_string().starts_with("frames.json.frames[0].frames"), "{error}");
        let listing = |url: &str, fields: usize| {
            let field = r#"{"table": "t", "field": "f", "chunk": 16, "levels": 0, "frames": [0, 8]}"#;
            let fields = vec![field; fields].join(", ");
            format!(r#"{{"data": "b", "url": "{url}", "frames": [{fields}]}}"#)
        };
        let template =
            |url: &str, fields: usize| Manifest::from_bytes(listing(url, fields).as_bytes()).expect("a manifest");
        assert!(template("{level}/{index}.latk", 1).is_ok(), "one field needs no {{field}}");
        let error = template("{field}/{index}.latk", 1).unwrap_err();
        assert!(error.to_string().starts_with("frames.json.url"), "{error}");
        assert!(template("{level}/{index}.latk", 2).is_err(), "two fields need {{field}}");
        assert!(data.to_tiles(12, |_, _| Ok(())).is_err());
    }
}
