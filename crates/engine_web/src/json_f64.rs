//! Streaming JSON serializer that widens `f32` to `f64` directly on the wire,
//! matching `serde_json::to_value` + `serde_json::to_string` numeric formatting
//! without allocating an intermediate `serde_json::Value` DOM.
//!
//! Note: Unlike `serde_json::to_value` (which sorts struct fields alphabetically
//! via `BTreeMap` when `preserve_order` is disabled), `F64Serializer` streams
//! struct fields in declaration order. It is intended for wire transport to
//! `JSON.parse()` or self-comparison, not canonical sorted-key hashing.
use serde::Serialize;
use serde::ser::{
    self, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple,
    SerializeTupleStruct, SerializeTupleVariant, Serializer,
};

const MIN_JSON_CAPACITY: usize = 256;
const MAX_JSON_HINT_CAPACITY: usize = 256 * 1024;

pub(crate) fn to_string<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<String> {
    to_string_with_capacity(value, MIN_JSON_CAPACITY)
}

pub(crate) fn to_string_with_capacity<T: Serialize + ?Sized>(
    value: &T,
    capacity: usize,
) -> serde_json::Result<String> {
    let mut out = Vec::with_capacity(capacity.max(MIN_JSON_CAPACITY));
    let mut serializer = serde_json::Serializer::new(&mut out);
    value.serialize(F64Serializer(&mut serializer))?;
    Ok(String::from_utf8(out).expect("serde_json emits valid UTF-8"))
}

pub(crate) fn to_string_hinted<T: Serialize + ?Sized>(
    value: &T,
    hint: &std::cell::Cell<usize>,
) -> serde_json::Result<String> {
    let cap = hint.get().clamp(MIN_JSON_CAPACITY, MAX_JSON_HINT_CAPACITY);
    let out = to_string_with_capacity(value, cap)?;
    hint.set(out.len().clamp(MIN_JSON_CAPACITY, MAX_JSON_HINT_CAPACITY));
    Ok(out)
}

pub(crate) fn serde_to_string_hinted<T: Serialize + ?Sized>(
    value: &T,
    hint: &std::cell::Cell<usize>,
) -> serde_json::Result<String> {
    let cap = hint.get().clamp(MIN_JSON_CAPACITY, MAX_JSON_HINT_CAPACITY);
    let mut out = Vec::with_capacity(cap);
    serde_json::to_writer(&mut out, value)?;
    hint.set(out.len().clamp(MIN_JSON_CAPACITY, MAX_JSON_HINT_CAPACITY));
    Ok(String::from_utf8(out).expect("serde_json emits valid UTF-8"))
}

struct F64Value<'a, T: ?Sized>(&'a T);

impl<T: Serialize + ?Sized> Serialize for F64Value<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(F64Serializer(serializer))
    }
}

struct F64Serializer<S>(S);

impl<S: Serializer> Serializer for F64Serializer<S> {
    type Ok = S::Ok;
    type Error = S::Error;
    type SerializeSeq = F64Compound<S::SerializeSeq>;
    type SerializeTuple = F64Compound<S::SerializeTuple>;
    type SerializeTupleStruct = F64Compound<S::SerializeTupleStruct>;
    type SerializeTupleVariant = F64Compound<S::SerializeTupleVariant>;
    type SerializeMap = F64Compound<S::SerializeMap>;
    type SerializeStruct = F64Compound<S::SerializeStruct>;
    type SerializeStructVariant = F64Compound<S::SerializeStructVariant>;

    fn serialize_bool(self, v: bool) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_bool(v)
    }
    fn serialize_i8(self, v: i8) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_i8(v)
    }
    fn serialize_i16(self, v: i16) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_i16(v)
    }
    fn serialize_i32(self, v: i32) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_i32(v)
    }
    fn serialize_i64(self, v: i64) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_i64(v)
    }
    fn serialize_i128(self, v: i128) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_i128(v)
    }
    fn serialize_u8(self, v: u8) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_u8(v)
    }
    fn serialize_u16(self, v: u16) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_u16(v)
    }
    fn serialize_u32(self, v: u32) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_u32(v)
    }
    fn serialize_u64(self, v: u64) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_u64(v)
    }
    fn serialize_u128(self, v: u128) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_u128(v)
    }
    fn serialize_f32(self, v: f32) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_f64(f64::from(v))
    }
    fn serialize_f64(self, v: f64) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_f64(v)
    }
    fn serialize_char(self, v: char) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_char(v)
    }
    fn serialize_str(self, v: &str) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_str(v)
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_bytes(v)
    }
    fn serialize_none(self) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_none()
    }
    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_some(&F64Value(value))
    }
    fn serialize_unit(self) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_unit()
    }
    fn serialize_unit_struct(self, name: &'static str) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_unit_struct(name)
    }
    fn serialize_unit_variant(
        self,
        name: &'static str,
        variant_index: u32,
        variant: &'static str,
    ) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_unit_variant(name, variant_index, variant)
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        name: &'static str,
        value: &T,
    ) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_newtype_struct(name, &F64Value(value))
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        name: &'static str,
        variant_index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<Self::Ok, Self::Error> {
        self.0
            .serialize_newtype_variant(name, variant_index, variant, &F64Value(value))
    }
    fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
        self.0.serialize_seq(len).map(F64Compound)
    }
    fn serialize_tuple(self, len: usize) -> Result<Self::SerializeTuple, Self::Error> {
        self.0.serialize_tuple(len).map(F64Compound)
    }
    fn serialize_tuple_struct(
        self,
        name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleStruct, Self::Error> {
        self.0.serialize_tuple_struct(name, len).map(F64Compound)
    }
    fn serialize_tuple_variant(
        self,
        name: &'static str,
        variant_index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleVariant, Self::Error> {
        self.0
            .serialize_tuple_variant(name, variant_index, variant, len)
            .map(F64Compound)
    }
    fn serialize_map(self, len: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
        self.0.serialize_map(len).map(F64Compound)
    }
    fn serialize_struct(
        self,
        name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStruct, Self::Error> {
        self.0.serialize_struct(name, len).map(F64Compound)
    }
    fn serialize_struct_variant(
        self,
        name: &'static str,
        variant_index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStructVariant, Self::Error> {
        self.0
            .serialize_struct_variant(name, variant_index, variant, len)
            .map(F64Compound)
    }
    fn collect_str<T: ?Sized + std::fmt::Display>(
        self,
        value: &T,
    ) -> Result<Self::Ok, Self::Error> {
        self.0.collect_str(value)
    }
}

struct F64Compound<C>(C);

impl<C: SerializeSeq> SerializeSeq for F64Compound<C> {
    type Ok = C::Ok;
    type Error = C::Error;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.0.serialize_element(&F64Value(value))
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.0.end()
    }
}

impl<C: SerializeTuple> SerializeTuple for F64Compound<C> {
    type Ok = C::Ok;
    type Error = C::Error;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.0.serialize_element(&F64Value(value))
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.0.end()
    }
}

impl<C: SerializeTupleStruct> SerializeTupleStruct for F64Compound<C> {
    type Ok = C::Ok;
    type Error = C::Error;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.0.serialize_field(&F64Value(value))
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.0.end()
    }
}

impl<C: SerializeTupleVariant> SerializeTupleVariant for F64Compound<C> {
    type Ok = C::Ok;
    type Error = C::Error;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.0.serialize_field(&F64Value(value))
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.0.end()
    }
}

impl<C: SerializeMap> SerializeMap for F64Compound<C> {
    type Ok = C::Ok;
    type Error = C::Error;
    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), Self::Error> {
        self.0.serialize_key(&F64Value(key))
    }
    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.0.serialize_value(&F64Value(value))
    }
    fn serialize_entry<K: ?Sized + Serialize, V: ?Sized + Serialize>(
        &mut self,
        key: &K,
        value: &V,
    ) -> Result<(), Self::Error> {
        self.0.serialize_entry(&F64Value(key), &F64Value(value))
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.0.end()
    }
}

impl<C: SerializeStruct> SerializeStruct for F64Compound<C> {
    type Ok = C::Ok;
    type Error = C::Error;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.0.serialize_field(key, &F64Value(value))
    }
    fn skip_field(&mut self, key: &'static str) -> Result<(), Self::Error> {
        ser::SerializeStruct::skip_field(&mut self.0, key)
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.0.end()
    }
}

impl<C: SerializeStructVariant> SerializeStructVariant for F64Compound<C> {
    type Ok = C::Ok;
    type Error = C::Error;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.0.serialize_field(key, &F64Value(value))
    }
    fn skip_field(&mut self, key: &'static str) -> Result<(), Self::Error> {
        ser::SerializeStructVariant::skip_field(&mut self.0, key)
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.0.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[derive(Serialize)]
    struct Newtype(f32);

    #[derive(Serialize)]
    struct TupleStruct(f32, bool);

    #[derive(Serialize)]
    enum Variant {
        Unit,
        Newtype(f32),
        Tuple(f32, Option<f32>),
        Struct { a: f32, b: [f32; 2] },
    }

    #[derive(Serialize)]
    struct Sample {
        a_bool: bool,
        b_ints: (i8, i16, i32, i64, u8, u16, u32, u64),
        c_floats: Vec<f32>,
        d_f64: f64,
        e_map: BTreeMap<String, f32>,
        f_newtype: Newtype,
        g_opt_none: Option<f32>,
        h_opt_some: Option<f32>,
        i_text: String,
        j_tuple_struct: TupleStruct,
        k_value: serde_json::Value,
        l_variants: Vec<Variant>,
    }

    #[test]
    fn matches_to_value_then_to_string_byte_for_byte() {
        let mut e_map = BTreeMap::new();
        e_map.insert("alpha".into(), 0.1f32);
        e_map.insert("beta".into(), 0.3f32);
        e_map.insert("gamma".into(), -0.0f32);
        let sample = Sample {
            a_bool: true,
            b_ints: (
                -1,
                -200,
                -300_000,
                -4_000_000_000,
                1,
                200,
                300_000,
                4_000_000_000,
            ),
            c_floats: vec![
                0.0,
                -0.0,
                0.1,
                0.3,
                1.5,
                31.3,
                f32::MIN_POSITIVE,
                f32::MAX,
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
            ],
            d_f64: 0.3f64,
            e_map,
            f_newtype: Newtype(0.37),
            g_opt_none: None,
            h_opt_some: Some(13.5),
            i_text: "hello \"world\"\n".into(),
            j_tuple_struct: TupleStruct(0.25, false),
            k_value: serde_json::json!({"nested": [1, 0.2, null, true]}),
            l_variants: vec![
                Variant::Unit,
                Variant::Newtype(0.1),
                Variant::Tuple(0.2, Some(0.3)),
                Variant::Struct {
                    a: 0.7,
                    b: [0.1, f32::NAN],
                },
            ],
        };
        let streaming = to_string(&sample).expect("streaming serialization succeeds");
        let via_value = serde_json::to_string(&serde_json::to_value(&sample).unwrap()).unwrap();
        assert_eq!(streaming, via_value);
        // Confirm f32 widening actually occurred (distinct from raw serde_json::to_string).
        assert!(streaming.contains("0.10000000149011612"));
        assert_ne!(streaming, serde_json::to_string(&sample).unwrap());
    }
}
