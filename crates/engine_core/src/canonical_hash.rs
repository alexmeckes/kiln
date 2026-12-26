//! Zero-DOM streaming canonical hash and wire-number check serializers.
pub(super) mod pointer_extract;
pub(super) mod state;

use serde::ser::{
    self, Serialize, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant,
    SerializeTuple, SerializeTupleStruct, SerializeTupleVariant, Serializer,
};
use sha2::{Digest, Sha256};
use std::fmt;
use std::io::Write as _;

const SAFE_INT: u64 = 9_007_199_254_740_991;
const SAFE_INT_I64: i64 = 9_007_199_254_740_991;
const SAFE_INT_F64: f64 = 9_007_199_254_740_991.0;
pub(super) const WIRE_ERROR: &str =
    "Integer exceeds JavaScript safe range; use a decimal-string serde adapter";

#[derive(Debug)]
struct CanonicalError(String);

impl fmt::Display for CanonicalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CanonicalError {}

impl ser::Error for CanonicalError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Self(msg.to_string())
    }
}

#[derive(Clone, Copy)]
struct EntrySpan {
    entry_start: usize,
    entry_end: usize,
    key_end: usize,
    wire_error: bool,
}

impl EntrySpan {
    #[inline]
    fn key_start(self) -> usize {
        self.entry_start + 8
    }
}

const MAX_RETAINED_SCRATCH_BYTES: usize = 1024 * 1024;
const MAX_RETAINED_ENTRY_SPANS: usize = 4096;
const ENCODER_OUT_BUF_LEN: usize = 256;

#[derive(Default)]
struct CanonicalScratch {
    buf: Vec<u8>,
    entry_spans: Vec<EntrySpan>,
    reorder_scratch: Vec<u8>,
}

thread_local! {
    static CANONICAL_SCRATCH: std::cell::RefCell<Option<CanonicalScratch>> =
        const { std::cell::RefCell::new(None) };
}

#[inline]
fn write_direct_raw(
    digest: &mut Sha256,
    out: &mut [u8; ENCODER_OUT_BUF_LEN],
    out_len: &mut usize,
    bytes: &[u8],
) {
    if bytes.len() <= out.len() - *out_len {
        out[*out_len..*out_len + bytes.len()].copy_from_slice(bytes);
        *out_len += bytes.len();
    } else {
        if *out_len > 0 {
            digest.update(&out[..*out_len]);
            *out_len = 0;
        }
        if bytes.len() >= out.len() {
            digest.update(bytes);
        } else {
            out[..bytes.len()].copy_from_slice(bytes);
            *out_len = bytes.len();
        }
    }
}

struct CanonicalEncoder {
    digest: Sha256,
    out: [u8; ENCODER_OUT_BUF_LEN],
    out_len: usize,
    buf: Vec<u8>,
    buf_depth: usize,
    entry_spans: Vec<EntrySpan>,
    reorder_scratch: Vec<u8>,
    scratch_loaded: bool,
    wire_error: bool,
    non_finite: bool,
}

impl Drop for CanonicalEncoder {
    fn drop(&mut self) {
        if !self.scratch_loaded {
            return;
        }
        let mut buf = std::mem::take(&mut self.buf);
        let mut entry_spans = std::mem::take(&mut self.entry_spans);
        let mut reorder_scratch = std::mem::take(&mut self.reorder_scratch);
        buf.clear();
        entry_spans.clear();
        reorder_scratch.clear();
        if buf.capacity() > MAX_RETAINED_SCRATCH_BYTES {
            buf = Vec::new();
        }
        if reorder_scratch.capacity() > MAX_RETAINED_SCRATCH_BYTES {
            reorder_scratch = Vec::new();
        }
        if entry_spans.capacity() > MAX_RETAINED_ENTRY_SPANS {
            entry_spans = Vec::new();
        }
        let _ = CANONICAL_SCRATCH.try_with(|cell| {
            if let Ok(mut slot) = cell.try_borrow_mut()
                && slot.is_none()
            {
                *slot = Some(CanonicalScratch {
                    buf,
                    entry_spans,
                    reorder_scratch,
                });
            }
        });
    }
}

impl CanonicalEncoder {
    fn new() -> Self {
        Self::new_with_prefix(b"engine-semantic-json-v1\0")
    }

    pub(super) fn new_with_prefix(prefix: &[u8]) -> Self {
        debug_assert!(prefix.len() <= ENCODER_OUT_BUF_LEN);
        let mut out = [0u8; ENCODER_OUT_BUF_LEN];
        out[..prefix.len()].copy_from_slice(prefix);
        Self {
            digest: Sha256::new(),
            out,
            out_len: prefix.len(),
            buf: Vec::new(),
            buf_depth: 0,
            entry_spans: Vec::new(),
            reorder_scratch: Vec::new(),
            scratch_loaded: false,
            wire_error: false,
            non_finite: false,
        }
    }

    fn new_buffered() -> Self {
        let scratch = CANONICAL_SCRATCH
            .try_with(|cell| cell.try_borrow_mut().ok().and_then(|mut slot| slot.take()))
            .ok()
            .flatten()
            .unwrap_or_default();
        Self {
            digest: Sha256::new(),
            out: [0u8; ENCODER_OUT_BUF_LEN],
            out_len: 0,
            buf: scratch.buf,
            buf_depth: 1,
            entry_spans: scratch.entry_spans,
            reorder_scratch: scratch.reorder_scratch,
            scratch_loaded: true,
            wire_error: false,
            non_finite: false,
        }
    }

    #[inline]
    fn ensure_scratch(&mut self) {
        if self.scratch_loaded {
            return;
        }
        self.scratch_loaded = true;
        if let Some(scratch) = CANONICAL_SCRATCH
            .try_with(|cell| cell.try_borrow_mut().ok().and_then(|mut slot| slot.take()))
            .ok()
            .flatten()
        {
            self.buf = scratch.buf;
            self.entry_spans = scratch.entry_spans;
            self.reorder_scratch = scratch.reorder_scratch;
        }
    }

    #[inline]
    pub(super) fn reset_buffered(&mut self) {
        self.buf.clear();
        self.entry_spans.clear();
        self.wire_error = false;
        self.non_finite = false;
    }

    #[inline]
    pub(super) fn take_flags(&mut self) -> (bool, bool) {
        let saved = (self.wire_error, self.non_finite);
        self.wire_error = false;
        self.non_finite = false;
        saved
    }

    #[inline]
    pub(super) fn restore_flags(&mut self, saved: (bool, bool)) -> (bool, bool) {
        let local = (self.wire_error, self.non_finite);
        self.wire_error = saved.0;
        self.non_finite = saved.1;
        local
    }

    #[inline]
    pub(super) fn buffered_bytes(&self) -> &[u8] {
        &self.buf
    }

    #[inline]
    pub(super) fn has_wire_error(&self) -> bool {
        self.wire_error
    }

    #[inline]
    fn flush_out(&mut self) {
        if self.out_len > 0 {
            self.digest.update(&self.out[..self.out_len]);
            self.out_len = 0;
        }
    }

    #[inline]
    pub(super) fn write_direct(&mut self, bytes: &[u8]) {
        write_direct_raw(&mut self.digest, &mut self.out, &mut self.out_len, bytes);
    }

    #[inline]
    pub(super) fn write_bytes(&mut self, bytes: &[u8]) {
        if self.buf_depth == 0 {
            self.write_direct(bytes);
        } else {
            self.buf.extend_from_slice(bytes);
        }
    }

    #[inline]
    fn write_len(&mut self, value: usize) {
        self.write_bytes(&(value as u64).to_be_bytes());
    }

    #[inline]
    pub(super) fn write_tag_len(&mut self, tag: u8, value: usize) {
        let mut tmp = [0u8; 9];
        tmp[0] = tag;
        tmp[1..].copy_from_slice(&(value as u64).to_be_bytes());
        self.write_bytes(&tmp);
    }

    #[inline]
    fn write_f64_bits(&mut self, f: f64) {
        let bits = if f == 0.0 { 0u64 } else { f.to_bits() };
        let mut tmp = [0u8; 9];
        tmp[0] = b'n';
        tmp[1..].copy_from_slice(&bits.to_be_bytes());
        self.write_bytes(&tmp);
    }

    #[inline]
    fn write_float(&mut self, f: f64) {
        if !f.is_finite() {
            // serde_json::to_value encodes non-finite floats as Value::Null.
            self.non_finite = true;
            self.write_bytes(b"z");
            return;
        }
        if f.abs() > SAFE_INT_F64 {
            self.wire_error = true;
        }
        self.write_f64_bits(f);
    }

    #[inline]
    pub(super) fn write_string(&mut self, value: &str) {
        self.write_tag_len(b's', value.len());
        self.write_bytes(value.as_bytes());
    }

    #[inline]
    pub(super) fn write_object_header(&mut self, entries: usize) {
        self.write_tag_len(b'o', entries);
    }

    #[inline]
    pub(super) fn write_key(&mut self, key: &str) {
        self.write_len(key.len());
        self.write_bytes(key.as_bytes());
    }

    #[inline]
    pub(super) fn write_bool_field(&mut self, key: &str, v: bool) {
        self.write_key(key);
        self.write_bytes(if v { b"t" } else { b"f" });
    }

    #[inline]
    pub(super) fn write_str_field(&mut self, key: &str, v: &str) {
        self.write_key(key);
        self.write_string(v);
    }

    #[inline]
    pub(super) fn write_optional_str_field(&mut self, key: &str, v: Option<&str>) {
        self.write_key(key);
        match v {
            Some(s) => self.write_string(s),
            None => self.write_bytes(b"z"),
        }
    }

    #[inline]
    pub(super) fn write_i32_field(&mut self, key: &str, v: i32) {
        self.write_key(key);
        self.write_f64_bits(f64::from(v));
    }

    #[inline]
    pub(super) fn write_u32_field(&mut self, key: &str, v: u32) {
        self.write_key(key);
        self.write_f64_bits(f64::from(v));
    }

    #[inline]
    fn write_u64_checked(&mut self, v: u64) {
        if v > SAFE_INT {
            self.wire_error = true;
        }
        self.write_f64_bits(v as f64);
    }

    #[inline]
    pub(super) fn write_u64_field(&mut self, key: &str, v: u64) {
        self.write_key(key);
        self.write_u64_checked(v);
    }

    #[inline]
    pub(super) fn write_optional_u32(&mut self, v: Option<u32>) {
        match v {
            Some(n) => self.write_f64_bits(f64::from(n)),
            None => self.write_bytes(b"z"),
        }
    }

    #[inline]
    pub(super) fn write_f32_field(&mut self, key: &str, v: f32) {
        self.write_key(key);
        self.write_float(f64::from(v));
    }

    #[inline]
    pub(super) fn write_f32_array_field<const N: usize>(&mut self, key: &str, values: &[f32; N]) {
        self.write_key(key);
        if N <= 4
            && values
                .iter()
                .all(|&v| v.is_finite() && f64::from(v).abs() <= SAFE_INT_F64)
        {
            let mut tmp = [0u8; 45];
            tmp[0] = b'a';
            tmp[1..9].copy_from_slice(&(N as u64).to_be_bytes());
            let mut off = 9usize;
            for &v in values {
                let f = f64::from(v);
                let bits = if f == 0.0 { 0u64 } else { f.to_bits() };
                tmp[off] = b'n';
                tmp[off + 1..off + 9].copy_from_slice(&bits.to_be_bytes());
                off += 9;
            }
            self.write_bytes(&tmp[..off]);
            return;
        }
        self.write_tag_len(b'a', N);
        for &v in values {
            self.write_float(f64::from(v));
        }
    }

    fn write_variant_header(&mut self, variant: &str) {
        self.write_object_header(1);
        self.write_key(variant);
    }

    pub(super) fn hex_encode(bytes: &[u8; 32]) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = [0u8; 64];
        for (idx, &byte) in bytes.iter().enumerate() {
            out[idx * 2] = HEX[(byte >> 4) as usize];
            out[idx * 2 + 1] = HEX[(byte & 0x0f) as usize];
        }
        std::str::from_utf8(&out)
            .expect("hex digits are ASCII")
            .to_owned()
    }

    pub(super) fn finish_bytes(mut self) -> Result<[u8; 32], String> {
        if self.wire_error {
            return Err(WIRE_ERROR.into());
        }
        self.flush_out();
        Ok(self.digest.finalize_reset().into())
    }

    fn finish(self) -> Result<String, String> {
        Ok(Self::hex_encode(&self.finish_bytes()?))
    }
}

pub(crate) fn hash_streaming(value: &impl Serialize) -> Result<String, String> {
    let mut encoder = CanonicalEncoder::new();
    value
        .serialize(CanonicalSerializer {
            encoder: &mut encoder,
        })
        .map_err(|error| error.0)?;
    encoder.finish()
}

struct CanonicalSerializer<'a> {
    encoder: &'a mut CanonicalEncoder,
}

impl<'a> Serializer for CanonicalSerializer<'a> {
    type Ok = ();
    type Error = CanonicalError;
    type SerializeSeq = SeqEncoder<'a>;
    type SerializeTuple = TupleEncoder<'a>;
    type SerializeTupleStruct = TupleEncoder<'a>;
    type SerializeTupleVariant = TupleEncoder<'a>;
    type SerializeMap = MapEncoder<'a>;
    type SerializeStruct = MapEncoder<'a>;
    type SerializeStructVariant = MapEncoder<'a>;

    fn serialize_bool(self, v: bool) -> Result<(), CanonicalError> {
        self.encoder.write_bytes(if v { b"t" } else { b"f" });
        Ok(())
    }

    fn serialize_i8(self, v: i8) -> Result<(), CanonicalError> {
        self.encoder.write_f64_bits(f64::from(v));
        Ok(())
    }

    fn serialize_i16(self, v: i16) -> Result<(), CanonicalError> {
        self.encoder.write_f64_bits(f64::from(v));
        Ok(())
    }

    fn serialize_i32(self, v: i32) -> Result<(), CanonicalError> {
        self.encoder.write_f64_bits(f64::from(v));
        Ok(())
    }

    fn serialize_i64(self, v: i64) -> Result<(), CanonicalError> {
        if !(-SAFE_INT_I64..=SAFE_INT_I64).contains(&v) {
            self.encoder.wire_error = true;
        }
        self.encoder.write_f64_bits(v as f64);
        Ok(())
    }

    fn serialize_u8(self, v: u8) -> Result<(), CanonicalError> {
        self.encoder.write_f64_bits(f64::from(v));
        Ok(())
    }

    fn serialize_u16(self, v: u16) -> Result<(), CanonicalError> {
        self.encoder.write_f64_bits(f64::from(v));
        Ok(())
    }

    fn serialize_u32(self, v: u32) -> Result<(), CanonicalError> {
        self.encoder.write_f64_bits(f64::from(v));
        Ok(())
    }

    fn serialize_u64(self, v: u64) -> Result<(), CanonicalError> {
        if v > SAFE_INT {
            self.encoder.wire_error = true;
        }
        self.encoder.write_f64_bits(v as f64);
        Ok(())
    }

    fn serialize_f32(self, v: f32) -> Result<(), CanonicalError> {
        self.encoder.write_float(f64::from(v));
        Ok(())
    }

    fn serialize_f64(self, v: f64) -> Result<(), CanonicalError> {
        self.encoder.write_float(v);
        Ok(())
    }

    fn serialize_char(self, v: char) -> Result<(), CanonicalError> {
        let mut buf = [0u8; 4];
        self.encoder.write_string(v.encode_utf8(&mut buf));
        Ok(())
    }

    fn serialize_str(self, v: &str) -> Result<(), CanonicalError> {
        self.encoder.write_string(v);
        Ok(())
    }

    fn serialize_bytes(self, v: &[u8]) -> Result<(), CanonicalError> {
        self.encoder.write_bytes(b"a");
        self.encoder.write_len(v.len());
        for &byte in v {
            self.encoder.write_f64_bits(f64::from(byte));
        }
        Ok(())
    }

    fn serialize_none(self) -> Result<(), CanonicalError> {
        self.encoder.write_bytes(b"z");
        Ok(())
    }

    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<(), CanonicalError> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<(), CanonicalError> {
        self.encoder.write_bytes(b"z");
        Ok(())
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<(), CanonicalError> {
        self.encoder.write_bytes(b"z");
        Ok(())
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
    ) -> Result<(), CanonicalError> {
        self.encoder.write_string(variant);
        Ok(())
    }

    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<(), CanonicalError> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<(), CanonicalError> {
        self.encoder.write_variant_header(variant);
        value.serialize(self)
    }

    fn serialize_seq(self, len: Option<usize>) -> Result<SeqEncoder<'a>, CanonicalError> {
        if self.encoder.buf_depth == 0
            && let Some(expected_len) = len
        {
            self.encoder.write_tag_len(b'a', expected_len);
            return Ok(SeqEncoder {
                encoder: self.encoder,
                header_pos: None,
                streamed_expected: Some(expected_len),
                count: 0,
            });
        }
        let header_pos = if self.encoder.buf_depth > 0 {
            let pos = self.encoder.buf.len();
            self.encoder.buf.push(b'a');
            self.encoder.buf.extend_from_slice(&0u64.to_be_bytes());
            Some(pos)
        } else {
            None
        };
        self.encoder.buf_depth += 1;
        Ok(SeqEncoder {
            encoder: self.encoder,
            header_pos,
            streamed_expected: None,
            count: 0,
        })
    }

    fn serialize_tuple(self, len: usize) -> Result<TupleEncoder<'a>, CanonicalError> {
        self.encoder.write_bytes(b"a");
        self.encoder.write_len(len);
        Ok(TupleEncoder {
            encoder: self.encoder,
        })
    }

    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<TupleEncoder<'a>, CanonicalError> {
        self.serialize_tuple(len)
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<TupleEncoder<'a>, CanonicalError> {
        self.encoder.write_variant_header(variant);
        self.serialize_tuple(len)
    }

    fn serialize_map(self, _len: Option<usize>) -> Result<MapEncoder<'a>, CanonicalError> {
        Ok(MapEncoder::new(self.encoder))
    }

    fn serialize_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<MapEncoder<'a>, CanonicalError> {
        Ok(MapEncoder::new(self.encoder))
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<MapEncoder<'a>, CanonicalError> {
        self.encoder.write_variant_header(variant);
        Ok(MapEncoder::new(self.encoder))
    }
}

struct SeqEncoder<'a> {
    encoder: &'a mut CanonicalEncoder,
    header_pos: Option<usize>,
    streamed_expected: Option<usize>,
    count: usize,
}

impl SerializeSeq for SeqEncoder<'_> {
    type Ok = ();
    type Error = CanonicalError;

    fn serialize_element<T: ?Sized + Serialize>(
        &mut self,
        value: &T,
    ) -> Result<(), CanonicalError> {
        if self.streamed_expected.is_none() && self.header_pos.is_none() {
            self.encoder.ensure_scratch();
            let pos = self.encoder.buf.len();
            self.encoder.buf.push(b'a');
            self.encoder.buf.extend_from_slice(&0u64.to_be_bytes());
            self.header_pos = Some(pos);
        }
        value.serialize(CanonicalSerializer {
            encoder: self.encoder,
        })?;
        self.count += 1;
        Ok(())
    }

    fn end(self) -> Result<(), CanonicalError> {
        if let Some(expected) = self.streamed_expected {
            if self.count != expected {
                return Err(CanonicalError(format!(
                    "Sequence length mismatch: declared {expected}, serialized {}",
                    self.count
                )));
            }
            return Ok(());
        }
        self.encoder.buf_depth -= 1;
        if let Some(header_pos) = self.header_pos {
            self.encoder.buf[header_pos + 1..header_pos + 9]
                .copy_from_slice(&(self.count as u64).to_be_bytes());
            if self.encoder.buf_depth == 0 {
                let len = self.encoder.buf.len();
                if len <= self.encoder.out.len() - self.encoder.out_len {
                    self.encoder.out[self.encoder.out_len..self.encoder.out_len + len]
                        .copy_from_slice(&self.encoder.buf);
                    self.encoder.out_len += len;
                } else {
                    self.encoder.flush_out();
                    if len >= self.encoder.out.len() {
                        self.encoder.digest.update(&self.encoder.buf);
                    } else {
                        self.encoder.out[..len].copy_from_slice(&self.encoder.buf);
                        self.encoder.out_len = len;
                    }
                }
                self.encoder.buf.clear();
            }
        } else {
            // Empty top-level sequence: zero heap allocations.
            self.encoder.write_tag_len(b'a', 0);
        }
        Ok(())
    }
}

struct TupleEncoder<'a> {
    encoder: &'a mut CanonicalEncoder,
}

impl SerializeTuple for TupleEncoder<'_> {
    type Ok = ();
    type Error = CanonicalError;

    fn serialize_element<T: ?Sized + Serialize>(
        &mut self,
        value: &T,
    ) -> Result<(), CanonicalError> {
        value.serialize(CanonicalSerializer {
            encoder: self.encoder,
        })
    }

    fn end(self) -> Result<(), CanonicalError> {
        Ok(())
    }
}

impl SerializeTupleStruct for TupleEncoder<'_> {
    type Ok = ();
    type Error = CanonicalError;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), CanonicalError> {
        value.serialize(CanonicalSerializer {
            encoder: self.encoder,
        })
    }

    fn end(self) -> Result<(), CanonicalError> {
        Ok(())
    }
}

impl SerializeTupleVariant for TupleEncoder<'_> {
    type Ok = ();
    type Error = CanonicalError;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), CanonicalError> {
        value.serialize(CanonicalSerializer {
            encoder: self.encoder,
        })
    }

    fn end(self) -> Result<(), CanonicalError> {
        Ok(())
    }
}

struct MapEncoder<'a> {
    encoder: &'a mut CanonicalEncoder,
    header_pos: Option<usize>,
    entries_start: usize,
    spans_base: usize,
    last_key_range: Option<(usize, usize)>,
    pending_key: Option<(usize, usize, usize)>,
    first_unordered: Option<usize>,
    count: usize,
    map_wire_error: bool,
}

impl<'a> MapEncoder<'a> {
    fn new(encoder: &'a mut CanonicalEncoder) -> Self {
        let spans_base = encoder.entry_spans.len();
        let (header_pos, entries_start) = if encoder.buf_depth > 0 {
            let pos = encoder.buf.len();
            encoder.buf.push(b'o');
            encoder.buf.extend_from_slice(&0u64.to_be_bytes());
            (Some(pos), encoder.buf.len())
        } else {
            (None, 0)
        };
        encoder.buf_depth += 1;
        Self {
            encoder,
            header_pos,
            entries_start,
            spans_base,
            last_key_range: None,
            pending_key: None,
            first_unordered: None,
            count: 0,
            map_wire_error: false,
        }
    }

    fn ensure_header(&mut self) {
        if self.header_pos.is_none() {
            self.encoder.ensure_scratch();
            self.spans_base = self.encoder.entry_spans.len();
            let pos = self.encoder.buf.len();
            self.encoder.buf.push(b'o');
            self.encoder.buf.extend_from_slice(&0u64.to_be_bytes());
            self.header_pos = Some(pos);
            self.entries_start = self.encoder.buf.len();
        }
    }

    fn record_key_order(&mut self, key_start: usize, key_end: usize) {
        if self.first_unordered.is_some() {
            return;
        }
        if let Some((prev_start, prev_end)) = self.last_key_range
            && self.encoder.buf[prev_start..prev_end] >= self.encoder.buf[key_start..key_end]
        {
            self.first_unordered = Some(self.count);
        }
        self.last_key_range = Some((key_start, key_end));
    }

    fn finish_value<T: ?Sized + Serialize>(
        &mut self,
        entry_start: usize,
        key_end: usize,
        value: &T,
    ) -> Result<(), CanonicalError> {
        let saved_wire_error = self.encoder.wire_error;
        self.encoder.wire_error = false;
        let result = value.serialize(CanonicalSerializer {
            encoder: self.encoder,
        });
        let entry_wire_error = self.encoder.wire_error;
        self.encoder.wire_error = saved_wire_error;
        result?;
        let entry_end = self.encoder.buf.len();
        self.map_wire_error |= entry_wire_error;
        self.encoder.entry_spans.push(EntrySpan {
            entry_start,
            entry_end,
            key_end,
            wire_error: entry_wire_error,
        });
        self.count += 1;
        Ok(())
    }

    /// Structs often end with one field out of order, such as a small
    /// autoplay setting after a large set of clips. Move that entry into
    /// its unique position without copying all encoded values to scratch.
    /// Duplicates need the general path to discard shadowed wire errors.
    fn order_in_place(&mut self) -> bool {
        let Some(first) = self.first_unordered else {
            return true;
        };
        if first + 1 != self.count {
            return false;
        }
        let entries = &self.encoder.entry_spans[self.spans_base..];
        let Some((last, prefix)) = entries.split_last() else {
            return false;
        };
        let buf = &mut self.encoder.buf;
        let key = &buf[last.key_start()..last.key_end];
        let Err(index) =
            prefix.binary_search_by(|entry| buf[entry.key_start()..entry.key_end].cmp(key))
        else {
            return false;
        };
        let Some(start) = prefix.get(index) else {
            return false;
        };
        // All spans belong to this closing map and are discarded immediately.
        buf[start.entry_start..last.entry_end].rotate_right(last.entry_end - last.entry_start);
        true
    }

    fn finish_map(mut self) -> Result<(), CanonicalError> {
        if let Some(header_pos) = self.header_pos {
            if self.order_in_place() {
                self.encoder.buf[header_pos + 1..header_pos + 9]
                    .copy_from_slice(&(self.count as u64).to_be_bytes());
                self.encoder.wire_error |= self.map_wire_error;
                self.encoder.entry_spans.truncate(self.spans_base);
                self.encoder.buf_depth -= 1;
                if self.encoder.buf_depth == 0 {
                    write_direct_raw(
                        &mut self.encoder.digest,
                        &mut self.encoder.out,
                        &mut self.encoder.out_len,
                        &self.encoder.buf,
                    );
                    self.encoder.buf.clear();
                }
            } else {
                let buf = &self.encoder.buf;
                let spans = &mut self.encoder.entry_spans[self.spans_base..];
                // Stable sort preserves insertion order so duplicate keys keep the last value.
                spans.sort_by(|a, b| {
                    buf[a.key_start()..a.key_end].cmp(&buf[b.key_start()..b.key_end])
                });
                let mut unique_count = 0usize;
                for read in 0..spans.len() {
                    let is_last = read + 1 == spans.len()
                        || buf[spans[read].key_start()..spans[read].key_end]
                            != buf[spans[read + 1].key_start()..spans[read + 1].key_end];
                    if is_last {
                        spans[unique_count] = spans[read];
                        unique_count += 1;
                    }
                }
                self.encoder.buf_depth -= 1;
                if self.encoder.buf_depth == 0 {
                    // Top-level map: stream sorted spans straight into SHA-256 without
                    // copying through `reorder_scratch` or back into `buf`.
                    let mut header = [0u8; 9];
                    header[0] = b'o';
                    header[1..].copy_from_slice(&(unique_count as u64).to_be_bytes());
                    write_direct_raw(
                        &mut self.encoder.digest,
                        &mut self.encoder.out,
                        &mut self.encoder.out_len,
                        &header,
                    );
                    let mut any_wire_error = false;
                    for span in
                        &self.encoder.entry_spans[self.spans_base..self.spans_base + unique_count]
                    {
                        any_wire_error |= span.wire_error;
                        write_direct_raw(
                            &mut self.encoder.digest,
                            &mut self.encoder.out,
                            &mut self.encoder.out_len,
                            &self.encoder.buf[span.entry_start..span.entry_end],
                        );
                    }
                    self.encoder.wire_error |= any_wire_error;
                    self.encoder.entry_spans.truncate(self.spans_base);
                    self.encoder.buf.clear();
                } else {
                    self.encoder.reorder_scratch.clear();
                    let mut any_wire_error = false;
                    for span in
                        &self.encoder.entry_spans[self.spans_base..self.spans_base + unique_count]
                    {
                        any_wire_error |= span.wire_error;
                        self.encoder
                            .reorder_scratch
                            .extend_from_slice(&self.encoder.buf[span.entry_start..span.entry_end]);
                    }
                    self.encoder.buf.truncate(self.entries_start);
                    self.encoder
                        .buf
                        .extend_from_slice(&self.encoder.reorder_scratch);
                    self.encoder.buf[header_pos + 1..header_pos + 9]
                        .copy_from_slice(&(unique_count as u64).to_be_bytes());
                    self.encoder.wire_error |= any_wire_error;
                    self.encoder.entry_spans.truncate(self.spans_base);
                }
            }
        } else {
            self.encoder.buf_depth -= 1;
            // Empty top-level map: zero heap allocations.
            self.encoder.write_tag_len(b'o', 0);
        }
        Ok(())
    }
}

impl SerializeMap for MapEncoder<'_> {
    type Ok = ();
    type Error = CanonicalError;

    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), CanonicalError> {
        self.ensure_header();
        let entry_start = self.encoder.buf.len();
        let key_len_pos = self.encoder.buf.len();
        self.encoder.buf.extend_from_slice(&0u64.to_be_bytes());
        let key_start = self.encoder.buf.len();
        key.serialize(MapKeySerializer {
            buf: &mut self.encoder.buf,
        })?;
        let key_end = self.encoder.buf.len();
        self.encoder.buf[key_len_pos..key_len_pos + 8]
            .copy_from_slice(&((key_end - key_start) as u64).to_be_bytes());
        self.record_key_order(key_start, key_end);
        self.pending_key = Some((entry_start, key_start, key_end));
        Ok(())
    }

    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), CanonicalError> {
        let (entry_start, _key_start, key_end) = self
            .pending_key
            .take()
            .ok_or_else(|| CanonicalError("serialize_value called before serialize_key".into()))?;
        self.finish_value(entry_start, key_end, value)
    }

    fn end(self) -> Result<(), CanonicalError> {
        self.finish_map()
    }
}

impl SerializeStruct for MapEncoder<'_> {
    type Ok = ();
    type Error = CanonicalError;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), CanonicalError> {
        self.ensure_header();
        let entry_start = self.encoder.buf.len();
        self.encoder
            .buf
            .extend_from_slice(&(key.len() as u64).to_be_bytes());
        let key_start = self.encoder.buf.len();
        self.encoder.buf.extend_from_slice(key.as_bytes());
        let key_end = self.encoder.buf.len();
        self.record_key_order(key_start, key_end);
        self.finish_value(entry_start, key_end, value)
    }

    fn end(self) -> Result<(), CanonicalError> {
        self.finish_map()
    }
}

impl SerializeStructVariant for MapEncoder<'_> {
    type Ok = ();
    type Error = CanonicalError;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), CanonicalError> {
        SerializeStruct::serialize_field(self, key, value)
    }

    fn end(self) -> Result<(), CanonicalError> {
        self.finish_map()
    }
}

struct MapKeySerializer<'a> {
    buf: &'a mut Vec<u8>,
}

fn non_string_key() -> CanonicalError {
    CanonicalError("key must be a string".into())
}

impl Serializer for MapKeySerializer<'_> {
    type Ok = ();
    type Error = CanonicalError;
    type SerializeSeq = ser::Impossible<(), CanonicalError>;
    type SerializeTuple = ser::Impossible<(), CanonicalError>;
    type SerializeTupleStruct = ser::Impossible<(), CanonicalError>;
    type SerializeTupleVariant = ser::Impossible<(), CanonicalError>;
    type SerializeMap = ser::Impossible<(), CanonicalError>;
    type SerializeStruct = ser::Impossible<(), CanonicalError>;
    type SerializeStructVariant = ser::Impossible<(), CanonicalError>;

    fn serialize_bool(self, _: bool) -> Result<(), CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_i8(self, v: i8) -> Result<(), CanonicalError> {
        let _ = write!(self.buf, "{v}");
        Ok(())
    }
    fn serialize_i16(self, v: i16) -> Result<(), CanonicalError> {
        let _ = write!(self.buf, "{v}");
        Ok(())
    }
    fn serialize_i32(self, v: i32) -> Result<(), CanonicalError> {
        let _ = write!(self.buf, "{v}");
        Ok(())
    }
    fn serialize_i64(self, v: i64) -> Result<(), CanonicalError> {
        let _ = write!(self.buf, "{v}");
        Ok(())
    }
    fn serialize_u8(self, v: u8) -> Result<(), CanonicalError> {
        let _ = write!(self.buf, "{v}");
        Ok(())
    }
    fn serialize_u16(self, v: u16) -> Result<(), CanonicalError> {
        let _ = write!(self.buf, "{v}");
        Ok(())
    }
    fn serialize_u32(self, v: u32) -> Result<(), CanonicalError> {
        let _ = write!(self.buf, "{v}");
        Ok(())
    }
    fn serialize_u64(self, v: u64) -> Result<(), CanonicalError> {
        let _ = write!(self.buf, "{v}");
        Ok(())
    }
    fn serialize_f32(self, _: f32) -> Result<(), CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_f64(self, _: f64) -> Result<(), CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_char(self, v: char) -> Result<(), CanonicalError> {
        let mut tmp = [0u8; 4];
        self.buf
            .extend_from_slice(v.encode_utf8(&mut tmp).as_bytes());
        Ok(())
    }
    fn serialize_str(self, v: &str) -> Result<(), CanonicalError> {
        self.buf.extend_from_slice(v.as_bytes());
        Ok(())
    }
    fn serialize_bytes(self, _: &[u8]) -> Result<(), CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_none(self) -> Result<(), CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_some<T: ?Sized + Serialize>(self, _: &T) -> Result<(), CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_unit(self) -> Result<(), CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<(), CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
    ) -> Result<(), CanonicalError> {
        self.buf.extend_from_slice(variant.as_bytes());
        Ok(())
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        value: &T,
    ) -> Result<(), CanonicalError> {
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: &T,
    ) -> Result<(), CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_tuple_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleStruct, CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleVariant, CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStruct, CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStructVariant, CanonicalError> {
        Err(non_string_key())
    }
    fn collect_str<T: ?Sized + fmt::Display>(self, value: &T) -> Result<(), CanonicalError> {
        let _ = write!(self.buf, "{value}");
        Ok(())
    }
}

/// Zero-allocation JSON byte-length counter matching `serde_json::to_vec(value)?.len()`.
pub(crate) fn json_byte_len(value: &impl Serialize) -> Result<usize, String> {
    struct CountingWriter(usize);
    impl std::io::Write for CountingWriter {
        #[inline]
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 += buf.len();
            Ok(buf.len())
        }
        #[inline]
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut writer = CountingWriter(0);
    serde_json::to_writer(&mut writer, value).map_err(|error| error.to_string())?;
    Ok(writer.0)
}

/// Zero-DOM streaming wire check for typed `EngineWorld::insert<T>()`.
/// Verifies serialization succeeds, map keys are valid JSON keys, and all numbers
/// are finite and within JS-safe wire bounds without allocating a `serde_json::Value`.
/// Non-finite or out-of-range numbers signal fallback to the JSON roundtrip path so
/// all serde/diagnostic error messages stay bit-for-bit identical.
pub(crate) enum InsertWireStatus {
    Clean,
    NeedsJsonFallback,
}

pub(crate) fn check_insert_wire(value: &impl Serialize) -> Result<InsertWireStatus, String> {
    let mut checker = WireChecker {
        wire_error: false,
        non_finite: false,
    };
    value.serialize(&mut checker).map_err(|error| error.0)?;
    Ok(if checker.wire_error || checker.non_finite {
        InsertWireStatus::NeedsJsonFallback
    } else {
        InsertWireStatus::Clean
    })
}

/// Zero-DOM streaming component wire check matching `encode_checked` + `validate_wire_numbers`:
/// rejects unsafe integers immediately with the exact component error, and requests JSON fallback
/// only when a non-finite float requires `serde_json`'s `null` deserialization diagnostic.
pub(crate) fn check_component_wire(
    value: &impl Serialize,
    component_name: &str,
) -> Result<InsertWireStatus, String> {
    let mut checker = WireChecker {
        wire_error: false,
        non_finite: false,
    };
    value.serialize(&mut checker).map_err(|error| error.0)?;
    if checker.wire_error {
        return Err(format!("Component {component_name}: {WIRE_ERROR}"));
    }
    Ok(if checker.non_finite {
        InsertWireStatus::NeedsJsonFallback
    } else {
        InsertWireStatus::Clean
    })
}

/// Zero-DOM streaming projection check matching `serde_json::to_value` followed by
/// `validate_wire_numbers`. Custom `Serialize` errors take precedence over wire-number
/// errors; non-finite floats map to JSON `null` just as `serde_json::to_value` does.
pub(crate) fn check_projection_wire(
    value: &impl Serialize,
    component_name: &str,
) -> Result<(), String> {
    let mut checker = WireChecker {
        wire_error: false,
        non_finite: false,
    };
    value.serialize(&mut checker).map_err(|error| error.0)?;
    if checker.wire_error {
        return Err(format!("Component {component_name}: {WIRE_ERROR}"));
    }
    Ok(())
}

struct WireChecker {
    wire_error: bool,
    non_finite: bool,
}

impl Serializer for &mut WireChecker {
    type Ok = ();
    type Error = CanonicalError;
    type SerializeSeq = Self;
    type SerializeTuple = Self;
    type SerializeTupleStruct = Self;
    type SerializeTupleVariant = Self;
    type SerializeMap = Self;
    type SerializeStruct = Self;
    type SerializeStructVariant = Self;

    fn serialize_bool(self, _: bool) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_i8(self, _: i8) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_i16(self, _: i16) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_i32(self, _: i32) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_i64(self, v: i64) -> Result<(), CanonicalError> {
        if !(-SAFE_INT_I64..=SAFE_INT_I64).contains(&v) {
            self.wire_error = true;
        }
        Ok(())
    }
    fn serialize_u8(self, _: u8) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_u16(self, _: u16) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_u32(self, _: u32) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_u64(self, v: u64) -> Result<(), CanonicalError> {
        if v > SAFE_INT {
            self.wire_error = true;
        }
        Ok(())
    }
    fn serialize_f32(self, v: f32) -> Result<(), CanonicalError> {
        if !v.is_finite() {
            self.non_finite = true;
        } else if f64::from(v).abs() > SAFE_INT_F64 {
            self.wire_error = true;
        }
        Ok(())
    }
    fn serialize_f64(self, v: f64) -> Result<(), CanonicalError> {
        if !v.is_finite() {
            self.non_finite = true;
        } else if v.abs() > SAFE_INT_F64 {
            self.wire_error = true;
        }
        Ok(())
    }
    fn serialize_char(self, _: char) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_str(self, _: &str) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_bytes(self, _: &[u8]) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_none(self) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<(), CanonicalError> {
        value.serialize(self)
    }
    fn serialize_unit(self) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
    ) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        value: &T,
    ) -> Result<(), CanonicalError> {
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        value: &T,
    ) -> Result<(), CanonicalError> {
        value.serialize(self)
    }
    fn serialize_seq(self, _: Option<usize>) -> Result<Self, CanonicalError> {
        Ok(self)
    }
    fn serialize_tuple(self, _: usize) -> Result<Self, CanonicalError> {
        Ok(self)
    }
    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Self, CanonicalError> {
        Ok(self)
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self, CanonicalError> {
        Ok(self)
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Self, CanonicalError> {
        Ok(self)
    }
    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Self, CanonicalError> {
        Ok(self)
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self, CanonicalError> {
        Ok(self)
    }
}

impl SerializeSeq for &mut WireChecker {
    type Ok = ();
    type Error = CanonicalError;
    fn serialize_element<T: ?Sized + Serialize>(
        &mut self,
        value: &T,
    ) -> Result<(), CanonicalError> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), CanonicalError> {
        Ok(())
    }
}

impl SerializeTuple for &mut WireChecker {
    type Ok = ();
    type Error = CanonicalError;
    fn serialize_element<T: ?Sized + Serialize>(
        &mut self,
        value: &T,
    ) -> Result<(), CanonicalError> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), CanonicalError> {
        Ok(())
    }
}

impl SerializeTupleStruct for &mut WireChecker {
    type Ok = ();
    type Error = CanonicalError;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), CanonicalError> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), CanonicalError> {
        Ok(())
    }
}

impl SerializeTupleVariant for &mut WireChecker {
    type Ok = ();
    type Error = CanonicalError;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), CanonicalError> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), CanonicalError> {
        Ok(())
    }
}

impl SerializeMap for &mut WireChecker {
    type Ok = ();
    type Error = CanonicalError;
    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), CanonicalError> {
        key.serialize(KeyCheckSerializer)
    }
    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), CanonicalError> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), CanonicalError> {
        Ok(())
    }
}

impl SerializeStruct for &mut WireChecker {
    type Ok = ();
    type Error = CanonicalError;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        _: &'static str,
        value: &T,
    ) -> Result<(), CanonicalError> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), CanonicalError> {
        Ok(())
    }
}

impl SerializeStructVariant for &mut WireChecker {
    type Ok = ();
    type Error = CanonicalError;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        _: &'static str,
        value: &T,
    ) -> Result<(), CanonicalError> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), CanonicalError> {
        Ok(())
    }
}

struct KeyCheckSerializer;

impl Serializer for KeyCheckSerializer {
    type Ok = ();
    type Error = CanonicalError;
    type SerializeSeq = ser::Impossible<(), CanonicalError>;
    type SerializeTuple = ser::Impossible<(), CanonicalError>;
    type SerializeTupleStruct = ser::Impossible<(), CanonicalError>;
    type SerializeTupleVariant = ser::Impossible<(), CanonicalError>;
    type SerializeMap = ser::Impossible<(), CanonicalError>;
    type SerializeStruct = ser::Impossible<(), CanonicalError>;
    type SerializeStructVariant = ser::Impossible<(), CanonicalError>;

    fn serialize_bool(self, _: bool) -> Result<(), CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_i8(self, _: i8) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_i16(self, _: i16) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_i32(self, _: i32) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_i64(self, _: i64) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_u8(self, _: u8) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_u16(self, _: u16) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_u32(self, _: u32) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_u64(self, _: u64) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_f32(self, _: f32) -> Result<(), CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_f64(self, _: f64) -> Result<(), CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_char(self, _: char) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_str(self, _: &str) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_bytes(self, _: &[u8]) -> Result<(), CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_none(self) -> Result<(), CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_some<T: ?Sized + Serialize>(self, _: &T) -> Result<(), CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_unit(self) -> Result<(), CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<(), CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
    ) -> Result<(), CanonicalError> {
        Ok(())
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        value: &T,
    ) -> Result<(), CanonicalError> {
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: &T,
    ) -> Result<(), CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_tuple_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleStruct, CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleVariant, CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStruct, CanonicalError> {
        Err(non_string_key())
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStructVariant, CanonicalError> {
        Err(non_string_key())
    }
    fn collect_str<T: ?Sized + fmt::Display>(self, _: &T) -> Result<(), CanonicalError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validate_wire_numbers;
    use serde::Serialize;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    fn oracle_hash(value: &impl Serialize) -> Result<String, String> {
        fn length(hash: &mut Sha256, value: usize) {
            hash.update((value as u64).to_be_bytes());
        }
        fn encode(hash: &mut Sha256, value: &Value) -> Result<(), String> {
            match value {
                Value::Null => hash.update(b"z"),
                Value::Bool(v) => hash.update(if *v { b"t" } else { b"f" }),
                Value::Number(v) => {
                    let n = v
                        .as_f64()
                        .filter(|n| n.is_finite())
                        .ok_or("Non-finite JSON number")?;
                    let bits = if n == 0. { 0 } else { n.to_bits() };
                    hash.update(b"n");
                    hash.update(bits.to_be_bytes());
                }
                Value::String(v) => {
                    hash.update(b"s");
                    length(hash, v.len());
                    hash.update(v.as_bytes());
                }
                Value::Array(vs) => {
                    hash.update(b"a");
                    length(hash, vs.len());
                    for v in vs {
                        encode(hash, v)?;
                    }
                }
                Value::Object(vs) => {
                    hash.update(b"o");
                    length(hash, vs.len());
                    let sorted: BTreeMap<_, _> = vs.iter().collect();
                    for (k, v) in sorted {
                        length(hash, k.len());
                        hash.update(k.as_bytes());
                        encode(hash, v)?;
                    }
                }
            }
            Ok(())
        }
        let value = serde_json::to_value(value).map_err(|e| e.to_string())?;
        validate_wire_numbers(&value)?;
        let mut digest = Sha256::new();
        digest.update(b"engine-semantic-json-v1\0");
        encode(&mut digest, &value)?;
        Ok(format!("{:x}", digest.finalize()))
    }

    #[derive(Serialize)]
    struct UnsortedStruct {
        z_field: i64,
        a_field: f64,
        m_field: Option<String>,
        b_nested: NestedEnum,
    }

    #[derive(Serialize)]
    enum NestedEnum {
        Unit,
        Newtype(f32),
        Tuple(u32, bool, Vec<u8>),
        Struct { z: i32, a: i32 },
    }

    #[test]
    fn streaming_matches_oracle_for_structs_enums_tuples_and_edge_numbers() {
        let cases = [
            UnsortedStruct {
                z_field: -SAFE_INT_I64,
                a_field: -0.0,
                m_field: None,
                b_nested: NestedEnum::Unit,
            },
            UnsortedStruct {
                z_field: SAFE_INT_I64,
                a_field: f64::NAN,
                m_field: Some("hello 🌍".into()),
                b_nested: NestedEnum::Newtype(f32::INFINITY),
            },
            UnsortedStruct {
                z_field: 0,
                a_field: 1.5,
                m_field: Some(String::new()),
                b_nested: NestedEnum::Tuple(42, true, vec![0, 1, 255]),
            },
            UnsortedStruct {
                z_field: 1,
                a_field: f64::NEG_INFINITY,
                m_field: None,
                b_nested: NestedEnum::Struct { z: -1, a: 1 },
            },
            UnsortedStruct {
                z_field: SAFE_INT_I64 + 1,
                a_field: 0.0,
                m_field: None,
                b_nested: NestedEnum::Unit,
            },
            UnsortedStruct {
                z_field: 0,
                a_field: SAFE_INT_F64 + 1.0,
                m_field: None,
                b_nested: NestedEnum::Unit,
            },
        ];
        for case in &cases {
            assert_eq!(hash_streaming(case), oracle_hash(case));
        }
        assert_eq!(
            hash_streaming(&(1_u8, -0.0_f32, json!({}), Vec::<u32>::new(), ())),
            oracle_hash(&(1_u8, -0.0_f32, json!({}), Vec::<u32>::new(), ()))
        );
        assert_eq!(hash_streaming(&json!({})), oracle_hash(&json!({})));
        assert_eq!(hash_streaming(&json!([])), oracle_hash(&json!([])));
    }

    #[test]
    fn streaming_matches_oracle_on_duplicate_unsorted_nested_maps() {
        struct DupNested;
        impl Serialize for DupNested {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let mut outer = serializer.serialize_map(Some(4))?;
                outer.serialize_entry("b", &json!({"y": u64::MAX}))?;
                outer.serialize_entry("a", &NestedEnum::Struct { z: 2, a: 1 })?;
                outer.serialize_entry("b", &json!({"x": -0.0, "a": 1}))?;
                outer.serialize_entry(&u64::MAX, &f64::NAN)?;
                outer.end()
            }
        }
        assert_eq!(hash_streaming(&DupNested), oracle_hash(&DupNested));
    }

    #[test]
    fn thread_local_scratch_reuse_survives_errors_and_top_level_unsorted_maps() {
        struct UnsortedTopLevel(usize);
        impl Serialize for UnsortedTopLevel {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let mut map = serializer.serialize_map(Some(self.0))?;
                for i in (0..self.0).rev() {
                    let key = format!("k_{i:04}");
                    map.serialize_entry(&key, &(i as u64, (i % 7) as f64 - 3.0))?;
                }
                map.end()
            }
        }
        let first = hash_streaming(&UnsortedTopLevel(64)).unwrap();
        assert_eq!(first, oracle_hash(&UnsortedTopLevel(64)).unwrap());
        // Trigger a mid-map wire error and confirm the next call stays bit-identical.
        let bad = json!({"z": u64::MAX, "a": 1});
        assert!(hash_streaming(&bad).is_err());
        let second = hash_streaming(&UnsortedTopLevel(64)).unwrap();
        assert_eq!(first, second);
        let third = hash_streaming(&UnsortedTopLevel(16)).unwrap();
        assert_eq!(third, oracle_hash(&UnsortedTopLevel(16)).unwrap());
    }
}
