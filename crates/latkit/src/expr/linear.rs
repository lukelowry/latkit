//! Expressions that read a sampled field, or the axis coordinate, times a value plus a value: what
//! a line on a plot traces, and what a domain over all values spans.

use std::sync::Arc;

use super::{Binary, FieldRef, Node, State, Unary, node};
use crate::{Expr, Name};

/// What an expression reads at each sample: a field of the row, or of a row joined to it, or the
/// sample's axis coordinate.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Read {
    Field(FieldRef),
    Coordinate,
}

impl Read {
    /// The field of the mark's own table it reads, where it reads one.
    pub(crate) fn own(&self) -> Option<&Name> {
        match self {
            Read::Field(f) if f.is_own() => Some(&f.name),
            _ => None,
        }
    }

    /// Whether a trace, or a trace's color, reads it at each sample: a field of the row, or the
    /// coordinate.
    pub(crate) fn traced(&self) -> bool {
        self.own().is_some() || *self == Read::Coordinate
    }
}

/// What an expression reads at each sample, and the scale and offset it reads it at.
pub(crate) type Linear = (Read, [Expr; 2]);

/// What `expr` reads at each sample, where it is a field, read at the sample, or the axis
/// coordinate.
pub(crate) fn read(expr: &Expr) -> Option<Read> {
    match &*expr.0 {
        Node::State(State::Coordinate) => Some(Read::Coordinate),
        Node::Field(f) if f.lag == 0.0 && !f.step && f.component.is_none() => Some(Read::Field(f.clone())),
        _ => None,
    }
}

/// `expr` as what it reads at each sample (see [`read`]) times a value plus a value: what it reads,
/// and the scale and offset, each a number where the expression gives one. What it reads is the
/// first read that `takes` accepts, and any other field is a value, so a gain joined to the row
/// scales the sampled field it multiplies. `None` for any other expression.
pub(crate) fn linear(expr: &Expr, takes: &dyn Fn(&Read) -> bool) -> Option<Linear> {
    if let Some(base) = read(expr).filter(|read| takes(read)) {
        return Some((base, [1.0.into(), 0.0.into()]));
    }
    match &*expr.0 {
        Node::Unary(Unary::Neg, a) => linear(a, takes).map(|(base, terms)| (base, terms.map(negated))),
        Node::Binary(op, a, b) => {
            // The side that reads, and the other as a value.
            let ((base, [scale, offset]), value, first) = linear(a, takes)
                .map(|trace| (trace, b, true))
                .or_else(|| linear(b, takes).map(|trace| (trace, a, false)))?;
            if value.any(&|e| read(e).as_ref() == Some(&base)) {
                return None;
            }
            let value = constant(value).map_or_else(|| value.clone(), Expr::from);
            let terms = match (op, first) {
                (Binary::Add, _) => [scale, fold(Binary::Add, offset, value)],
                (Binary::Sub, true) => [scale, fold(Binary::Sub, offset, value)],
                (Binary::Sub, false) => [negated(scale), fold(Binary::Sub, value, offset)],
                (Binary::Mul | Binary::Div, _) if *op == Binary::Mul || (first && number(&value) != Some(0.0)) => {
                    // The scale retains a missing multiplier or divisor, even if the scale is
                    // zero. A zero offset therefore needs no second row expression.
                    let scale = fold(*op, scale, value.clone());
                    let offset = if number(&offset) == Some(0.0) { offset } else { fold(*op, offset, value) };
                    [scale, offset]
                }
                _ => return None,
            };
            Some((base, terms))
        }
        _ => None,
    }
}

/// The scale and offset an expression reads a sampled field at: numbers every row shares, or each
/// row's own.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Terms {
    Same([f64; 2]),
    Rows(Arc<[Expr; 2]>),
}

impl Terms {
    /// `terms`, as numbers where both are.
    pub(crate) fn of(terms: &[Expr; 2]) -> Terms {
        match terms.each_ref().map(number) {
            [Some(scale), Some(offset)] => Terms::Same([scale, offset]),
            _ => Terms::Rows(Arc::new(terms.clone())),
        }
    }
}

/// The least and greatest of each value from `least` to `greatest` times `scale` plus `offset`.
pub(crate) fn applied([least, greatest]: [f64; 2], [scale, offset]: [f64; 2]) -> [f64; 2] {
    let [a, b] = [least, greatest].map(|v| v * scale + offset);
    [a.min(b), a.max(b)]
}

/// The least and greatest of two extents together.
pub(crate) fn union([a, b]: [f64; 2], [c, d]: [f64; 2]) -> [f64; 2] {
    [a.min(c), b.max(d)]
}

/// `expr`, when it is a number.
pub(crate) fn number(expr: &Expr) -> Option<f64> {
    match &*expr.0 {
        Node::Number(n) => Some(*n),
        _ => None,
    }
}

/// `expr` as a number, when it is arithmetic on numbers alone.
fn constant(expr: &Expr) -> Option<f64> {
    match &*expr.0 {
        Node::Number(n) => Some(*n),
        Node::Unary(Unary::Neg, a) => constant(a).map(|n| -n),
        Node::Binary(op, a, b) => arithmetic(*op, constant(a)?, constant(b)?),
        _ => None,
    }
}

/// `a` `op` `b`, for the arithmetic a trace takes.
fn arithmetic(op: Binary, a: f64, b: f64) -> Option<f64> {
    match op {
        Binary::Add => Some(a + b),
        Binary::Sub => Some(a - b),
        Binary::Mul => Some(a * b),
        Binary::Div => Some(a / b),
        _ => None,
    }
}

/// `a` `op` `b` as a trace's scale or offset: a number where both are, and the other side where
/// one changes nothing.
fn fold(op: Binary, a: Expr, b: Expr) -> Expr {
    match (op, number(&a), number(&b)) {
        (_, Some(x), Some(y)) if let Some(folded) = arithmetic(op, x, y) => folded.into(),
        (Binary::Add, Some(0.0), _) | (Binary::Mul, Some(1.0), _) => b,
        (Binary::Add | Binary::Sub, _, Some(0.0)) | (Binary::Mul | Binary::Div, _, Some(1.0)) => a,
        (Binary::Sub, Some(0.0), _) => -b,
        _ => node(Node::Binary(op, a, b)),
    }
}

/// `-term`, as a number where `term` is one.
fn negated(term: Expr) -> Expr {
    match number(&term) {
        Some(n) => (-n).into(),
        None => -term,
    }
}
