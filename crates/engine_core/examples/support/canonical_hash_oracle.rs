//! Frozen pre-optimization semantic hash for differential tests and measurements.
//! Keep the object BTreeMap construction: it is the allocation baseline.
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub fn reference(value: &impl Serialize) -> Result<String, String> {
    fn wire(value: &Value) -> Result<(), String> {
        match value {
            Value::Number(number) => {
                const SAFE: u64 = 9_007_199_254_740_991;
                if number.as_u64().is_some_and(|value| value > SAFE)
                    || number.as_i64().is_some_and(|value| value < -(SAFE as i64))
                    || number
                        .as_f64()
                        .is_some_and(|value| value.abs() > SAFE as f64)
                {
                    return Err(
                        "Integer exceeds JavaScript safe range; use a decimal-string serde adapter"
                            .into(),
                    );
                }
            }
            Value::Array(values) => {
                for value in values {
                    wire(value)?;
                }
            }
            Value::Object(values) => {
                for value in values.values() {
                    wire(value)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    fn length(hash: &mut Sha256, value: usize) {
        hash.update((value as u64).to_be_bytes());
    }
    fn encode(hash: &mut Sha256, value: &Value) -> Result<(), String> {
        match value {
            Value::Null => hash.update(b"z"),
            Value::Bool(value) => hash.update(if *value { b"t" } else { b"f" }),
            Value::Number(value) => {
                let number = value
                    .as_f64()
                    .filter(|value| value.is_finite())
                    .ok_or("Non-finite JSON number")?;
                let bits = if number == 0. { 0 } else { number.to_bits() };
                hash.update(b"n");
                hash.update(bits.to_be_bytes());
            }
            Value::String(value) => {
                hash.update(b"s");
                length(hash, value.len());
                hash.update(value.as_bytes());
            }
            Value::Array(values) => {
                hash.update(b"a");
                length(hash, values.len());
                for value in values {
                    encode(hash, value)?;
                }
            }
            Value::Object(values) => {
                hash.update(b"o");
                length(hash, values.len());
                let sorted: BTreeMap<_, _> = values.iter().collect();
                for (key, value) in sorted {
                    length(hash, key.len());
                    hash.update(key.as_bytes());
                    encode(hash, value)?;
                }
            }
        }
        Ok(())
    }
    let value = serde_json::to_value(value).map_err(|error| error.to_string())?;
    wire(&value)?;
    let mut digest = Sha256::new();
    digest.update(b"engine-semantic-json-v1\0");
    encode(&mut digest, &value)?;
    Ok(format!("{:x}", digest.finalize()))
}

pub fn nested_objects(count: usize, reverse: bool) -> Value {
    let rows: Vec<_> = (0..count)
        .map(|row| {
            let mut object = serde_json::Map::new();
            for offset in 0..16 {
                let key = if reverse { 15 - offset } else { offset };
                object.insert(
                    format!("field_{key:02}"),
                    serde_json::json!({
                        "value": row * 16 + key, "text": "source", "active": true
                    }),
                );
            }
            Value::Object(object)
        })
        .collect();
    Value::Array(rows)
}
