//! JSON forms of expressions, sizes, and colormaps. Every value follows one rule: a number or
//! boolean is a constant, `null` is a missing value, a string starting with `$` reads the field it
//! names, any other string is a CSS color, and an object is one node whose key names its kind. A
//! call has one key, which names its operation and holds its arguments:
//!
//! | Form                                                         | Builder                            |
//! | ------------------------------------------------------------ | ---------------------------------- |
//! | `"$x"`                                                       | `field("x")`                       |
//! | `{ "field": "x", "from": ["data", "Table"], "step": true }`  | `field("x").from_table(..).step()` |
//! | `{ "field": "x", "of": "from", "lag": 0.5 }`                 | `field("x").of("from").lag(0.5)`   |
//! | `"#ffb000"`, `"rebeccapurple"`                               | a [`Color`]                        |
//! | `null`                                                       | `Expr::missing()`                  |
//! | `{ "state": "selected" }`                                    | `selected()`, `hovered()`, …       |
//! | `{ "add": [a, b] }`, `{ "not": [a] }`                        | `a + b`, `!a`, `a.min(b)`, …       |
//! | `{ "is": [a, "text"] }`, `{ "contains": [a, "text"] }`       | `a.is("text")`, `a.contains(..)`   |
//! | `{ "when": [[c, v], …], "otherwise": e }`                    | `when(c).then(v)…otherwise(e)`     |
//! | `{ "match": a, "cases": [[69, v], …], "otherwise": e }`      | `a.matched([(69, v), …], e)`       |
//! | `{ "scale": [0, 1], "value": a, "domain": [lo, hi] }`        | `a.scale(..).domain(..)`           |
//! | `{ "colormap": "viridis", "value": a, "domain": [lo, hi] }`  | `a.colormap(..).domain(..)`        |
//! | `{ "units": a, "atLeast": 2, "atMost": 20 }` (sizes only)    | `units(a).at_least(..)`            |
//! | `{ "speed": a, "width": 6, "length": 40 }` (flows only)      | `Flow::of(a).width(..).length(..)` |
//!
//! `neg`, `not`, `abs`, `sqrt`, `sin`, `cos`, `floor`, `ln`, and `exp` take one argument. `add`,
//! `sub`, `mul`, `div`, `rem`, `pow`, `brightness`, `min`, `max`, `lt`, `le`, `gt`, `ge`, `eq`, `ne`, `and`, and
//! `or` take two. `is` and `contains` take a value and a plain text, which is neither a field nor a
//! color. A field whose name starts with `$` is written `{ "field": "$x" }`. An object may have
//! only its kind's keys, and a key of another kind is an error. A colormap is a catalog name or
//! `{ "kind": "sequential", "colors": ["black", [0.2, "red"], "white"] }`. A `[place, color]` pair
//! places a color. `values` gives a categorical map's categories their values, and `categories`
//! names them.

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::Deserialize;
use serde::de::value::MapAccessDeserializer;
use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};

use super::{Binary, Category, Color, Colormap, ColormapKind, Expr, Length, Node, Size, State, Stop, Unary, node};
use crate::Name;

impl<'de> Deserialize<'de> for Expr {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Expr, D::Error> {
        Written::deserialize(deserializer)?.expr().map_err(de::Error::custom)
    }
}

/// The JSON of an expression, size, or label, before its kind is known: an expression already
/// read, or an object whose keys decide its kind once all are read.
pub(crate) enum Written {
    Expr(Expr),
    Object(Box<Form>),
}

impl Written {
    /// The expression this JSON describes.
    pub(crate) fn expr(self) -> Result<Expr, String> {
        match self {
            Written::Expr(expr) => Ok(expr),
            Written::Object(form) => form.expr(),
        }
    }
}

impl<'de> Deserialize<'de> for Written {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Written, D::Error> {
        deserializer.deserialize_any(Reading)
    }
}

struct Reading;

impl<'de> Visitor<'de> for Reading {
    type Value = Written;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a number, a boolean, null, a field or a color, or an expression object")
    }

    fn visit_bool<E: de::Error>(self, b: bool) -> Result<Written, E> {
        Ok(Written::Expr(b.into()))
    }

    fn visit_i64<E: de::Error>(self, n: i64) -> Result<Written, E> {
        Ok(Written::Expr((n as f64).into()))
    }

    fn visit_u64<E: de::Error>(self, n: u64) -> Result<Written, E> {
        Ok(Written::Expr((n as f64).into()))
    }

    fn visit_f64<E: de::Error>(self, n: f64) -> Result<Written, E> {
        Ok(Written::Expr(n.into()))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Written, E> {
        Ok(Written::Expr(Expr::missing()))
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<Written, E> {
        string(text).map(Written::Expr).map_err(E::custom)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Written, A::Error> {
        let mut form = Form::default();
        while let Some(key) = map.next_key::<String>()? {
            form.read(&key, &mut map)?;
        }
        Ok(Written::Object(Box::new(form)))
    }
}

/// Reads one expression as a pair of it, or a pair of expressions. `null` reads as none.
pub(crate) fn one_or_two<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<[Expr; 2]>, D::Error> {
    struct Pair;

    fn both<E: de::Error>(written: Written) -> Result<Option<[Expr; 2]>, E> {
        let expr = written.expr().map_err(E::custom)?;
        Ok(Some([expr.clone(), expr]))
    }

    impl<'de> Visitor<'de> for Pair {
        type Value = Option<[Expr; 2]>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an expression, or a pair of them")
        }

        fn visit_bool<E: de::Error>(self, b: bool) -> Result<Self::Value, E> {
            both(Reading.visit_bool(b)?)
        }

        fn visit_i64<E: de::Error>(self, n: i64) -> Result<Self::Value, E> {
            both(Reading.visit_i64(n)?)
        }

        fn visit_u64<E: de::Error>(self, n: u64) -> Result<Self::Value, E> {
            both(Reading.visit_u64(n)?)
        }

        fn visit_f64<E: de::Error>(self, n: f64) -> Result<Self::Value, E> {
            both(Reading.visit_f64(n)?)
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_str<E: de::Error>(self, text: &str) -> Result<Self::Value, E> {
            both(Reading.visit_str(text)?)
        }

        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
            both(Reading.visit_map(map)?)
        }

        fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let short = |n| de::Error::invalid_length(n, &"two expressions");
            let from = seq.next_element::<Expr>()?.ok_or_else(|| short(0))?;
            let to = seq.next_element::<Expr>()?.ok_or_else(|| short(1))?;
            if seq.next_element::<de::IgnoredAny>()?.is_some() {
                return Err(short(3));
            }
            Ok(Some([from, to]))
        }
    }

    deserializer.deserialize_any(Pair)
}

/// The schema of a value read by [`one_or_two`].
pub(crate) fn one_or_two_schema(generator: &mut SchemaGenerator) -> Schema {
    let expr = generator.subschema_for::<Expr>();
    json_schema!({
        "anyOf": [expr, { "type": "array", "prefixItems": [expr, expr], "minItems": 2, "maxItems": 2 }],
        "tsType": "ExprInput | [from: ExprInput, to: ExprInput]",
    })
}

/// The expression a string writes: `$name` reads field `name`, and any other string is a CSS
/// color.
fn string(text: &str) -> Result<Expr, String> {
    match text.strip_prefix('$') {
        Some("") => Err("\"$\" names no field".to_owned()),
        Some(name) => Ok(super::field(name)),
        None => Color::css(text)
            .map(Expr::from)
            .ok_or_else(|| format!("{text:?} is not a CSS color; \"${text}\" reads field {text}")),
    }
}

/// Declares `Form` and how it reads, from one list of keys, each with its JSON spelling. `null`
/// leaves a key unset, except a key marked `as value`, which holds an expression and reads `null`
/// as a missing value.
macro_rules! form {
    (@read $map:ident, $ty:ty) => {
        $map.next_value::<Option<$ty>>()?
    };
    (@read $map:ident, $ty:ty, value) => {
        Some($map.next_value::<$ty>()?)
    };
    ($($vis:vis $key:ident $json:literal: $ty:ty $(as $how:ident)?),+ $(,)?) => {
        /// Every key that an expression object, a size, or label options can have, and the call
        /// made by a key that names an operation. Each kind accepts only its own keys.
        #[derive(Default)]
        pub(crate) struct Form {
            $($vis $key: Option<$ty>,)+
            /// The operation a key names, and the call it makes with the key's arguments.
            call: Option<(&'static str, Expr)>,
        }

        impl Form {
            /// The keys present, as JSON spells them.
            fn held(&self) -> Vec<&'static str> {
                let mut held = Vec::new();
                $(if self.$key.is_some() {
                    held.push($json);
                })+
                if let Some((operation, _)) = &self.call {
                    held.push(*operation);
                }
                held
            }

            /// Reads `key`'s value from `map`. Any other key names an operation, and this makes
            /// its call.
            fn read<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
                match key {
                    $($json => {
                        if self.$key.is_some() {
                            return Err(de::Error::custom(format!("{key} is given twice")));
                        }
                        self.$key = form!(@read map, $ty $(, $how)?);
                        Ok(())
                    })+
                    _ => self.read_call(key, map),
                }
            }
        }
    };
}

form! {
    field "field": Name,
    state "state": State,
    when "when": Vec<(Expr, Expr)>,
    r#match "match": Expr as value,
    cases "cases": Vec<(Category, Expr)>,
    scale "scale": [f64; 2],
    colormap "colormap": Colormap,
    from "from": (Name, Name),
    of "of": Name,
    step "step": bool,
    lag "lag": f64,
    otherwise "otherwise": Expr as value,
    value "value": Expr as value,
    domain "domain": DomainForm,
    center "center": f64,
    exponent "exponent": f64,
    pub(crate) units "units": Expr as value,
    pub(crate) at_least "atLeast": Expr as value,
    pub(crate) at_most "atMost": Expr as value,
    pub(crate) speed "speed": Expr as value,
    pub(crate) width "width": Size,
    pub(crate) length "length": Expr as value,
    pub(crate) text "text": Expr as value,
    pub(crate) size "size": Length,
    pub(crate) place "place": Arc<str>,
    pub(crate) offset "offset": [Size; 2],
    pub(crate) color "color": Expr as value,
    pub(crate) max_width "maxWidth": f32,
    pub(crate) font "font": Arc<str>,
    pub(crate) format "format": crate::Format,
    pub(crate) precision "precision": u8,
    pub(crate) unit "unit": Arc<str>,
}

impl Form {
    /// Errors unless every key present is one of `keys`, naming `what` and the first other key.
    pub(crate) fn only(&self, what: &str, keys: &[&str]) -> Result<(), String> {
        match self.held().into_iter().find(|key| !keys.contains(key)) {
            Some(key) => Err(format!("{what} takes no {key}")),
            None => Ok(()),
        }
    }

    /// Reads from `map` the arguments of the operation `key` names, and makes the call. The
    /// arguments are values, or a value and a text for `is` and `contains`.
    fn read_call<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
        let Some(&(name, operation, _)) = OPERATIONS.iter().find(|(name, ..)| *name == key) else {
            return Err(de::Error::custom(format!("{key:?} names no option or operation")));
        };
        if let Some((first, _)) = &self.call {
            return Err(de::Error::custom(format!("an object names one operation, not {first} and {name}")));
        }
        let count = |want: usize, got: usize| -> A::Error {
            let plural = if want == 1 { "" } else { "s" };
            de::Error::custom(format!("{name} takes {want} argument{plural}, not {got}"))
        };
        let call = match operation {
            Operation::Unary(op) => {
                let [a] = <[Expr; 1]>::try_from(map.next_value::<Vec<Expr>>()?).map_err(|a| count(1, a.len()))?;
                node(Node::Unary(op, a))
            }
            Operation::Binary(op) => {
                let [a, b] = <[Expr; 2]>::try_from(map.next_value::<Vec<Expr>>()?).map_err(|a| count(2, a.len()))?;
                node(Node::Binary(op, a, b))
            }
            Operation::Is => {
                let (a, text): (Expr, String) = map.next_value()?;
                a.is(&text)
            }
            Operation::Contains => {
                let (a, text): (Expr, String) = map.next_value()?;
                a.contains(&text)
            }
        };
        self.call = Some((name, call));
        Ok(())
    }

    /// The expression this object describes: the call its operation makes, or the node of its
    /// first kind key. It may have only that kind's keys.
    pub(crate) fn expr(mut self) -> Result<Expr, String> {
        if let Some((operation, call)) = self.call.take() {
            self.only(operation, &[])?;
            return Ok(call);
        }
        let held = self.held();
        let Some(own) = held.iter().find_map(|key| KINDS.iter().find(|keys| keys[0] == *key)) else {
            let kinds: Vec<&str> = KINDS.iter().map(|keys| keys[0]).collect();
            let found = if held.is_empty() { String::new() } else { format!("; found {}", held.join(", ")) };
            return Err(format!("an expression object needs an operation or one of {}{found}", kinds.join(", ")));
        };
        let kind = own[0];
        self.only(kind, own)?;
        let Form {
            field,
            state,
            when,
            r#match,
            cases,
            scale,
            colormap,
            from,
            of,
            step,
            lag,
            otherwise,
            value,
            domain,
            center,
            exponent,
            ..
        } = self;
        let needs = |key: &str| format!("{kind} needs {key}");
        // A mapping with the options given. Without a domain, it fits the values shown.
        let mapped = |mapped: super::Mapped| -> Expr {
            let mapped = match domain {
                Some(DomainForm::Range([lo, hi])) => mapped.domain(lo..=hi),
                Some(DomainForm::All(All::All)) => mapped.domain_all(),
                None => mapped,
            };
            let mapped = match center {
                Some(center) => mapped.center(center),
                None => mapped,
            };
            match exponent {
                Some(exponent) => mapped.exponent(exponent).into(),
                None => mapped.into(),
            }
        };
        Ok(match kind {
            "field" => {
                let mut expr = super::field(field.expect("present"));
                if let Some((data, table)) = from {
                    expr = expr.from_table(data, table);
                }
                if let Some(reference) = of {
                    expr = expr.of(reference);
                }
                if step == Some(true) {
                    expr = expr.step();
                }
                match lag {
                    Some(lag) => expr.lag(lag),
                    None => expr,
                }
            }
            "state" => node(Node::State(state.expect("present"))),
            "when" => {
                let otherwise = otherwise.ok_or_else(|| needs("otherwise"))?;
                let cases = when.expect("present");
                cases.into_iter().rev().fold(otherwise, |rest, (c, v)| node(Node::When(c, v, rest)))
            }
            "match" => {
                let cases = cases.ok_or_else(|| needs("cases"))?;
                r#match.expect("present").matched(cases, otherwise.unwrap_or_else(Expr::missing))
            }
            "scale" => {
                let [lo, hi] = scale.expect("present");
                mapped(value.ok_or_else(|| needs("a value"))?.scale(lo..=hi))
            }
            _ => mapped(value.ok_or_else(|| needs("a value"))?.colormap(colormap.expect("present"))),
        })
    }
}

/// What a call computes from its arguments.
#[derive(Clone, Copy)]
enum Operation {
    Unary(Unary),
    Binary(Binary),
    Is,
    Contains,
}

/// Each operation a call can name: the key that names it, what it computes, and its description.
const OPERATIONS: [(&str, Operation, &str); 29] = [
    ("neg", Operation::Unary(Unary::Neg), "The value negated."),
    ("not", Operation::Unary(Unary::Not), "1 where the value is at most 0.5, else 0."),
    ("abs", Operation::Unary(Unary::Abs), "The absolute value."),
    ("sqrt", Operation::Unary(Unary::Sqrt), "The square root. Negative values give a missing value."),
    ("sin", Operation::Unary(Unary::Sin), "The sine of the value, an angle in radians."),
    ("cos", Operation::Unary(Unary::Cos), "The cosine of the value, an angle in radians."),
    ("floor", Operation::Unary(Unary::Floor), "The largest whole number at most the value."),
    ("ln", Operation::Unary(Unary::Ln), "The natural logarithm. Values at most 0 give a missing value."),
    ("exp", Operation::Unary(Unary::Exp), "e raised to the value."),
    ("add", Operation::Binary(Binary::Add), "The sum of the two values."),
    ("sub", Operation::Binary(Binary::Sub), "The first value minus the second."),
    ("mul", Operation::Binary(Binary::Mul), "The product of the two values."),
    (
        "div",
        Operation::Binary(Binary::Div),
        "The first value divided by the second. Dividing by 0 gives a missing value.",
    ),
    (
        "rem",
        Operation::Binary(Binary::Rem),
        "The remainder of the first value divided by the second, with the sign of the second: -1 and 3 give 2.",
    ),
    (
        "brightness",
        Operation::Binary(Binary::Brightness),
        "The color with RGB multiplied by the factor, clamped to 0..1, preserving alpha.",
    ),
    ("pow", Operation::Binary(Binary::Pow), "The first value raised to the power of the second."),
    ("min", Operation::Binary(Binary::Min), "The smaller of the two values."),
    ("max", Operation::Binary(Binary::Max), "The larger of the two values."),
    ("lt", Operation::Binary(Binary::Lt), "1 where the first value is less than the second, else 0."),
    ("le", Operation::Binary(Binary::Le), "1 where the first value is at most the second, else 0."),
    ("gt", Operation::Binary(Binary::Gt), "1 where the first value is greater than the second, else 0."),
    ("ge", Operation::Binary(Binary::Ge), "1 where the first value is at least the second, else 0."),
    ("eq", Operation::Binary(Binary::Eq), "1 where the two values are equal, else 0. Colors compare too."),
    ("ne", Operation::Binary(Binary::Ne), "1 where the two values differ, else 0. Colors compare too."),
    ("and", Operation::Binary(Binary::And), "1 where both values are above 0.5, else 0."),
    ("or", Operation::Binary(Binary::Or), "1 where either value is above 0.5, else 0."),
    ("fallback", Operation::Binary(Binary::Fallback), "The first value, or the second where the first is missing."),
    ("is", Operation::Is, "Whether a text field equals the plain text exactly."),
    (
        "contains",
        Operation::Contains,
        "Whether a text field contains the plain text, ignoring case. In a mark, the field must belong to the mark's own table.",
    ),
];

/// Declares each kind of expression object once. Each kind gets a struct for its JSON schema (never
/// built, since reading goes through `Form`) and the list of keys an object of that kind may have,
/// its own key first.
macro_rules! kinds {
    (@key $key:ident) => {
        stringify!($key)
    };
    (@key $key:ident $json:literal) => {
        $json
    };
    ($($(#[$meta:meta])* $node:ident { $($(#[$attr:meta])* $key:ident $($json:literal)?: $ty:ty),+ $(,)? })+) => {
        $(
            $(#[$meta])*
            #[derive(JsonSchema)]
            #[expect(dead_code, reason = "used for its schema only; `Form` reads expressions")]
            #[serde(deny_unknown_fields)]
            struct $node {
                $($(#[$attr])* $key: $ty,)+
            }
        )+

        /// Each kind's keys, its own key first.
        const KINDS: &[&[&str]] = &[$(&[$(kinds!(@key $key $($json)?)),+]),+];

        /// Each kind's schema, in `KINDS` order.
        fn kinds(generator: &mut SchemaGenerator) -> Vec<Schema> {
            vec![$(generator.subschema_for::<$node>()),+]
        }
    };
}

kinds! {
    /// A field's value in each row, from the mark's own table. With `from`, it reads another
    /// dataset's table, joined by row id. With `of`, it reads the row a reference field names. With
    /// both, it reads the row of `from`'s table that has the id the reference names.
    /// `"$name"` is the short form of `{ "field": "name" }`.
    FieldNode {
        /// The field's name.
        field: Name,
        /// The dataset and table the field is read from, joined by row id.
        #[serde(default)]
        #[schemars(extend("tsType" = "TableInput"))]
        from: Option<(Name, Name)>,
        /// The reference field of the mark's table whose row the field is read from. Many rows can
        /// name one row. A row whose reference names no row reads a missing value.
        #[serde(default)]
        of: Option<Name>,
        /// For a sampled field, reads the last frame at or before the shown coordinate instead of
        /// interpolating. Defaults to `false`.
        #[serde(default)]
        step: bool,
        /// For a sampled field, how far behind the shown coordinate it is read, in axis units. A
        /// row reads a missing value before the field's first frame. Defaults to 0.
        #[serde(default)]
        lag: f64,
    }
    /// View state of each row, such as whether it is selected.
    StateNode {
        /// The state read.
        state: State,
    }
    /// The value of the first case whose condition holds, else `otherwise`.
    WhenNode {
        /// The cases, as `[condition, value]` pairs tried in order.
        #[schemars(extend("tsType" = "[condition: ExprInput, value: ExprInput][]"))]
        when: Vec<(Expr, Expr)>,
        /// The value where no condition holds.
        otherwise: Expr,
    }
    /// The result of the first case a value equals, else `otherwise`.
    MatchNode {
        /// The value compared.
        #[serde(rename = "match")]
        r#match "match": Expr,
        /// The cases, as `[value, result]` pairs tried in order. A value is a number, which
        /// compares as `eq` does, or a text, which compares as `is` does.
        #[schemars(extend("tsType" = "[value: number | string, result: ExprInput][]"))]
        cases: Vec<(Category, Expr)>,
        /// The value where no case holds. Defaults to a missing value.
        #[serde(default)]
        otherwise: Option<Expr>,
    }
    /// A value mapped onto a range, clamped to the range.
    ScaleNode {
        /// The range.
        #[schemars(extend("tsType" = "[low: number, high: number]"))]
        scale: [f64; 2],
        /// The value mapped.
        value: Expr,
        /// The values mapped to the range's ends, or `all` for every value the input takes, in
        /// every frame of a sampled field, across every mark of the view that maps the same input:
        /// the input is then a field of the row, or joined to it, times a value plus a value.
        /// Defaults to the extent of the values shown.
        #[serde(default)]
        #[schemars(extend("tsType" = "[low: number, high: number] | 'all'"))]
        domain: Option<DomainForm>,
        /// The value mapped to the middle of the range. A domain that fits the values shown, or
        /// `all` of them, then reaches as far below it as above it, and `exponent` measures from
        /// it. A domain given as two values stays as given.
        #[serde(default)]
        center: Option<f64>,
        /// Maps each value by its distance from `center`, or from 0 without one, raised to this
        /// power with its sign kept. The domain's ends map the same way. Defaults to 1, a linear
        /// mapping.
        #[serde(default)]
        #[schemars(extend("exclusiveMinimum" = 0))]
        exponent: Option<f64>,
    }
    /// A value mapped through a colormap.
    ColormapNode {
        /// The colormap.
        colormap: Colormap,
        /// The value mapped. A categorical map takes each value's integer part as its category, or
        /// with `values`, the place among them of the one it equals.
        value: Expr,
        /// The values mapped to the colormap's ends, or `all` for every value the input takes, in
        /// every frame of a sampled field, across every mark of the view that maps the same input
        /// through the same colormap: the input is then a field of the row, or joined to it, times
        /// a value plus a value. Defaults to the extent of the values shown. A categorical map
        /// ignores it.
        #[serde(default)]
        #[schemars(extend("tsType" = "[low: number, high: number] | 'all'"))]
        domain: Option<DomainForm>,
        /// The value mapped to the middle of the colormap, as a scale's `center` is: 0 keeps zero in
        /// the middle of a diverging map. A categorical map ignores it.
        #[serde(default)]
        center: Option<f64>,
        /// The power each value's distance from `center` is raised to, as a scale's `exponent` is.
        /// Defaults to 1. A categorical map ignores it.
        #[serde(default)]
        #[schemars(extend("exclusiveMinimum" = 0))]
        exponent: Option<f64>,
    }
}

/// A domain's JSON form: `[low, high]`, or `"all"` for every value the input takes.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(untagged)]
#[schemars(inline)]
pub(crate) enum DomainForm {
    Range([f64; 2]),
    All(All),
}

/// The name `"all"`.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
#[schemars(inline)]
pub(crate) enum All {
    All,
}

/// A size in position units (degrees on the earth). It scales with the zoom. `atLeast` and
/// `atMost` bound it in CSS pixels.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "used for its schema only; `Form` reads sizes")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[expect(clippy::struct_field_names, reason = "its JSON is `{units, atLeast, atMost}`")]
struct Units {
    /// The size, in position units.
    units: Expr,
    /// The minimum on-screen size in CSS pixels, however far the view zooms out: a number, or each
    /// row's own. A row with no value has no minimum.
    #[serde(default)]
    at_least: Option<Expr>,
    /// The maximum on-screen size in CSS pixels, however far the view zooms in: a number, or each
    /// row's own. A row with no value has no maximum.
    #[serde(default)]
    at_most: Option<Expr>,
}

/// An expression's schema is `ExprNode`. Its TypeScript type also accepts the builders.
impl JsonSchema for Expr {
    fn schema_name() -> Cow<'static, str> {
        "Expr".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let mut schema = generator.subschema_for::<ExprNode>();
        schema.insert("tsType".into(), "ExprInput".into());
        schema
    }
}

/// The JSON form of an expression.
struct ExprNode;

impl JsonSchema for ExprNode {
    fn schema_name() -> Cow<'static, str> {
        "ExprNode".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let mut any = vec![
            json_schema!({ "type": "number" }),
            json_schema!({ "type": "boolean" }),
            json_schema!({
                "type": "null",
                "description": "A missing value. An option that is missing uses the theme's value.",
            }),
            json_schema!({
                "type": "string",
                "description": "A field or a color. `\"$kv\"` reads field `kv`. Any other string is a CSS color, such as `#ffb000` or `rebeccapurple`. Write a field named `$x` as `{ \"field\": \"$x\" }`.",
            }),
        ];
        any.extend(kinds(generator));
        any.push(generator.subschema_for::<CallNode>());
        json_schema!({
            "description": "A value for each row. A number or boolean is a constant and `null` is missing. A string starting with `$` reads that field, and any other string is a CSS color. An object computes a value.",
            "anyOf": any,
        })
    }
}

/// The JSON form of a call: an object whose one key names an operation and holds its arguments.
struct CallNode;

impl JsonSchema for CallNode {
    fn schema_name() -> Cow<'static, str> {
        "CallNode".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let value = generator.subschema_for::<Expr>();
        let calls: Vec<Schema> = OPERATIONS
            .iter()
            .map(|&(name, operation, description)| {
                let mut arguments = match operation {
                    Operation::Unary(_) => {
                        json_schema!({ "type": "array", "prefixItems": [value], "minItems": 1, "maxItems": 1 })
                    }
                    Operation::Binary(_) => {
                        json_schema!({ "type": "array", "prefixItems": [value, value], "minItems": 2, "maxItems": 2 })
                    }
                    Operation::Is | Operation::Contains => json_schema!({
                        "type": "array",
                        "prefixItems": [value, { "type": "string" }],
                        "minItems": 2,
                        "maxItems": 2,
                        "tsType": "[field: ExprInput, text: string]",
                    }),
                };
                arguments.insert("description".into(), description.into());
                json_schema!({
                    "type": "object",
                    "properties": { name: arguments },
                    "required": [name],
                    "additionalProperties": false,
                })
            })
            .collect();
        json_schema!({
            "description": "An operation, written as an object with one key: the operation's name, holding its arguments. For example `{ \"add\": [\"$a\", 1] }`. The second argument of `is` and `contains` is plain text, not a field or a color.",
            "anyOf": calls,
        })
    }
}

impl<'de> Deserialize<'de> for Size {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Size, D::Error> {
        let size = |written: Written| match written {
            Written::Object(form) if form.units.is_some() => {
                form.only("a size in units", &["units", "atLeast", "atMost"])?;
                let mut size = crate::units(form.units.expect("present"));
                if let Some(px) = form.at_least {
                    size = size.at_least(px);
                }
                if let Some(px) = form.at_most {
                    size = size.at_most(px);
                }
                Ok(size)
            }
            written => written.expr().map(Size::from),
        };
        size(Written::deserialize(deserializer)?).map_err(de::Error::custom)
    }
}

impl JsonSchema for Size {
    fn schema_name() -> Cow<'static, str> {
        "Size".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let expr = generator.subschema_for::<Expr>();
        let units = generator.subschema_for::<Units>();
        json_schema!({
            "description": "A size: a value in CSS pixels, or `{ units }` in position units (degrees on the earth), which grow as the view zooms in.",
            "anyOf": [expr, units],
        })
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Color, D::Error> {
        let css = String::deserialize(deserializer)?;
        Color::css(&css).ok_or_else(|| de::Error::custom(format!("not a CSS color: {css:?}")))
    }
}

/// Writes a color as CSS `rgba(…)` that reads back exactly: channels as byte values, fractional
/// where needed, and alpha unchanged.
impl serde::Serialize for Color {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let channel = |v: f32| {
            let byte = v * 255.0;
            if (byte - byte.round()).abs() < 1e-3 { byte.round() } else { byte }
        };
        let [r, g, b] = [self.r, self.g, self.b].map(channel);
        serializer.serialize_str(&format!("rgba({r}, {g}, {b}, {})", self.a))
    }
}

impl JsonSchema for Color {
    fn schema_name() -> Cow<'static, str> {
        "Color".into()
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A CSS color, such as `#ffb000`, `rebeccapurple`, or `oklch(70% 0.15 60)`: hex, a named color, `transparent`, or `rgb()`, `hsl()`, `hwb()`, `lab()`, `lch()`, `oklab()`, or `oklch()`.",
            "tsType": "Color",
            "type": "string",
        })
    }
}

/// A custom colormap: its kind, its colors, and for a categorical map, its categories' values and
/// names.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CustomColormap {
    /// How the colors map values.
    kind: ColormapKind,
    /// The colors, blended in OKLab. Each is a color, spaced evenly between its neighbors like a
    /// CSS gradient, or a `[place, color]` pair with a place from 0 to 1. Places must ascend. A
    /// categorical map takes one color per category, without places, at most 256.
    colors: Vec<Stop>,
    /// Each category's value in category order, a number or a text. A row whose value equals
    /// `values[i]` takes color `i`, and a row whose value is none of them takes the theme's
    /// `missing` color. Without it, a value's integer part is its category. Categorical maps only.
    #[serde(default)]
    #[schemars(extend("tsType" = "(number | string)[]"))]
    values: Vec<Category>,
    /// The category names in category order, shown in legends. Defaults to the values as written.
    /// Categorical maps only.
    #[serde(default)]
    categories: Vec<String>,
}

impl<'de> Deserialize<'de> for Colormap {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Colormap, D::Error> {
        struct Reading;

        impl<'de> Visitor<'de> for Reading {
            type Value = Colormap;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a catalog colormap's name, or your own colors")
            }

            fn visit_str<E: de::Error>(self, name: &str) -> Result<Colormap, E> {
                Colormap::named(name).ok_or_else(|| E::custom(format!("no colormap named {name:?}")))
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Colormap, A::Error> {
                let CustomColormap { kind, colors, values, categories } =
                    CustomColormap::deserialize(MapAccessDeserializer::new(map))?;
                if kind != ColormapKind::Categorical && !(categories.is_empty() && values.is_empty()) {
                    return Err(de::Error::custom("only a categorical map has values and categories"));
                }
                let map = Colormap::new(kind, colors).map_err(|e| match e {
                    crate::Error::Invalid { reason, .. } => de::Error::custom(reason),
                    e => de::Error::custom(e),
                })?;
                let map = if values.is_empty() { map } else { map.values(values) };
                Ok(if categories.is_empty() { map } else { map.categories(categories) })
            }
        }

        deserializer.deserialize_any(Reading)
    }
}

impl JsonSchema for Colormap {
    fn schema_name() -> Cow<'static, str> {
        "Colormap".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let names: Vec<&str> = Colormap::catalog().filter_map(|map| map.name()).collect();
        generator.definitions_mut().insert(
            "ColormapName".into(),
            serde_json::json!({ "description": "A colormap from the catalog.", "type": "string", "enum": names }),
        );
        let colors = generator.subschema_for::<CustomColormap>();
        json_schema!({
            "description": "Colors for a range of values: a catalog name, or your own colors.",
            "anyOf": [{ "$ref": "#/$defs/ColormapName" }, colors],
        })
    }
}

impl<'de> Deserialize<'de> for Stop {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Stop, D::Error> {
        struct Reading;

        impl<'de> Visitor<'de> for Reading {
            type Value = Stop;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a color, or a [place, color] pair")
            }

            fn visit_str<E: de::Error>(self, css: &str) -> Result<Stop, E> {
                Color::css(css).map(Stop::from).ok_or_else(|| E::custom(format!("not a CSS color: {css:?}")))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Stop, A::Error> {
                let at: f32 = seq.next_element()?.ok_or_else(|| de::Error::invalid_length(0, &self))?;
                let color: Color = seq.next_element()?.ok_or_else(|| de::Error::invalid_length(1, &self))?;
                if seq.next_element::<de::IgnoredAny>()?.is_some() {
                    return Err(de::Error::invalid_length(3, &self));
                }
                Ok((at, color).into())
            }
        }

        deserializer.deserialize_any(Reading)
    }
}

impl JsonSchema for Stop {
    fn schema_name() -> Cow<'static, str> {
        "Stop".into()
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let color = generator.subschema_for::<Color>();
        json_schema!({
            "anyOf": [
                color,
                {
                    "type": "array",
                    "prefixItems": [{ "type": "number", "minimum": 0, "maximum": 1 }, color],
                    "minItems": 2,
                    "maxItems": 2,
                },
            ],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{coordinate, field, selected, when};

    fn parse(json: &str) -> Expr {
        serde_json::from_str(json).expect("an expression")
    }

    fn error(json: &str) -> String {
        serde_json::from_str::<Expr>(json).expect_err("an error").to_string()
    }

    #[test]
    fn forms_match_builders() {
        assert_eq!(parse("\"$vm\""), field("vm"));
        assert_eq!(parse("2.5"), Expr::from(2.5));
        assert_eq!(parse("null"), Expr::missing());
        assert_eq!(parse(r#"{"add": ["$a", 1]}"#), field("a") + 1.0);
        assert_eq!(parse(r#"{"not": ["$on"]}"#), !field("on"));
        assert_eq!(parse(r#"{"min": ["$a", {"abs": ["$b"]}]}"#), field("a").min(field("b").abs()));
        assert_eq!(
            parse(r##"{"when": [[{"state": "selected"}, "#ff0000"]], "otherwise": "$c"}"##),
            when(selected()).then(Color::rgb(1.0, 0.0, 0.0)).otherwise(field("c"))
        );
        assert_eq!(parse(r#"{"sub": [{"state": "coordinate"}, 10]}"#), coordinate() - 10.0);
        assert_eq!(
            parse(r#"{"when": [["$on", "$name"]], "otherwise": null}"#),
            when(field("on")).then(field("name")).otherwise(Expr::missing()),
            "a label's text where `on` holds, and none elsewhere"
        );
        assert_eq!(
            parse(r#"{"field": "vm", "from": ["weather", "Station"], "of": "bus", "step": true, "lag": 0.5}"#),
            field("vm").from_table("weather", "Station").of("bus").step().lag(0.5)
        );
        assert_eq!(
            parse(r#"{"colormap": "balance", "value": "$vm", "domain": [0.9, 1.1]}"#),
            field("vm").colormap(Colormap::BALANCE).domain(0.9..=1.1).into()
        );
        assert_eq!(
            parse(r#"{"scale": [2, 8], "value": "$kv", "domain": "all", "center": 0, "exponent": 0.5}"#),
            field("kv").scale(2.0..=8.0).domain_all().center(0.0).exponent(0.5).into()
        );
        assert_eq!(parse(r#"{"is": ["$kind", "substation"]}"#), field("kind").is("substation"));
        assert_eq!(parse(r#"{"contains": ["$name", "lake"]}"#), field("name").contains("lake"));
        let size = |json: &str| serde_json::from_str::<Size>(json).expect("a size");
        assert_eq!(size("3"), Size::from(3.0));
        assert_eq!(size("\"$r\""), Size::from(field("r")));
        assert_eq!(size(r#"{"units": 3}"#), crate::units(3.0));
        assert_eq!(
            size(r#"{"units": 3, "atLeast": 2, "atMost": "$most"}"#),
            crate::units(3.0).at_least(2.0).at_most(field("most"))
        );
        assert!(serde_json::from_str::<Size>(r#"{"px": 3}"#).is_err(), "a plain value is already CSS pixels");
        let map: Colormap =
            serde_json::from_str(r#"{"kind": "sequential", "colors": ["black", [0.25, "red"], "white"]}"#)
                .expect("a map");
        let stops = [Stop::from(Color::BLACK), (0.25, Color::rgb(1.0, 0.0, 0.0)).into(), Color::WHITE.into()];
        assert_eq!(map, Colormap::new(ColormapKind::Sequential, stops).unwrap());
    }

    #[test]
    fn a_string_with_a_dollar_reads_a_field_and_any_other_is_a_color() {
        let red = Expr::from(Color::rgb(1.0, 0.0, 0.0));
        assert_eq!(parse("\"red\""), red);
        assert_eq!(parse("\"#ff0000\""), red);
        assert_eq!(parse("\"$#ff0000\""), field("#ff0000"), "after the `$`, any text names a field");
        assert_eq!(parse(r#"{"field": "$x"}"#), field("$x"), "the long form names any field");
        let wrong = error("\"level\"");
        assert!(wrong.starts_with(r#""level" is not a CSS color; "$level" reads field level"#), "{wrong}");
        assert!(error("\"$\"").contains("names no field"));
        // A call's text is plain: neither a field nor a color.
        assert_eq!(parse(r#"{"is": ["$kind", "$red"]}"#), field("kind").is("$red"));
        assert_eq!(parse(r#"{"contains": ["$name", "level"]}"#), field("name").contains("level"));
    }

    #[test]
    fn null_is_a_missing_value_wherever_a_value_goes() {
        let chosen = parse(r#"{"when": [["$on", null]], "otherwise": "$v"}"#);
        assert_eq!(chosen, when(field("on")).then(Expr::missing()).otherwise(field("v")));
        assert_eq!(parse(r#"{"max": ["$v", null]}"#), field("v").max(Expr::missing()));
        assert_eq!(
            parse(r#"{"colormap": "viridis", "value": null}"#),
            Expr::missing().colormap(Colormap::VIRIDIS).into()
        );
        let size = serde_json::from_str::<Size>(r#"{"units": null}"#).expect("a size");
        assert_eq!(size, crate::units(Expr::missing()));
        // An option of a node that is no value stays unset.
        assert_eq!(parse(r#"{"field": "v", "from": null}"#), field("v"));
    }

    #[test]
    fn errors_name_the_offending_part() {
        assert!(error(r#"{"field": "a", "state": "selected"}"#).contains("field takes no state"));
        assert!(error(r#"{"field": "a", "map": "viridis"}"#).contains("map"));
        assert!(error(r#"{"frob": []}"#).contains("frob"));
        let arguments = error(r#"{"add": ["$a"]}"#);
        assert!(arguments.contains("add takes 2 arguments, not 1"), "{arguments}");
        assert!(error(r#"{"add": ["$a", 1], "field": "b"}"#).contains("add takes no field"));
        assert!(error(r#"{"add": [1, 2], "mul": [3, 4]}"#).contains("one operation"));
        assert!(error(r#"{"color": "red"}"#).contains("found color"), "a color is a string, not a node");
        assert!(error(r#"{"missing": true}"#).contains("missing"));
        assert!(error(r#"{"op": "add", "args": ["$a", 1]}"#).contains("op"));
        let error = serde_json::from_str::<Colormap>(r#"{"kind": "cyclic", "colors": [[0.5, "red"], [0.2, "blue"]]}"#)
            .expect_err("descending places");
        assert!(error.to_string().contains("ascend"), "{error}");
    }
}
