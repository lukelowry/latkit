//! Compiles expressions to bytecode. Each channel of a mark is a range of ops ending in a store.
//!
//! Compilation type-checks expressions against the data's fields and records each channel's
//! inputs, so the view re-evaluates a channel only when one of its inputs changes.

use std::ops::BitOr;
use std::sync::Arc;

use super::linear::{Read, Terms, linear};
use super::{Binary, Colormap, ColormapKind, Curve, Domain, Expr, FieldRef, Mapping, Node, State, Unary};
use crate::gpu::shaders as wgsl;
use crate::{Error, Kind, Name, Result};

/// The kinds of input a channel reads, so the view knows when to re-evaluate it.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Deps(u8);

impl Deps {
    pub(crate) const DATA: Deps = Deps(1);
    pub(crate) const SAMPLES: Deps = Deps(2);
    pub(crate) const TIME: Deps = Deps(4);
    pub(crate) const POINTER: Deps = Deps(8);
    pub(crate) const FOCUS: Deps = Deps(16);
    pub(crate) const DOMAIN: Deps = Deps(32);
    pub(crate) const CAMERA: Deps = Deps(64);
    pub(crate) const COORDINATE: Deps = Deps(128);

    pub(crate) fn intersects(self, other: Deps) -> bool {
        self.0 & other.0 != 0
    }
}

impl BitOr for Deps {
    type Output = Deps;

    fn bitor(self, other: Deps) -> Deps {
        Deps(self.0 | other.0)
    }
}

impl std::ops::BitOrAssign for Deps {
    fn bitor_assign(&mut self, other: Deps) {
        self.0 |= other.0;
    }
}

/// Which words of a column's pages a program reads.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Words {
    /// Numbers as `f32`, booleans as 0 or 1.
    Values,
    /// Text as dictionary codes.
    Codes,
    /// Referenced rows as `u32`, `NONE` where the reference is unset. Where the referenced table
    /// is drawn in an order of its own, these are the rows' places in that order.
    Bits,
    /// Referenced rows as `u32`, as their table lists them however it is drawn, `NONE` where the
    /// reference is unset. A field read through the reference reads these rows.
    Rows,
    /// A point's x.
    X,
    /// A point's y.
    Y,
    /// A geometry's points per row: the page's row count, each row's first point index and the end
    /// index, then every point's x and y. A missing point separates parts.
    Path,
}

/// A column a program reads: from the mark's own table, from another table, or from the derived
/// table the view keeps alongside the mark's table, row for row. A row reads another table's row
/// with the same id, or with `through`, the row its reference names.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct ColumnUse {
    pub(crate) from: Option<(Name, Name)>,
    /// The program column holding the rows of a reference field of the mark's table, when each
    /// row reads the row of `from` that its reference names.
    pub(crate) through: Option<u32>,
    /// Whether `from` is another table than the reference names, where each row reads the row
    /// with the id its reference names.
    pub(crate) by_id: bool,
    pub(crate) derived: bool,
    pub(crate) name: Name,
    pub(crate) words: Words,
    pub(crate) sampled: bool,
    pub(crate) step: bool,
    /// How far behind the shown coordinate a sampled column is read, in axis units, as the bits of
    /// an `f64`, which compare and hash.
    pub(crate) lag: u64,
    /// Also read the low part that `f32` loses from an `f64`, for full-precision positions.
    pub(crate) low: bool,
    /// Read at every frame in view, like a line that traces the field.
    pub(crate) trace: bool,
}

impl ColumnUse {
    /// The mark's own field `name`, read as `words`.
    fn own(name: impl Into<Name>, words: Words) -> ColumnUse {
        ColumnUse {
            from: None,
            through: None,
            by_id: false,
            derived: false,
            name: name.into(),
            words,
            sampled: false,
            step: false,
            lag: 0,
            low: false,
            trace: false,
        }
    }

    /// The join this column reads through, if any: the table read, and the reference column whose
    /// ids find its rows, or `None` for the mark's own ids. A field of the table a reference names
    /// joins nothing, since the reference's rows are a column of the program.
    pub(crate) fn join(&self) -> Option<JoinUse<'_>> {
        let from = self.from.as_ref()?;
        (self.through.is_none() || self.by_id).then_some((from, self.through))
    }

    /// The derived field `name`, read as `words`.
    fn derived(name: impl Into<Name>, words: Words) -> ColumnUse {
        ColumnUse { derived: true, ..ColumnUse::own(name, words) }
    }
}

/// A join by id: the dataset and table read, and the program column of the reference whose ids
/// find each row's row there, or `None` for the mark's own ids.
pub(crate) type JoinUse<'a> = (&'a (Name, Name), Option<u32>);

/// One end of each row of a mark: the vertex table it references, and the program column of the
/// reference field. The column is `NONE` when the end is the row's own vertex, as for a pole.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct EndUse {
    pub(crate) table: Name,
    pub(crate) column: u32,
}

/// A constant that holds `text`'s dictionary code in `column`. The view fills it in.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct TextUse {
    pub(crate) constant: u32,
    pub(crate) column: u32,
    pub(crate) text: Arc<str>,
}

/// A mark's compiled channels and their inputs.
#[derive(Clone, Default, PartialEq, Debug)]
pub(crate) struct Program {
    pub(crate) code: Vec<[u32; 4]>,
    pub(crate) constants: Vec<u32>,
    /// Where the domain record of the mapping the mark's color maps through starts in `constants`:
    /// the first colormap of its color (see [`Expr::colormap_of`]), which its legend shows.
    pub(crate) color_domain: Option<usize>,
    /// Op ranges of every channel, then of every reduction.
    pub(crate) ranges: Vec<[u32; 2]>,
    pub(crate) channels: Vec<Channel>,
    /// The [`Reads`] of each fitted domain's input, then the inputs themselves. For a paged table,
    /// a domain whose input reads only data (no view state or derived fields) is fitted on the CPU
    /// over all rows.
    pub(crate) domains: Vec<Reads>,
    pub(crate) fitted: Vec<Expr>,
    pub(crate) columns: Vec<ColumnUse>,
    pub(crate) texts: Vec<TextUse>,
    /// Each colormap op's index in `code`, with its colormap. The view writes the op's texture
    /// layer.
    pub(crate) colormaps: Vec<(u32, Colormap)>,
    /// Each row's ends, in order. The end pass writes the GPU row holding end `i` into kind word
    /// `i`.
    pub(crate) ends: Vec<EndUse>,
    /// Each domain spanning a sampled field's values or axis coordinates. The view fills in its
    /// ends.
    pub(crate) extents: Vec<Extent>,
    /// The constant that holds the axis coordinate shown, which the view fills in.
    pub(crate) coordinate: Option<u32>,
    /// Bit mask of the state words stored in position units.
    pub(crate) units: u32,
}

/// A domain spanning a sampled field's values, or with `coordinates`, its samples' axis
/// coordinates: the constant its record starts at, the field, of the row or joined to it, and its
/// column, the scale and offset its mapping's input reads them at, and the curve its ends lie on.
/// It spans all the field holds, or with `drawn`, what the field's trace draws. A domain over every
/// value is `shared` by every mark of a view that maps the same input through the same colormap.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Extent {
    pub(crate) constant: u32,
    pub(crate) field: FieldRef,
    pub(crate) column: u32,
    pub(crate) coordinates: bool,
    pub(crate) terms: Terms,
    pub(crate) curve: Curve,
    pub(crate) drawn: bool,
    pub(crate) shared: Option<Arc<Sharing>>,
}

/// What the marks sharing a domain over every value map: the input, and the colormap, or `None`
/// for a scale.
pub(crate) type Sharing = (Expr, Option<Colormap>);

impl Extent {
    /// The record's ends for what the domain spans, from `least` to `greatest` as its input reads
    /// them: at their scale and offset.
    pub(crate) fn ends(&self, [least, greatest]: [f64; 2]) -> [f32; 2] {
        let curved = [least, greatest].map(|v| self.curve.apply(v));
        self.curve.ends(curved).map(|v| v as f32)
    }
}

/// What a line on a plot colors each sample by: the values of the field of traced column `column`,
/// or with `coordinates`, its samples' axis coordinates, and the scale and offset its mapping reads
/// them at.
#[derive(Clone, Debug)]
pub(crate) struct Sampled {
    pub(crate) column: u32,
    pub(crate) coordinates: bool,
    pub(crate) terms: Terms,
}

/// The inputs of a channel or a fitted domain: kinds of input, and which of the program's columns.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct Reads {
    pub(crate) deps: Deps,
    /// Bit `i` for column `i`. Bit 63 also covers every column after it.
    pub(crate) columns: u64,
}

impl Reads {
    pub(crate) fn column(index: usize) -> u64 {
        1 << index.min(63)
    }
}

#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Channel {
    pub(crate) name: Name,
    pub(crate) reads: Reads,
    /// Whether its value eases when it changes. A label's text changes at once, and so do a
    /// trace's scale and offset.
    pub(crate) eases: bool,
}

impl Program {
    /// The fitted domain of the mark's color, by its place among the reductions, when its mapping
    /// fits its input.
    pub(crate) fn color_fit(&self) -> Option<usize> {
        let at = self.color_domain?;
        (self.constants[at] & wgsl::DOMAIN_FITTED != 0).then(|| self.constants[at + 3] as usize)
    }

    /// The kinds of input all channels read together.
    pub(crate) fn reads(&self) -> Deps {
        self.channels.iter().fold(Deps::default(), |all, c| all | c.reads.deps)
    }
}

/// Where a channel stores its value. A fallback is the theme slot a missing value takes. `unset` is
/// a flag's value when its option is unset.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Store {
    Number {
        word: u32,
        fallback: Option<u32>,
    },
    Size {
        word: u32,
        units: bool,
        fallback: Option<u32>,
    },
    Color {
        word: u32,
        fallback: u32,
    },
    Flag {
        word: u32,
        bit: u32,
        unset: bool,
    },
    /// One end of the range of CSS pixels `word` packs: its upper end, or its lower.
    Range {
        word: u32,
        upper: bool,
    },
}

impl Store {
    /// What an unset option stores: a flag's unset value, the theme's value where there is a
    /// fallback, and otherwise 0.
    fn unset(self) -> Expr {
        match self {
            Store::Flag { unset, .. } => unset.into(),
            Store::Range { upper, .. } => if upper { f64::INFINITY } else { 0.0 }.into(),
            Store::Number { fallback: None, .. } | Store::Size { fallback: None, .. } => 0.0.into(),
            Store::Number { .. } | Store::Size { .. } | Store::Color { .. } => Expr::missing(),
        }
    }
}

/// The fields a mark's expressions can read.
pub(crate) trait Fields {
    /// The kind of `name` in the mark's table, or in `from`'s table.
    fn kind(&self, from: Option<&(Name, Name)>, name: &str) -> Option<Kind>;
    /// The table that reference field `name` of the mark's table points to.
    fn target(&self, name: &str) -> Option<Name>;
    /// The dataset and table that reference field `name` of the mark's table points to: the
    /// mark's own dataset, and `target`.
    fn through(&self, name: &str) -> Option<(Name, Name)>;
    /// Whether `name` holds no value yet, so its kind is not fixed. Such a field reads as missing,
    /// whatever kind its use needs.
    fn empty(&self, from: Option<&(Name, Name)>, name: &str) -> bool;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ty {
    Number,
    Bool,
    Color,
    Text,
}

const NONE: u32 = wgsl::NONE;

pub(crate) struct Compiler<'a> {
    fields: &'a dyn Fields,
    /// The mapping the mark's color maps through, found by address as the color compiles.
    color: Option<&'a Mapping>,
    program: Program,
    depth: u32,
    deps: Deps,
    columns_read: u64,
    /// Code of each fitted domain's reduction, placed after the channels by `finish`.
    reductions: Vec<Vec<[u32; 4]>>,
    reducing: bool,
    /// The constants that expressions share: each holds a value written in the scene. The others
    /// are filled in by the view, such as a text's code or a history's range, so a value that
    /// happens to equal one never shares it.
    shared: Vec<u32>,
    /// Why options did not fit the data. Each such option stores what it stores unset.
    pub(crate) failures: Vec<Error>,
}

fn invalid(reason: impl Into<std::borrow::Cow<'static, str>>) -> Error {
    Error::invalid(reason)
}

impl<'a> Compiler<'a> {
    pub(crate) fn new(fields: &'a dyn Fields, color: Option<&'a Mapping>) -> Compiler<'a> {
        Compiler {
            fields,
            color,
            program: Program::default(),
            depth: 0,
            deps: Deps::default(),
            columns_read: 0,
            reductions: Vec::new(),
            reducing: false,
            shared: Vec::new(),
            failures: Vec::new(),
        }
    }

    /// The kind of field `name` of the mark's table.
    pub(crate) fn kind(&self, name: &str) -> Option<Kind> {
        self.fields.kind(None, name)
    }

    /// Compiles `expr` into channel `name`, stored by `store`. When `expr` does not fit the data,
    /// such as a missing field or one of the wrong kind, the channel stores what the option stores
    /// unset, and the error joins `failures`.
    pub(crate) fn channel(&mut self, name: &str, expr: &Expr, store: Store) -> Result<()> {
        if self.option(|c| c.stored(name, expr, store)).is_none() {
            self.stored(name, &store.unset(), store)?;
        }
        Ok(())
    }

    fn stored(&mut self, name: &str, expr: &Expr, store: Store) -> Result<()> {
        let start = self.begin();
        self.store(expr, store).map_err(|e| e.at(name))?;
        self.close(name, start);
        Ok(())
    }

    /// Runs `compile` for an option that may not fit the data. If it fails, it adds nothing to the
    /// program, its error joins `failures`, and this returns `None`.
    pub(crate) fn option<T>(&mut self, compile: impl FnOnce(&mut Self) -> Result<T>) -> Option<T> {
        let (program, reductions, shared) = (self.program.clone(), self.reductions.len(), self.shared.len());
        match compile(self) {
            Ok(value) => Some(value),
            Err(error) => {
                (self.program, self.reducing) = (program, false);
                self.reductions.truncate(reductions);
                self.shared.truncate(shared);
                self.failures.push(error);
                None
            }
        }
    }

    /// Runs `compile` for the part of an option at `step`, which its errors and failures name.
    pub(crate) fn within<T>(
        &mut self,
        step: impl Into<crate::Step>,
        compile: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let step = step.into();
        let before = self.failures.len();
        let compiled = compile(self).map_err(|e| e.at(step.clone()));
        for failure in &mut self.failures[before..] {
            *failure = failure.clone().at(step.clone());
        }
        compiled
    }

    /// Compiles a position channel. Plain number fields and point fields keep full precision. With
    /// `laid`, a row whose data gives no position takes the place the scene's layout gave it, read
    /// from the derived fields `x` and `y` at full precision.
    pub(crate) fn position(&mut self, x: &Expr, y: &Expr, word: u32, laid: bool) -> Result<()> {
        let start = self.begin();
        if let (Some(cx), Some(cy)) = (self.plain(x), self.plain(y)) {
            self.deps |= Deps::DATA;
            self.op(wgsl::OP_POSITION, word, cx, cy, 0, 0)?;
        } else {
            self.coordinate(x).map_err(|e| e.at("x"))?;
            self.coordinate(y).map_err(|e| e.at("y"))?;
            self.op(wgsl::OP_STORE_POSITION, word, 0, 0, 2, 0)?;
        }
        if laid {
            let [x, y] =
                ["x", "y"].map(|name| self.column(ColumnUse { low: true, ..ColumnUse::derived(name, Words::Values) }));
            self.deps |= Deps::DATA;
            self.op(wgsl::OP_FILL_POSITION, word, x, y, 0, 0)?;
        }
        self.close("position", start);
        Ok(())
    }

    /// The program column of the derived field `field`, read as `u32` words.
    pub(crate) fn derived_bits(&mut self, field: &str) -> u32 {
        self.column(ColumnUse::derived(field, Words::Bits))
    }

    /// The program column of the derived geometry field `field`, read as points per row.
    pub(crate) fn derived_path(&mut self, field: &str) -> u32 {
        self.column(ColumnUse::derived(field, Words::Path))
    }

    /// The program column of the mark's geometry field `field`, read as points per row.
    pub(crate) fn path(&mut self, field: &str) -> u32 {
        self.column(ColumnUse::own(field, Words::Path))
    }

    /// Errors if `expr`, given for option `name`, reads anything but static fields. Options such as
    /// a row's priority are computed on the CPU from the data alone.
    pub(crate) fn check_data(&self, name: &str, expr: &Expr) -> Result<()> {
        match self.unstructural(expr) {
            Some(reason) => Err(invalid(format!("{name} can read only data, not {reason}")).at(name)),
            None => Ok(()),
        }
    }

    /// The first input of `expr` that structure cannot depend on: view state or a sampled field.
    fn unstructural(&self, expr: &Expr) -> Option<&'static str> {
        match &*expr.0 {
            Node::State(State::Selected | State::Hovered | State::Related) => Some("selection or hover"),
            Node::State(State::Pointer) => Some("the pointer"),
            Node::State(State::Elapsed) => Some("time"),
            Node::State(State::Zoom) => Some("the zoom"),
            Node::State(State::Coordinate) => Some("the coordinate"),
            Node::Field(f) if self.kind_of(f) == Some(Kind::Sampled) => Some("a sampled field"),
            _ => expr.children().find_map(|child| self.unstructural(child)),
        }
    }

    /// Adds the next end of each row: the vertex that reference field `name` references.
    pub(crate) fn end(&mut self, name: &str) -> Result<()> {
        if self.fields.kind(None, name) != Some(Kind::Reference) {
            return Err(invalid("not a reference field").at(name));
        }
        let table = self.fields.target(name).ok_or_else(|| invalid("not a reference field").at(name))?;
        let column = self.column(ColumnUse::own(name, Words::Bits));
        self.program.ends.push(EndUse { table, column });
        Ok(())
    }

    /// Adds the next end of each row: the row's own vertex, where the vertex mark of `table` (the
    /// mark's own table) places it. A pole stands on it.
    pub(crate) fn own_end(&mut self, table: &Name) {
        self.program.ends.push(EndUse { table: table.clone(), column: wgsl::NONE });
    }

    /// The text field that label text `expr` (of channel `name`) shows: the field itself, or the
    /// field a `when` returns. An error if `expr` is anything else, or the field holds no text.
    pub(crate) fn text_of<'e>(&self, name: &str, expr: &'e Expr) -> Result<&'e FieldRef> {
        let Some(f) = text_field(expr, None).map_err(|e| e.at(name))? else {
            return Err(invalid("a label's text needs a text field").at(name));
        };
        if !self.fits(f, Kind::Text) {
            return Err(invalid("not a text field").at(&f.name).at(name));
        }
        Ok(f)
    }

    /// Whether label text `expr` is a number: anything but a text field, or a `when` choosing
    /// between one and missing.
    pub(crate) fn writes_number(&self, expr: &Expr) -> bool {
        let Ok(Some(f)) = text_field(expr, None) else { return true };
        !self.empty(f) && self.kind_of(f).is_some_and(|kind| kind != Kind::Text)
    }

    /// Compiles channel `name`, which stores at `word` the dictionary code of text field `expr`.
    /// `expr` can also be a `when` that returns that field or missing. A missing code draws no
    /// label. Returns the program column whose dictionary decodes the codes.
    pub(crate) fn text(&mut self, name: &str, expr: &Expr, word: u32) -> Result<u32> {
        let f = self.text_of(name, expr)?;
        let start = self.begin();
        // The values compile like any conditional's, and a missing value as the missing code.
        self.expect(expr, Ty::Text).map_err(|e| e.at(name))?;
        let column = self.field_column(f, Words::Codes, false);
        self.op(wgsl::OP_STORE_CODE, word, 0, 0, 1, 0)?;
        self.close(name, start);
        if let Some(channel) = self.program.channels.last_mut() {
            channel.eases = false;
        }
        Ok(column)
    }

    /// Compiles channel `name`, which stores at `word` the number `expr` gives: the one a label
    /// writes, which `eases`, or a trace's scale or offset, which changes at once as its samples
    /// do. A missing number stays missing, so its row draws no label, or no trace.
    pub(crate) fn number(&mut self, name: &str, expr: &Expr, word: u32, eases: bool) -> Result<()> {
        self.stored(name, expr, Store::Number { word, fallback: None })?;
        if let Some(channel) = self.program.channels.last_mut() {
            channel.eases = eases;
        }
        Ok(())
    }

    /// Compiles `mapping` through `colormap` into channel `name`, stored by `store`, for a line on
    /// a plot that colors each sample by `sampled`. A fitted domain spans what the field's trace
    /// draws, and one over all values all the field holds: the view fills in either. The row's
    /// own color maps a missing value, and reads nothing that moves. Returns the colormap op and
    /// where the domain record starts, or `None` when the mapping does not fit the data, as
    /// [`channel`](Compiler::channel) stores it.
    pub(crate) fn sampled(
        &mut self,
        name: &str,
        (mapping, colormap): (&Mapping, &Colormap),
        store: Store,
        sampled: Sampled,
    ) -> Result<Option<[u32; 2]>> {
        let compiled = self.option(|c| {
            let start = c.begin();
            c.colormap(mapping, colormap, Some(sampled)).map_err(|e| e.at(name))?;
            let (op, _) = *c.program.colormaps.last().expect("compiled");
            c.store_op(store)?;
            c.close(name, start);
            Ok([op, c.program.code[op as usize][2]])
        });
        if compiled.is_none() {
            self.stored(name, &store.unset(), store)?;
        }
        Ok(compiled)
    }

    /// The column of sampled field `name` read at every frame in view: the one a line on a plot
    /// traces over the axis, fills to, or colors each sample by. Errors if `name` is not a sampled
    /// field.
    pub(crate) fn traced(&mut self, name: &str) -> Result<u32> {
        if self.fields.kind(None, name) != Some(Kind::Sampled) {
            return Err(invalid("not a sampled field").at(name));
        }
        let use_ = ColumnUse { sampled: true, trace: true, ..ColumnUse::own(name, Words::Values) };
        Ok(self.column(use_))
    }

    /// The program: channel ranges, then a range per fitted domain's reduction.
    pub(crate) fn finish(mut self) -> Program {
        for code in std::mem::take(&mut self.reductions) {
            let start = self.program.code.len() as u32;
            self.program.code.extend(code);
            self.program.ranges.push([start, self.program.code.len() as u32]);
        }
        self.program
    }

    fn begin(&mut self) -> u32 {
        self.depth = 0;
        self.deps = Deps::default();
        self.columns_read = 0;
        self.program.code.len() as u32
    }

    fn close(&mut self, name: &str, start: u32) {
        self.program.ranges.push([start, self.program.code.len() as u32]);
        let reads = Reads { deps: self.deps, columns: self.columns_read };
        self.program.channels.push(Channel { name: name.into(), reads, eases: true });
    }

    /// Compiles channel `name` storing the theme's value in `slot`, for an option left unset.
    pub(crate) fn theme(&mut self, name: &str, slot: u32, store: Store) -> Result<()> {
        let start = self.begin();
        self.op(wgsl::OP_THEME, slot, 0, 0, 0, 1)?;
        self.store_op(store)?;
        self.close(name, start);
        Ok(())
    }

    fn store(&mut self, expr: &Expr, store: Store) -> Result<()> {
        let want = match store {
            Store::Number { .. } | Store::Size { .. } | Store::Range { .. } => Ty::Number,
            Store::Color { .. } => Ty::Color,
            Store::Flag { .. } => Ty::Bool,
        };
        self.expect(expr, want)?;
        self.store_op(store)
    }

    fn store_op(&mut self, store: Store) -> Result<()> {
        let slot = |s: Option<u32>| s.unwrap_or(NONE);
        match store {
            Store::Number { word, fallback } => self.op(wgsl::OP_STORE, word, slot(fallback), 0, 1, 0),
            Store::Size { word, units, fallback } => {
                self.program.units |= u32::from(units) << word;
                self.op(wgsl::OP_STORE, word, slot(fallback), 0, 1, 0)
            }
            Store::Color { word, fallback } => self.op(wgsl::OP_STORE_COLOR, word, fallback, 0, 1, 0),
            Store::Flag { word, bit, .. } => self.op(wgsl::OP_STORE_FLAG, word, bit, 0, 1, 0),
            Store::Range { word, upper } => self.op(wgsl::OP_STORE_RANGE, word, upper.into(), 0, 1, 0),
        }
    }

    /// The column of a plain number field or point component, with its low part.
    fn plain(&mut self, e: &Expr) -> Option<u32> {
        let Node::Field(f) = &*e.0 else { return None };
        if f.from.is_some() || f.of.is_some() || f.step {
            return None;
        }
        let words = match (self.fields.kind(None, &f.name)?, f.component) {
            (Kind::Number, None) => Words::Values,
            (Kind::Point, Some(0)) => Words::X,
            (Kind::Point, Some(1)) => Words::Y,
            _ => return None,
        };
        Some(self.column(ColumnUse { low: true, ..ColumnUse::own(f.name.clone(), words) }))
    }

    fn coordinate(&mut self, e: &Expr) -> Result<()> {
        if mentions_pointer(e) {
            return Err(invalid("a position cannot use pointer()"));
        }
        self.expect(e, Ty::Number)
    }

    /// Whether `e` is missing: `null`, or a field that holds no value yet.
    fn missing(&self, e: &Expr) -> bool {
        match &*e.0 {
            Node::Missing => true,
            Node::Field(f) => self.empty(f),
            _ => false,
        }
    }

    /// Whether field `f` has kind `kind`, or holds no value yet and so fits any kind.
    fn fits(&self, f: &FieldRef, kind: Kind) -> bool {
        self.kind_of(f) == Some(kind) || self.empty(f)
    }

    fn expect(&mut self, e: &Expr, want: Ty) -> Result<()> {
        if self.missing(e) {
            let word = match want {
                Ty::Color => wgsl::MISSING_COLOR,
                Ty::Bool => 0,
                Ty::Number | Ty::Text => wgsl::MISSING,
            };
            self.constant(word, want)?;
            return Ok(());
        }
        match (self.emit(e)?, want) {
            (got, want) if got == want => Ok(()),
            (Ty::Bool, Ty::Number) => Ok(()),
            (got, want) => {
                let hint = match (got, want) {
                    (Ty::Number, Ty::Color) => "; map a number to colors with colormap",
                    (Ty::Bool, Ty::Color) => "; choose between colors with when",
                    _ => "",
                };
                Err(invalid(format!("expected {}, found {}{hint}", ty_name(want), ty_name(got))))
            }
        }
    }

    /// Emits a conditional whose alternative is another conditional, as a chain of `when`s and
    /// [`matched`](Expr::matched) write. The last conditional compiles first, and each case before
    /// it then selects over what follows, so the stack holds three values however long the chain.
    fn chain(&mut self, e: &Expr) -> Result<Ty> {
        let mut cases = Vec::new();
        let mut last = e;
        while let Node::When(condition, value, rest) = &*last.0
            && matches!(&*rest.0, Node::When(..))
        {
            cases.push((condition, value));
            last = rest;
        }
        let mut ty = self.emit(last)?;
        for (condition, value) in cases.into_iter().rev() {
            self.expect(condition, Ty::Bool).map_err(|e| e.at("when"))?;
            if self.missing(value) {
                self.expect(value, ty)?;
            } else {
                ty = match (self.emit(value)?, ty) {
                    (a, b) if a == b => a,
                    (Ty::Bool, Ty::Number) | (Ty::Number, Ty::Bool) => Ty::Number,
                    (a, b) => return Err(invalid(format!("when mixes {} and {}", ty_name(a), ty_name(b)))),
                };
            }
            // The alternative lies under the condition and the value: `SELECT_OVER`.
            self.op(wgsl::OP_SELECT, wgsl::SELECT_OVER, 0, 0, 3, 1)?;
        }
        Ok(ty)
    }

    fn emit(&mut self, e: &Expr) -> Result<Ty> {
        match &*e.0 {
            Node::Number(v) => self.constant((*v as f32).to_bits(), Ty::Number),
            Node::Bool(b) => self.constant(f32::from(u8::from(*b)).to_bits(), Ty::Bool),
            Node::Color(c) => self.constant(c.packed(), Ty::Color),
            Node::Missing => self.push(wgsl::OP_MISSING, 0, Ty::Number),
            Node::Field(f) if self.empty(f) => self.push(wgsl::OP_MISSING, 0, Ty::Number),
            Node::Field(f) => self.field(f),
            Node::State(State::Selected) => self.state(wgsl::OP_SELECTED, Deps::FOCUS, Ty::Bool),
            Node::State(State::Hovered) => self.state(wgsl::OP_HOVERED, Deps::FOCUS, Ty::Bool),
            Node::State(State::Related) => self.state(wgsl::OP_RELATED, Deps::FOCUS, Ty::Bool),
            Node::State(State::Pointer) => self.state(wgsl::OP_POINTER, Deps::POINTER, Ty::Number),
            Node::State(State::Elapsed) => self.state(wgsl::OP_ELAPSED, Deps::TIME, Ty::Number),
            Node::State(State::Zoom) => self.state(wgsl::OP_ZOOM, Deps::CAMERA, Ty::Number),
            Node::State(State::Coordinate) => self.shown_coordinate(),
            Node::Unary(op, a) => {
                let ty = match (op, self.emit(a)?) {
                    (Unary::Not, Ty::Bool) => Ty::Bool,
                    (Unary::Not, t) => return Err(invalid(format!("not of {}", ty_name(t)))),
                    (_, Ty::Number | Ty::Bool) => Ty::Number,
                    (op, t) => return Err(invalid(format!("{op:?} of {}", ty_name(t)).to_lowercase())),
                };
                self.op(unary_code(*op), 0, 0, 0, 1, 1)?;
                Ok(ty)
            }
            Node::Binary(op, a, b) => self.binary(*op, a, b),
            Node::When(_, _, rest) if matches!(&*rest.0, Node::When(..)) => self.chain(e),
            Node::When(c, a, b) => {
                self.expect(c, Ty::Bool).map_err(|e| e.at("when"))?;
                // A missing value takes the other branch's type, so it must compile second. A
                // missing first branch swaps the branches and negates the condition.
                let (a, b) = match (self.missing(a), self.missing(b)) {
                    (true, false) => {
                        self.op(unary_code(Unary::Not), 0, 0, 0, 1, 1)?;
                        (b, a)
                    }
                    _ => (a, b),
                };
                let ta = self.emit(a)?;
                if self.missing(b) {
                    self.expect(b, ta)?;
                    self.op(wgsl::OP_SELECT, 0, 0, 0, 3, 1)?;
                    return Ok(ta);
                }
                let ty = match (ta, self.emit(b)?) {
                    (a, b) if a == b => a,
                    (Ty::Bool, Ty::Number) | (Ty::Number, Ty::Bool) => Ty::Number,
                    (a, b) => return Err(invalid(format!("when mixes {} and {}", ty_name(a), ty_name(b)))),
                };
                self.op(wgsl::OP_SELECT, 0, 0, 0, 3, 1)?;
                Ok(ty)
            }
            Node::Contains(a, text) => {
                // The view computes each row's match on the CPU, as a derived field alongside the
                // mark's own table.
                let Node::Field(f) = &*a.0 else { return Err(invalid("contains needs a text field")) };
                if f.from.is_some() || f.of.is_some() || !self.fits(f, Kind::Text) {
                    return Err(invalid("contains needs a text field of the mark's own table").at(&f.name));
                }
                let name = crate::derive::matches::contains_of(&f.name, text);
                let column = self.column(ColumnUse::derived(name, Words::Values));
                self.deps |= Deps::DATA;
                self.op(wgsl::OP_FIELD, column, 0, 0, 0, 1)?;
                Ok(Ty::Bool)
            }
            Node::Is(a, text) => {
                let Node::Field(f) = &*a.0 else { return Err(invalid("is needs a text field")) };
                if !self.fits(f, Kind::Text) {
                    return Err(invalid("is needs a text field").at(&f.name));
                }
                let column = self.field_column(f, Words::Codes, false);
                self.op(wgsl::OP_FIELD, column, 0, 0, 0, 1)?;
                let constant = self.program.constants.len() as u32;
                self.program.constants.push(NONE);
                self.program.texts.push(TextUse { constant, column, text: text.clone() });
                self.op(wgsl::OP_CONST, constant, 0, 0, 0, 1)?;
                self.op(wgsl::OP_EQ, 0, 0, 0, 2, 1)?;
                Ok(Ty::Bool)
            }
            Node::Scale(mapping, range) => {
                let d = self.mapped(mapping, None, None)?;
                let r = self.program.constants.len() as u32;
                self.program.constants.extend([(range[0] as f32).to_bits(), (range[1] as f32).to_bits()]);
                self.op(wgsl::OP_SCALE, d, r, 0, 1, 1)?;
                Ok(Ty::Number)
            }
            Node::Colormap(mapping, colormap) => self.colormap(mapping, colormap, None),
        }
    }

    /// Emits `mapping`'s input mapped through `colormap`, for a line on a plot that colors each
    /// sample by `sampled`.
    fn colormap(&mut self, mapping: &Mapping, colormap: &Colormap, sampled: Option<Sampled>) -> Result<Ty> {
        // A map with values bins rows by which of them each equals.
        let input = mapping.input.binned(colormap.category_values()).unwrap_or_else(|| mapping.input.clone());
        // A categorical map bins values by their integer part, so it has nothing to fit and no
        // curve.
        let mapped = if colormap.kind() == ColormapKind::Categorical {
            let domain = match mapping.domain {
                Domain::Fit | Domain::All => Domain::Fixed([0.0, f64::from(colormap.count())]),
                fixed @ Domain::Fixed(_) => fixed,
            };
            Mapping { input, domain, curve: Curve::default() }
        } else {
            Mapping { input, ..*mapping }
        };
        let domain = self.mapped(&mapped, Some(colormap), sampled)?;
        if self.color.is_some_and(|selected| std::ptr::eq(selected, mapping)) {
            self.program.color_domain = Some(domain as usize);
        }
        let at = self.program.code.len() as u32;
        self.program.colormaps.push((at, colormap.clone()));
        self.op(wgsl::OP_COLORMAP, colormap.kind().code() << 16, domain, colormap.count(), 1, 1)?;
        Ok(Ty::Color)
    }

    fn field(&mut self, f: &FieldRef) -> Result<Ty> {
        let from = self.read_from(f)?;
        let kind = self.fields.kind(from.as_ref(), &f.name).ok_or_else(|| match &from {
            Some((data, table)) => invalid(format!("no field {} in {data}.{table}", f.name)),
            None => invalid(format!("no field {}", f.name)),
        })?;
        let (words, ty, sampled) = match (kind, f.component) {
            (Kind::Number, None) => (Words::Values, Ty::Number, false),
            (Kind::Bool, None) => (Words::Values, Ty::Bool, false),
            (Kind::Text, None) => (Words::Codes, Ty::Text, false),
            (Kind::Sampled, None) => (Words::Values, Ty::Number, true),
            (Kind::Point, Some(0)) => (Words::X, Ty::Number, false),
            (Kind::Point, Some(1)) => (Words::Y, Ty::Number, false),
            (Kind::Reference, _) => return Err(invalid("a reference field holds rows, not values").at(&f.name)),
            _ => return Err(invalid("not a number, boolean, or text field").at(&f.name)),
        };
        let column = self.field_column(f, words, sampled);
        self.deps |= if sampled { Deps::SAMPLES } else { Deps::DATA };
        self.op(wgsl::OP_FIELD, column, 0, 0, 0, 1)?;
        Ok(ty)
    }

    fn field_column(&mut self, f: &FieldRef, words: Words, sampled: bool) -> u32 {
        self.deps |= if sampled { Deps::SAMPLES } else { Deps::DATA };
        let step = f.step && sampled;
        // A field of the row a reference names is read through the reference's rows, a column of
        // their own. A channel reading the field reads both, so rewiring a row evaluates it again.
        let through = f.of.as_ref().map(|reference| self.column(ColumnUse::own(reference.clone(), Words::Rows)));
        let from = self.read_from(f).ok().flatten();
        let by_id = f.from.is_some() && f.of.as_ref().is_some_and(|reference| self.fields.through(reference) != from);
        let lag = if sampled && f.lag != 0.0 { f.lag.to_bits() } else { 0 };
        self.column(ColumnUse { from, through, by_id, sampled, step, lag, ..ColumnUse::own(f.name.clone(), words) })
    }

    /// The dataset and table field `f` is read from, when not the mark's own table: a table
    /// joined by row id, or the table its `of` reference names, or with both, the table given.
    /// Errors when `of` names no reference field of the mark's table.
    fn read_from(&self, f: &FieldRef) -> Result<Option<(Name, Name)>> {
        let Some(reference) = &f.of else { return Ok(f.from.clone()) };
        let Some(named) = self.fields.through(reference) else {
            return Err(invalid("of needs a reference field of the mark's own table").at(reference));
        };
        Ok(Some(f.from.clone().unwrap_or(named)))
    }

    /// The kind of field `f` in the table it is read from.
    fn kind_of(&self, f: &FieldRef) -> Option<Kind> {
        self.fields.kind(self.read_from(f).ok()?.as_ref(), &f.name)
    }

    /// Whether field `f` holds no value yet in the table it is read from.
    fn empty(&self, f: &FieldRef) -> bool {
        self.read_from(f).is_ok_and(|from| self.fields.empty(from.as_ref(), &f.name))
    }

    fn column(&mut self, use_: ColumnUse) -> u32 {
        let columns = &mut self.program.columns;
        let i = columns.iter().position(|c| c == &use_).unwrap_or_else(|| {
            columns.push(use_);
            columns.len() - 1
        });
        self.columns_read |= Reads::column(i);
        i as u32
    }

    fn binary(&mut self, op: Binary, a: &Expr, b: &Expr) -> Result<Ty> {
        // A missing side of a fallback leaves the other side, of whatever type.
        if op == Binary::Fallback && (self.missing(a) || self.missing(b)) {
            return self.emit(if self.missing(a) { b } else { a });
        }
        if op == Binary::Brightness {
            self.expect(a, Ty::Color)?;
            self.expect(b, Ty::Number)?;
            self.op(wgsl::OP_BRIGHTNESS, 0, 0, 0, 2, 1)?;
            return Ok(Ty::Color);
        }
        let (ta, tb) = (self.emit(a)?, self.emit(b)?);
        let numbers = matches!(ta, Ty::Number | Ty::Bool) && matches!(tb, Ty::Number | Ty::Bool);
        let bools = ta == Ty::Bool && tb == Ty::Bool;
        let ty = match op {
            Binary::Add
            | Binary::Sub
            | Binary::Mul
            | Binary::Div
            | Binary::Rem
            | Binary::Pow
            | Binary::Min
            | Binary::Max
                if numbers =>
            {
                Ty::Number
            }
            Binary::Lt | Binary::Le | Binary::Gt | Binary::Ge | Binary::Eq | Binary::Ne if numbers => Ty::Bool,
            Binary::Eq | Binary::Ne if ta == Ty::Color && tb == Ty::Color => Ty::Bool,
            Binary::And | Binary::Or | Binary::Fallback if bools => Ty::Bool,
            Binary::Fallback if numbers => Ty::Number,
            Binary::Fallback if ta == Ty::Color && tb == Ty::Color => Ty::Color,
            _ => {
                let hint = if ta == Ty::Text || tb == Ty::Text { "; compare text with is" } else { "" };
                let reason = format!("{} of {} and {}{hint}", binary_name(op), ty_name(ta), ty_name(tb));
                return Err(invalid(reason));
            }
        };
        self.op(binary_code(op), u32::from(ty == Ty::Color), 0, 0, 2, 1)?;
        Ok(ty)
    }

    /// Emits `mapping`'s input on its curve, adds its domain record to the constants, and returns
    /// the record's index. The record's ends lie on the curve too, so a mapping with a center or an
    /// exponent runs the same scale and colormap ops as one without. Where a line on a plot colors
    /// each sample by `sampled`, each sample gives its own input, and the row's is missing. A
    /// colormap maps the result, unless it is a scale's.
    fn mapped(&mut self, mapping: &Mapping, colormap: Option<&Colormap>, sampled: Option<Sampled>) -> Result<u32> {
        let exponent = mapping.curve.exponent;
        if !(exponent > 0.0 && exponent.is_finite()) {
            return Err(invalid("an exponent is a number above 0").at("exponent"));
        }
        let curved = mapping.curved();
        if sampled.is_some() {
            self.push(wgsl::OP_MISSING, 0, Ty::Number)?;
        } else {
            self.expect(&curved, Ty::Number)?;
        }
        self.domain(mapping, colormap, &curved, sampled)
    }

    /// Adds `mapping`'s domain record to the constants and returns its index. A fitted domain also
    /// compiles a reduction of `curved`, the mapping's input on its curve. A domain over a sampled
    /// field's history, times a value plus a value, leaves its ends to the view, and over any other
    /// field fits the values shown, which are all of them. Where a line on a plot colors each
    /// sample by `sampled`, the view fills in a fitted domain too, from what the field's trace
    /// draws. `colormap` maps the result, unless it is a scale's.
    fn domain(
        &mut self,
        mapping: &Mapping,
        colormap: Option<&Colormap>,
        curved: &Expr,
        sampled: Option<Sampled>,
    ) -> Result<u32> {
        let at = self.program.constants.len() as u32;
        let each = sampled.is_some();
        let spanned = match (mapping.domain, sampled) {
            (Domain::Fixed(_), _) | (Domain::Fit, None) => None,
            (_, Some(Sampled { column, coordinates, terms })) => {
                let field = FieldRef::own(self.program.columns[column as usize].name.clone(), None);
                Some((field, column, coordinates, terms))
            }
            (Domain::All, None) => self.history(&mapping.input)?,
        };
        if let Some((_, _, _, Terms::Rows(terms))) = &spanned {
            self.row_terms(terms)?;
        }
        match (mapping.domain, spanned) {
            (Domain::Fixed(ends), _) => {
                let [a, b] = ends.map(|v| (mapping.curve.apply(v) as f32).to_bits());
                self.program.constants.extend([0, a, b, 0]);
            }
            (domain, Some((field, column, coordinates, terms))) => {
                // A row's color from the field's history reads its column, so it evaluates again as
                // the ends change. Each sample's color reads the ends where it draws.
                if !each {
                    self.columns_read |= Reads::column(column as usize);
                }
                self.program.constants.extend([0, 0, 1.0_f32.to_bits(), 0]);
                let (curve, drawn) = (mapping.curve, domain == Domain::Fit);
                let shared = (domain == Domain::All).then(|| Arc::new((mapping.input.clone(), colormap.cloned())));
                let extent = Extent { constant: at, field, column, coordinates, terms, curve, drawn, shared };
                self.program.extents.push(extent);
            }
            (Domain::Fit | Domain::All, None) => {
                if self.reducing {
                    return Err(invalid("nested fitted domains are not supported; give the inner one a domain"));
                }
                let index = self.program.domains.len() as u32;
                self.program.domains.push(Reads::default());
                self.program.fitted.push(curved.clone());
                let centered = if mapping.curve.center.is_some() { wgsl::DOMAIN_CENTERED } else { 0 };
                self.program.constants.extend([wgsl::DOMAIN_FITTED | centered, 0, 0, index]);
                // Compile the input again as a reduction. `finish` places it after the channels.
                let saved = (std::mem::take(&mut self.program.code), self.depth, self.deps, self.columns_read);
                self.depth = 0;
                self.deps = Deps::default();
                self.columns_read = 0;
                self.reducing = true;
                let result = self.expect(curved, Ty::Number).and_then(|()| self.op(wgsl::OP_REDUCE, index, 0, 0, 1, 0));
                self.reducing = false;
                let reduction = std::mem::replace(&mut self.program.code, saved.0);
                let reads = Reads { deps: self.deps, columns: self.columns_read };
                self.depth = saved.1;
                self.deps = saved.2 | Deps::DOMAIN;
                self.columns_read = saved.3 | reads.columns;
                result?;
                self.program.domains[index as usize] = reads;
                self.reductions.push(reduction);
            }
        }
        Ok(at)
    }

    /// The sampled field a domain over all values of `input` spans, its column, and the scale and
    /// offset it reads it at, where `input` reads a field of the row, or of a row joined to it,
    /// times a value plus a value. `None` for a field of another kind, whose values are all shown,
    /// so a fit spans them.
    fn history(&mut self, input: &Expr) -> Result<Option<(FieldRef, u32, bool, Terms)>> {
        // The field with frames, where the input reads one, else any field.
        let sampled = |read: &Read| matches!(read, Read::Field(f) if self.kind_of(f) == Some(Kind::Sampled));
        let field = |read: &Read| matches!(read, Read::Field(_));
        let read = linear(input, &sampled).or_else(|| linear(input, &field));
        let (f, terms) = match (&*input.0, read) {
            (Node::Field(f), _) => (f.clone(), Terms::Same([1.0, 0.0])),
            (_, Some((Read::Field(f), terms))) => (f, Terms::of(&terms)),
            _ => return Err(invalid("a domain over all values needs a field, times a value plus a value")),
        };
        if self.kind_of(&f) != Some(Kind::Sampled) {
            return Ok(None);
        }
        let column = self.field_column(&f, Words::Values, true);
        Ok(Some((f, column, false, terms)))
    }

    /// Checks that each row's scale and offset for a domain over all values read only fields that
    /// hold no frames, so the view works them out once for every frame.
    fn row_terms(&self, terms: &[Expr; 2]) -> Result<()> {
        let moves = |e: &Expr| match &*e.0 {
            Node::State(_) => true,
            Node::Field(f) => self.kind_of(f) == Some(Kind::Sampled),
            _ => false,
        };
        if terms.iter().any(|term| term.any(&moves)) {
            let reason = "a domain over all values reads its scale and offset from numbers and fields without frames";
            return Err(invalid(reason));
        }
        Ok(())
    }

    /// Pushes the axis coordinate shown, from a constant the view fills in, which no other value
    /// shares.
    fn shown_coordinate(&mut self) -> Result<Ty> {
        self.deps |= Deps::COORDINATE;
        let constants = &mut self.program.constants;
        let i = *self.program.coordinate.get_or_insert_with(|| {
            constants.push(wgsl::MISSING);
            constants.len() as u32 - 1
        });
        self.push(wgsl::OP_CONST, i, Ty::Number)
    }

    fn state(&mut self, code: u32, deps: Deps, ty: Ty) -> Result<Ty> {
        self.deps |= deps;
        self.push(code, 0, ty)
    }

    fn push(&mut self, code: u32, a: u32, ty: Ty) -> Result<Ty> {
        self.op(code, a, 0, 0, 0, 1)?;
        Ok(ty)
    }

    /// Pushes the constant `word`. Equal values written in the scene share one slot. A slot the
    /// view fills in later is never shared: a text's code starts as `NONE`, which is also the bits
    /// of opaque white, and a color sharing that slot would turn into the code.
    fn constant(&mut self, word: u32, ty: Ty) -> Result<Ty> {
        let constants = &mut self.program.constants;
        let found = self.shared.iter().copied().find(|&i| constants[i as usize] == word);
        let i = found.unwrap_or_else(|| {
            constants.push(word);
            self.shared.push(constants.len() as u32 - 1);
            constants.len() as u32 - 1
        });
        self.push(wgsl::OP_CONST, i, ty)
    }

    fn op(&mut self, code: u32, a: u32, b: u32, c: u32, pops: u32, pushes: u32) -> Result<()> {
        self.depth = self.depth - pops + pushes;
        if self.depth > wgsl::STACK {
            return Err(invalid("expression too deep"));
        }
        self.program.code.push([code, a, b, c]);
        Ok(())
    }
}

fn unary_code(op: Unary) -> u32 {
    match op {
        Unary::Neg => wgsl::OP_NEG,
        Unary::Not => wgsl::OP_NOT,
        Unary::Abs => wgsl::OP_ABS,
        Unary::Sqrt => wgsl::OP_SQRT,
        Unary::Sin => wgsl::OP_SIN,
        Unary::Cos => wgsl::OP_COS,
        Unary::Floor => wgsl::OP_FLOOR,
        Unary::Ln => wgsl::OP_LOG,
        Unary::Exp => wgsl::OP_EXP,
    }
}

fn binary_code(op: Binary) -> u32 {
    match op {
        Binary::Fallback => wgsl::OP_FALLBACK,
        Binary::Add => wgsl::OP_ADD,
        Binary::Sub => wgsl::OP_SUB,
        Binary::Mul => wgsl::OP_MUL,
        Binary::Div => wgsl::OP_DIV,
        Binary::Rem => wgsl::OP_MOD,
        Binary::Brightness => wgsl::OP_BRIGHTNESS,
        Binary::Pow => wgsl::OP_POW,
        Binary::Min => wgsl::OP_MIN,
        Binary::Max => wgsl::OP_MAX,
        Binary::Lt => wgsl::OP_LT,
        Binary::Le => wgsl::OP_LE,
        Binary::Gt => wgsl::OP_GT,
        Binary::Ge => wgsl::OP_GE,
        Binary::Eq => wgsl::OP_EQ,
        Binary::Ne => wgsl::OP_NE,
        Binary::And => wgsl::OP_AND,
        Binary::Or => wgsl::OP_OR,
    }
}

fn binary_name(op: Binary) -> &'static str {
    match op {
        Binary::Fallback => "fallback",
        Binary::Add => "sum",
        Binary::Sub => "difference",
        Binary::Mul => "product",
        Binary::Div => "quotient",
        Binary::Rem => "remainder",
        Binary::Brightness => "brightness",
        Binary::Pow => "power",
        Binary::Min => "min",
        Binary::Max => "max",
        Binary::Lt | Binary::Le | Binary::Gt | Binary::Ge => "comparison",
        Binary::Eq | Binary::Ne => "equality",
        Binary::And => "and",
        Binary::Or => "or",
    }
}

/// The one text field a label's text shows. It is `expr` itself, or the field a `when` returns when
/// every value is that field (same name and table) or missing. `seen` is the field found so far.
/// Returns `None` when every value is missing.
fn text_field<'e>(expr: &'e Expr, seen: Option<&'e FieldRef>) -> Result<Option<&'e FieldRef>> {
    match &*expr.0 {
        Node::Missing => Ok(seen),
        Node::Field(f) => match seen {
            Some(g) if g.name != f.name || g.from != f.from || g.of != f.of => {
                Err(invalid("a label's text chooses between one text field and missing, not two fields"))
            }
            _ => Ok(Some(f)),
        },
        Node::When(_, a, b) => text_field(b, text_field(a, seen)?),
        _ => Err(invalid("a label's text must be a text field, or a when choosing between one and missing")),
    }
}

fn mentions_pointer(e: &Expr) -> bool {
    e.any(&|e| matches!(&*e.0, Node::State(State::Pointer)))
}

fn ty_name(ty: Ty) -> &'static str {
    match ty {
        Ty::Number => "a number",
        Ty::Bool => "a boolean",
        Ty::Color => "a color",
        Ty::Text => "a text",
    }
}
