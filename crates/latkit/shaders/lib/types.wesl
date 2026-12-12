// Constants and structs shared with Rust. The build script mirrors each one in Rust.

// RGBA32Uint word textures. Logical arena chunks are independent of physical layers. The
// dimensions fit core WebGL2, hold 8 MiB per full layer, and address 2 GiB at its 256-layer limit.
const WORD_WIDTH: u32 = 1024u;
const WORD_HEIGHT: u32 = 512u;

// A plot's or plane's pipelines project planar. Earth pipelines, and shared expression kernels,
// project as the frame says: its space, and how far the earth is on the globe.
const PROJECTION_PLANAR: u32 = 0u;
const PROJECTION_DYNAMIC: u32 = 1u;

// Which segments a placement pass writes, and how consumers address its records.
const PLACE_ROWS: u32 = 0u;
const PLACE_LIT: u32 = 1u;
const PLACE_SPANS: u32 = 2u;
const PLACE_ANCHORS: u32 = 3u;
const READ_PAINT: u32 = 0u;
const READ_SEGMENTS: u32 = 1u;
const READ_ANCHORS: u32 = 2u;
const READ_EMPTY: u32 = 3u;
const READ_ONE: u32 = 4u;

// A word raster pass. Source and destination offsets are words; count excludes padding. The
// layer selects the physical output layer. Scalar `value` is operation-specific.
struct WordStep {
    source: u32,
    other: u32,
    destination: u32,
    count: u32,
    layer: u32,
    value: u32,
    size: vec2u,
    // The segments of each row a probe of a trace reaches: the first, and how many. Every
    // instance when the count is 0.
    reach: vec2u,
    // Frame-local stroke address for a probe or label pass (a READ_* layout).
    record_first: u32,
    record_kind: u32,
}

// The pages one gather pass copies into a layer. Each is a source word, a destination word, and a
// word count, all multiples of four, then an unused word.
const GATHER_PAGES: u32 = 16u;

struct Pages {
    at: array<vec4u, GATHER_PAGES>,
}

const SCAN_BLOCK: u32 = 64u;
const RADIX_BLOCK: u32 = 16u;
const RADIX_BITS: u32 = 4u;
// Bits of an instance's key in a height order: whether its row left, then its height. Heights
// within about 0.01% of each other tie and keep the order their instances are numbered in.
const HEIGHT_BITS: u32 = 24u;
const STATE_WORDS: u32 = 32u;

// A pass of the channel shader over `rows` rows from `first`, through page table `block` (or
// `NONE`). `word` is the first word a `reduce` pass reads. `texels` has, for each texel of a row,
// a bit for each channel that evaluates when the texel is written: those its words depend on.
struct StateStep {
    first: u32,
    rows: u32,
    block: u32,
    word: u32,
    texels: array<vec4u, 2>,
}

// Sentinel for no index, slot, or page.
const NONE: u32 = 0xffffffffu;
// A missing number, as NaN bits. Any NaN or infinity reads as missing.
const MISSING: u32 = 0x7fc00000u;
// A missing color (transparent magenta), as an option given `missing()` holds. A color store
// replaces it with the option's theme color.
const MISSING_COLOR: u32 = 0x00ff00ffu;

// Expression machine opcodes. Each instruction is four words: opcode, a, b, c.
const OP_CONST: u32 = 0u;
const OP_MISSING: u32 = 1u;
const OP_FIELD: u32 = 2u;
const OP_SELECTED: u32 = 3u;
const OP_HOVERED: u32 = 4u;
const OP_POINTER: u32 = 5u;
const OP_ELAPSED: u32 = 6u;
const OP_THEME: u32 = 7u;
const OP_NEG: u32 = 8u;
const OP_NOT: u32 = 9u;
const OP_ABS: u32 = 10u;
const OP_SQRT: u32 = 11u;
const OP_SIN: u32 = 12u;
const OP_COS: u32 = 13u;
const OP_ADD: u32 = 14u;
const OP_SUB: u32 = 15u;
const OP_MUL: u32 = 16u;
const OP_DIV: u32 = 17u;
const OP_MIN: u32 = 18u;
const OP_MAX: u32 = 19u;
const OP_LT: u32 = 20u;
const OP_LE: u32 = 21u;
const OP_GT: u32 = 22u;
const OP_GE: u32 = 23u;
const OP_EQ: u32 = 24u;
const OP_NE: u32 = 25u;
const OP_AND: u32 = 26u;
const OP_OR: u32 = 27u;
// Takes a condition, the value where it holds, and the alternative, in that order. With
// `SELECT_OVER` as its first operand, the alternative comes first: a chain of conditionals then
// selects over what it has computed so far, at a fixed depth.
const OP_SELECT: u32 = 28u;
const SELECT_OVER: u32 = 1u;
// Both take a domain record: four constants holding its kind, its two ends, and its reduction's
// index. A record with `DOMAIN_FITTED` reads its ends from the reduction, and with
// `DOMAIN_CENTERED` those ends reach as far below 0 as above it.
const OP_SCALE: u32 = 29u;
const OP_COLORMAP: u32 = 30u;
const DOMAIN_FITTED: u32 = 1u;
const DOMAIN_CENTERED: u32 = 2u;
const OP_STORE: u32 = 31u;
const OP_STORE_COLOR: u32 = 32u;
const OP_STORE_FLAG: u32 = 33u;
const OP_STORE_POSITION: u32 = 34u;
const OP_POSITION: u32 = 35u;
const OP_STORE_CODE: u32 = 36u;
const OP_REDUCE: u32 = 37u;
const OP_FLOOR: u32 = 38u;
const OP_MOD: u32 = 39u;
const OP_POW: u32 = 40u;
const OP_LOG: u32 = 41u;
const OP_EXP: u32 = 42u;
const OP_ZOOM: u32 = 43u;
// The value below the top, or the top where that value is missing. `a` is 1 for colors.
const OP_FALLBACK: u32 = 44u;
const OP_RELATED: u32 = 45u;
// Stores the position in columns `b` and `c` at word `a`, only where the row has none yet: the
// place the scene's layout gave a row its data does not position.
const OP_FILL_POSITION: u32 = 46u;
const OP_BRIGHTNESS: u32 = 47u;
// Stores one end of the range of CSS pixels word `a` packs (see `pack_range`): its upper end where
// `b` is 1, else its lower.
const OP_STORE_RANGE: u32 = 48u;

// Depth of the expression machine's value stack.
const STACK: u32 = 16u;

// Column descriptors, `COLUMN_WORDS` words per column, start at `mark.columns` in the program, a
// whole texel. Each is two texels, the last two words unused, so a shader reads one in two fetches.
const COLUMN_WORDS: u32 = 8u;
const COLUMN_FLAGS: u32 = 0u;
const COLUMN_ROWS: u32 = 1u;
// Where the column's page table starts in the program. A sampled column has cursors here instead.
const COLUMN_TABLE: u32 = 2u;
// Where the page table of an f64 column's low words starts. NONE for an f32 column.
const COLUMN_LOW: u32 = 3u;
// The bits column mapping each row to a row of another table. NONE when it reads its own table.
const COLUMN_JOIN: u32 = 4u;
// A sampled column's f32 interpolation fraction from the frame at the shown coordinate to the next.
const COLUMN_T: u32 = 5u;
// Column flags. SAMPLED: values are samples over the axis. STEP: a sampled column holds each
// frame's value instead of interpolating. BITS: values are raw u32 words, such as row indices.
const SAMPLED: u32 = 1u;
const STEP: u32 = 2u;
const BITS: u32 = 4u;

// Rows per page, also as a shift and a mask. Data columns, a paged table's slots, and each mark's
// rows are stored in pages, and marks evaluate their rows page by page.
const PAGE_BITS: u32 = 12u;
const PAGE_MASK: u32 = 4095u;
const PAGE_ROWS: u32 = 4096u;
// Flag on a listed row block whose state words start over. Evaluation zeroes those rows' words
// before any channel runs.
const FRESH: u32 = 0x80000000u;

// Words per run in a mark's run list at `mark.row_runs`, after the run count: the run's first drawn
// row, the held row it starts at, and its tile's fade flags (FADE_IN, FADE_OUT).
const RUN_WORDS: u32 = 3u;
// A drawn row's word, written by `expand_runs`: its held row in the low 30 bits, and flags for a
// tile fading in or out.
const DRAWN_ROW: u32 = 0x3fffffffu;
const DRAWN_ENTERING: u32 = 0x40000000u;
const DRAWN_LEAVING: u32 = 0x80000000u;


// How each word of a row eases during a transition. KEEP: no channel stores it, so it is left
// unchanged. SNAP: shows the evaluated value at once. NUMBER, COLOR: mixed from the old value.
// POSITION: a position's high word, moved by its offset from the old position.
const BLEND_KEEP: u32 = 0u;
const BLEND_SNAP: u32 = 1u;
const BLEND_NUMBER: u32 = 2u;
const BLEND_COLOR: u32 = 3u;
const BLEND_POSITION: u32 = 4u;

// Points per piece of a geometry column, as a shift and a mask. Each point is an x and a y word. A
// piece holds the points of a group of a page's rows, so rewriting a row rewrites only its group's
// piece. A row with more points than a piece spans consecutive pieces.
const POINT_BITS: u32 = 12u;
const POINT_MASK: u32 = 4095u;
// Words per page in a geometry column's table:
// 0: the block of the page's row table, two words per row. The first word is
//    `piece << POINT_BITS | first`, where `piece` indexes the page's pieces and `first` is the
//    row's first point in that piece. The second word is the row's point count.
// 1: where the page's piece list starts, relative to the column's table.
// 2: the page's point count.
// 3: the page's row count.
const PATH_PAGE_WORDS: u32 = 4u;

// Words per end of an edge mark, at `mark.ends` in the program. An end's vertices are rows
// of the vertex mark that draws the end's table.
// STATE, STRIDE: that vertex mark's state page table (NONE when no vertex mark draws the table) and
//   its words per row.
// SLOTS: the end table, which maps a place to a held row (see `held_of`). NONE unless the table is
//   paged.
// COLUMN: the program column of the reference field naming the end's rows; NONE when the end is the
//   row's own vertex, as for a pole.
// The end pass writes the held row of end `k` into the row's kind word `k`.
const END_WORDS: u32 = 4u;
const END_STATE: u32 = 0u;
const END_STRIDE: u32 = 1u;
const END_SLOTS: u32 = 2u;
const END_COLUMN: u32 = 3u;


// Vertex state words. POSITION is four words: the high parts of x and y, then their low parts. HALF
// is two words: the marker's half width and half height.
const VERTEX_WORDS: u32 = 11u;
const VERTEX_POSITION: u32 = 0u;
const VERTEX_COLOR: u32 = 4u;
const VERTEX_STATUS: u32 = 5u;
const VERTEX_HALF: u32 = 6u;
const VERTEX_ELEVATION: u32 = 8u;
// The range of CSS pixels the marker's half size is clamped to, packed by `pack_range`. It is the
// vertex mark's range, so edges ending at the vertex stop at the outline it draws.
const VERTEX_RANGE: u32 = 9u;
const VERTEX_FLAGS: u32 = 10u;

// Edge state words. Every kind's flags word is its last word. FROM and TO are the held rows of the
// edge's two vertices, written by the end pass. TRAVEL is how far its comets have moved. No channel
// writes FROM, TO, or TRAVEL.
const EDGE_WORDS: u32 = 7u;
const EDGE_FROM: u32 = 0u;
const EDGE_TO: u32 = 1u;
const EDGE_COLOR: u32 = 2u;
const EDGE_WIDTH: u32 = 3u;
const EDGE_FLOW: u32 = 4u;
const EDGE_TRAVEL: u32 = 5u;
const EDGE_FLAGS: u32 = 6u;

// Largest arc a geodesic segment spans, in degrees.
const GEODESIC_STEP: f32 = 2.0;
// Most segments a path between two ends uses: along a great circle, plus a fan at each end.
const MAX_PIECES: u32 = 64u;
// Widest spread, in steps, of a family of parallel edges: edges joining the same two vertices.
// Larger families pack closer.
const FAMILY_LANES: f32 = 8.0;
// How parallel edges come together at their vertices: the theme's `edge.parallel.converge`.
const CONVERGE_SQUEEZE: u32 = 0u;
const CONVERGE_FAN: u32 = 1u;
const CONVERGE_STRAIGHT: u32 = 2u;
// The share of the smaller vertex, across its edges, that a squeezed family of parallel edges fills.
const SQUEEZE_FILL: f32 = 0.8;

// Line state words.
const LINE_WORDS: u32 = 5u;
const LINE_COLOR: u32 = 0u;
const LINE_WIDTH: u32 = 1u;
const LINE_FLOW: u32 = 2u;
const LINE_TRAVEL: u32 = 3u;
const LINE_FLAGS: u32 = 4u;

// Area state words.
const AREA_WORDS: u32 = 2u;
const AREA_COLOR: u32 = 0u;
const AREA_FLAGS: u32 = 1u;

// Label words among a labeled mark's extra words: text code or number (missing for no label) and
// color.
const LABEL_WORDS: u32 = 2u;
const LABEL_CODE: u32 = 0u;
const LABEL_COLOR: u32 = 1u;
// Each row's place, as a number from 1 to 8 in `Place`'s order, or 0 for none: a third label word
// only where a field names each row's place (`LABEL_PLACED_BY_ROW`).
const LABEL_PLACE: u32 = 2u;
// How far each row's label moves right, then down: a fourth and fifth label word only where the
// offset reads data (`LABEL_OFFSET_BY_ROW`).
const LABEL_RIGHT: u32 = 3u;
const LABEL_DOWN: u32 = 4u;

// A number label writes its number as runs of its run table: digits 0–9 at codes 0–9, then these.
// It writes at most `NUMBER_CHARS` of them.
const CHAR_POINT: u32 = 10u;
const CHAR_MINUS: u32 = 11u;
const CHAR_EXPONENT: u32 = 12u;
const CHAR_UNIT: u32 = 13u;
const NUMBER_CODES: u32 = 14u;
const NUMBER_CHARS: u32 = 16u;
// A mark's `number` word: its format in bits 0–1, its decimals in bits 2–5, `NUMBER_TRIM` when the
// decimals are unset, and `NUMBER_UNIT` when a unit follows.
const FORMAT_AUTO: u32 = 0u;
const FORMAT_FIXED: u32 = 1u;
const FORMAT_SCIENTIFIC: u32 = 2u;
const FORMAT_ENGINEERING: u32 = 3u;
const NUMBER_TRIM: u32 = 64u;
const NUMBER_UNIT: u32 = 128u;

// Each text run is set once, at a size of `TEXT_BASE` atlas texels, as a distance field reaching
// `TEXT_SPREAD` texels past the text's edge.
const TEXT_BASE: f32 = 32.0;
const TEXT_SPREAD: f32 = 8.0;

// Most text codes a mark asks the host to set per texts pass.
const WANTED: u32 = 64u;
// Labels claim the screen cells their text covers, `LABEL_CELL` CSS pixels square, over the view
// and `LABEL_MARGIN` of its size beyond each side. Until its text is set, a label claims space for
// text `LABEL_GUESS` times its size wide.
const LABEL_CELL: f32 = 8.0;
const LABEL_MARGIN: f32 = 0.25;
const LABEL_GUESS: f32 = 4.0;

// Row state flags, in the last word of each row's kind words.
const VISIBLE: u32 = 1u;
// The row has a position, from its data or from the scene's layout.
const PLACED: u32 = 2u;
const DASH: u32 = 4u;
// During a transition, a row that appears fades in, and one that disappears or left fades out.
const FADE_IN: u32 = 8u;
const FADE_OUT: u32 = 16u;
// The row entered with this change, so it has no old state to ease from.
const ENTERING: u32 = 32u;
// The vertex's size is in position units, or it has its own height. Any mark reading the vertex
// needs these to compute its size in pixels.
const HALF_UNITS: u32 = 64u;
const OWN_HEIGHT: u32 = 128u;

// Mark kinds.
const MARK_VERTICES: u32 = 0u;
const MARK_EDGES: u32 = 1u;
const MARK_LINES: u32 = 3u;
const MARK_AREAS: u32 = 4u;

// Primitives.
const POINTS: u32 = 0u;
const STROKES: u32 = 1u;
const TRIANGLES: u32 = 2u;

// Path kinds, the source of a stroke's points. ENDS: two vertices, joined straight, along a great
// circle, or through bends. TRACE: samples across the axis. GEOMETRY: a geometry column's points.
// Areas use GEOMETRY, three points per triangle.
const PATH_ENDS: u32 = 0u;
const PATH_TRACE: u32 = 1u;
const PATH_GEOMETRY: u32 = 2u;
// A pole, from each row's own vertex down to the ground below it.
const PATH_POLES: u32 = 3u;
// Endpoint paths that can also read a declared bends column.
const PATH_BENDS: u32 = 4u;

// Mark flags.
const SIZED: u32 = 1u;
// The mark's strokes carry markers (see `lib/along.wesl`), so its records measure distances along.
const STROKE_MARKED: u32 = 2u;
const ENDS_COLOR: u32 = 4u;
const GEODESIC: u32 = 8u;
const STATUS: u32 = 16u;
const LABELED: u32 = 32u;
const STEP_BEFORE: u32 = 64u;
const STEP_AFTER: u32 = 128u;
// Distances along the mark's paths are in position units, for comets spaced in them, or on a plane
// seen straight down, where the screen scales them evenly. Otherwise they are in CSS pixels on
// screen.
const ALONG_UNITS: u32 = 256u;
// Label words hold each row's offset, each in position units where its flag says, and otherwise in
// CSS pixels. Without them, the mark's uniform holds the offset of every row.
const LABEL_OFFSET_BY_ROW: u32 = 512u;
const LABEL_RIGHT_UNITS: u32 = 1024u;
const LABEL_DOWN_UNITS: u32 = 2048u;
// The mark's markers turn by each row's bearing, which follows the marker's inputs among the row's
// extra words.
const TURNS: u32 = 4096u;
// The mark says where along its path a row's color goes from its first to its second (see
// `blend_on` in `lib/along.wesl`).
const STROKE_BLENDED: u32 = 262144u;
// The mark's own comet width is in position units, not CSS pixels.
const FLOW_WIDTH_UNITS: u32 = 524288u;
// A line on a plot colors each sample by its coordinate, not by a field's value there (see
// `trace_color` in `lib/trace.wesl`).
const COLOR_COORDINATES: u32 = 1048576u;
// A line of `[x, y]` draws each sample's coordinate across the plot, and its trace's field up it
// (see `trace_entry` in `lib/trace.wesl`).
const TRACE_ACROSS_COORDINATE: u32 = 2097152u;
// A mark's glow has a tint of its own.
const GLOW_TINT: u32 = 4194304u;
// A line of `[x, y]` draws its trace's field across the plot, and each sample's coordinate up it.
const TRACE_UP_COORDINATE: u32 = 8388608u;
// A label word holds each row's place. Otherwise the four bits from `LABEL_PLACE_SHIFT` hold the
// place of every row, as a number from 1 to 8 in `Place`'s order, or 0 for none.
const LABEL_PLACED_BY_ROW: u32 = 8192u;
const LABEL_PLACE_SHIFT: u32 = 14u;

// A mark's values (`mark.values`, read with `mark_value` in `lib/state.wesl`): each is the same for
// every row, or where its bit of `mark.by_row` is set, the row word that holds each row's.
// SIZE_RANGE: the CSS pixels a vertex's half size or a stroke's width stays within, packed (see
// `pack_range`). FLOW_WIDTH, FLOW_LENGTH: a comet's head width and tail length. BLEND_FROM,
// BLEND_TO: the fractions of a path where its color starts and ends changing. GLOW_OPACITY: the
// glow's opacity. TRACE_SCALE, TRACE_OFFSET: what a line on a plot draws up it at, its field's
// values or the coordinate, each times the scale plus the offset. COLOR_SCALE, COLOR_OFFSET: the
// same for what a line on a plot colors each sample by. TRACE_X_SCALE, TRACE_X_OFFSET: the same for
// what a line of `[x, y]` draws across the plot.
const VALUE_SIZE_RANGE: u32 = 0u;
const VALUE_FLOW_WIDTH: u32 = 1u;
const VALUE_FLOW_LENGTH: u32 = 2u;
const VALUE_BLEND_FROM: u32 = 3u;
const VALUE_BLEND_TO: u32 = 4u;
const VALUE_GLOW_OPACITY: u32 = 5u;
const VALUE_TRACE_SCALE: u32 = 6u;
const VALUE_TRACE_OFFSET: u32 = 7u;
const VALUE_COLOR_SCALE: u32 = 8u;
const VALUE_COLOR_OFFSET: u32 = 9u;
const VALUE_TRACE_X_SCALE: u32 = 10u;
const VALUE_TRACE_X_OFFSET: u32 = 11u;
const VALUES: u32 = 12u;

// The draws that bind a copy of a mark's uniform. ROWS: its rows, and every pass but the draws.
// OPAQUE: only the pixels its rows cover fully, which draw first where depth varies. COMETS: only
// its comets, over its rows.
const DRAW_ROWS: u32 = 0u;
const DRAW_OPAQUE: u32 = 1u;
const DRAW_COMETS: u32 = 2u;

// The last word of a trace point's record. Its low bits are the rows in the value page it reads.
// TRACE_COUNT: where the number of entries it reads starts, at most TRACE_MOST, one after the
// other in that page. TRACE_GREATEST: set when it draws the greatest of them, else the least.
const TRACE_ROWS: u32 = 0xFFFFu;
const TRACE_COUNT: u32 = 16u;
const TRACE_MOST: u32 = 8u;
const TRACE_GREATEST: u32 = 0x80000000u;

// Focus bits per row. SELECTED and HOVERED mark the selected and hovered rows, and RELATED_SELECTED
// and RELATED_HOVERED the rows one reference from them. Any of these makes a row lit, and the focus
// draw redraws lit rows over everything. FIT marks the rows a fit measures.
const SELECTED: u32 = 1u;
const HOVERED: u32 = 2u;
const FIT: u32 = 4u;
const RELATED_SELECTED: u32 = 8u;
const RELATED_HOVERED: u32 = 16u;
const RELATED: u32 = 24u;
const LIT: u32 = 27u;

// Words per mark in the extents buffer, as order-preserving bits (`ordered`): the complements of
// the least x, y, and z, then the greatest x, y, and z, then the widest margin in CSS pixels that
// markers keep at any zoom.
const EXTENT_WORDS: u32 = 8u;

// A hover returns the same hit record as a pick, then four words that end with the mark (NONE
// for no hit). A locate query writes the three before it: where a located row lies on screen, and
// whether it shows. Query results follow the probe's `PROBE_WORDS` words.
const PROBE_LOCATE_X: u32 = 12u;
const PROBE_LOCATE_Y: u32 = 13u;
const PROBE_LOCATED: u32 = 14u;
const PROBE_MARK: u32 = 15u;
const PROBE_WORDS: u32 = 16u;

// How far inside a row a hit records its distance from, in CSS pixels. Among the rows and
// segments a probe lies within, the one whose middle it lies nearest comes first.
const PROBE_INSIDE: f32 = 1024.0;

// Words per hit, as three quads: held row, distance in 1/64 CSS pixel from `PROBE_INSIDE` inside
// the row, part, and screen x; screen y, depth, and on a trace, the value drawn up the plot at the
// hit and which entry of the nearer point gave its value; then how far along its segment the hit
// lies, the value drawn across the plot there for a line of `[x, y]`, and two unused words.
const HIT_WORDS: u32 = 12u;

// Overlay sprites.
const SPRITE_LINE: u32 = 0u;
const SPRITE_TEXT: u32 = 1u;
const SPRITE_BOX: u32 = 2u;
const SPRITE_FILL: u32 = 3u;

// Spaces.
const SPACE_EARTH: u32 = 0u;
const SPACE_PLANE: u32 = 1u;
const SPACE_PLOT: u32 = 2u;

// Built-in markers and shapes.
const MARKER_SHAPE: u32 = 0u;
const MARKER_GAUGE: u32 = 1u;
const MARKER_PIE: u32 = 2u;
const MARKER_BLOCK: u32 = 3u;
const MARKER_ICON: u32 = 4u;
const MARKER_SYMBOL: u32 = 6u;
// Draws nothing: the row keeps its place and its label.
const MARKER_NONE: u32 = 7u;
// Texels across a layer of the marker pictures: an icon's image, or a symbol's distance field. A
// field reaches `SYMBOL_MARGIN` of its box's half size past the box, so a stroke on the box's edge
// keeps its outer half, and holds `SYMBOL_SPREAD` texels of distance each side of the outline.
const ICON_SIZE: f32 = 64.0;
const SYMBOL_MARGIN: f32 = 0.25;
const SYMBOL_SPREAD: f32 = 8.0;
const SHAPE_ELLIPSE: u32 = 0u;
const SHAPE_RECTANGLE: u32 = 1u;
const SHAPE_ROUNDED: u32 = 2u;
const SHAPE_DIAMOND: u32 = 3u;

// A stroke mark's markers (see `lib/along.wesl`): at most `STROKE_MARKERS`, each described in the
// mark's uniform by `STROKE_MARKER_WORDS` words, two texels. A descriptor holds its flags, with
// the row word of its `visible` flag above `ALONG_VISIBLE_SHIFT`, the fraction of the path it sits
// at, how far it moves from there along the path, and its size, then its color and the CSS pixels
// its size stays within, packed (see `pack_range`). A word holds a value, or where its `_ROW` flag
// is set, the row word that holds each row's.
const STROKE_MARKERS: u32 = 4u;
const STROKE_MARKER_WORDS: u32 = 8u;
const ALONG_FLAGS: u32 = 0u;
const ALONG_AT: u32 = 1u;
const ALONG_OFFSET: u32 = 2u;
const ALONG_SIZE: u32 = 3u;
const ALONG_COLOR: u32 = 4u;
const ALONG_RANGE: u32 = 5u;
const ALONG_VISIBLE_SHIFT: u32 = 16u;
// It sits where the stroke starts, or ends, not at a fraction.
const ALONG_START: u32 = 1u;
const ALONG_END: u32 = 2u;
const ALONG_AT_ROW: u32 = 4u;
const ALONG_OFFSET_ROW: u32 = 1024u;
const ALONG_RANGE_ROW: u32 = 2048u;
const ALONG_SIZE_ROW: u32 = 8u;
const ALONG_COLOR_ROW: u32 = 16u;
const ALONG_VISIBLE_ROW: u32 = 32u;
// Its size, or its offset, is in position units.
const ALONG_SIZE_UNITS: u32 = 64u;
const ALONG_OFFSET_UNITS: u32 = 128u;
// It has a color of its own. Otherwise it takes the stroke's there.
const ALONG_COLOR_OWN: u32 = 256u;
// The descriptor describes a marker. A mark with fewer markers leaves the rest unset.
const ALONG_PRESENT: u32 = 512u;

// Colormap kinds.
const COLORMAP_SEQUENTIAL: u32 = 0u;
const COLORMAP_DIVERGING: u32 = 1u;
const COLORMAP_CYCLIC: u32 = 2u;
const COLORMAP_CATEGORICAL: u32 = 3u;

// Theme slots: colors are packed RGBA8, sizes are f32 bits.
const THEME_VERTEX: u32 = 0u;
const THEME_VERTEX_RADIUS: u32 = 1u;
const THEME_EDGE: u32 = 2u;
const THEME_EDGE_WIDTH: u32 = 3u;
const THEME_LINE: u32 = 4u;
const THEME_LINE_WIDTH: u32 = 5u;
const THEME_AREA: u32 = 6u;
const THEME_TEXT: u32 = 7u;
// The color a colormap gives a missing value.
const THEME_MISSING: u32 = 8u;
// A fully transparent color, which a missing status draws.
const THEME_CLEAR: u32 = 9u;
// The corner radius of block markers, in CSS pixels.
const THEME_CORNER: u32 = 10u;
// The width of the background-colored band beside edges, and beside lines, in CSS pixels.
const THEME_EDGE_HALO: u32 = 11u;
const THEME_LINE_HALO: u32 = 12u;
// The opacity of the area a line fills.
const THEME_LINE_FILL: u32 = 13u;
const THEME_SLOTS: u32 = 16u;

// The unit of comet spacing and length: CSS pixels or position units.
const FLOW_PX: u32 = 0u;
const FLOW_UNITS: u32 = 1u;

// Backdrop grids.
const GRID_OFF: u32 = 0u;
const GRID_LINES: u32 = 1u;
const GRID_DOTS: u32 = 2u;

// List header words. ITEMS: the item count. COUNTS and ENTRIES: where the per-item counts and
// entries start. The scan turns the counts in place into each item's first
// entry, followed by the total.
const LIST_ITEMS: u32 = 0u;
const LIST_COUNTS: u32 = 1u;
const LIST_ENTRIES: u32 = 2u;
// How many entries the list keeps. Entries past it are counted but not written.
const LIST_KEPT: u32 = 3u;
const LIST_HEADER: u32 = 4u;
// Per-frame values every raster pass reads.
struct Frame {
    center_hi: vec2f,
    center_lo: vec2f,
    pointer: vec2f,
    // The probe's point in CSS pixels. `query` holds the running query's box (`boxed`), point and
    // radius (`hits`), or drawn row (`locate`).
    probe: vec2f,
    query: vec4f,
    space: u32,
    globe: f32,
    mercator_y: f32,
    probe_radius: f32,
    elapsed: f32,
    // 1 while the selection lights rows of this view, so the others dim.
    selecting: u32,
    // 1 while a fit measures only the rows marked FIT.
    fitting: u32,
    // 1 when the target stores linear color (an sRGB format), so outputs convert from sRGB.
    linear: u32,
    // How far comets show, from 0 while the camera moves to 1 once it rests.
    flow_shown: f32,
    zoom: f32,
    // The grid on a plane or the earth: its kind, how far its finer step has faded in (0 to 1),
    // and the width of a line in CSS pixels. `grid_step` holds the two steps its lines lie at, the
    // finer then the coarser, in position units. `grid_phase` holds the camera's center as a
    // fraction of each step: x and y for the finer, then for the coarser.
    grid_kind: u32,
    grid_fade: f32,
    grid_width: f32,
    grid_step: vec2f,
    grid_phase: vec4f,
    background: vec4f,
    // The earth's ground color.
    ground: vec4f,
    grid_color: vec4f,
    // Direction toward the sun in earth-fixed coordinates (x toward 0° longitude on the equator, z
    // toward the north pole), with night's brightness in w. All zero when daylight is off.
    sun: vec4f,
    // Color of the atmosphere around the globe. Clear when the earth has none.
    atmosphere: vec4f,
    // What the probe may find. A keys' step passes over the row the keys point at (held row y of
    // mark x), keeps to an area (left, top, right, bottom) off `probe_covers` boxes, and for an
    // arrow keeps within 45° of its way. The hover's allows every row.
    probe_area: vec4f,
    probe_cover: array<vec4f, 4>,
    probe_way: vec2f,
    probe_skip: vec2u,
    probe_covers: u32,
    // The camera latitude's basis and sphere radius, computed once per frame.
    latitude_sin: f32,
    latitude_cos: f32,
    globe_radius: f32,
}

// The view's camera, which every pass projects through.
struct Eye {
    clip_from_world: mat4x4f,
    world_from_clip: mat4x4f,
    // The camera's position in world units.
    position: vec4f,
    // The target's size in CSS pixels.
    size: vec2f,
    px_per_unit: vec2f,
    // Target pixels per CSS pixel.
    pixel_ratio: f32,
    // How much of its elevation a row appears raised by: 0 looking straight down, where elevation
    // sets only depth, easing to 1 as the camera tilts. See `world`.
    parallax: f32,
}

// One mark's parameters, at a 256-byte aligned dynamic offset.
struct Mark {
    index: u32,
    kind: u32,
    primitive: u32,
    // Drawn rows, and the rows after them that left and are fading out.
    rows: u32,
    exits: u32,
    // Held rows: the rows the mark keeps evaluated on the GPU, leaving rows included. For a table
    // drawn whole, these are its rows. For a paged table, they are the rows of its slots. Every
    // per-row word belongs to a held row, in pages of `PAGE_ROWS` held rows listed by page tables
    // in the program.
    held: u32,
    // Where the program lists the drawn rows as runs of held rows, and where the lists buffer holds
    // each drawn row's word expanded from them. `drawn` is NONE when drawn row `i` is held row `i`,
    // as for a table drawn whole.
    row_runs: u32,
    drawn: u32,
    // Fade progress of tiles entering and leaving, from 0 to 1.
    reveal: f32,
    // The page table of each row's words: `stride` kind words, then `extras` extra words.
    state: u32,
    stride: u32,
    extras: u32,
    // During a transition, the page tables of each row's words as shown when it began (`frozen`)
    // and as its channels now evaluate them (`settled`). NONE otherwise. `motion` is its eased
    // progress, from 0 to 1.
    frozen: u32,
    settled: u32,
    motion: f32,
    // Where the program holds each row word's blend (`BLEND_*`), one word per row word.
    blends: u32,
    // The page table of each row's focus word.
    focus: u32,
    domains: u32,
    columns: u32,
    ranges: u32,
    code: u32,
    constants: u32,
    ends: u32,
    // Endpoint state page tables and record widths, shared by every segment of this mark.
    // Keeping these descriptors here avoids reloading them for every quad corner.
    from_state: u32,
    from_stride: u32,
    to_state: u32,
    to_stride: u32,
    channels: u32,
    reductions: u32,
    mask: u32,
    units: u32,
    flags: u32,
    marker: u32,
    shape: u32,
    corner: f32,
    // A pie's hole. For a symbol, the width its path is stroked at, in CSS pixels.
    hole: f32,
    // Marker inputs: how many in the low byte, and above it the extra word of the first (see
    // `packed_inputs`). `palette` is where the marker's palette starts in the program.
    inputs: u32,
    palette: u32,
    // Absolute trace-cursor address (or NONE), visible points, and resident row blocks.
    trace: u32,
    trace_points: u32,
    trace_rows: u32,
    trace_capacity: u32,
    trace_head: u32,
    // Segments per row when every row has the same count. NONE when the segment list numbers them.
    per_row: u32,
    // Where the mark's segment list header starts in the lists buffer.
    list: u32,
    // Where the lists buffer holds the order the mark draws its instances in, lowest first: the
    // header of its digit counts, then the instance at each position. NONE when they draw in the
    // order they are numbered.
    height_order: u32,
    // The mark's first paint record. NONE for a mark whose draws place their own instances.
    screen_first: u32,
    // Where the mark's remap words start, while `gather` freezes its transition.
    remap: u32,
    // The rows the focus draw lights: where they start in the focused buffer, and the
    // instances per row (one for a point, the most segments of any lit path).
    focused: u32,
    pieces: u32,
    // Program columns, NONE when absent: the geometry a stroke's path follows (a net's star, bends,
    // or a line's path), that geometry at the start of the transition, and each edge's lane among
    // edges joining the same two vertices.
    geometry: u32,
    frozen_geometry: u32,
    lane: u32,
    // `label`: the extra word holding the label's code or number, or NONE. The next three are
    // offsets in the labels texture: four words per text run, per-row claim metadata, and
    // per-row screen placement. `number` says how a number label writes its number, NONE for
    // a text label. The size, and how far a label moves from its place (right, then down), are in
    // CSS pixels at this frame's zoom.
    label: u32,
    runs: u32,
    label_metadata: u32,
    label_positions: u32,
    number: u32,
    label_size: f32,
    label_right: f32,
    label_down: f32,
    // The draw that binds this copy of the mark's uniform: a `DRAW_` code.
    draw: u32,
    // Which of `values` are row words (see the `VALUE_` codes): bit `k` for value `k`.
    by_row: u32,
    // The mark's glow (see `lib/glow.wesl`): how far it reaches in CSS pixels, and its tint
    // (`GLOW_TINT`).
    glow_radius: f32,
    glow_color: u32,
    // How far along the axis a trace's dashes start, in CSS pixels: the page a slate's draw draws
    // into starts that far along (see `view/slate.rs`). 0 for any other draw.
    phase: f32,
    // What a line on a plot fills to (see `draw/fills.wesl`): the records of the sampled field it
    // fills to, laid out as the trace's, and where their ring starts, or NONE and the value it
    // fills to, at the trace's scale. NaN for a line that fills nothing.
    fill: u32,
    fill_head: u32,
    fill_value: f32,
    // What a line of `[x, y]` draws across the plot (see `trace_entry` in `lib/trace.wesl`): the
    // records of that field, laid out as the trace's, or the trace's own where a side draws the
    // coordinate (`TRACE_ACROSS_COORDINATE`, `TRACE_UP_COORDINATE`), and where their ring starts,
    // or NONE for a line across the axis coordinate.
    trace_x: u32,
    trace_x_head: u32,
    // How a line on a plot colors each sample, where its color maps a sampled field or the
    // coordinate through a colormap (see `sample_color` in `lib/trace.wesl`): the records of that
    // field, laid out as the trace's, or the trace's own for the coordinate (`COLOR_COORDINATES`),
    // and where their ring starts, or NONE where each row takes one color. The colormap's layer and
    // kind (`layer | kind << 16`), its domain's ends on its curve, and the curve's center and
    // exponent.
    color: u32,
    color_head: u32,
    colormap: u32,
    color_low: f32,
    color_high: f32,
    color_center: f32,
    color_exponent: f32,
    // How the mark looks, from its theme or else the scene's (see `Theme`), lengths in CSS
    // pixels: the hover and selection glow's reach, the opacity of rows outside a selection, the
    // scale of a hovered vertex, the dash period, the comet spacing in `flow_unit`, the space
    // between parallel edges and how they converge (a `CONVERGE_` code), and the halo of label
    // text.
    focus_glow: f32,
    dim: f32,
    grow: f32,
    dash: f32,
    flow_spacing: f32,
    flow_unit: u32,
    // Comets: the seconds the travel pass adds to rows' travel this frame, and the seconds comets
    // have moved on since their rows' travel was written.
    flow_step: f32,
    flow_time: f32,
    gap: f32,
    converge: u32,
    text_halo: f32,
    // The glow colors of hovered and selected rows (a negative red keeps each row's own), the
    // comet color, and the theme's values in `THEME_` slots.
    hover: vec4f,
    selected: vec4f,
    flow: vec4f,
    theme: array<vec4u, 4>,
    // The values a row may hold its own of (see the `VALUE_` codes).
    values: array<vec4u, 3>,
    // The markers along a stroke mark's strokes: `STROKE_MARKER_WORDS` words each (see
    // `lib/along.wesl`). The copy a marker's draw binds describes that marker first, and the copy
    // that shows a slate places it in the first two (see `draw/slate.wesl`).
    markers: array<vec4u, 8>,
}

// An overlay sprite in CSS pixels: a line, box, fill, or run of text, drawn over the marks.
struct Sprite {
    // A line's ends, or opposite corners of a rectangle (top left and bottom right for text).
    a: vec2f,
    b: vec2f,
    // A text's rectangle in the atlas, texels.
    uv: vec4f,
    color: vec4f,
    width: f32,
    kind: u32,
}

// One panel of a shot, composed into output bytes: RGBA rows for an image, or NV12 planes for a
// video encoder. Sizes are in the shot's pixels.
struct Compose {
    // The panel's top-left position in the picture.
    origin: vec2u,
    // Whether pixels keep their alpha, for an image of a transparent shot.
    alpha: u32,
    padding: u32,
    // The color where no panel draws, as straight-alpha sRGB.
    background: vec4f,
}
