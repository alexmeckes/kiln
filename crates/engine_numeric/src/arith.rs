//! The rounding core and the exact-integer operations built on it.

use crate::{BigNum, NumError};
use core::cmp::Ordering;

/// `10^17`, the smallest significand.
pub(crate) const SIG_MIN: u64 = 100_000_000_000_000_000;
/// `10^18`, the first value that does not fit the significand.
pub(crate) const SIG_LIMIT: u64 = 1_000_000_000_000_000_000;

/// `10^0 ..= 10^38`, the largest powers of ten that fit a `u128`.
pub(crate) const POW10: [u128; 39] = {
    let mut table = [1u128; 39];
    let mut i = 1;
    while i < 39 {
        table[i] = table[i - 1] * 10;
        i += 1;
    }
    table
};

/// Decimal digits of `n` (`n ≥ 1`), from the bit length and one table compare.
fn digit_count(n: u128) -> u32 {
    let bits = 128 - n.leading_zeros();
    let t = (bits * 1233) >> 12;
    t - (n < POW10[t as usize]) as u32 + 1
}

/// `(hi·2^64 + lo) / d` and its remainder, for `hi < d` (so the quotient fits a
/// `u64`). Hacker's Delight `divlu`: two 64/32-bit digit steps. A hardware
/// 128/64 divide exists only on x86, so this keeps the hot paths free of the
/// slow generic `u128` division (`__udivti3`) on Wasm and Arm alike.
fn div_wide(hi: u64, lo: u64, d: u64) -> (u64, u64) {
    debug_assert!(hi < d);
    if hi == 0 {
        return (lo / d, lo % d);
    }
    const BASE: u64 = 1 << 32;
    let shift = d.leading_zeros();
    let d = d << shift;
    let (d_hi, d_lo) = (d >> 32, d & (BASE - 1));
    let top = if shift == 0 {
        hi
    } else {
        (hi << shift) | (lo >> (64 - shift))
    };
    let low = lo << shift;
    let (low_hi, low_lo) = (low >> 32, low & (BASE - 1));

    // One quotient digit: estimate from the top two digits, then correct (at most twice).
    let digit = |top: u64, next: u64| {
        let mut q = top / d_hi;
        let mut rhat = top - q * d_hi;
        while q >= BASE || q * d_lo > (rhat << 32) + next {
            q -= 1;
            rhat += d_hi;
            if rhat >= BASE {
                break;
            }
        }
        q
    };
    let q1 = digit(top, low_hi);
    let mid = top
        .wrapping_mul(BASE)
        .wrapping_add(low_hi)
        .wrapping_sub(q1.wrapping_mul(d));
    let q0 = digit(mid, low_lo);
    let rem = mid
        .wrapping_mul(BASE)
        .wrapping_add(low_lo)
        .wrapping_sub(q0.wrapping_mul(d))
        >> shift;
    (q1 * BASE + q0, rem)
}

/// Range-check a normalized significand with a wide exponent.
pub(crate) fn finish(sig: u64, exp: i128) -> Result<BigNum, NumError> {
    if exp > BigNum::MAX_EXP as i128 {
        Err(NumError::Overflow)
    } else if exp < -(BigNum::MAX_EXP as i128) {
        Ok(BigNum::ZERO)
    } else {
        Ok(BigNum {
            sig,
            exp: exp as i64,
        })
    }
}

/// The single rounding routine: round `(n + δ) × 10^e10` to 18 significant
/// digits, half-even, where `δ ∈ [0, 1)` is nonzero exactly when `sticky`.
///
/// `sticky` may only be set when `n` has at least 19 digits, so the discarded
/// part always contains a whole digit and the flag only breaks exact ties.
/// Renormalizes (`10^18` becomes `10^17` with `exp + 1`), then applies the
/// range rule: above `MAX_EXP` is `Overflow`, below `−MAX_EXP` flushes to zero.
pub(crate) fn round_pack(n: u128, e10: i128, sticky: bool) -> Result<BigNum, NumError> {
    if n == 0 {
        return Ok(BigNum::ZERO);
    }
    let digits = digit_count(n);
    // The scientific exponent of the leading digit; rounding up can add one.
    let mut exp = e10 + (digits as i128 - 1);
    let sig = if digits <= 18 {
        debug_assert!(!sticky);
        n as u64 * POW10[18 - digits as usize] as u64
    } else {
        debug_assert!(digits >= 19);
        // At most 19 digits are discarded and the quotient is below 10^18, so
        // the divisor and quotient fit a u64 and the high word is below the divisor.
        let p = POW10[digits as usize - 18] as u64;
        let (mut q, r) = div_wide((n >> 64) as u64, n as u64, p);
        let half = p / 2;
        if r > half || (r == half && (sticky || q & 1 == 1)) {
            q += 1;
        }
        if q == SIG_LIMIT {
            q = SIG_MIN;
            exp += 1;
        }
        q
    };
    finish(sig, exp)
}

impl BigNum {
    /// `self + o`, correctly rounded; `Overflow` above [`BigNum::MAX`].
    pub fn checked_add(self, o: BigNum) -> Result<BigNum, NumError> {
        if self.sig == 0 {
            return Ok(o);
        }
        if o.sig == 0 {
            return Ok(self);
        }
        let (big, small) = if self.exp >= o.exp {
            (self, o)
        } else {
            (o, self)
        };
        let d = (big.exp - small.exp) as u64;
        // Beyond 19 digits of separation the smaller operand is below a
        // quarter of the larger one's last place, so the larger is the result.
        if d > 19 {
            return Ok(big);
        }
        let n = big.sig as u128 * POW10[d as usize] + small.sig as u128;
        round_pack(n, small.exp as i128 - 17, false)
    }

    /// `self + o`, or [`BigNum::MAX`] on overflow.
    pub fn saturating_add(self, o: BigNum) -> BigNum {
        self.checked_add(o).unwrap_or(BigNum::MAX)
    }

    /// `self − o`, or `None` when the result would be negative.
    pub fn checked_sub(self, o: BigNum) -> Option<BigNum> {
        match self.cmp(&o) {
            Ordering::Less => None,
            Ordering::Equal => Some(BigNum::ZERO),
            Ordering::Greater => {
                if o.sig == 0 {
                    return Some(self);
                }
                let d = (self.exp - o.exp) as u64;
                if d > 19 {
                    return Some(self);
                }
                let n = self.sig as u128 * POW10[d as usize] - o.sig as u128;
                // Subtraction cannot overflow; it can only flush to zero.
                round_pack(n, o.exp as i128 - 17, false).ok()
            }
        }
    }

    /// `self − o`, or zero when the result would be negative.
    pub fn saturating_sub(self, o: BigNum) -> BigNum {
        self.checked_sub(o).unwrap_or(BigNum::ZERO)
    }

    /// `self × o`, correctly rounded; `Overflow` above [`BigNum::MAX`].
    pub fn checked_mul(self, o: BigNum) -> Result<BigNum, NumError> {
        if self.sig == 0 || o.sig == 0 {
            return Ok(BigNum::ZERO);
        }
        round_pack(
            self.sig as u128 * o.sig as u128,
            self.exp as i128 + o.exp as i128 - 34,
            false,
        )
    }

    /// `self × o`, or [`BigNum::MAX`] on overflow.
    pub fn saturating_mul(self, o: BigNum) -> BigNum {
        self.checked_mul(o).unwrap_or(BigNum::MAX)
    }

    /// `self / o`, correctly rounded; `DivideByZero` when `o` is zero.
    pub fn checked_div(self, o: BigNum) -> Result<BigNum, NumError> {
        if o.sig == 0 {
            return Err(NumError::DivideByZero);
        }
        if self.sig == 0 {
            return Ok(BigNum::ZERO);
        }
        // Scale so the quotient has exactly 19 digits: 18 kept and one guard
        // digit, with the remainder as the sticky flag. (Scaling by 10^18 alone
        // would leave only 18 digits when `sig_a < sig_b`.)
        let (scale, shift) = if self.sig >= o.sig {
            (POW10[18], 0)
        } else {
            (POW10[19], 1)
        };
        let num = self.sig as u128 * scale;
        // The quotient is below 10^19 < 2^64, so the high word is below the divisor.
        let (q, r) = div_wide((num >> 64) as u64, num as u64, o.sig);
        round_pack(
            q as u128,
            self.exp as i128 - o.exp as i128 - 18 - shift,
            r != 0,
        )
    }

    /// `self^n` by right-to-left square-and-multiply, rounding at every step.
    ///
    /// See the crate documentation for the exact step order. `x^0` is
    /// [`BigNum::ONE`] for every `x`.
    pub fn checked_powi(self, mut n: u32) -> Result<BigNum, NumError> {
        let mut acc = BigNum::ONE;
        let mut base = self;
        loop {
            if n & 1 == 1 {
                acc = acc.checked_mul(base)?;
            }
            n >>= 1;
            if n == 0 {
                return Ok(acc);
            }
            base = base.checked_mul(base)?;
        }
    }

    /// `self^n`, or [`BigNum::MAX`] on overflow.
    pub fn saturating_powi(self, n: u32) -> BigNum {
        self.checked_powi(n).unwrap_or(BigNum::MAX)
    }

    /// The integer part, whether a fraction remains, and how it compares to one
    /// half. Requires a nonzero value with `exp < 17`.
    pub(crate) fn integer_split(self) -> (u64, bool, Ordering) {
        if self.exp < -1 {
            return (0, true, Ordering::Less);
        }
        let p = POW10[(17 - self.exp) as usize] as u64;
        let (q, r) = (self.sig / p, self.sig % p);
        (q, r != 0, r.cmp(&(p / 2)))
    }

    /// The largest integer not above `self`.
    pub fn floor(self) -> BigNum {
        if self.sig == 0 || self.exp >= 17 {
            return self;
        }
        BigNum::from_u64(self.integer_split().0)
    }

    /// The smallest integer not below `self`.
    pub fn ceil(self) -> BigNum {
        if self.sig == 0 || self.exp >= 17 {
            return self;
        }
        let (q, fraction, _) = self.integer_split();
        BigNum::from_u64(q + fraction as u64)
    }

    /// The nearest integer, ties to even.
    pub fn round(self) -> BigNum {
        if self.sig == 0 || self.exp >= 17 {
            return self;
        }
        let (q, _, half) = self.integer_split();
        let up = half == Ordering::Greater || (half == Ordering::Equal && q & 1 == 1);
        BigNum::from_u64(q + up as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `div_wide` against the generic `u128` division, on edge and seeded inputs.
    #[test]
    fn div_wide_matches_u128_division() {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let edges = [
            1,
            2,
            3,
            10,
            1 << 31,
            (1 << 32) - 1,
            1 << 32,
            (1 << 32) + 1,
            u64::MAX / 3,
            u64::MAX - 1,
            u64::MAX,
        ];
        for case in 0..200_000 {
            let mut d = match case % 3 {
                0 => next() >> (next() % 64),
                1 => edges[(next() % edges.len() as u64) as usize],
                _ => 10u64.pow((next() % 20) as u32),
            };
            if d == 0 {
                d = 1;
            }
            let hi = match case % 4 {
                0 => d - 1,
                1 => 0,
                _ => next() % d,
            };
            let lo = if case % 5 == 0 { u64::MAX } else { next() };
            let n = (hi as u128) << 64 | lo as u128;
            let (q, r) = div_wide(hi, lo, d);
            assert_eq!(
                (q as u128, r as u128),
                (n / d as u128, n % d as u128),
                "{hi} {lo} {d}"
            );
        }
    }
}
