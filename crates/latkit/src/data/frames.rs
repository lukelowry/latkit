//! Time tiles: a dataset written as files, from which a view fetches the history of sampled fields
//! in spans, on demand. A span at level `k` holds `chunk` entries of that level. The entries are
//! frames at level 0 and buckets of `8^k` frames above it. One span covers the same frames as eight
//! spans of the level below, as one map tile covers four tiles one zoom level in. While a span
//! loads, the view draws the nearest coarser span that has arrived.
//!
//! The manifest `frames.json` names the base dataset and a URL template for the spans. Each field
//! lists its table, name, chunk size, entry ranges at each level, frame range, and seek index.
//! The base contains the tables and their frame ranges. Each LS01 span carries its field's runs.

use std::ops::Range;

use super::name::Name;
#[cfg(test)]
use super::patch::Patch;
use super::samples::{NO_EXTENT, Run, Samples, bucket_frames, merged_ranges, widen};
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
/// entry ranges per level, and the frames it covers, written `[first, end]`.
#[derive(Clone, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Listed {
    pub(crate) table: Name,
    pub(crate) field: Name,
    pub(crate) chunk: u32,
    pub(crate) levels: Levels,
    #[serde(with = "range")]
    pub(crate) frames: Range<u64>,
    pub(crate) index: std::sync::Arc<FieldIndex>,
}

/// Available half-open entry ranges at each level, in order. Dense levels each cost one pair.
#[derive(Clone, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub(crate) struct Levels(Vec<Vec<[u64; 2]>>);

impl Levels {
    pub(crate) fn full(frames: &Range<u64>, top: u32) -> Self {
        Self(
            (0..=top)
                .map(|k| {
                    let width = bucket_frames(k);
                    let (start, end) = (frames.start.div_ceil(width), frames.end / width);
                    if start < end { vec![[start, end]] } else { Vec::new() }
                })
                .collect(),
        )
    }

    pub(crate) fn of(runs: &[Run], top: u32) -> Self {
        let mut levels = vec![vec![]; top as usize + 1];
        for run in runs {
            levels[run.level as usize].push([run.entries.start, run.entries.end]);
        }
        Self(levels)
    }

    pub(crate) fn top(&self) -> u32 {
        self.0.len().saturating_sub(1) as u32
    }

    pub(crate) fn at(&self, level: u32) -> &[[u64; 2]] {
        self.0.get(level as usize).map_or(&[], Vec::as_slice)
    }

    fn valid(&self, frames: &Range<u64>) -> bool {
        !self.0.is_empty()
            && self.0.len() <= super::samples::MAX_LEVEL as usize + 1
            && self.0.iter().enumerate().all(|(k, ranges)| {
                let width = bucket_frames(k as u32);
                ranges.iter().all(|&[start, end]| {
                    start < end && start >= frames.start.div_ceil(width) && end <= frames.end / width
                }) && ranges.windows(2).all(|w| w[0][1] < w[1][0])
            })
    }

    /// The first frame represented by any published entry, including a coarse-only field.
    pub(crate) fn first_frame(&self) -> Option<u64> {
        self.0.iter().enumerate().filter_map(|(k, ranges)| Some(ranges.first()?[0] * bucket_frames(k as u32))).min()
    }

    pub(crate) fn within(&self, level: u32, entries: Range<u64>) -> impl ExactSizeIterator<Item = Range<u64>> + '_ {
        let ranges = self.at(level);
        let first = ranges.partition_point(|r| r[1] <= entries.start);
        let remaining = &ranges[first..];
        let count = if entries.is_empty() { 0 } else { remaining.partition_point(|r| r[0] < entries.end) };
        remaining[..count].iter().map(move |r| r[0].max(entries.start)..r[1].min(entries.end))
    }
}

/// An absolute frame number and its timestamp. A sparse run may begin inside a tile.
#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Anchor(pub(crate) u64, #[serde(deserialize_with = "coordinates::at")] pub(crate) f64);

/// Exact whole-field bounds and a bounded directory into the existing pages of timestamps.
/// Each occupied stride has its earliest held frame and coordinate. Doubling the stride keeps the
/// directory bounded for recordings of any duration. The tile pyramid resolves the interval.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct FieldIndex {
    pub(crate) domain: Option<[f32; 2]>,
    pub(crate) stride: u64,
    pub(crate) anchors: Vec<Anchor>,
    #[serde(deserialize_with = "coordinates::last")]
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

    pub(super) fn at<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
        Ok(Coordinate::deserialize(d)?.0)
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

    pub(crate) fn empty() -> Self {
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
            self.stride *= 2;
            self.anchors.dedup_by_key(|a| a.0 / chunk / self.stride);
        }
        let step = self.stride.checked_mul(chunk)?;
        for i in first.div_ceil(step)..end.div_ceil(step) {
            let frame = i * step;
            self.anchors.push(Anchor(frame, samples.at(frame)?));
        }
        self.last = Some(samples.at(end - 1)?);
        if self.anchors.first().is_some_and(|a| a.0 == 0) {
            self.include(samples, &Run { level: 0, entries: first..end });
        }
        Some(())
    }

    fn include(&mut self, samples: &Samples, run: &Run) {
        let extent = samples.finite_extent(run);
        if extent != NO_EXTENT {
            self.domain = Some(self.domain.map_or(extent, |prior| widen(prior, extent)));
        }
    }

    pub(super) fn build(samples: &Samples, chunk: u32, runs: &[Run]) -> Self {
        Self::from_runs(samples, chunk, runs, 0)
    }

    /// Frames before `unindexed_prefix` exist in storage but lack trustworthy index data.
    fn from_runs(samples: &Samples, chunk: u32, runs: &[Run], unindexed_prefix: u64) -> Self {
        if unindexed_prefix == 0
            && samples.start() == 0
            && (samples.end() == 0 || runs.first().is_some_and(|r| r.level == 0 && r.entries == (0..samples.end())))
        {
            let mut index = Self::empty();
            if index.extend(samples, 0, chunk).is_some() {
                return index;
            }
        }
        // Keep the earliest actual timestamp in each directory slot, including partial tiles.
        let tiles = samples.end().div_ceil(u64::from(chunk));
        let stride = tiles.div_ceil(Self::CAP as u64).max(1).next_power_of_two();
        let mut index = Self { stride, ..Self::empty() };
        let mut slots = vec![None::<Anchor>; tiles.div_ceil(stride) as usize];
        let step = stride.saturating_mul(u64::from(chunk));
        for run in runs {
            let span = bucket_frames(run.level);
            let frames = run.frames();
            if frames.start < unindexed_prefix {
                continue;
            }
            for slot in frames.start / step..frames.end.div_ceil(step) {
                let entry = run.entries.start.max((slot * step).div_ceil(span));
                if entry >= run.entries.end || entry * span / step != slot {
                    continue;
                }
                let a = Anchor(entry * span, samples.coordinate(run.level, entry, 0).expect("held entry"));
                let held = &mut slots[slot as usize];
                if held.is_none_or(|old| a.0 < old.0) {
                    *held = Some(a);
                }
            }
            let last = samples.coordinate(run.level, run.entries.end - 1, 1).expect("held entry");
            index.last = Some(index.last.map_or(last, |prior| prior.max(last)));
            if unindexed_prefix == 0 {
                index.include(samples, run);
            }
        }
        index.anchors.extend(slots.into_iter().flatten());
        index
    }

    /// A handoff supplies the end of a contiguous recording. Earlier entries may exist
    /// only in storage. Index the contiguous suffix the supplied levels actually cover.
    pub(super) fn handoff(samples: &Samples, chunk: u32, runs: &[Run]) -> Self {
        let covered = merged_ranges(runs.iter().map(Run::frames).collect());
        let end = samples.end();
        let start = covered.last().filter(|r| r.end == end).map_or(end, |r| r.start);
        Self::from_runs(samples, chunk, runs, start)
    }

    pub(super) fn valid(&self, frames: &Range<u64>, chunk: u32) -> bool {
        let slot = |frame| frame / u64::from(chunk) / self.stride;
        self.stride.is_power_of_two()
            && self.anchors.len() <= Self::CAP
            && self.anchors.iter().all(|a| frames.contains(&a.0) && a.1.is_finite())
            && self.anchors.windows(2).all(|w| slot(w[0].0) < slot(w[1].0) && w[0].1 <= w[1].1)
            && match (self.last, self.anchors.last()) {
                (None, None) => true,
                (Some(last), Some(a)) => last.is_finite() && last >= a.1,
                _ => false,
            }
            && self.domain.is_none_or(|[lo, hi]| lo.is_finite() && hi.is_finite() && lo <= hi)
    }
}

#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum FrameSchema {
    #[serde(rename = "latkit.frames.1")]
    Current,
}

/// The contents of `frames.json`: the path of the base dataset (`data`), the span path template
/// (`url`), and the listed fields.
#[derive(Clone, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Manifest {
    pub(crate) schema: FrameSchema,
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
                if !field.index.valid(&field.frames, field.chunk) {
                    return Err(Error::invalid("invalid recording field index").at(i).at("frames"));
                }
                if !field.levels.valid(&field.frames) {
                    return Err(Error::invalid("invalid level coverage").at("levels").at(i).at("frames"));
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
    /// - `{field}/{level}/{index}.latk`, a field span for each group of `chunk` entries, for every level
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
                let runs = samples.archive_runs();
                fields.push(Listed {
                    table: table.name.clone(),
                    field: name.clone(),
                    chunk,
                    levels: Levels::of(&runs, samples.levels()),
                    frames: samples.start()..samples.end(),
                    index: FieldIndex::build(samples, chunk, &runs).into(),
                });
                // Runs come level by level in entry order, so a span is complete once the next one
                // begins.
                let mut span: Option<((u32, u64), Vec<Run>)> = None;
                let mut emit = |(level, index), runs: Vec<Run>| {
                    let bytes = samples.span_bytes(&table.name, name, table.len(), &runs);
                    write(&Manifest::span(URL, place, level, index), &bytes)
                };
                for run in runs {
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
        let manifest = Manifest { schema: FrameSchema::Current, data: BASE.to_owned(), url: URL.to_owned(), fields };
        write(MANIFEST, serde_json::to_string_pretty(&manifest).expect("JSON").as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::{Data, Ids, Table};

    #[test]
    fn field_indexes_keep_finite_values_in_batches_with_infinities() {
        let mut samples = Samples::default();
        samples
            .append(&[0., 1., 2., 3.], &super::super::Values::from(vec![f32::INFINITY, -2., 9., f32::NEG_INFINITY]), 1)
            .unwrap();
        assert_eq!(FieldIndex::build(&samples, 8, &samples.archive_runs()).domain, Some([-2., 9.]));
    }

    #[test]
    fn a_forgotten_outlier_is_absent_from_the_exported_tiles_and_index() {
        let data = Data::new("grid");
        let mut values = vec![1.; 16];
        values[0] = 9999.;
        let at: Vec<_> = (0..16).map(f64::from).collect();
        data.apply(Patch::new().replace(Table::new("t", Ids::count(1))).append("t", &at, [("x", values)]).forget(1.))
            .unwrap();
        let mut files = BTreeMap::new();
        data.snapshot()
            .to_tiles(8, |path, bytes| {
                files.insert(path.to_owned(), bytes.to_vec());
                Ok(())
            })
            .unwrap();
        let manifest = Manifest::from_bytes(&files[MANIFEST]).unwrap().unwrap();
        let field = &manifest.fields[0];
        assert_eq!(field.frames, 1..16);
        assert_eq!(field.index.domain, Some([1., 1.]));
        assert_eq!(field.index.anchors, [Anchor(1, 1.), Anchor(8, 8.)]);
        assert_eq!(field.index.last, Some(15.));
        assert_eq!(field.levels.at(0), [[1, 16]]);
        assert_eq!(field.levels.at(1), [[1, 2]]);
        Samples::check_span("t", "x", 1, field.levels.within(1, 0..8), 1, &files["0/1/0.latk"]).unwrap();
    }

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
        assert_eq!((&*listed.table, &*listed.field, listed.levels.top(), &listed.frames), ("Bus", "vm", 2, &(0..100)));
        let index = listed.index.as_ref();
        assert_eq!(index.domain, Some([0., 6.]));
        assert_eq!(index.anchors.iter().map(|a| a.0).collect::<Vec<_>>(), [0, 16, 32, 48, 64, 80, 96]);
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
            back.apply(Patch::from_span(&files[*path]).expect("a span")).expect("each span applies once");
        }
        assert_eq!(back.snapshot().to_bytes(), data.to_bytes(), "applying every span rebuilds the history");
        assert!(Manifest::from_bytes(br#"{"tiles": []}"#).is_none(), "TileJSON is not a manifest");
        let backwards = br#"{"schema":"latkit.frames.1","data": "b", "url": "u", "frames": [{"table": "t", "field": "f", "chunk": 16, "levels": [[]], "frames": [3, 1]}]}"#;
        let error = Manifest::from_bytes(backwards).expect("a manifest").unwrap_err();
        assert!(error.to_string().starts_with("frames.json.frames[0].frames"), "{error}");
        let listing = |url: &str, fields: usize| {
            let field = r#"{"table": "t", "field": "f", "chunk": 16, "levels": [[]], "frames": [0, 8], "index":{"anchors":[],"stride":1,"last":null,"domain":null}}"#;
            let fields = vec![field; fields].join(", ");
            format!(r#"{{"schema":"latkit.frames.1","data": "b", "url": "{url}", "frames": [{fields}]}}"#)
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
