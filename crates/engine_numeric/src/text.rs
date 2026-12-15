//! Canonical text, lenient parsing and the serde form.

use crate::arith::round_pack;
use crate::{BigNum, NumError};
use core::fmt;
use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The longest input `parse_lenient` accepts.
const MAX_PARSE_LEN: usize = 64;
/// Significant digits kept by the parser: 18 plus one guard digit.
const KEPT_DIGITS: u32 = 19;
/// Exponent magnitude where parsing saturates: far beyond any representable
/// value, small enough that `i128` sums cannot wrap.
const EXPONENT_CLAMP: i128 = 1_000_000_000_000_000_000_000_000_000_000;

/// Write a decimal `u64` into `out` starting at `pos`, returning the new length.
#[inline]
pub(crate) fn write_u64(buf: &mut [u8], pos: usize, mut v: u64) -> usize {
    if v == 0 {
        buf[pos] = b'0';
        return pos + 1;
    }
    let mut tmp = [0u8; 20];
    let mut n = 0usize;
    while v > 0 {
        tmp[n] = b'0' + (v % 10) as u8;
        v /= 10;
        n += 1;
    }
    for i in 0..n {
        buf[pos + i] = tmp[n - 1 - i];
    }
    pos + n
}

impl BigNum {
    /// Format the canonical spelling into a 40-byte stack buffer with zero heap allocation.
    pub(crate) fn fmt_canonical(self, out: &mut [u8; 40]) -> &str {
        if self.sig == 0 {
            out[0] = b'0';
            return core::str::from_utf8(&out[..1]).expect("ASCII");
        }
        let mut digits = [b'0'; 18];
        let mut rest = self.sig;
        for slot in digits.iter_mut().rev() {
            *slot = b'0' + (rest % 10) as u8;
            rest /= 10;
        }
        // Significant digits once trailing zeros are stripped (at least one).
        let mut len = 18;
        while len > 1 && digits[len - 1] == b'0' {
            len -= 1;
        }
        let mut pos = 0usize;
        if (0..=17).contains(&self.exp) && len <= self.exp as usize + 1 {
            let total = self.exp as usize + 1;
            out[..len].copy_from_slice(&digits[..len]);
            out[len..total].fill(b'0');
            pos = total;
        } else {
            out[pos] = digits[0];
            pos += 1;
            if len > 1 {
                out[pos] = b'.';
                pos += 1;
                let frac = len - 1;
                out[pos..pos + frac].copy_from_slice(&digits[1..len]);
                pos += frac;
            }
            out[pos] = b'e';
            pos += 1;
            if self.exp < 0 {
                out[pos] = b'-';
                pos += 1;
            }
            pos = write_u64(out, pos, self.exp.unsigned_abs());
        }
        core::str::from_utf8(&out[..pos]).expect("ASCII")
    }

    /// The one canonical spelling: `"0"`; plain digits for an integer with
    /// `exp ∈ [0, 17]`; otherwise `D[.DDD]e[-]N` with trailing zeros stripped
    /// and no `+`.
    pub fn to_canonical(self) -> String {
        let mut buf = [0u8; 40];
        self.fmt_canonical(&mut buf).to_owned()
    }

    /// Parse `^[0-9]+(\.[0-9]+)?([eE][+-]?[0-9]+)?$` (at most 64 characters),
    /// rounding half-even past 18 significant digits.
    ///
    /// `Overflow` for a nonzero value above the range, zero below it, `Invalid`
    /// for anything else.
    pub fn parse_lenient(s: &str) -> Result<BigNum, NumError> {
        let bytes = s.as_bytes();
        if bytes.len() > MAX_PARSE_LEN {
            return Err(NumError::Invalid);
        }
        let mut at = 0;
        let digits = |at: &mut usize| {
            let start = *at;
            while *at < bytes.len() && bytes[*at].is_ascii_digit() {
                *at += 1;
            }
            start..*at
        };
        let int_part = digits(&mut at);
        if int_part.is_empty() {
            return Err(NumError::Invalid);
        }
        let mut frac_part = at..at;
        if bytes.get(at) == Some(&b'.') {
            at += 1;
            frac_part = digits(&mut at);
            if frac_part.is_empty() {
                return Err(NumError::Invalid);
            }
        }
        let mut exponent: i128 = 0;
        if matches!(bytes.get(at), Some(b'e' | b'E')) {
            at += 1;
            let negative = match bytes.get(at) {
                Some(b'-') => {
                    at += 1;
                    true
                }
                Some(b'+') => {
                    at += 1;
                    false
                }
                _ => false,
            };
            let exp_digits = digits(&mut at);
            if exp_digits.is_empty() {
                return Err(NumError::Invalid);
            }
            for &b in &bytes[exp_digits] {
                exponent = (exponent * 10 + (b - b'0') as i128).min(EXPONENT_CLAMP);
            }
            if negative {
                exponent = -exponent;
            }
        }
        if at != bytes.len() {
            return Err(NumError::Invalid);
        }

        // Significant digits: the first 19 exactly, the rest as dropped count + sticky.
        let (mut n, mut kept, mut dropped, mut sticky) = (0u128, 0u32, 0i128, false);
        for &b in bytes[int_part].iter().chain(&bytes[frac_part.clone()]) {
            let digit = b - b'0';
            if kept == 0 && digit == 0 {
                continue;
            }
            if kept < KEPT_DIGITS {
                n = n * 10 + digit as u128;
                kept += 1;
            } else {
                dropped += 1;
                sticky |= digit != 0;
            }
        }
        if kept == 0 {
            return Ok(BigNum::ZERO);
        }
        round_pack(n, exponent - frac_part.len() as i128 + dropped, sticky)
    }
}

impl fmt::Display for BigNum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut buf = [0u8; 40];
        f.write_str(self.fmt_canonical(&mut buf))
    }
}

impl fmt::Debug for BigNum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut buf = [0u8; 40];
        write!(f, "BigNum({})", self.fmt_canonical(&mut buf))
    }
}

impl Serialize for BigNum {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut buf = [0u8; 40];
        serializer.serialize_str(self.fmt_canonical(&mut buf))
    }
}

impl<'de> Deserialize<'de> for BigNum {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<BigNum, D::Error> {
        struct CanonicalVisitor;
        impl Visitor<'_> for CanonicalVisitor {
            type Value = BigNum;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a canonical engine.bignum@1 string")
            }

            fn visit_str<E: de::Error>(self, text: &str) -> Result<BigNum, E> {
                let value = BigNum::parse_lenient(text).map_err(E::custom)?;
                let mut buf = [0u8; 40];
                if value.fmt_canonical(&mut buf) == text {
                    Ok(value)
                } else {
                    Err(E::custom("big number text is not canonical"))
                }
            }
        }
        deserializer.deserialize_str(CanonicalVisitor)
    }
}
