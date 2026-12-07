use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::{self, Deserialize, Deserializer};

use crate::expr::form::Written;
use crate::{Expr, Size};

/// Comets along each row of an edge or line mark: their speed, and each row's own head width and
/// tail length in place of the theme's [`flow`](crate::FlowTheme). A speed alone is a `Flow`.
///
/// ```
/// # use latkit::{Edges, Flow, field};
/// let loading = field("mva") / field("rating");
/// let branches = Edges::of("grid", "Branch").ends("from", "to").flow(Flow::of(field("p")).width(loading * 8.0));
/// ```
#[derive(Clone, PartialEq, Debug)]
pub struct Flow {
    pub(crate) speed: Expr,
    pub(crate) width: Option<Size>,
    pub(crate) length: Option<Expr>,
}

impl Flow {
    /// Comets at `speed` per second, in the unit of the theme's `flow` lengths. Negative speeds
    /// flow backward. 0 draws no comets. When the speed changes, comets continue from where they
    /// are.
    pub fn of(speed: impl Into<Expr>) -> Flow {
        Flow { speed: speed.into(), width: None, length: None }
    }

    /// Sets the width of each row's comet heads: CSS pixels, or [`units`](crate::units). A head
    /// is never narrower than its stroke. Defaults to the theme's `flow.width`.
    #[must_use]
    pub fn width(mut self, width: impl Into<Size>) -> Flow {
        self.width = Some(width.into());
        self
    }

    /// Sets the length of each row's comet tails, in the unit of the theme's `flow` lengths.
    /// Defaults to the theme's `flow.length`.
    #[must_use]
    pub fn length(mut self, length: impl Into<Expr>) -> Flow {
        self.length = Some(length.into());
        self
    }

    /// Its expressions.
    pub(crate) fn exprs(&self) -> impl Iterator<Item = &Expr> {
        [&self.speed].into_iter().chain(self.width.iter().flat_map(Size::exprs)).chain(&self.length)
    }
}

impl<T: Into<Expr>> From<T> for Flow {
    fn from(speed: T) -> Flow {
        Flow::of(speed)
    }
}

/// Reads a flow from a speed alone, or from an options object with `speed`.
impl<'de> Deserialize<'de> for Flow {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Flow, D::Error> {
        let flow = |written: Written| match written {
            Written::Object(form) if form.speed.is_some() => {
                form.only("a flow", &["speed", "width", "length"])?;
                Ok(Flow { speed: form.speed.expect("present"), width: form.width, length: form.length })
            }
            written => written.expr().map(Flow::of),
        };
        flow(Written::deserialize(deserializer)?).map_err(de::Error::custom)
    }
}

/// A flow that gives each row's comets their own size.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "used for its schema only; `Flow` reads flows")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FlowOptions {
    /// The speed of comets along each row, per second, in the unit of the theme's `flow` lengths.
    /// Negative speeds flow backward. 0 draws no comets.
    speed: Expr,
    /// The width of each row's comet heads: CSS pixels, or `{ units }`. A head is never narrower
    /// than its stroke. Defaults to the theme's `flow.width`.
    width: Option<Size>,
    /// The length of each row's comet tails, in the unit of the theme's `flow` lengths. Defaults
    /// to the theme's `flow.length`.
    length: Option<Expr>,
}

impl JsonSchema for Flow {
    fn schema_name() -> Cow<'static, str> {
        "Flow".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let speed = generator.subschema_for::<Expr>();
        let options = generator.subschema_for::<FlowOptions>();
        json_schema!({
            "description": "Comets along each row: their speed, or `{ speed, width, length }` to give each row's comets their own size.",
            "anyOf": [speed, options],
        })
    }
}
