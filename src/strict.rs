//! Decode directly from bytes so duplicate object keys cannot be lost.
use crate::Error;
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};
use std::cell::Cell;
use std::fmt;

pub const MAX_DEPTH: usize = 120;
const SAFE_INTEGER: u64 = (1 << 53) - 1;

pub fn decode(bytes: &[u8]) -> Result<Value, Error> {
    let zero_float = Cell::new(false);
    let issue = Cell::new(Error::InvalidJson);
    let mut input = serde_json::Deserializer::from_slice(bytes);
    let value = Decoder {
        depth: 0,
        issue: &issue,
        zero_float: &zero_float,
    }
    .deserialize(&mut input)
    .map_err(|_| issue.get())?;
    input.end().map_err(|_| Error::InvalidJson)?;
    if zero_float.get() && has_underflow(bytes) {
        return Err(Error::NumberOutOfRange);
    }
    Ok(value)
}

// Serde reports a very small nonzero literal as 0.0. Only revisit inputs
// containing a floating zero. JSON syntax and UTF-8 have already been checked.
fn has_underflow(bytes: &[u8]) -> bool {
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i += 1;
                while bytes[i] != b'"' {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i += 1;
            }
            b'0'..=b'9' => {
                let first = i;
                while matches!(
                    bytes.get(i),
                    Some(b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
                ) {
                    i += 1;
                }
                let token = &bytes[first..i];
                let nonzero = token
                    .iter()
                    .take_while(|&&c| c != b'e' && c != b'E')
                    .any(|c| matches!(c, b'1'..=b'9'));
                if nonzero
                    && std::str::from_utf8(token)
                        .ok()
                        .and_then(|s| s.parse::<f64>().ok())
                        == Some(0.0)
                {
                    return true;
                }
            }
            _ => i += 1,
        }
    }
    false
}

#[derive(Clone, Copy)]
struct Decoder<'a> {
    depth: usize,
    issue: &'a Cell<Error>,
    zero_float: &'a Cell<bool>,
}

impl Decoder<'_> {
    fn fail<E: de::Error>(self, issue: Error) -> E {
        self.issue.set(issue);
        E::custom(issue)
    }

    fn nested<E: de::Error>(self) -> Result<Self, E> {
        if self.depth >= MAX_DEPTH {
            return Err(self.fail(Error::TooDeep));
        }
        Ok(Self {
            depth: self.depth + 1,
            ..self
        })
    }
}

impl<'de> DeserializeSeed<'de> for Decoder<'_> {
    type Value = Value;

    fn deserialize<D: de::Deserializer<'de>>(self, input: D) -> Result<Value, D::Error> {
        input.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Decoder<'_> {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut input: A) -> Result<Value, A::Error> {
        let child = self.nested()?;
        let mut out = Map::new();
        while let Some(key) = input.next_key::<String>()? {
            if out.contains_key(&key) {
                return Err(self.fail(Error::DuplicateKey));
            }
            let value = input.next_value_seed(child)?;
            out.insert(key, value);
        }
        Ok(Value::Object(out))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut input: A) -> Result<Value, A::Error> {
        let child = self.nested()?;
        let mut out = Vec::new();
        while let Some(value) = input.next_element_seed(child)? {
            out.push(value);
        }
        Ok(Value::Array(out))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<Value, E> {
        Ok(Value::String(text.to_owned()))
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Value, E> {
        if value > SAFE_INTEGER {
            return Err(self.fail(Error::NumberOutOfRange));
        }
        Ok(Value::from(value))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Value, E> {
        if value.unsigned_abs() > SAFE_INTEGER {
            return Err(self.fail(Error::NumberOutOfRange));
        }
        Ok(Value::from(value))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Value, E> {
        if !value.is_finite() || value.abs() > SAFE_INTEGER as f64 {
            return Err(self.fail(Error::NumberOutOfRange));
        }
        if value == 0.0 {
            self.zero_float.set(true);
        }
        // Normalize 1.0 and -0 for JSON primitive equality during array merges.
        if value.fract() == 0.0 {
            return Ok(Value::from(value as i64));
        }
        Number::from_f64(value)
            .map(Value::Number)
            .ok_or_else(|| self.fail(Error::NumberOutOfRange))
    }
}
