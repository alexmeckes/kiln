//! Bounded source scanning precedes the compiler. It ignores nested comments so
//! restrictions apply to WGSL tokens rather than incidental prose.
#[cfg(feature = "shader-compiler")]
use super::MaterialProgramDiagnostic;
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Number, Value};
use std::fmt;

#[cfg(feature = "shader-compiler")]
pub(super) fn validate(source: &str) -> Result<Vec<(String, usize)>, MaterialProgramDiagnostic> {
    let bytes = source.as_bytes();
    let mut i = 0;
    let mut nesting = 0usize;
    let mut functions = Vec::new();
    let mut function_name = false;
    while i < bytes.len() {
        let start = i;
        if bytes[i..].starts_with(b"//") {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i..].starts_with(b"/*") {
            let mut depth = 1;
            i += 2;
            while i < bytes.len() && depth > 0 {
                if bytes[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if bytes[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
                if depth > 32 {
                    return Err(error(source, start, 2, "Nested comments exceed 32 levels"));
                }
            }
            if depth != 0 {
                return Err(error(source, start, 2, "Unterminated block comment"));
            }
            continue;
        }
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let token = &source[start..i];
            if matches!(
                token,
                "loop"
                    | "for"
                    | "while"
                    | "continuing"
                    | "discard"
                    | "struct"
                    | "alias"
                    | "array"
                    | "ptr"
                    | "enable"
                    | "requires"
                    | "override"
                    | "diagnostic"
            ) || token.starts_with("_engine_")
                || token.starts_with("texture")
                || token.starts_with("sampler")
                || token.starts_with("atomic")
                || token.starts_with("workgroup")
                || token.starts_with("subgroup")
            {
                return Err(error_owned(
                    source,
                    start,
                    i - start,
                    format!(
                        "WGSL token {token} is outside the bounded fragment contract; use generated parameter/texture helpers and return alpha instead of discard"
                    ),
                ));
            }
            if function_name {
                functions.push((token.into(), start));
            }
            function_name = token == "fn";
            continue;
        }
        match bytes[i] {
            b'@' => {
                return Err(error(
                    source,
                    i,
                    1,
                    "Authored entry points, bindings and other WGSL attributes are prohibited",
                ));
            }
            b'{' | b'(' | b'[' => {
                nesting += 1;
                if nesting > 64 {
                    return Err(error(source, i, 1, "WGSL source nesting exceeds 64 levels"));
                }
            }
            b'}' | b')' | b']' => {
                nesting = nesting.saturating_sub(1);
            }
            _ => {}
        }
        i += 1;
    }
    Ok(functions)
}
#[cfg(feature = "shader-compiler")]
#[cold]
#[inline(never)]
fn error(source: &str, offset: usize, length: usize, message: &str) -> MaterialProgramDiagnostic {
    MaterialProgramDiagnostic::source(
        "material_source_restricted",
        message,
        source,
        offset,
        length,
    )
}
#[cfg(feature = "shader-compiler")]
#[cold]
#[inline(never)]
fn error_owned(
    source: &str,
    offset: usize,
    length: usize,
    message: String,
) -> MaterialProgramDiagnostic {
    MaterialProgramDiagnostic::source_owned(
        "material_source_restricted",
        message,
        source,
        offset,
        length,
    )
}

/// serde's ordinary maps overwrite duplicate keys. Reject them recursively
/// before decoding parameter or texture maps into their typed contracts.
pub(super) struct UniqueJson(pub Value);
impl<'de> Deserialize<'de> for UniqueJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct UniqueVisitor;
        impl<'de> Visitor<'de> for UniqueVisitor {
            type Value = UniqueJson;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "JSON with unique object keys")
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Bool(v)))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Number(v.into())))
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Number(v.into())))
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Number::from_f64(v)
                    .map(|v| UniqueJson(Value::Number(v)))
                    .ok_or_else(|| E::custom("Nonfinite JSON number"))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::String(v.into())))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::String(v)))
            }
            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Null))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Null))
            }
            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut sequence: A,
            ) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while let Some(UniqueJson(value)) = sequence.next_element()? {
                    values.push(value);
                }
                Ok(UniqueJson(Value::Array(values)))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut values = Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if values.contains_key(&key) {
                        return Err(de::Error::custom(format!("Duplicate object key {key}")));
                    }
                    let UniqueJson(value) = map.next_value()?;
                    values.insert(key, value);
                }
                Ok(UniqueJson(Value::Object(values)))
            }
        }
        deserializer.deserialize_any(UniqueVisitor)
    }
}
