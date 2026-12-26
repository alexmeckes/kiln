//! Zero-DOM streaming RFC 6901 JSON Pointer extractor for `serde::Serialize` values.
//!
//! Traverses a value's `Serialize` implementation once, skipping every non-matching
//! subtree with a zero-allocation `SkipSerializer` and materializing `serde_json::Value`
//! ONLY at the requested pointer leaf (or prefix) nodes. Produces results identical to
//! `serde_json::to_value(value)?.pointer(ptr)` while avoiding full-resource JSON DOM
//! allocations on every tick (e.g., `engine_ui` bound HUD text reading 2-5 scalar fields
//! out of a large `ScriptState` or `GameState` resource).
use serde::ser::{
    self, Serialize, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant,
    SerializeTuple, SerializeTupleStruct, SerializeTupleVariant, Serializer,
};
use serde_json::Value;
use std::fmt::{self, Write as _};

#[derive(Debug)]
struct ExtractError(String);

impl fmt::Display for ExtractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ExtractError {}

impl ser::Error for ExtractError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Self(msg.to_string())
    }
}

fn non_string_key() -> ExtractError {
    ExtractError("key must be a string".into())
}

fn parse_pointer(pointer: &str) -> Option<Vec<String>> {
    if pointer.is_empty() {
        return Some(Vec::new());
    }
    let rest = pointer.strip_prefix('/')?;
    Some(
        rest.split('/')
            .map(|seg| {
                if seg.contains('~') {
                    seg.replace("~1", "/").replace("~0", "~")
                } else {
                    seg.to_owned()
                }
            })
            .collect(),
    )
}

#[inline]
fn parse_array_index(seg: &str) -> Option<usize> {
    if seg.starts_with('+') || (seg.starts_with('0') && seg.len() != 1) {
        return None;
    }
    seg.parse().ok()
}

fn walk_value<'a>(mut value: &'a Value, segments: &[String]) -> Option<&'a Value> {
    for seg in segments {
        match value {
            Value::Object(map) => value = map.get(seg)?,
            Value::Array(list) => value = list.get(parse_array_index(seg)?)?,
            _ => return None,
        }
    }
    Some(value)
}

struct PointerTargets {
    paths: Vec<Option<Vec<String>>>,
    results: Vec<Option<Value>>,
    key_buf: String,
}

impl PointerTargets {
    fn new(pointers: &[&str]) -> Self {
        let mut paths = Vec::with_capacity(pointers.len());
        for &ptr in pointers {
            paths.push(parse_pointer(ptr));
        }
        Self {
            paths,
            results: vec![None; pointers.len()],
            key_buf: String::new(),
        }
    }

    #[inline]
    fn has_exact_match(&self, active: &[usize], depth: usize) -> bool {
        active
            .iter()
            .any(|&idx| self.paths[idx].as_ref().is_some_and(|p| p.len() == depth))
    }

    fn record_matched_value(&mut self, active: &[usize], depth: usize, value: Value) {
        let mut exact_count = 0usize;
        for &idx in active {
            if let Some(path) = &self.paths[idx] {
                if path.len() == depth {
                    exact_count += 1;
                } else if path.len() > depth {
                    self.results[idx] = walk_value(&value, &path[depth..]).cloned();
                }
            }
        }
        let mut remaining_exact = exact_count;
        for &idx in active {
            if let Some(path) = &self.paths[idx]
                && path.len() == depth
            {
                remaining_exact -= 1;
                if remaining_exact == 0 {
                    self.results[idx] = Some(value);
                    return;
                }
                self.results[idx] = Some(value.clone());
            }
        }
    }

    fn filter_by_key(&self, active: &[usize], depth: usize, key: &str) -> Vec<usize> {
        let mut out = Vec::new();
        for &idx in active {
            if let Some(path) = &self.paths[idx]
                && path.get(depth).is_some_and(|seg| seg == key)
            {
                out.push(idx);
            }
        }
        out
    }

    fn filter_by_index(&self, active: &[usize], depth: usize, index: usize) -> Vec<usize> {
        let mut out = Vec::new();
        for &idx in active {
            if let Some(path) = &self.paths[idx]
                && path
                    .get(depth)
                    .and_then(|seg| parse_array_index(seg))
                    .is_some_and(|i| i == index)
            {
                out.push(idx);
            }
        }
        out
    }
}

/// Extract the exact `serde_json::Value` at each RFC 6901 JSON pointer in `pointers`
/// via a single streaming `Serialize` pass without building a full-document JSON DOM.
pub(crate) fn read_pointers_streaming<T: Serialize>(
    value: &T,
    pointers: &[&str],
) -> Result<Vec<Option<Value>>, String> {
    if pointers.is_empty() {
        return Ok(Vec::new());
    }
    let mut targets = PointerTargets::new(pointers);
    let active: Vec<usize> = (0..pointers.len())
        .filter(|&i| targets.paths[i].is_some())
        .collect();
    if targets.has_exact_match(&active, 0) {
        let root = serde_json::to_value(value).map_err(|e| e.to_string())?;
        targets.record_matched_value(&active, 0, root);
        return Ok(targets.results);
    }
    if active.is_empty() {
        value.serialize(SkipSerializer).map_err(|e| e.0)?;
        return Ok(targets.results);
    }
    value
        .serialize(PointerSerializer {
            targets: &mut targets,
            active: &active,
            depth: 0,
        })
        .map_err(|e| e.0)?;
    Ok(targets.results)
}

#[derive(Clone, Copy)]
struct SkipSerializer;

impl Serializer for SkipSerializer {
    type Ok = ();
    type Error = ExtractError;
    type SerializeSeq = Self;
    type SerializeTuple = Self;
    type SerializeTupleStruct = Self;
    type SerializeTupleVariant = Self;
    type SerializeMap = Self;
    type SerializeStruct = Self;
    type SerializeStructVariant = Self;

    fn serialize_bool(self, _: bool) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_i8(self, _: i8) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_i16(self, _: i16) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_i32(self, _: i32) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_i64(self, _: i64) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_u8(self, _: u8) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_u16(self, _: u16) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_u32(self, _: u32) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_u64(self, _: u64) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_f32(self, _: f32) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_f64(self, _: f64) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_char(self, _: char) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_str(self, _: &str) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_bytes(self, _: &[u8]) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_none(self) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_some<T: ?Sized + Serialize>(self, v: &T) -> Result<(), ExtractError> {
        v.serialize(self)
    }
    fn serialize_unit(self) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
    ) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        v: &T,
    ) -> Result<(), ExtractError> {
        v.serialize(self)
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        v: &T,
    ) -> Result<(), ExtractError> {
        v.serialize(self)
    }
    fn serialize_seq(self, _: Option<usize>) -> Result<Self, ExtractError> {
        Ok(self)
    }
    fn serialize_tuple(self, _: usize) -> Result<Self, ExtractError> {
        Ok(self)
    }
    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Self, ExtractError> {
        Ok(self)
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self, ExtractError> {
        Ok(self)
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Self, ExtractError> {
        Ok(self)
    }
    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Self, ExtractError> {
        Ok(self)
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self, ExtractError> {
        Ok(self)
    }
    fn collect_str<T: ?Sized + fmt::Display>(self, _: &T) -> Result<(), ExtractError> {
        Ok(())
    }
}

impl SerializeSeq for SkipSerializer {
    type Ok = ();
    type Error = ExtractError;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), ExtractError> {
        v.serialize(SkipSerializer)
    }
    fn end(self) -> Result<(), ExtractError> {
        Ok(())
    }
}

impl SerializeTuple for SkipSerializer {
    type Ok = ();
    type Error = ExtractError;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), ExtractError> {
        v.serialize(SkipSerializer)
    }
    fn end(self) -> Result<(), ExtractError> {
        Ok(())
    }
}

impl SerializeTupleStruct for SkipSerializer {
    type Ok = ();
    type Error = ExtractError;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), ExtractError> {
        v.serialize(SkipSerializer)
    }
    fn end(self) -> Result<(), ExtractError> {
        Ok(())
    }
}

impl SerializeTupleVariant for SkipSerializer {
    type Ok = ();
    type Error = ExtractError;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), ExtractError> {
        v.serialize(SkipSerializer)
    }
    fn end(self) -> Result<(), ExtractError> {
        Ok(())
    }
}

impl SerializeMap for SkipSerializer {
    type Ok = ();
    type Error = ExtractError;
    fn serialize_key<T: ?Sized + Serialize>(&mut self, k: &T) -> Result<(), ExtractError> {
        k.serialize(SkipMapKeySerializer)
    }
    fn serialize_value<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), ExtractError> {
        v.serialize(SkipSerializer)
    }
    fn end(self) -> Result<(), ExtractError> {
        Ok(())
    }
}

impl SerializeStruct for SkipSerializer {
    type Ok = ();
    type Error = ExtractError;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        _: &'static str,
        v: &T,
    ) -> Result<(), ExtractError> {
        v.serialize(SkipSerializer)
    }
    fn end(self) -> Result<(), ExtractError> {
        Ok(())
    }
}

impl SerializeStructVariant for SkipSerializer {
    type Ok = ();
    type Error = ExtractError;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        _: &'static str,
        v: &T,
    ) -> Result<(), ExtractError> {
        v.serialize(SkipSerializer)
    }
    fn end(self) -> Result<(), ExtractError> {
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct SkipMapKeySerializer;

impl Serializer for SkipMapKeySerializer {
    type Ok = ();
    type Error = ExtractError;
    type SerializeSeq = ser::Impossible<(), ExtractError>;
    type SerializeTuple = ser::Impossible<(), ExtractError>;
    type SerializeTupleStruct = ser::Impossible<(), ExtractError>;
    type SerializeTupleVariant = ser::Impossible<(), ExtractError>;
    type SerializeMap = ser::Impossible<(), ExtractError>;
    type SerializeStruct = ser::Impossible<(), ExtractError>;
    type SerializeStructVariant = ser::Impossible<(), ExtractError>;

    fn serialize_bool(self, _: bool) -> Result<(), ExtractError> {
        Err(non_string_key())
    }
    fn serialize_i8(self, _: i8) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_i16(self, _: i16) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_i32(self, _: i32) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_i64(self, _: i64) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_u8(self, _: u8) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_u16(self, _: u16) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_u32(self, _: u32) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_u64(self, _: u64) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_f32(self, _: f32) -> Result<(), ExtractError> {
        Err(non_string_key())
    }
    fn serialize_f64(self, _: f64) -> Result<(), ExtractError> {
        Err(non_string_key())
    }
    fn serialize_char(self, _: char) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_str(self, _: &str) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_bytes(self, _: &[u8]) -> Result<(), ExtractError> {
        Err(non_string_key())
    }
    fn serialize_none(self) -> Result<(), ExtractError> {
        Err(non_string_key())
    }
    fn serialize_some<T: ?Sized + Serialize>(self, _: &T) -> Result<(), ExtractError> {
        Err(non_string_key())
    }
    fn serialize_unit(self) -> Result<(), ExtractError> {
        Err(non_string_key())
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<(), ExtractError> {
        Err(non_string_key())
    }
    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
    ) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        v: &T,
    ) -> Result<(), ExtractError> {
        v.serialize(self)
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: &T,
    ) -> Result<(), ExtractError> {
        Err(non_string_key())
    }
    fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, ExtractError> {
        Err(non_string_key())
    }
    fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, ExtractError> {
        Err(non_string_key())
    }
    fn serialize_tuple_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleStruct, ExtractError> {
        Err(non_string_key())
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleVariant, ExtractError> {
        Err(non_string_key())
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, ExtractError> {
        Err(non_string_key())
    }
    fn serialize_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStruct, ExtractError> {
        Err(non_string_key())
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStructVariant, ExtractError> {
        Err(non_string_key())
    }
    fn collect_str<T: ?Sized + fmt::Display>(self, _: &T) -> Result<(), ExtractError> {
        Ok(())
    }
}

struct MapKeyStringSerializer<'a> {
    out: &'a mut String,
}

impl Serializer for MapKeyStringSerializer<'_> {
    type Ok = ();
    type Error = ExtractError;
    type SerializeSeq = ser::Impossible<(), ExtractError>;
    type SerializeTuple = ser::Impossible<(), ExtractError>;
    type SerializeTupleStruct = ser::Impossible<(), ExtractError>;
    type SerializeTupleVariant = ser::Impossible<(), ExtractError>;
    type SerializeMap = ser::Impossible<(), ExtractError>;
    type SerializeStruct = ser::Impossible<(), ExtractError>;
    type SerializeStructVariant = ser::Impossible<(), ExtractError>;

    fn serialize_bool(self, _: bool) -> Result<(), ExtractError> {
        Err(non_string_key())
    }
    fn serialize_i8(self, v: i8) -> Result<(), ExtractError> {
        let _ = write!(self.out, "{v}");
        Ok(())
    }
    fn serialize_i16(self, v: i16) -> Result<(), ExtractError> {
        let _ = write!(self.out, "{v}");
        Ok(())
    }
    fn serialize_i32(self, v: i32) -> Result<(), ExtractError> {
        let _ = write!(self.out, "{v}");
        Ok(())
    }
    fn serialize_i64(self, v: i64) -> Result<(), ExtractError> {
        let _ = write!(self.out, "{v}");
        Ok(())
    }
    fn serialize_u8(self, v: u8) -> Result<(), ExtractError> {
        let _ = write!(self.out, "{v}");
        Ok(())
    }
    fn serialize_u16(self, v: u16) -> Result<(), ExtractError> {
        let _ = write!(self.out, "{v}");
        Ok(())
    }
    fn serialize_u32(self, v: u32) -> Result<(), ExtractError> {
        let _ = write!(self.out, "{v}");
        Ok(())
    }
    fn serialize_u64(self, v: u64) -> Result<(), ExtractError> {
        let _ = write!(self.out, "{v}");
        Ok(())
    }
    fn serialize_f32(self, _: f32) -> Result<(), ExtractError> {
        Err(non_string_key())
    }
    fn serialize_f64(self, _: f64) -> Result<(), ExtractError> {
        Err(non_string_key())
    }
    fn serialize_char(self, v: char) -> Result<(), ExtractError> {
        self.out.push(v);
        Ok(())
    }
    fn serialize_str(self, v: &str) -> Result<(), ExtractError> {
        self.out.push_str(v);
        Ok(())
    }
    fn serialize_bytes(self, _: &[u8]) -> Result<(), ExtractError> {
        Err(non_string_key())
    }
    fn serialize_none(self) -> Result<(), ExtractError> {
        Err(non_string_key())
    }
    fn serialize_some<T: ?Sized + Serialize>(self, _: &T) -> Result<(), ExtractError> {
        Err(non_string_key())
    }
    fn serialize_unit(self) -> Result<(), ExtractError> {
        Err(non_string_key())
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<(), ExtractError> {
        Err(non_string_key())
    }
    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
    ) -> Result<(), ExtractError> {
        self.out.push_str(variant);
        Ok(())
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        v: &T,
    ) -> Result<(), ExtractError> {
        v.serialize(self)
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: &T,
    ) -> Result<(), ExtractError> {
        Err(non_string_key())
    }
    fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, ExtractError> {
        Err(non_string_key())
    }
    fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, ExtractError> {
        Err(non_string_key())
    }
    fn serialize_tuple_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleStruct, ExtractError> {
        Err(non_string_key())
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleVariant, ExtractError> {
        Err(non_string_key())
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, ExtractError> {
        Err(non_string_key())
    }
    fn serialize_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStruct, ExtractError> {
        Err(non_string_key())
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStructVariant, ExtractError> {
        Err(non_string_key())
    }
    fn collect_str<T: ?Sized + fmt::Display>(self, v: &T) -> Result<(), ExtractError> {
        let _ = write!(self.out, "{v}");
        Ok(())
    }
}

fn dispatch_child<T: ?Sized + Serialize>(
    targets: &mut PointerTargets,
    matched: &[usize],
    next_depth: usize,
    value: &T,
) -> Result<(), ExtractError> {
    if matched.is_empty() {
        return value.serialize(SkipSerializer);
    }
    if targets.has_exact_match(matched, next_depth) {
        let dom = value
            .serialize(serde_json::value::Serializer)
            .map_err(|e| ExtractError(e.to_string()))?;
        targets.record_matched_value(matched, next_depth, dom);
        return Ok(());
    }
    value.serialize(PointerSerializer {
        targets,
        active: matched,
        depth: next_depth,
    })
}

struct PointerSerializer<'a> {
    targets: &'a mut PointerTargets,
    active: &'a [usize],
    depth: usize,
}

impl<'a> Serializer for PointerSerializer<'a> {
    type Ok = ();
    type Error = ExtractError;
    type SerializeSeq = PointerSeq<'a>;
    type SerializeTuple = PointerSeq<'a>;
    type SerializeTupleStruct = PointerSeq<'a>;
    type SerializeTupleVariant = PointerVariantSeq<'a>;
    type SerializeMap = PointerMap<'a>;
    type SerializeStruct = PointerStruct<'a>;
    type SerializeStructVariant = PointerVariantStruct<'a>;

    fn serialize_bool(self, _: bool) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_i8(self, _: i8) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_i16(self, _: i16) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_i32(self, _: i32) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_i64(self, _: i64) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_u8(self, _: u8) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_u16(self, _: u16) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_u32(self, _: u32) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_u64(self, _: u64) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_f32(self, _: f32) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_f64(self, _: f64) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_char(self, _: char) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_str(self, _: &str) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<(), ExtractError> {
        for (i, &byte) in v.iter().enumerate() {
            let matched = self.targets.filter_by_index(self.active, self.depth, i);
            if !matched.is_empty() {
                dispatch_child(self.targets, &matched, self.depth + 1, &byte)?;
            }
        }
        Ok(())
    }
    fn serialize_none(self) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<(), ExtractError> {
        value.serialize(self)
    }
    fn serialize_unit(self) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
    ) -> Result<(), ExtractError> {
        Ok(())
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        value: &T,
    ) -> Result<(), ExtractError> {
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<(), ExtractError> {
        let matched = self.targets.filter_by_key(self.active, self.depth, variant);
        dispatch_child(self.targets, &matched, self.depth + 1, value)
    }
    fn serialize_seq(self, _: Option<usize>) -> Result<PointerSeq<'a>, ExtractError> {
        Ok(PointerSeq {
            targets: self.targets,
            active: self.active,
            depth: self.depth,
            index: 0,
        })
    }
    fn serialize_tuple(self, _: usize) -> Result<PointerSeq<'a>, ExtractError> {
        Ok(PointerSeq {
            targets: self.targets,
            active: self.active,
            depth: self.depth,
            index: 0,
        })
    }
    fn serialize_tuple_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<PointerSeq<'a>, ExtractError> {
        Ok(PointerSeq {
            targets: self.targets,
            active: self.active,
            depth: self.depth,
            index: 0,
        })
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        _: usize,
    ) -> Result<PointerVariantSeq<'a>, ExtractError> {
        let matched = self.targets.filter_by_key(self.active, self.depth, variant);
        let next_depth = self.depth + 1;
        let exact = self.targets.has_exact_match(&matched, next_depth);
        Ok(PointerVariantSeq {
            targets: self.targets,
            matched,
            next_depth,
            index: 0,
            collected: exact.then(Vec::new),
        })
    }
    fn serialize_map(self, _: Option<usize>) -> Result<PointerMap<'a>, ExtractError> {
        Ok(PointerMap {
            targets: self.targets,
            active: self.active,
            depth: self.depth,
            pending_matched: Vec::new(),
        })
    }
    fn serialize_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<PointerStruct<'a>, ExtractError> {
        Ok(PointerStruct {
            targets: self.targets,
            active: self.active,
            depth: self.depth,
        })
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        _: usize,
    ) -> Result<PointerVariantStruct<'a>, ExtractError> {
        let matched = self.targets.filter_by_key(self.active, self.depth, variant);
        let next_depth = self.depth + 1;
        let exact = self.targets.has_exact_match(&matched, next_depth);
        Ok(PointerVariantStruct {
            targets: self.targets,
            matched,
            next_depth,
            collected: exact.then(serde_json::Map::new),
        })
    }
}

struct PointerSeq<'a> {
    targets: &'a mut PointerTargets,
    active: &'a [usize],
    depth: usize,
    index: usize,
}

impl SerializeSeq for PointerSeq<'_> {
    type Ok = ();
    type Error = ExtractError;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), ExtractError> {
        let idx = self.index;
        self.index += 1;
        let matched = self.targets.filter_by_index(self.active, self.depth, idx);
        dispatch_child(self.targets, &matched, self.depth + 1, value)
    }
    fn end(self) -> Result<(), ExtractError> {
        Ok(())
    }
}

impl SerializeTuple for PointerSeq<'_> {
    type Ok = ();
    type Error = ExtractError;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), ExtractError> {
        SerializeSeq::serialize_element(self, value)
    }
    fn end(self) -> Result<(), ExtractError> {
        Ok(())
    }
}

impl SerializeTupleStruct for PointerSeq<'_> {
    type Ok = ();
    type Error = ExtractError;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), ExtractError> {
        SerializeSeq::serialize_element(self, value)
    }
    fn end(self) -> Result<(), ExtractError> {
        Ok(())
    }
}

struct PointerVariantSeq<'a> {
    targets: &'a mut PointerTargets,
    matched: Vec<usize>,
    next_depth: usize,
    index: usize,
    collected: Option<Vec<Value>>,
}

impl SerializeTupleVariant for PointerVariantSeq<'_> {
    type Ok = ();
    type Error = ExtractError;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), ExtractError> {
        if let Some(list) = &mut self.collected {
            let dom = value
                .serialize(serde_json::value::Serializer)
                .map_err(|e| ExtractError(e.to_string()))?;
            list.push(dom);
            return Ok(());
        }
        let idx = self.index;
        self.index += 1;
        let child = self
            .targets
            .filter_by_index(&self.matched, self.next_depth, idx);
        dispatch_child(self.targets, &child, self.next_depth + 1, value)
    }
    fn end(self) -> Result<(), ExtractError> {
        if let Some(list) = self.collected {
            self.targets
                .record_matched_value(&self.matched, self.next_depth, Value::Array(list));
        }
        Ok(())
    }
}

struct PointerMap<'a> {
    targets: &'a mut PointerTargets,
    active: &'a [usize],
    depth: usize,
    pending_matched: Vec<usize>,
}

impl SerializeMap for PointerMap<'_> {
    type Ok = ();
    type Error = ExtractError;
    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), ExtractError> {
        self.targets.key_buf.clear();
        key.serialize(MapKeyStringSerializer {
            out: &mut self.targets.key_buf,
        })?;
        self.pending_matched =
            self.targets
                .filter_by_key(self.active, self.depth, &self.targets.key_buf);
        Ok(())
    }
    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), ExtractError> {
        let matched = std::mem::take(&mut self.pending_matched);
        dispatch_child(self.targets, &matched, self.depth + 1, value)
    }
    fn end(self) -> Result<(), ExtractError> {
        Ok(())
    }
}

struct PointerStruct<'a> {
    targets: &'a mut PointerTargets,
    active: &'a [usize],
    depth: usize,
}

impl SerializeStruct for PointerStruct<'_> {
    type Ok = ();
    type Error = ExtractError;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), ExtractError> {
        let matched = self.targets.filter_by_key(self.active, self.depth, key);
        dispatch_child(self.targets, &matched, self.depth + 1, value)
    }
    fn end(self) -> Result<(), ExtractError> {
        Ok(())
    }
}

struct PointerVariantStruct<'a> {
    targets: &'a mut PointerTargets,
    matched: Vec<usize>,
    next_depth: usize,
    collected: Option<serde_json::Map<String, Value>>,
}

impl SerializeStructVariant for PointerVariantStruct<'_> {
    type Ok = ();
    type Error = ExtractError;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), ExtractError> {
        if let Some(map) = &mut self.collected {
            let dom = value
                .serialize(serde_json::value::Serializer)
                .map_err(|e| ExtractError(e.to_string()))?;
            map.insert(key.to_owned(), dom);
            return Ok(());
        }
        let child = self
            .targets
            .filter_by_key(&self.matched, self.next_depth, key);
        dispatch_child(self.targets, &child, self.next_depth + 1, value)
    }
    fn end(self) -> Result<(), ExtractError> {
        if let Some(map) = self.collected {
            self.targets
                .record_matched_value(&self.matched, self.next_depth, Value::Object(map));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Serialize;
    use std::collections::BTreeMap;

    #[derive(Serialize)]
    enum Mode {
        Idle,
        Charge(f32),
        Combo(u32, String),
        Boss { hp: u32, name: String },
    }

    #[derive(Serialize)]
    struct ComplexResource {
        z_counter: u64,
        a_label: String,
        flag: bool,
        opt_none: Option<i32>,
        opt_some: Option<f64>,
        scores: Vec<u32>,
        nested: BTreeMap<String, BTreeMap<String, Value>>,
        mode_unit: Mode,
        mode_newtype: Mode,
        mode_tuple: Mode,
        mode_struct: Mode,
    }

    #[test]
    fn streaming_pointer_extractor_matches_serde_json_value_pointer_for_all_shapes() {
        let mut nested = BTreeMap::new();
        nested.insert(
            "a/b".into(),
            BTreeMap::from([
                ("k~0".into(), serde_json::json!(42)),
                ("arr".into(), serde_json::json!([10, {"deep": "ok"}])),
            ]),
        );
        nested.insert(
            "stats".into(),
            BTreeMap::from([("hp".into(), serde_json::json!(99.5))]),
        );

        let res = ComplexResource {
            z_counter: 12345,
            a_label: "hero".into(),
            flag: true,
            opt_none: None,
            opt_some: Some(3.25),
            scores: vec![100, 200, 300],
            nested,
            mode_unit: Mode::Idle,
            mode_newtype: Mode::Charge(0.75),
            mode_tuple: Mode::Combo(4, "slash".into()),
            mode_struct: Mode::Boss {
                hp: 500,
                name: "warden".into(),
            },
        };

        let pointers = [
            "",
            "/z_counter",
            "/a_label",
            "/flag",
            "/opt_none",
            "/opt_some",
            "/scores/0",
            "/scores/2",
            "/scores/01",
            "/scores/99",
            "/nested/a~1b/k~00",
            "/nested/a~1b/arr/1/deep",
            "/nested/stats",
            "/nested/stats/hp",
            "/mode_unit",
            "/mode_newtype/Charge",
            "/mode_tuple/Combo/1",
            "/mode_struct/Boss/hp",
            "/mode_struct/Boss",
            "/missing/path",
            "/a_label", // duplicate pointer
        ];

        let dom = serde_json::to_value(&res).unwrap();
        let expected: Vec<Option<Value>> = pointers
            .iter()
            .map(|ptr| dom.pointer(ptr).cloned())
            .collect();
        let got = read_pointers_streaming(&res, &pointers).unwrap();
        assert_eq!(got, expected);

        // Also test without root "" pointer so the zero-DOM selective traversal runs!
        let selective = &pointers[1..];
        let expected_sel: Vec<Option<Value>> = selective
            .iter()
            .map(|ptr| dom.pointer(ptr).cloned())
            .collect();
        let got_sel = read_pointers_streaming(&res, selective).unwrap();
        assert_eq!(got_sel, expected_sel);
    }
}
