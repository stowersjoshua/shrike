//! Parameter structs to `name=value` pairs and back.
//!
//! Wrike's rule: a single value (text, number, boolean, id, date) is sent as it is, a list or an
//! object is sent as JSON text. Both are then percent-encoded.

use std::fmt;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde::de::value::{Error as ValueError, MapDeserializer};
use serde::de::{DeserializeOwned, Error as _, IntoDeserializer, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, forward_to_deserialize_any};
use serde_json::Value;
use serde_json::value::RawValue;

pub type Pairs = Vec<(String, String)>;

/// Everything except the characters that never need encoding (RFC 3986, section 2.3).
/// A space becomes `%20`, which is correct in an address and in a form alike.
const ENCODED: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');

pub fn percent_encode(text: &str) -> String {
    utf8_percent_encode(text, ENCODED).to_string()
}

/// `None` if the bytes are not UTF-8.
pub fn percent_decode(text: &str) -> Option<String> {
    percent_decode_str(text).decode_utf8().ok().map(Into::into)
}

/// The set parameters in declaration order. `None` and empty lists are left out.
pub fn to_pairs<P: Serialize>(params: &P) -> serde_json::Result<Pairs> {
    let Ordered(entries) = serde_json::from_str(&serde_json::to_string(params)?)?;
    let mut pairs = Vec::new();
    for (name, value) in entries {
        match value.get() {
            "null" | "[]" => {}
            text if text.starts_with('"') => pairs.push((name, serde_json::from_str(text)?)),
            json => pairs.push((name, json.to_owned())),
        }
    }
    Ok(pairs)
}

/// The reverse of [`to_pairs`]. Unknown names and malformed values are errors.
pub fn from_pairs<P: DeserializeOwned>(pairs: Pairs) -> Result<P, String> {
    let pairs = pairs.into_iter().map(|(name, value)| (name, Text(value)));
    P::deserialize(MapDeserializer::<_, ValueError>::new(pairs)).map_err(|error| error.to_string())
}

pub fn encode(pairs: &Pairs) -> String {
    let pairs: Vec<_> = pairs
        .iter()
        .map(|(name, value)| format!("{}={}", percent_encode(name), percent_encode(value)))
        .collect();
    pairs.join("&")
}

/// `None` if the text is not valid. Also accepts `+` for a space, as other clients send it.
pub fn decode(text: &str) -> Option<Pairs> {
    text.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=')?;
            Some((percent_decode(name)?, percent_decode(&value.replace('+', " "))?))
        })
        .collect()
}

/// The entries of a JSON object in their original order, with values as JSON text.
struct Ordered(Vec<(String, Box<RawValue>)>);

impl<'de> Deserialize<'de> for Ordered {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct EntriesVisitor;

        impl<'de> Visitor<'de> for EntriesVisitor {
            type Value = Ordered;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Ordered, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    entries.push(entry);
                }
                Ok(Ordered(entries))
            }
        }

        deserializer.deserialize_map(EntriesVisitor)
    }
}

/// A parameter's text, read as whatever type the parameter has.
struct Text(String);

impl IntoDeserializer<'_, ValueError> for Text {
    type Deserializer = Self;

    fn into_deserializer(self) -> Self {
        self
    }
}

impl Text {
    fn json(&self) -> Result<Value, ValueError> {
        serde_json::from_str(&self.0).map_err(|_| ValueError::custom("malformed JSON"))
    }
}

macro_rules! parse_as {
    ($($method:ident => $visit:ident: $type:ty,)*) => {$(
        fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ValueError> {
            match self.0.parse::<$type>() {
                Ok(value) => visitor.$visit(value),
                Err(_) => Err(ValueError::custom(concat!("expected a ", stringify!($type)))),
            }
        }
    )*};
}

impl<'de> Deserializer<'de> for Text {
    type Error = ValueError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ValueError> {
        visitor.visit_string(self.0)
    }

    parse_as! {
        deserialize_bool => visit_bool: bool,
        deserialize_i64 => visit_i64: i64,
        deserialize_u32 => visit_u32: u32,
        deserialize_f64 => visit_f64: f64,
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ValueError> {
        visitor.visit_some(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, ValueError> {
        visitor.visit_enum(self.0.into_deserializer())
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ValueError> {
        self.json()?.deserialize_seq(visitor).map_err(ValueError::custom)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, ValueError> {
        self.json()?.deserialize_struct(name, fields, visitor).map_err(ValueError::custom)
    }

    forward_to_deserialize_any! {
        i8 i16 i32 i128 u8 u16 u64 u128 f32 char str string bytes byte_buf unit unit_struct
        newtype_struct tuple tuple_struct map identifier ignored_any
    }
}
