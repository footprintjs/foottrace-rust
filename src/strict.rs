//! Decode objects before a map can discard duplicate keys. Serde decodes
//! each typed scalar. In particular, deserialize a number as f64 explicitly.
//! Other crates can enable serde_json's arbitrary_precision feature in an
//! application, which can deliver a fraction to deserialize_any as a map.
use crate::Error;
use serde::de::DeserializeOwned;
use serde_json::{Map, Number, Value};

pub const MAX_DEPTH: usize = 120;
const SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

pub fn decode(bytes: &[u8]) -> Result<Value, Error> {
    let mut input = Input(bytes);
    let value = input.value(0)?;
    if input.peek().is_some() {
        return Err(Error::InvalidJson);
    }
    Ok(value)
}

// Only the remaining bytes are borrowed. No raw token appears in an error.
struct Input<'a>(&'a [u8]);

impl Input<'_> {
    fn peek(&mut self) -> Option<u8> {
        while matches!(self.0.first(), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.0 = &self.0[1..];
        }
        self.0.first().copied()
    }

    fn take(&mut self, byte: u8) -> bool {
        if self.peek() != Some(byte) {
            return false;
        }
        self.0 = &self.0[1..];
        true
    }

    fn scalar<T: DeserializeOwned>(&mut self) -> Result<T, Error> {
        let mut tokens = serde_json::Deserializer::from_slice(self.0).into_iter::<T>();
        let result = tokens
            .next()
            .ok_or(Error::InvalidJson)?
            .map_err(|_| Error::InvalidJson)?;
        self.0 = &self.0[tokens.byte_offset()..];
        Ok(result)
    }

    fn number(&mut self) -> Result<Value, Error> {
        let start = self.0;
        let value: f64 = self.scalar()?;
        let token = &start[..start.len() - self.0.len()];
        if !value.is_finite() || value.abs() > SAFE_INTEGER {
            return Err(Error::NumberOutOfRange);
        }
        if value == 0.0
            && token
                .iter()
                .take_while(|&&b| b != b'e' && b != b'E')
                .any(|b| matches!(b, b'1'..=b'9'))
        {
            return Err(Error::NumberOutOfRange);
        }
        // Normalize 1.0 and -0 for JSON primitive equality during array merges.
        if value.fract() == 0.0 {
            return Ok(Value::from(value as i64));
        }
        Number::from_f64(value)
            .map(Value::Number)
            .ok_or(Error::NumberOutOfRange)
    }

    fn value(&mut self, depth: usize) -> Result<Value, Error> {
        match self.peek().ok_or(Error::InvalidJson)? {
            b'{' | b'[' if depth >= MAX_DEPTH => Err(Error::TooDeep),
            b'{' => self.object(depth + 1),
            b'[' => self.array(depth + 1),
            b'"' => self.scalar().map(Value::String),
            b't' | b'f' => self.scalar().map(Value::Bool),
            b'n' => self.scalar::<()>().map(|_| Value::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err(Error::InvalidJson),
        }
    }

    fn object(&mut self, depth: usize) -> Result<Value, Error> {
        self.0 = &self.0[1..];
        let mut map = Map::new();
        if !self.take(b'}') {
            loop {
                if self.peek() != Some(b'"') {
                    return Err(Error::InvalidJson);
                }
                let key: String = self.scalar()?;
                if map.contains_key(&key) {
                    return Err(Error::DuplicateKey);
                }
                if !self.take(b':') {
                    return Err(Error::InvalidJson);
                }
                map.insert(key, self.value(depth)?);
                if self.take(b'}') {
                    break;
                }
                if !self.take(b',') {
                    return Err(Error::InvalidJson);
                }
            }
        }
        Ok(Value::Object(map))
    }

    fn array(&mut self, depth: usize) -> Result<Value, Error> {
        self.0 = &self.0[1..];
        let mut items = Vec::new();
        if !self.take(b']') {
            loop {
                items.push(self.value(depth)?);
                if self.take(b']') {
                    break;
                }
                if !self.take(b',') {
                    return Err(Error::InvalidJson);
                }
            }
        }
        Ok(Value::Array(items))
    }
}
