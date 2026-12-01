use super::{Edges, Lines, Vertices};
use crate::expr::Node;
use crate::{Color, Error, Expr, Result};

/// Soft light outside a geometric marker or stroke: a circle, a rectangle, a rounded rectangle, a
/// block, or the stroke of an edge or line. The radius is in CSS pixels. A glow its mark cannot
/// draw is left out, and listed in the scene's failures: one with a radius out of range, or on a
/// mark with a shade or with another marker.
#[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Glow {
    /// Extent beyond the outline in CSS pixels, from 0 to 64.
    #[schemars(range(min = 0, max = 64))]
    pub radius: f32,
    /// Each row's opacity, from 0 to 1. Values outside are clamped, and a missing value gives 0.
    /// Defaults to 0.25.
    #[serde(default = "opacity")]
    pub opacity: Expr,
    /// Tint. When omitted, inherits the row's rendered color.
    pub color: Option<Color>,
}

fn opacity() -> Expr {
    0.25.into()
}

impl Glow {
    /// The farthest a glow reaches beyond its outline, in CSS pixels.
    pub const REACH: f32 = 64.0;

    /// A glow with the row's color, at a quarter opacity.
    pub fn new(radius: f32) -> Self {
        Self { radius, opacity: opacity(), color: None }
    }

    /// Sets the opacity for each row.
    #[must_use]
    pub fn opacity(mut self, opacity: impl Into<Expr>) -> Self {
        self.opacity = opacity.into();
        self
    }

    /// Sets a tint independent of the row color.
    #[must_use]
    pub fn color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    pub(crate) fn active(&self) -> bool {
        self.radius > 0.0
            && self.color.is_none_or(|c| c.a > 0.0)
            && !matches!(&*self.opacity.0, Node::Number(x) if *x == 0.0)
    }

    /// Errors unless the radius is one a glow can have. The opacity needs no check: it is clamped
    /// wherever it comes from, a number here as each row's value is.
    pub(crate) fn validate(&self) -> Result<()> {
        if !(0.0..=Glow::REACH).contains(&self.radius) {
            return Err(Error::invalid(format!("expected 0 to {} CSS pixels", Glow::REACH)).at("radius"));
        }
        Ok(())
    }
}

macro_rules! glow_method {
    ($($mark:ty),+) => {$(
        impl $mark {
            /// Draws light outside the row's outline.
            #[must_use]
            pub fn glow(mut self, glow: Glow) -> Self {
                self.glow = Some(glow);
                self
            }
        }
    )+};
}
glow_method!(Vertices, Edges, Lines);
