//! Cell values and column declarations.

use std::collections::BTreeMap;

use std::fmt;

use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Serialize};

/// The colour intent of a badge or rule tag. Surfaces map tones to their own palette.
/// Unknown tones decode as [`Tone::Neutral`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Tone {
    /// Informational.
    Info,
    /// Good state.
    Success,
    /// Needs attention.
    Warning,
    /// Bad state.
    Danger,
    /// No emphasis. Last so it can catch unknown tones.
    #[default]
    #[serde(other)]
    Neutral,
}

/// One table cell.
///
/// Wire shape: `{"type": "<kind>", "value": <payload>}`; [`Value::Null`] is
/// `{"type": "null"}`. Floats must be finite: JSON has no NaN or infinity, and a
/// non-finite float fails to round-trip. A cell whose `type` this build does not know
/// decodes as [`Value::Unsupported`] so the rest of the snapshot survives.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Value {
    /// No value.
    #[default]
    Null,
    /// A boolean.
    Bool(bool),
    /// A signed integer.
    Int(i64),
    /// A finite float.
    Float(f64),
    /// Text.
    String(String),
    /// An instant, encoded as an RFC 3339 string in UTC.
    Timestamp(jiff::Timestamp),
    /// A duration in milliseconds.
    DurationMs(u64),
    /// An ordered list.
    List(Vec<Value>),
    /// A string-keyed map, keys sorted.
    Map(BTreeMap<String, Value>),
    /// A hyperlink.
    Link {
        /// Text to show.
        label: String,
        /// Target URI.
        uri: String,
    },
    /// A short coloured label.
    Badge {
        /// Text to show.
        text: String,
        /// Colour intent.
        #[serde(default)]
        tone: Tone,
    },
    /// A value of a kind this build does not know (decoded from a newer peer). Renders as
    /// empty; never sent deliberately.
    Unsupported,
}

impl Value {
    /// The kind of this value.
    pub fn kind(&self) -> ValueKind {
        match self {
            Value::Null | Value::Unsupported => ValueKind::Other,
            Value::Bool(_) => ValueKind::Bool,
            Value::Int(_) => ValueKind::Int,
            Value::Float(_) => ValueKind::Float,
            Value::String(_) => ValueKind::String,
            Value::Timestamp(_) => ValueKind::Timestamp,
            Value::DurationMs(_) => ValueKind::Duration,
            Value::List(_) => ValueKind::List,
            Value::Map(_) => ValueKind::Map,
            Value::Link { .. } => ValueKind::Link,
            Value::Badge { .. } => ValueKind::Badge,
        }
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Value::String(s.to_owned())
    }
}
impl From<String> for Value {
    fn from(s: String) -> Self {
        Value::String(s)
    }
}
impl From<i64> for Value {
    fn from(n: i64) -> Self {
        Value::Int(n)
    }
}
impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Value::Bool(b)
    }
}

/// What a column holds, so views can align, format and sort it. Unknown kinds decode as
/// [`ValueKind::Other`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ValueKind {
    /// Booleans.
    Bool,
    /// Integers.
    Int,
    /// Floats.
    Float,
    /// Text.
    String,
    /// Instants.
    Timestamp,
    /// Durations.
    Duration,
    /// Lists.
    List,
    /// Maps.
    Map,
    /// Links.
    Link,
    /// Badges.
    Badge,
    /// Mixed or unknown.
    #[serde(other)]
    Other,
}

/// A column a model declares. Rows carry cells under the column's `key`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Column {
    /// The cell key in [`Row::cells`](crate::Row::cells).
    pub key: String,
    /// Header text.
    pub title: String,
    /// What the column holds.
    pub kind: ValueKind,
    /// Whether views may sort by it.
    #[serde(default)]
    pub sortable: bool,
    /// Preferred width in characters (surfaces scale it); absent means auto.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u16>,
    /// A text too long for the column loses its middle, not its end: for names that start
    /// alike.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut_middle: bool,
}

// Hand-written so an unknown `type` becomes `Unsupported` (serde's `other` cannot skip
// adjacently tagged content). Decodes the payload directly when `type` comes first, as
// this crate writes it; otherwise buffers the payload once.
impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_map(ValueVisitor)
    }
}

struct ValueVisitor;

impl<'de> Visitor<'de> for ValueVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a cell value {\"type\": ..., \"value\": ...}")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut ty: Option<String> = None;
        let mut buffered: Option<serde_json::Value> = None;
        let mut out: Option<Value> = None;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "type" => {
                    if ty.is_some() {
                        return Err(de::Error::duplicate_field("type"));
                    }
                    ty = Some(map.next_value()?);
                }
                "value" => {
                    if out.is_some() || buffered.is_some() {
                        return Err(de::Error::duplicate_field("value"));
                    }
                    match &ty {
                        Some(t) => out = Some(map.next_value_seed(Payload(t))?),
                        None => buffered = Some(map.next_value()?),
                    }
                }
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        let ty = ty.ok_or_else(|| de::Error::missing_field("type"))?;
        if let Some(v) = out {
            return Ok(v);
        }
        if let Some(raw) = buffered {
            return Payload(&ty).deserialize(raw).map_err(de::Error::custom);
        }
        match ty.as_str() {
            "null" => Ok(Value::Null),
            "unsupported" => Ok(Value::Unsupported),
            known if KNOWN.contains(&known) => Err(de::Error::missing_field("value")),
            _ => Ok(Value::Unsupported),
        }
    }
}

const KNOWN: &[&str] = &[
    "bool",
    "int",
    "float",
    "string",
    "timestamp",
    "duration_ms",
    "list",
    "map",
    "link",
    "badge",
];

/// Decodes the `value` payload for a given `type`.
struct Payload<'a>(&'a str);

#[derive(Deserialize)]
struct LinkRepr {
    label: String,
    uri: String,
}

#[derive(Deserialize)]
struct BadgeRepr {
    text: String,
    #[serde(default)]
    tone: Tone,
}

impl<'de> DeserializeSeed<'de> for Payload<'_> {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        Ok(match self.0 {
            "bool" => Value::Bool(bool::deserialize(d)?),
            "int" => Value::Int(i64::deserialize(d)?),
            "float" => Value::Float(f64::deserialize(d)?),
            "string" => Value::String(String::deserialize(d)?),
            "timestamp" => Value::Timestamp(jiff::Timestamp::deserialize(d)?),
            "duration_ms" => Value::DurationMs(u64::deserialize(d)?),
            "list" => Value::List(Vec::deserialize(d)?),
            "map" => Value::Map(BTreeMap::deserialize(d)?),
            "link" => {
                let LinkRepr { label, uri } = LinkRepr::deserialize(d)?;
                Value::Link { label, uri }
            }
            "badge" => {
                let BadgeRepr { text, tone } = BadgeRepr::deserialize(d)?;
                Value::Badge { text, tone }
            }
            "null" => {
                IgnoredAny::deserialize(d)?;
                Value::Null
            }
            _ => {
                IgnoredAny::deserialize(d)?;
                Value::Unsupported
            }
        })
    }
}
