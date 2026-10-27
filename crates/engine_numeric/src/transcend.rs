//! Transcendentals: pinned `libm` and integer arithmetic only, in the exact
//! evaluation order documented on the crate, so native and Wasm agree bit for bit.

use crate::arith::finish;
use crate::{BigNum, NumError};

impl BigNum {
    /// `sig / 10^17`, the mantissa in `[1, 10)`; `1e17` is exact in `f64`.
    fn mantissa_f64(self) -> f64 {
        self.sig as f64 / 1e17
    }

    /// `log10(self)`, or `None` for zero.
    ///
    /// For `exp` 0 and -1 the value is within a factor of ten of one, and
    /// rounding `sig / 1e17` to `f64` would leave an absolute error of about
    /// `5e-17` however close to one it is. So `t = value - 1` is taken from the
    /// exact integer offset and `log10 = log1p(t) × LOG10_E`. Every other
    /// exponent is `exp + log10(m)`.
    pub fn log10(self) -> Option<f64> {
        if self.sig == 0 {
            return None;
        }
        let t = match self.exp {
            0 => (self.sig - 100_000_000_000_000_000) as f64 / 1e17,
            -1 => -((1_000_000_000_000_000_000 - self.sig) as f64) / 1e18,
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
        let r = BigNum::from_f64(libm::exp10(y - whole))?;
        // |whole| beyond 2^53 is far outside the range, and r.exp is 0 or 1.
        let limit = BigNum::MAX_EXP as f64;
        if whole > limit {
            return Err(NumError::Overflow);
        }
        if whole < -limit - 1.0 {
            return Ok(BigNum::ZERO);
        }
        finish(r.sig, r.exp as i128 + whole as i128)
    }

    /// `self^p` as `exp10(p × log10(self))`.
    ///
    /// `Invalid` unless `p` is finite. Zero raised to `p > 0` is zero, to `0`
    /// is one, to `p < 0` is `DivideByZero`. A product `p × log10(self)` that
    /// overflows `f64` follows the range rule: `Overflow` when positive, zero
    /// when negative.
    pub fn pow_f64(self, p: f64) -> Result<BigNum, NumError> {
        if !p.is_finite() {
            return Err(NumError::Invalid);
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
