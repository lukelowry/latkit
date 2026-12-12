# File formats

## Schema

`latkit schema` prints the schema that validates JSON and types the npm package, which ships it
as `latkit/schema.json` for editors and JSON Schema validators.
Inputs such as `Scene`, `Data`, and `Patch` appear under `$defs`, so a scene file validates
against `latkit/schema.json#/$defs/Scene`. Results such as `Stats`, `Description`, and `Failure`
appear under `outputs`.

(json)=

## JSON

A dataset's JSON document holds its name and the patch that builds it. A patch is a list of
changes. Each change is an object keyed by its method name, holding its parameters by name:

```json
{
  "name": "grid",
  "patch": [
    {
      "replace": {
        "table": "Bus",
        "ids": [101, 205],
        "fields": { "x": [0, 10], "name": ["North", null] }
      }
    },
    {
      "replace": {
        "table": "Branch",
        "ids": { "count": 1 },
        "fields": {
          "from": { "reference": "Bus", "ids": [101] },
          "to": { "reference": "Bus", "ids": [205] }
        }
      }
    },
    { "axis": { "name": "time", "unit": "s" } },
    {
      "append": {
        "at": [0, 0.5],
        "table": "Bus",
        "fields": { "vm": { "file": "vm.f32", "dtype": "f32le", "count": 4 } }
      }
    }
  ]
}
```

A field is an array of one kind of value, a reference `{ reference, ids }`, or a slice of a binary
file next to the document, `{ file, dtype, offset, count }`. A slice reads `count` values starting
at byte `offset`. Its `dtype` is `f32le`, `f64le`, `i32le`, `u32le`, `u64le`, or `u8` for numbers,
or `bool` for booleans (one byte each, nonzero is true). A `null` id in a reference leaves that row
unconnected.

A `frames` change inserts raw entries with `table`, `field`, `first`, `at`, and `values`. A
`buckets` change adds a positive `level` and one record per entry in `buckets`. Each record
gives `signature` as 32 bytes and `mixed` as unsigned decimal strings so JSON preserves all
64 bits of each row bitmap word.

(bytes)=

## Bytes

A patch encodes as one frame, and a dataset's bytes are the patch that builds it. A frame's header
gives its length, so a reader can split frames written back to back without decoding them. All
values are little endian.

| Part         | Layout                                                                                                                                                                                                                                                                      |
| ------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| frame        | `LTP1`, `u64` length of the whole frame, dataset name (empty for none), `u32` op count, ops                                                                                                                                                                                 |
| op           | `u8` tag: 0 axis, 1 replace, 2 set, 3 remove, 4 append, 5 forget, 6 frames; then its payload                                                                                                                                                                                |
| axis         | name, unit                                                                                                                                                                                                                                                                  |
| replace, set | table name, ids, `u32` field count; per field: name, `u8` 0 values, 1 reference (target table name, ids as values), or 2 samples                                                                                                                                            |
| remove       | table name, ids                                                                                                                                                                                                                                                             |
| append       | table name, `u8` 1 and ids or `u8` 0 for every row, `u32` frames, `f64` coordinates, `u32` field count; per field: name, values frame-major                                                                                                                                 |
| forget       | `f64` before                                                                                                                                                                                                                                                                |
| frames       | table name, field name, `u32` rows, run                                                                                                                                                                                                                                     |
| samples      | `u32` rows, `u64` first frame read, `u64` frames read, `u8` highest stored level, `u32` run count, runs                                                                                                                                                                     |
| run          | `u8` level, `u64` first entry, `u32` entries, `f64` coordinates (a frame's; a bucket's first and last frame's), `f32` values: a frame's per row, or each bucket's least per row, then each bucket's greatest; NaN missing. Coarse runs end with one bucket record per entry |
| ids          | `u8` 0 and `u32` count, or `u8` 1 and values: `u64`, `u32`, or texts                                                                                                                                                                                                        |
| values       | `u8` storage, `u32` length, data, `u8` 1 and validity bits, or `u8` 0                                                                                                                                                                                                       |
| storage      | 0 `f64`, 1 `f32`, 2 `i32`, 3 `u32`, 4 `u64`, 5 bits, 6 texts (`u32` offsets, then `u32` byte length and UTF-8), 7 geometry (`u8` depth, each level's `u32` count and offsets, `u32` point count, `f64` x y pairs)                                                           |
| text         | `u32` byte length, UTF-8                                                                                                                                                                                                                                                    |

Bits are packed into `u64` words, low bit first. A sampled field's entries are frames at level 0
and buckets of `8^k` frames at level `k`, for levels 0 to 21. A bucket is left out when all eight
entries one level below it are stored, since it can be computed from them. Writers outside latkit
should record frames as `append` changes.

Readers reject any magic other than `LTP1`, unknown operation or storage tags, truncated frames,
and trailing bytes. A change to the layout changes the magic. The Rust tests include a
[sample frame](https://github.com/lukelowry/latkit/blob/main/crates/latkit/tests/fixtures/patch.hex).

Absolute frame indexes are `u64`, and counts within an encoded run are `u32`. JavaScript builders
accept only safe integers. A frame held whole (`Patch::from_bytes`, and `Data.apply` in the
browser) decodes at any length, into at most eight times its length of storage.
`Patch::stream(read, limits)` reads untrusted input within `DecodeLimits`, which defaults to a
256 MiB frame and 512 MiB of decoded storage.

## Live recording index

A `TileWriter` stores `live.json` in the recording directory. Paths are relative to that
directory. The index has no version. Fields appear in the order they joined. A field's
zero-based position supplies `{field}` in `url` and its row in `archived`.

```json
{
  "recording": "run-42",
  "fields": [{ "table": "Bus", "field": "voltage", "chunk": 64 }],
  "chunk": 0,
  "maxPendingBytes": 268435456,
  "url": "run-42/{field}/{level}/{index}.latk",
  "checkpoint": {
    "data": "run-42/checkpoints/12-128.latk",
    "seq": "12",
    "fields": [{ "table": "Bus", "field": "voltage", "chunk": 64 }],
    "last": [138],
    "indexes": [
      {
        "domain": [0.9, 1.1],
        "stride": 1,
        "anchors": [
          [0, 0],
          [64, 64],
          [128, 128]
        ],
        "last": 138
      }
    ],
    "archived": [["128", "0", "0", "0", "0", "0", "0"]],
    "final": false
  },
  "published": {
    "seq": "12",
    "archived": [["128", "0", "0", "0", "0", "0", "0"]],
    "final": false
  },
  "ending": null
}
```

Batch numbers and entry counts are unsigned 64-bit integers, encoded as decimal strings and
read as `bigint` in JavaScript.

- `chunk` sets entries per span. Zero selects a [size per field](time-series.md#record-a-live-feed).
- `maxPendingBytes` limits unarchived entries on the writer. Readers evict the oldest unused
  archived entries first and keep visible entries even over budget.
- `checkpoint.data` holds unarchived entries at `checkpoint.seq`. The `last` array gives the
  last coordinate of each checkpoint field. Later fields join the top-level `fields` list
  before their first span is written.
- `published` records the batch and exclusive archived ends for each field at levels 0 to 6.
  Level 0 counts frames. Level `k` counts buckets of `8^k` frames. Ends are multiples of the
  field's `chunk` until the final publication. Imported history before a supplied tail counts
  as archived. A publication can be newer than the checkpoint.
- `ending` is `null` until the writer starts finishing, then holds the last batch number.
  Once `published.final` is true, `frames.json` describes the complete recording.

The archive manifest requires schema `latkit.frames.1`. The field's `levels[k]` is its ordered list of disjoint half-open entry ranges at level `k`. Readers skip gaps before scheduling requests. Every field includes an index with its
value domain, last coordinate, stride in raw tiles, and at most 128 `[absoluteFrame, coordinate]`
anchors. An occupied stride records its earliest available frame. Empty fields have an empty
directory and a null last coordinate. A recording that joins with only its tail can have
published frames before its first anchor. Those frames are searchable using the archived tiles.
Its domain is null when the supplied entries cannot establish whole-history extrema. Checkpoints use the same index.

A field span begins with `LS01`, table and field names as length-prefixed UTF-8, then the
level, row count and run count as little-endian u32s. Each run starts with its absolute
half-open entry range as two u64s and padding to the next eight-byte file offset. It carries
the same level payload as a live update. Runs are ordered. Together they must cover exactly the entries the manifest lists for that span. A missing or incomplete advertised span is a load error.

### Live frame updates

A frame update carries the recording ID, its batch sequence, and the producer's prepared
bytes. All numbers are little endian. The four ASCII bytes `LR05` are followed by the
unsigned 64-bit sequence, then one section for each field the update carries, in the order of
`fields`. A section starts with the field's unsigned 32-bit place in `fields` and the unsigned
64-bit byte length of the rest. It holds the field's new entries, or with the high bit of the
place set, the field's head:

- New entries begin with two unsigned 64-bit frame indices (previous and new end). Each level,
  from 0 through 6, contains the complete entries between those ends divided by its bucket size.
- A head begins with the table and field names as [texts](#bytes), the `u32` span size, the `f64`
  coordinate of the last frame (NaN for none), the field's index as JSON text,
  the `u64` end frame, and the `u64` first entry of each level from 0 through 6. Each level then
  contains its entries from there to the end: all that is not yet archived.

An entry has one coordinate at level 0 and two at higher levels, stored together as float64
timestamps. For each row block, each side then stores its float32 values followed by the pair of
float32 extents for each entry. Coarse levels then store one bucket record per entry. Each record
contains a 32-byte BLAKE3 signature, a u32 word count, and that many little-endian u64 interruption
words in row order. A set bit means the row contains both present and missing samples. Trailing
zero words are omitted. The signature hashes the ASCII string `latkit.time.v1`, one level byte,
and eight ordered children. At level one the children are little-endian f64 timestamps with
signed zero normalized to positive zero. Above it they are the child signatures. A reader checks the complete layout before installing it.

Each update replaces the reader's field list. A field includes its head when it joins the
recording, receives prepared frames, or first appears in a feed. Publications cover all fields.
Readers apply coverage only to their own fields and advance the sequence even when a batch
changes only other fields.
