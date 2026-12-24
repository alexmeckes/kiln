//! Low-level deterministic binary reader/writer and scalar/quaternion quantization
//! primitives for compact network state packets.

use super::{CompactActionValue, normalize_quat, wrap_yaw};

const QUAT_QUANT_SCALE: f32 = 32767.0 * core::f32::consts::SQRT_2;
const QUAT_DEQUANT_SCALE: f32 = core::f32::consts::FRAC_1_SQRT_2 / 32767.0;
const YAW_QUANT_SCALE: f32 = 32767.0 / core::f32::consts::PI;
const YAW_DEQUANT_SCALE: f32 = core::f32::consts::PI / 32767.0;
const VEL_QUANT_SCALE: f32 = 256.0;
const VEL_DEQUANT_SCALE: f32 = 1.0 / 256.0;

const ACTION_KIND_ZERO: u8 = 0;
const ACTION_KIND_ONE: u8 = 1;
const ACTION_KIND_NEG_ONE: u8 = 2;
const ACTION_KIND_F32: u8 = 3;
const ACTION_IDX_EXTENDED: u8 = 63;

#[inline]
fn canonical_f32(v: f32) -> Result<f32, String> {
    if !v.is_finite() {
        return Err("Compact binary codec rejects non-finite float".into());
    }
    Ok(if v == 0.0 { 0.0 } else { v })
}

pub(super) struct Writer {
    pub(super) buf: Vec<u8>,
}

impl Writer {
    pub(super) fn with_capacity(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
        }
    }

    pub(super) fn write_u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub(super) fn write_bytes(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    pub(super) fn write_var_u64(&mut self, mut v: u64) {
        loop {
            let mut byte = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                byte |= 0x80;
            }
            self.buf.push(byte);
            if v == 0 {
                break;
            }
        }
    }

    pub(super) fn write_var_u16(&mut self, v: u16) {
        self.write_var_u64(u64::from(v));
    }

    pub(super) fn write_var_usize(&mut self, v: usize) {
        self.write_var_u64(v as u64);
    }

    pub(super) fn write_str(&mut self, s: &str) -> Result<(), String> {
        let bytes = s.as_bytes();
        self.write_var_usize(bytes.len());
        self.write_bytes(bytes);
        Ok(())
    }

    fn write_f32(&mut self, v: f32) -> Result<(), String> {
        let v = canonical_f32(v)?;
        self.buf.extend_from_slice(&v.to_le_bytes());
        Ok(())
    }

    pub(super) fn write_vec3(&mut self, v: [f32; 3]) -> Result<(), String> {
        self.write_f32(v[0])?;
        self.write_f32(v[1])?;
        self.write_f32(v[2])
    }

    pub(super) fn write_quat_smallest3(&mut self, q: [f32; 4]) -> Result<(), String> {
        let mut c = normalize_quat(q);
        let mut largest = 0usize;
        let mut max_abs = c[0].abs();
        for (idx, &val) in c.iter().enumerate().skip(1) {
            if val.abs() > max_abs {
                max_abs = val.abs();
                largest = idx;
            }
        }
        if c[largest] < 0.0 {
            for val in &mut c {
                *val = -*val;
            }
        }
        self.write_u8(largest as u8);
        for (idx, &val) in c.iter().enumerate() {
            if idx == largest {
                continue;
            }
            let scaled = (val * QUAT_QUANT_SCALE).clamp(-32767.0, 32767.0);
            let quantized = libm::roundf(scaled) as i16;
            self.buf.extend_from_slice(&quantized.to_le_bytes());
        }
        Ok(())
    }

    pub(super) fn write_yaw_i16(&mut self, yaw: f32) -> Result<(), String> {
        let y = wrap_yaw(canonical_f32(yaw)?);
        let quantized = libm::roundf((y * YAW_QUANT_SCALE).clamp(-32767.0, 32767.0)) as i16;
        self.buf.extend_from_slice(&quantized.to_le_bytes());
        Ok(())
    }

    pub(super) fn write_vel_i16(&mut self, vel: f32) -> Result<(), String> {
        let v = canonical_f32(vel)?;
        let quantized = libm::roundf((v * VEL_QUANT_SCALE).clamp(-32767.0, 32767.0)) as i16;
        self.buf.extend_from_slice(&quantized.to_le_bytes());
        Ok(())
    }

    pub(super) fn write_action_value(&mut self, entry: CompactActionValue) -> Result<(), String> {
        let v = canonical_f32(entry.value)?;
        let kind = if v == 0.0 {
            ACTION_KIND_ZERO
        } else if v == 1.0 {
            ACTION_KIND_ONE
        } else if v == -1.0 {
            ACTION_KIND_NEG_ONE
        } else {
            ACTION_KIND_F32
        };
        if entry.action_idx < ACTION_IDX_EXTENDED {
            self.write_u8((kind << 6) | entry.action_idx);
        } else {
            self.write_u8((kind << 6) | ACTION_IDX_EXTENDED);
            self.write_u8(entry.action_idx);
        }
        if kind == ACTION_KIND_F32 {
            self.buf.extend_from_slice(&v.to_le_bytes());
        }
        Ok(())
    }
}

pub(super) struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub(super) fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    pub(super) fn read_u8(&mut self) -> Result<u8, String> {
        if self.pos >= self.buf.len() {
            return Err("Unexpected EOF in compact binary payload".into());
        }
        let v = self.buf[self.pos];
        self.pos += 1;
        Ok(v)
    }

    pub(super) fn read_fixed<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let end = self
            .pos
            .checked_add(N)
            .ok_or("Compact binary reader overflow")?;
        if end > self.buf.len() {
            return Err("Unexpected EOF in compact binary payload".into());
        }
        let mut out = [0u8; N];
        out.copy_from_slice(&self.buf[self.pos..end]);
        self.pos = end;
        Ok(out)
    }

    pub(super) fn read_var_u64(&mut self) -> Result<u64, String> {
        let mut out = 0u64;
        let mut shift = 0u32;
        for _ in 0..10 {
            let byte = self.read_u8()?;
            out |= u64::from(byte & 0x7f) << shift;
            if (byte & 0x80) == 0 {
                return Ok(out);
            }
            shift += 7;
            if shift >= 64 {
                return Err("Compact varint overflow".into());
            }
        }
        Err("Compact varint exceeds 10 bytes".into())
    }

    pub(super) fn read_var_u16(&mut self) -> Result<u16, String> {
        let v = self.read_var_u64()?;
        u16::try_from(v).map_err(|_| "Compact u16 index out of range".into())
    }

    pub(super) fn read_var_usize(&mut self, max: usize) -> Result<usize, String> {
        let v = self.read_var_u64()?;
        let n = usize::try_from(v).map_err(|_| "Compact length out of range")?;
        if n > max {
            return Err(format!("Compact length {n} exceeds bound {max}"));
        }
        Ok(n)
    }

    pub(super) fn read_str(&mut self, max_len: usize) -> Result<String, String> {
        let len = self.read_var_usize(max_len)?;
        let end = self
            .pos
            .checked_add(len)
            .ok_or("Compact string length overflow")?;
        if end > self.buf.len() {
            return Err("Unexpected EOF reading compact string".into());
        }
        let s = std::str::from_utf8(&self.buf[self.pos..end])
            .map_err(|_| "Compact string is not valid UTF-8")?
            .to_owned();
        self.pos = end;
        Ok(s)
    }

    fn read_f32(&mut self) -> Result<f32, String> {
        let v = f32::from_le_bytes(self.read_fixed::<4>()?);
        canonical_f32(v)
    }

    pub(super) fn read_vec3(&mut self) -> Result<[f32; 3], String> {
        Ok([self.read_f32()?, self.read_f32()?, self.read_f32()?])
    }

    pub(super) fn read_quat_smallest3(&mut self) -> Result<[f32; 4], String> {
        let largest = usize::from(self.read_u8()?);
        if largest >= 4 {
            return Err("Invalid smallest-three quaternion index".into());
        }
        let mut c = [0.0f32; 4];
        let mut sum_sq = 0.0f32;
        for (idx, slot) in c.iter_mut().enumerate() {
            if idx == largest {
                continue;
            }
            let q = i16::from_le_bytes(self.read_fixed::<2>()?);
            let val = f32::from(q) * QUAT_DEQUANT_SCALE;
            *slot = val;
            sum_sq += val * val;
        }
        if !sum_sq.is_finite() || sum_sq > 1.001 {
            return Err("Invalid smallest-three quaternion magnitude".into());
        }
        c[largest] = libm::sqrtf((1.0 - sum_sq).max(0.0));
        Ok(normalize_quat(c))
    }

    pub(super) fn read_yaw_i16(&mut self) -> Result<f32, String> {
        let q = i16::from_le_bytes(self.read_fixed::<2>()?);
        Ok(f32::from(q) * YAW_DEQUANT_SCALE)
    }

    pub(super) fn read_vel_i16(&mut self) -> Result<f32, String> {
        let q = i16::from_le_bytes(self.read_fixed::<2>()?);
        Ok(f32::from(q) * VEL_DEQUANT_SCALE)
    }

    pub(super) fn read_action_value(&mut self) -> Result<CompactActionValue, String> {
        let tag = self.read_u8()?;
        let kind = tag >> 6;
        let low = tag & 0x3f;
        let action_idx = if low == ACTION_IDX_EXTENDED {
            self.read_u8()?
        } else {
            low
        };
        let value = match kind {
            ACTION_KIND_ZERO => 0.0,
            ACTION_KIND_ONE => 1.0,
            ACTION_KIND_NEG_ONE => -1.0,
            ACTION_KIND_F32 => self.read_f32()?,
            _ => return Err("Invalid compact action value tag".into()),
        };
        Ok(CompactActionValue { action_idx, value })
    }

    pub(super) fn finish(&self) -> Result<(), String> {
        if self.pos != self.buf.len() {
            return Err(format!(
                "Trailing {} bytes in compact binary payload",
                self.buf.len() - self.pos
            ));
        }
        Ok(())
    }
}
