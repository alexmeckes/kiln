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

impl BigNum {
    /// The one canonical spelling: `"0"`; plain digits for an integer with
    /// `exp ∈ [0, 17]`; otherwise `D[.DDD]e[-]N` with trailing zeros stripped
    /// and no `+`.
    pub fn to_canonical(self) -> String {
        if self.sig == 0 {
            return "0".to_string();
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
        let mut out = String::with_capacity(40);
        if (0..=17).contains(&self.exp) && len <= self.exp as usize + 1 {
            out.extend(digits[..len].iter().map(|&b| b as char));
            out.extend(core::iter::repeat_n('0', self.exp as usize + 1 - len));
        } else {
            out.push(digits[0] as char);
            if len > 1 {
                out.push('.');
                out.extend(digits[1..len].iter().map(|&b| b as char));
            }
            out.push('e');
            out.push_str(&self.exp.to_string());
        }
        out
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
        f.write_str(&self.to_canonical())
    }
}

impl fmt::Debug for BigNum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BigNum({})", self.to_canonical())
    }
}

impl Serialize for BigNum {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_canonical())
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
                if value.to_canonical() == text {
                    Ok(value)
                } else {
                    Err(E::custom("big number text is not canonical"))
                }
            }
        }
        deserializer.deserialize_str(CanonicalVisitor)
    }
}
