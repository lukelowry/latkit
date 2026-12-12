//! Automatic plot bounds for traces with row transforms and fills. The planner supplies the
//! same published page cursors as the draws. Summaries cover short portions of its visible ring,
//! so a sliding window can discard its former extrema without rereading the retained history.

use std::sync::Arc;

use rustc_hash::FxHashMap;

use super::marks::Holding;
use super::sync::Tables;
use crate::data::{Column, Field, FramePage, NO_EXTENT, PAGE_ROWS, PageId, Version, widen};
use crate::expr::{Binary, Node, Unary};
use crate::gpu::shaders as wgsl;
use crate::scene::mark::Drawing;
use crate::{Expr, Kind, Mark, Name, Snapshot, Table};

type Extent = [f32; 2];
pub(super) type FitPoints = crate::data::Log<Option<FitRead>>;

/// An affine transform is monotone, including when its gain is negative or zero. An
/// overflowing endpoint needs the individual points: finite interior values may survive.
pub(super) fn transformed([lo, hi]: Extent, [gain, offset]: [f32; 2]) -> Option<Extent> {
    if lo > hi || !gain.is_finite() || !offset.is_finite() {
        return Some(NO_EXTENT);
    }
    let a = lo * gain + offset;
    let b = hi * gain + offset;
    (a.is_finite() && b.is_finite()).then(|| [a.min(b), a.max(b)])
}

/// A logical point's value cursor. A growing page keeps its identity because the words in
/// an already published range are immutable.
#[derive(Clone)]
pub(super) struct FitRead {
    page: FramePage,
    offset: u32,
    count: u32,
    greatest: bool,
}

impl PartialEq for FitRead {
    fn eq(&self, other: &Self) -> bool {
        (self.page.id, self.offset, self.count, self.greatest)
            == (other.page.id, other.offset, other.count, other.greatest)
    }
}

impl FitRead {
    pub(super) fn new(page: FramePage, offset: u32, count: u32, greatest: bool) -> Self {
        Self { page, offset, count, greatest }
    }

    /// The finite value each row draws at this point, including a pixel column's min/max choice.
    fn rows(&self, mut visit: impl FnMut(usize, f32)) {
        let width = self.page.per as usize;
        let count = self.count as usize;
        let start = self.offset as usize;
        self.page.read(|words| {
            let values = &words[start..start + count * width];
            for (row, &first) in values[..width].iter().enumerate() {
                let mut value = if first.is_finite() { first } else { f32::NAN };
                for entry in 1..count {
                    let next = values[entry * width + row];
                    if next.is_finite() {
                        value = if self.greatest { value.max(next) } else { value.min(next) };
                    }
                }
                if value.is_finite() {
                    visit(row, value);
                }
            }
        });
    }
}

/// Compiled once against the mark's own ordinary columns. Arithmetic is evaluated at shader
/// precision at each operation. Expressions requiring other inputs use the regular fit pass.
enum Term {
    Number(f32),
    Field(usize),
    Neg(Box<Self>),
    Arithmetic(Binary, Box<[Self; 2]>),
}

impl Term {
    fn compile(expr: &Expr, table: &Table, fields: &mut Vec<Name>) -> Option<Self> {
        Some(match &*expr.0 {
            Node::Number(n) => Self::Number(*n as f32),
            Node::Field(_) => {
                let name = expr.field_name()?;
                if table.kind(name) != Some(Kind::Number) {
                    return None;
                }
                let index = fields.iter().position(|f| f == name).unwrap_or_else(|| {
                    fields.push(name.clone());
                    fields.len() - 1
                });
                Self::Field(index)
            }
            Node::Unary(Unary::Neg, a) => Self::Neg(Box::new(Self::compile(a, table, fields)?)),
            Node::Binary(op @ (Binary::Add | Binary::Sub | Binary::Mul | Binary::Div), a, b) => {
                Self::Arithmetic(*op, Box::new([Self::compile(a, table, fields)?, Self::compile(b, table, fields)?]))
            }
            _ => return None,
        })
    }

    fn value(&self, columns: &[Option<&Column>], row: usize) -> f32 {
        match self {
            Self::Number(n) => *n,
            Self::Field(i) => columns[*i].and_then(|c| c.pages().get(row / PAGE_ROWS)).map_or(f32::NAN, |page| {
                let v = &page.values;
                let row = row % PAGE_ROWS;
                if v.is_valid(row) { v.number(row) as f32 } else { f32::NAN }
            }),
            Self::Neg(a) => -a.value(columns, row),
            Self::Arithmetic(op, args) => {
                let [a, b] = args.each_ref().map(|term| term.value(columns, row));
                match op {
                    Binary::Add => a + b,
                    Binary::Sub => a - b,
                    Binary::Mul => a * b,
                    Binary::Div => a / b,
                    _ => unreachable!("compiled arithmetic"),
                }
            }
        }
    }
}

#[derive(Default)]
struct Block {
    inputs: Vec<Option<PageId>>,
    terms: Vec<[f32; 2]>,
    pieces: FxHashMap<usize, Piece>,
}

impl Block {
    /// Refreshes scale and offset for this block if the row mapping or its input pages changed.
    fn refresh_terms(
        &mut self,
        block: usize,
        width: usize,
        layout: Option<&super::drawing::Drawing>,
        columns: &[Option<&Column>],
        terms: &[Term; 2],
        regather: bool,
    ) -> bool {
        let pages = || columns.iter().map(|c| c.and_then(|c| c.pages().get(block)).map(|p| p.id));
        if !regather && self.terms.len() == width && (layout.is_some() || self.inputs.iter().copied().eq(pages())) {
            return false;
        }
        self.inputs.clear();
        if layout.is_none() {
            self.inputs.extend(pages());
        }
        self.terms.clear();
        self.terms.extend((0..width).map(|local| {
            let held = block * PAGE_ROWS + local;
            let row = match layout {
                None => held,
                Some(d) => {
                    let held = held as u32;
                    let Some(row) = d.item_of(held).and_then(|_| d.source(held)) else { return [f32::NAN; 2] };
                    row as usize
                }
            };
            terms.each_ref().map(|t| t.value(columns, row))
        }));
        true
    }
}

#[derive(Default)]
struct Piece {
    stroke: Vec<Option<FitRead>>,
    fill: Vec<Option<FitRead>>,
    /// Start and length of the owned points within the cursors, excluding any fill neighbours.
    owned: (usize, usize),
    raw: Vec<Extent>,
    extent: Option<Extent>,
}

/// Read a bounded part of the plan in point-major order. Used only for fills, whose vertex
/// needs both the neighbouring stroke point and a finite fill target.
fn point_values(points: &[Option<FitRead>], width: usize) -> Vec<f32> {
    let mut values = vec![f32::NAN; points.len() * width];
    for (p, point) in points.iter().enumerate() {
        if let Some(point) = point {
            point.rows(|r, v| {
                if r < width {
                    values[p * width + r] = v;
                }
            });
        }
    }
    values
}

impl Piece {
    fn update(
        &mut self,
        stroke: &[Option<FitRead>],
        fill: &[Option<FitRead>],
        constant: Option<f32>,
        owned: (usize, usize),
        terms: &[[f32; 2]],
        terms_changed: bool,
    ) -> Option<Extent> {
        let different =
            self.raw.len() != terms.len() || self.owned != owned || self.stroke != stroke || self.fill != fill;
        if different {
            let filled = constant.is_some() || !fill.is_empty();
            let prefix =
                !filled && self.fill.is_empty() && self.raw.len() == terms.len() && stroke.starts_with(&self.stroke);
            let first = if prefix { self.stroke.len() } else { 0 };
            if !prefix {
                self.raw.clear();
                self.raw.resize(terms.len(), NO_EXTENT);
            }
            if filled {
                self.filled(stroke, fill, constant, owned);
            } else {
                for point in stroke[first..].iter().flatten() {
                    point.rows(|row, v| {
                        if let Some(raw) = self.raw.get_mut(row) {
                            *raw = widen(*raw, [v, v]);
                        }
                    });
                }
            }
            self.stroke.clear();
            self.stroke.extend_from_slice(stroke);
            self.fill.clear();
            self.fill.extend_from_slice(fill);
            self.owned = owned;
        }
        if different || terms_changed {
            self.extent = self
                .raw
                .iter()
                .zip(terms)
                .try_fold(NO_EXTENT, |extent, (&raw, &terms)| Some(widen(extent, transformed(raw, terms)?)));
        }
        self.extent
    }

    fn filled(
        &mut self,
        stroke: &[Option<FitRead>],
        fill: &[Option<FitRead>],
        constant: Option<f32>,
        (first, len): (usize, usize),
    ) {
        let width = self.raw.len();
        let values = point_values(stroke, width);
        let targets = point_values(fill, width);
        let greatest = |p: usize| stroke.get(p).and_then(Option::as_ref).is_some_and(|r| r.greatest);
        for p in first..first + len {
            let columns = greatest(p);
            for (row, raw) in self.raw.iter_mut().enumerate() {
                let at = |i: usize| values.get(i * width + row).copied().unwrap_or(f32::NAN);
                let v = at(p);
                if v.is_finite() {
                    *raw = widen(*raw, [v, v]);
                }
                if p + 1 >= stroke.len() || (!columns && greatest(p + 1)) {
                    continue;
                }
                for end in p..=p + 1 {
                    let top = end + usize::from(columns && end != p);
                    if !at(end).is_finite() || !at(top).is_finite() {
                        continue;
                    }
                    let low = constant.or_else(|| {
                        let i = end.checked_sub(usize::from(columns && end == p))?;
                        targets.get(i * width + row).copied()
                    });
                    if let Some(v) = low.filter(|v| v.is_finite()) {
                        *raw = widen(*raw, [v, v]);
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum PlotExtent {
    Ready(Extent),
    Pending,
    NeedsGpu,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FitVersion {
    structure: Version,
    order: Version,
    stroke: u64,
    fill: u64,
}

pub(super) struct RowFit {
    fields: Vec<Name>,
    terms: [Term; 2],
    blocks: Vec<Block>,
    layout: Option<Arc<super::drawing::Drawing>>,
    versions: Vec<Option<Version>>,
    cached: Option<(FitVersion, PlotExtent)>,
}

impl RowFit {
    pub(super) fn for_mark(mark: &Mark, all: &[Snapshot]) -> Option<Self> {
        let Mark::Lines(lines) = mark else { return None };
        // It fits the values each row draws up the plot, where they are a field's.
        let traced = &lines.trace.as_ref()?.y;
        traced.field()?;
        if (!traced.by_row() && lines.fill.is_none()) || !matches!(*mark.style().visible.0, Node::Bool(true)) {
            return None;
        }
        let style = mark.style();
        let table = all.iter().find(|s| s.name() == &style.data)?.table(&style.table)?;
        let [gain, offset] = traced.terms()?;
        let mut fields = Vec::new();
        let terms = [Term::compile(gain, table, &mut fields)?, Term::compile(offset, table, &mut fields)?];
        Some(Self { fields, terms, blocks: Vec::new(), layout: None, versions: Vec::new(), cached: None })
    }

    pub(super) fn measure(&mut self, tables: &Tables, drawing: &Drawing, holding: &Holding) -> PlotExtent {
        let table = &holding.table;
        let Some((stroke, points, head)) = tables.fit_reads(drawing.trace) else { return PlotExtent::Pending };
        if points < 2 {
            self.blocks.clear();
            self.cached = None;
            return PlotExtent::Ready(NO_EXTENT);
        }
        let layout = holding.drawing.as_deref();
        if stroke.len() != layout.map_or_else(|| table.len().div_ceil(PAGE_ROWS), super::drawing::Drawing::slot_count) {
            return PlotExtent::Pending;
        }
        let (columns, versions): (Vec<_>, Vec<_>) = self
            .fields
            .iter()
            .map(|name| match table.field_named(name) {
                Some(Field::Values(column, version)) => (Some(column), Some(*version)),
                _ => (None, None),
            })
            .unzip();
        let moved = match (&self.layout, &holding.drawing) {
            (Some(old), Some(new)) => !Arc::ptr_eq(old, new),
            (None, None) => false,
            _ => true,
        };
        let key = FitVersion {
            structure: table.structure,
            order: table.order,
            stroke: tables.column_generation(drawing.trace),
            fill: tables.column_generation(drawing.fill),
        };
        let fields_changed = versions != self.versions;
        if !moved
            && !fields_changed
            && let Some((prior, result)) = self.cached
            && prior == key
        {
            return result;
        }
        let aligned = drawing.fill != wgsl::NONE
            && drawing.fill != drawing.trace
            && tables.ring(0, drawing.trace, drawing.fill).is_some();
        let fill = if aligned { tables.fit_reads(drawing.fill).map(|(reads, _, _)| reads) } else { None };
        let constant = drawing.fill_value.map(|v| v as f32);
        let filled = fill.is_some() || constant.is_some();
        self.blocks.resize_with(stroke.len(), Block::default);
        self.layout.clone_from(&holding.drawing);
        let regather = layout.is_some() && fields_changed;
        self.versions = versions;
        let mut extent = Some(NO_EXTENT);
        for (b, (reads, block)) in stroke.iter().zip(&mut self.blocks).enumerate() {
            let width = layout.map_or_else(|| (table.len() - b * PAGE_ROWS).min(PAGE_ROWS), |d| d.filled(b) as usize);
            let changed = block.refresh_terms(b, width, layout, &columns, &self.terms, moved || regather);
            let mut reduce = |stroke: &[Option<FitRead>], fill: &[Option<FitRead>]| {
                // Align groups with the published ring. A pan replaces only the boundary groups.
                const GROUP: usize = 64;
                let mut start = 0;
                while start < points {
                    let slot = (head + start) / GROUP;
                    let end = points.min((slot + 1) * GROUP - head);
                    let a = start.saturating_sub(usize::from(filled));
                    let z = if filled { (end + 2).min(points) } else { end };
                    let other = if fill.is_empty() { &[][..] } else { &fill[a..z] };
                    let e = block.pieces.entry(slot).or_default().update(
                        &stroke[a..z],
                        other,
                        constant,
                        (start - a, end - start),
                        &block.terms,
                        changed,
                    );
                    extent = extent.zip(e).map(|(a, b)| widen(a, b));
                    start = end;
                }
                block.pieces.retain(|slot, _| (head / GROUP..=(head + points - 1) / GROUP).contains(slot));
            };
            reads.read(|s| match fill.and_then(|f| f.get(b)) {
                Some(target) => target.read(|f| reduce(s, f)),
                None => reduce(s, &[]),
            });
        }
        let result = extent.map_or(PlotExtent::NeedsGpu, PlotExtent::Ready);
        self.cached = Some((key, result));
        result
    }
}
