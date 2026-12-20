//! Transcendentals: pinned `libm` and integer arithmetic only, in the exact
//! evaluation order documented on the crate, so native and Wasm agree bit for bit.

use crate::arith::{SIG_LIMIT, SIG_MIN, finish_i64};
use crate::{BigNum, NumError};

/// Convert a finite `f64` in `[1.0, 10.0]` directly from its IEEE-754 bits
/// into a normalized `(sig, exp_offset)` (`sig in [10^17, 10^18)`,
/// `exp_offset in 0..=1`) using pure `u128` multiply-shift with exact
/// half-even rounding.
///
/// Avoids formatting through `core::fmt` and ASCII re-parsing while rounding
/// the binary64 value to 18 decimal digits deterministically across native
/// and `wasm32`.
#[inline]
fn exp10_unit_f64(val: f64) -> (u64, i64) {
    if val >= 10.0 {
        return (SIG_MIN, 1);
    }
    if val <= 1.0 {
        return (SIG_MIN, 0);
    }
    let bits = val.to_bits();
    let unbiased_exp = ((bits >> 52) & 0x7ff) as i32 - 1023;
    debug_assert!((0..=3).contains(&unbiased_exp));
    let mantissa = (1u64 << 52) | (bits & ((1u64 << 52) - 1));
    // val = mantissa * 2^(unbiased_exp - 52); mantissa < 2^53 and SIG_MIN < 2^57,
    // so `prod < 2^110` fits cleanly in `u128` with shift in `49..=52`.
    let prod = (mantissa as u128) * (SIG_MIN as u128);
    let shift = (52 - unbiased_exp) as u32;
    let half = 1u128 << (shift - 1);
    let mask = (1u128 << shift) - 1;
    let mut sig = (prod >> shift) as u64;
    let rem = prod & mask;
    if rem > half || (rem == half && (sig & 1) == 1) {
        sig += 1;
    }
    if sig >= SIG_LIMIT {
        (SIG_MIN, 1)
    } else {
        (sig, 0)
    }
}

impl BigNum {
    /// `sig / 10^17`, the mantissa in `[1, 10)`; `1e17` is exact in `f64`.
    fn mantissa_f64(self) -> f64 {
        self.sig as f64 / 1e17
    }

    /// `log10(self)`, or `None` for zero.
    ///
    /// For values in `[0.5, 10)` (`exp` 0, or `exp` -1 with `sig ≥ 5 × 10^17`)
    /// rounding `sig / 1e17` to `f64` would leave an absolute error of about
    /// `5e-17` however close to one the value is. So there `t = value - 1` is
    /// taken from the exact integer offset and `log10 = log1p(t) × LOG10_E`.
    /// Below `0.5` the two roundings of `t` cost more than they save (`log1p`
    /// amplifies them by `1 / value`), so `[0.1, 0.5)` and every other
    /// exponent use `exp + log10(m)`. Because the formula changes at 0.5, 1 and
    /// 10, results there are not guaranteed monotone.
    pub fn log10(self) -> Option<f64> {
        if self.sig == 0 {
            return None;
        }
        let t = match self.exp {
            0 => (self.sig - 100_000_000_000_000_000) as f64 / 1e17,
            -1 if self.sig >= 500_000_000_000_000_000 => {
                -((1_000_000_000_000_000_000 - self.sig) as f64) / 1e18
            }
            _ => return Some(self.exp as f64 + libm::log10(self.mantissa_f64())),
        };
        Some(libm::log1p(t) * core::f64::consts::LOG10_E)
    }

    /// `ln(self)`, or `None` for zero.
    pub fn ln(self) -> Option<f64> {
        if self.sig == 0 {
            return None;
        }
        Some(libm::log(self.mantissa_f64()) + self.exp as f64 * core::f64::consts::LN_10)
    }

    /// `10^y`; `Invalid` unless `y` is finite, `Overflow` above [`BigNum::MAX`],
    /// zero below the range.
    pub fn exp10(y: f64) -> Result<BigNum, NumError> {
        if !y.is_finite() {
            return Err(NumError::Invalid);
        }
        let whole = libm::floor(y);
        // |whole| beyond 2^53 is far outside the range, and r.exp is 0 or 1.
        let limit = BigNum::MAX_EXP as f64;
        if whole > limit {
            return Err(NumError::Overflow);
        }
        if whole < -limit - 1.0 {
            return Ok(BigNum::ZERO);
        }
        let frac = y - whole;
        if frac == 0.0 {
            return finish_i64(SIG_MIN, whole as i64);
        }
        let (sig, exp_offset) = exp10_unit_f64(libm::exp10(frac));
        finish_i64(sig, exp_offset + whole as i64)
    }

    /// `self^p`: exact finite identities first, otherwise `exp10(p × log10(self))`.
    ///
    /// Accuracy: relative error at most `1.5e-15 × max(1, |log10 result|)`, 1.5
    /// times the other transcendentals' bound (EI-029). With `y = p × log10(self)`
    /// the error is about `ln 10 · |y| · (ε_L + 2^-53) + ε_E`: `ε_L` is the
    /// relative error of [`BigNum::log10`] (about `1.1e-16`, up to about `2.6e-16`
    /// just below 0.5 where `exp + log10(m)` cancels), `2^-53` is the rounding of
    /// the product, `ε_E` is `libm::exp10`'s error on [0, 1), and `y − floor(y)`
    /// and `from_f64` are exact. See the crate docs.
    ///
    /// `Invalid` unless `p` is finite. Zero raised to `p > 0` is zero, to `0`
    /// is one, to `p < 0` is `DivideByZero`. A product `p × log10(self)` that
    /// overflows `f64` follows the range rule: `Overflow` when positive, zero
    /// when negative.
    pub fn pow_f64(self, p: f64) -> Result<BigNum, NumError> {
        if !p.is_finite() {
            return Err(NumError::Invalid);
        }
        // Preserve exact identities before the lossy logarithm. Near MAX_EXP,
        // even an exponent of one can otherwise round an in-range value up
        // past the exponent limit; ordinary 18-digit values also lose digits.
        if p == 1.0 {
            return Ok(self);
        }
        if p == 0.0 || self == BigNum::ONE {
            return Ok(BigNum::ONE);
        }
        match self.log10() {
            None if p > 0.0 => Ok(BigNum::ZERO),
            None if p == 0.0 => Ok(BigNum::ONE),
            None => Err(NumError::DivideByZero),
            Some(log) => {
                let y = p * log;
                if y == f64::INFINITY {
                    Err(NumError::Overflow)
                } else if y == f64::NEG_INFINITY {
                    Ok(BigNum::ZERO)
                } else {
                    BigNum::exp10(y)
                }
            }
        }
    }

    /// The `n`-th root as `exp10(log10(self) / n)`; `Invalid` when `n == 0`.
    pub fn root(self, n: u32) -> Result<BigNum, NumError> {
        match (n, self.log10()) {
            (0, _) => Err(NumError::Invalid),
            (1, _) => Ok(self),
            (_, None) => Ok(BigNum::ZERO),
            (_, Some(log)) => BigNum::exp10(log / n as f64),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp10_unit_f64_handles_exact_endpoints_powers_of_two_and_carry() {
        assert_eq!(exp10_unit_f64(1.0), (SIG_MIN, 0));
        assert_eq!(exp10_unit_f64(2.0), (200_000_000_000_000_000, 0));
        assert_eq!(exp10_unit_f64(4.0), (400_000_000_000_000_000, 0));
        assert_eq!(exp10_unit_f64(8.0), (800_000_000_000_000_000, 0));
        assert_eq!(exp10_unit_f64(2.5), (250_000_000_000_000_000, 0));
        assert_eq!(exp10_unit_f64(7.5), (750_000_000_000_000_000, 0));
        assert_eq!(exp10_unit_f64(10.0), (SIG_MIN, 1));
        // One ULP below 10.0 is 10.0 - 2^-49 ≈ 9.99999999999999822364...,
        // which stays below 10^18 when rounded to 18 decimal digits.
        let below_ten = f64::from_bits(10.0_f64.to_bits() - 1);
        let (sig, offset) = exp10_unit_f64(below_ten);
        assert_eq!(offset, 0);
        assert_eq!(sig, 999_999_999_999_999_822);
        // One ULP above 1.0 is 1.0 + 2^-52 ≈ 1.00000000000000022204...
        let above_one = f64::from_bits(1.0_f64.to_bits() + 1);
        assert_eq!(exp10_unit_f64(above_one), (100_000_000_000_000_022, 0));
    }

    #[test]
    fn exp10_edges_and_from_f64_parity_within_tight_tolerance() {
        // Exact integer and boundary exponents.
        assert_eq!(BigNum::exp10(0.0), Ok(BigNum::ONE));
        assert_eq!(BigNum::exp10(-0.0), Ok(BigNum::ONE));
        assert_eq!(BigNum::exp10(1.0), Ok(BigNum::from_u64(10)));
        assert_eq!(BigNum::exp10(-1.0), BigNum::parse_lenient("0.1"));
        // Tiny negative y where floor(y) == -1.0 and y - floor(y) == 1.0 -> libm::exp10(1.0) == 10.0.
        assert_eq!(BigNum::exp10(-1e-17), Ok(BigNum::ONE));
        assert_eq!(BigNum::exp10(f64::NAN), Err(NumError::Invalid));
        assert_eq!(BigNum::exp10(f64::INFINITY), Err(NumError::Invalid));
        assert_eq!(BigNum::exp10(f64::NEG_INFINITY), Err(NumError::Invalid));
        assert_eq!(
            BigNum::exp10(BigNum::MAX_EXP as f64 + 1.0),
            Err(NumError::Overflow)
        );
        assert_eq!(
            BigNum::exp10(-(BigNum::MAX_EXP as f64) - 2.0),
            Ok(BigNum::ZERO)
        );
        // Parity against `BigNum::from_f64(libm::exp10(frac))` across 10,000 fractional inputs.
        // `exp10_unit_f64` rounds the exact binary64 value to 18 decimal digits (5e-18),
        // while `from_f64` formats to <=17 digits (5e-17), so they agree within <= 6e-17 relative error.
        let mut state = 0x243F_6A88_85A3_08D3u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..10_000 {
            let whole = (next() % 201) as i64 - 100;
            let frac = (next() >> 11) as f64 * (1.0 / ((1u64 << 53) as f64));
            let y = whole as f64 + frac;
            let fast = BigNum::exp10(y).expect("in range");
            let w = libm::floor(y);
            let r = BigNum::from_f64(libm::exp10(y - w)).expect("finite");
            let ref_val = finish_i64(r.sig(), r.exp() + w as i64).expect("in range");
            assert_eq!(fast.exp(), ref_val.exp(), "y={y}");
            let diff = fast.sig().abs_diff(ref_val.sig());
            // `from_f64` produces the shortest round-trip decimal (within 0.5 ULP of f64,
            // i.e. <= 1.11e-16 relative), while `exp10_unit_f64` rounds the exact binary64
            // value to 18 decimal digits (<= 5e-18 relative), so relative delta <= 1.5e-16.
            let rel = diff as f64 / ref_val.sig() as f64;
            assert!(
                rel <= 1.5e-16,
                "y={y}: fast={} ref={} diff={diff} rel={rel:e}",
                fast.sig(),
                ref_val.sig()
            );
        }
    }
}
