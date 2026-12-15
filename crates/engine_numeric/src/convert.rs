//! Conversions between `BigNum`, `u64` and `f64`.

use crate::arith::{POW10, round_pack};
use crate::{BigNum, NumError};
use core::fmt::{self, Write as _};

/// Fixed stack sink for Rust's `{:e}` formatter (at most 24 ASCII bytes for `f64`).
struct StackExpBuf {
    bytes: [u8; 32],
    len: usize,
}

impl fmt::Write for StackExpBuf {
    #[inline(always)]
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let src = s.as_bytes();
        let end = self.len + src.len();
        if end > self.bytes.len() {
            return Err(fmt::Error);
        }
        self.bytes[self.len..end].copy_from_slice(src);
        self.len = end;
        Ok(())
    }
}

impl BigNum {
    /// Exact below `10^18`, otherwise rounded half-even to 18 digits.
    pub fn from_u64(v: u64) -> BigNum {
        // A u64 has at most 20 digits and cannot overflow the exponent range.
        round_pack(v as u128, 0, false).unwrap_or(BigNum::ZERO)
    }

    /// Through Rust's shortest round-trip `{:e}` text (at most 17 digits, so
    /// exact). `Invalid` for NaN, infinities and negatives; `-0.0` is zero.
    pub fn from_f64(v: f64) -> Result<BigNum, NumError> {
        if v.is_nan() || v.is_infinite() || v < 0.0 {
            return Err(NumError::Invalid);
        }
        if v == 0.0 {
            return Ok(BigNum::ZERO);
        }
        let mut buf = StackExpBuf {
            bytes: [0u8; 32],
            len: 0,
        };
        let _ = write!(&mut buf, "{v:e}");
        let (mut n, mut sig_digits, mut fraction_digits, mut exponent) = (0u64, 0u32, 0i64, 0i64);
        let (mut in_fraction, mut in_exponent, mut exponent_negative) = (false, false, false);
        for &byte in &buf.bytes[..buf.len] {
            match byte {
                b'.' => in_fraction = true,
                b'e' => in_exponent = true,
                b'-' => exponent_negative = true,
                digit => {
                    let digit = (digit - b'0') as u64;
                    if in_exponent {
                        exponent = exponent * 10 + digit as i64;
                    } else {
                        n = n * 10 + digit;
                        if n != 0 {
                            sig_digits += 1;
                        }
                        fraction_digits += in_fraction as i64;
                    }
                }
            }
        }
        if exponent_negative {
            exponent = -exponent;
        }
        if n == 0 {
            return Ok(BigNum::ZERO);
        }
        debug_assert!(sig_digits <= 18);
        let sig = n * POW10[18 - sig_digits as usize] as u64;
        let exp = exponent - fraction_digits + (sig_digits as i64 - 1);
        Ok(BigNum { sig, exp })
    }

    /// The correctly rounded `f64` of the canonical text; saturates at `f64::MAX`
    /// and underflows to subnormals or zero.
    pub fn to_f64(self) -> f64 {
        let mut buf = [0u8; 40];
        let parsed: f64 = self
            .fmt_canonical(&mut buf)
            .parse()
            .expect("canonical BigNum text is a valid float");
        parsed.min(f64::MAX)
    }

    /// `floor(self)` as a `u64`, or `None` above `u64::MAX`.
    pub fn to_u64_checked(self) -> Option<u64> {
        if self.sig == 0 {
            return Some(0);
        }
        if self.exp < 17 {
            return Some(self.integer_split().0);
        }
        // exp ≥ 17: sig × 10^(exp − 17), at most two extra zeros fit a u64.
        let scale = u32::try_from(self.exp - 17).ok().filter(|&s| s <= 2)?;
        u64::try_from(self.sig as u128 * POW10[scale as usize]).ok()
    }

    /// `self × from_f64(x)`; `Invalid` when `x` is NaN, infinite or negative.
    pub fn mul_f64(self, x: f64) -> Result<BigNum, NumError> {
        self.checked_mul(BigNum::from_f64(x)?)
    }
}
