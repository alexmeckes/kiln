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

/// `(magic, shift)` for exact division of `n < 10^(18 + k)` by `10^k` (`1 <= k <= 19`).
/// `magic = floor(2^(64 + shift) / 10^k)` with `shift = 63 - (10^k).leading_zeros()`.
const DIV_POW10: [(u64, u32); 20] = {
    let mut table = [(0u64, 0u32); 20];
    let mut k = 1;
    while k < 20 {
        let p = POW10[k];
        let shift = 63 - (p as u64).leading_zeros();
        let magic = ((1u128 << (64 + shift)) / p) as u64;
        table[k] = (magic, shift);
        k += 1;
    }
    table
};

/// Exact `(n / 10^k, n % 10^k)` for `1 <= k <= 18` and `n < 10^(18 + k)`.
/// Uses the low 64 bits for the remainder since `r < 2 * 10^18 < 2^64`.
#[inline(always)]
fn div_pow10_le18(n: u128, k: usize) -> (u64, u64) {
    debug_assert!((1..=18).contains(&k));
    let p = POW10[k] as u64;
    let (magic, shift) = DIV_POW10[k];
    let t_lo = ((n as u64 as u128) * (magic as u128)) >> 64;
    let t_hi = (n >> 64) * (magic as u128) + t_lo;
    let mut q = (t_hi >> shift) as u64;
    let mut r = (n as u64).wrapping_sub(q.wrapping_mul(p));
    if r >= p {
        q += 1;
        r -= p;
    }
    (q, r)
}

/// Exact `(n / 10^k, n % 10^k)` for `n: u64` (`n < 10^18`) and `1 <= k <= 17`.
#[inline(always)]
fn div_pow10_u64(n: u64, k: usize) -> (u64, u64) {
    debug_assert!((1..=17).contains(&k));
    let p = POW10[k] as u64;
    let (magic, shift) = DIV_POW10[k];
    let mut q = (((n as u128) * (magic as u128)) >> (64 + shift)) as u64;
    let mut r = n - q * p;
    if r >= p {
        q += 1;
        r -= p;
    }
    (q, r)
}

/// Exact `(n / 10^k, n % 10^k)` for `1 <= k <= 19` and `n < 10^(18 + k)`.
/// Uses precomputed 64-bit reciprocals so hot paths avoid hardware division.
#[inline(always)]
pub(crate) fn div_pow10(n: u128, k: usize) -> (u64, u64) {
    debug_assert!((1..=19).contains(&k));
    if k <= 18 {
        return div_pow10_le18(n, k);
    }
    let p = POW10[k] as u64;
    let (magic, shift) = DIV_POW10[k];
    let t_lo = ((n as u64 as u128) * (magic as u128)) >> 64;
    let t_hi = (n >> 64) * (magic as u128) + t_lo;
    let mut q = (t_hi >> shift) as u64;
    let mut r = n - (q as u128) * (p as u128);
    if r >= p as u128 {
        q += 1;
        r -= p as u128;
    }
    (q, r as u64)
}

/// Decimal digits of `n` (`n ≥ 1`), from the bit length and one table compare.
#[inline(always)]
fn digit_count(n: u128) -> u32 {
    let bits = 128 - n.leading_zeros();
    let t = (bits * 1233) >> 12;
    t - (n < POW10[t as usize]) as u32 + 1
}

/// `(hi·2^64 + lo) / d` and its remainder, for `hi < d` (so the quotient fits a
/// `u64`). Hacker's Delight `divlu`: two 64/32-bit digit steps. A hardware
/// 128/64 divide exists only on x86, so this keeps the hot paths free of the
/// slow generic `u128` division (`__udivti3`) on Wasm and Arm alike.
#[cfg(test)]
#[inline(always)]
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

/// Exact Euclidean `(num / d, num % d)` specialized for [`BigNum::checked_div`],
/// where `d in [10^17, 10^18)`, `scale in {10^17, 10^18}`, and `num = a_sig * scale`
/// so the exact quotient `q` is always in `[10^17, 10^18) < i64::MAX`.
///
/// Uses a single `f64` reciprocal (`1.0 / d`) with signed `i64 <-> f64` conversions
/// (avoiding both `__udivti3` and `__floattidf`), then enforces the unique Euclidean
/// invariant `0 <= r < d` and `q * d + r == num`, guaranteeing bit-exact results
/// identical to `u128` division on every target (`x86_64`, `aarch64`, `wasm32`).
#[inline(always)]
fn div_sig_exact(num: u128, a_sig: u64, scale: u128, d: u64) -> (u64, u64) {
    debug_assert!((SIG_MIN..SIG_LIMIT).contains(&d));
    let inv_d = 1.0 / ((d as i64) as f64);
    let q0 = (((a_sig as i64) as f64) * ((scale as i64) as f64) * inv_d) as i64 as u64;
    let diff = num.wrapping_sub((q0 as u128) * (d as u128)) as i128;
    // `|diff| < 600 * 10^18 < 2^70`, so `diff >> 16` fits comfortably in `i64`
    // (single hardware `i64 -> f64` conversion, zero `__floattidf` software call).
    let dq = (((diff >> 16) as i64 as f64) * (65536.0 * inv_d)) as i64;
    let mut q = q0.wrapping_add_signed(dq);
    let mut r = diff - (dq as i128) * (d as i128);
    let d128 = d as i128;
    while r < 0 {
        q = q.wrapping_sub(1);
        r += d128;
    }
    while r >= d128 {
        q = q.wrapping_add(1);
        r -= d128;
    }
    (q, r as u64)
}

/// Range-check a normalized significand with an `i64` exponent.
#[inline(always)]
pub(crate) fn finish_i64(sig: u64, exp: i64) -> Result<BigNum, NumError> {
    if exp > BigNum::MAX_EXP {
        Err(NumError::Overflow)
    } else if exp < -BigNum::MAX_EXP {
        Ok(BigNum::ZERO)
    } else {
        Ok(BigNum { sig, exp })
    }
}

/// Range-check a normalized significand with a wide exponent.
#[inline(always)]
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
        let k = digits as usize - 18;
        let p = POW10[k] as u64;
        let (mut q, r) = div_pow10(n, k);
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

#[inline(always)]
fn round_div_pow10_le18(n: u128, k: usize, mut exp: i64) -> Result<BigNum, NumError> {
    let p = POW10[k] as u64;
    let (mut q, r) = div_pow10_le18(n, k);
    let half = p >> 1;
    if r > half || (r == half && (q & 1) == 1) {
        q += 1;
        if q == SIG_LIMIT {
            q = SIG_MIN;
            exp += 1;
        }
    }
    finish_i64(q, exp)
}

#[inline(always)]
fn mul_nonzero(a: BigNum, b: BigNum) -> Result<BigNum, NumError> {
    let n = a.sig as u128 * b.sig as u128;
    let base_exp = a.exp + b.exp;
    if n >= POW10[35] {
        round_div_pow10_le18(n, 18, base_exp + 1)
    } else {
        round_div_pow10_le18(n, 17, base_exp)
    }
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
        // At 19+ digits of separation `small < 0.1 * ULP(big) < 0.5 * ULP(big)`,
        // so `big` is always the exact rounded result.
        if d >= 19 {
            return Ok(big);
        }
        if d == 0 {
            let sum = big.sig + small.sig;
            if sum < SIG_LIMIT {
                return Ok(BigNum {
                    sig: sum,
                    exp: big.exp,
                });
            }
            let (mut q, r) = (sum / 10, sum % 10);
            if r > 5 || (r == 5 && (q & 1) == 1) {
                q += 1;
            }
            return finish_i64(q, big.exp + 1);
        }
        if d == 18 {
            const HALF_LIMIT: u64 = SIG_LIMIT / 2;
            let mut sig = big.sig;
            let mut exp = big.exp;
            if small.sig > HALF_LIMIT || (small.sig == HALF_LIMIT && (sig & 1) == 1) {
                sig += 1;
                if sig == SIG_LIMIT {
                    sig = SIG_MIN;
                    exp += 1;
                }
            }
            return finish_i64(sig, exp);
        }
        let d = d as usize;
        let p = POW10[d] as u64;
        let (q_s, r_s) = div_pow10_u64(small.sig, d);
        let mut sum = big.sig + q_s;
        if sum < SIG_LIMIT {
            let half = p >> 1;
            let mut exp = big.exp;
            if r_s > half || (r_s == half && (sum & 1) == 1) {
                sum += 1;
                if sum == SIG_LIMIT {
                    sum = SIG_MIN;
                    exp += 1;
                }
            }
            return finish_i64(sum, exp);
        }
        let (mut q18, rem10) = (sum / 10, sum % 10);
        if rem10 > 5 || (rem10 == 5 && (r_s != 0 || (q18 & 1) == 1)) {
            q18 += 1;
        }
        finish_i64(q18, big.exp + 1)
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
    #[inline]
    pub fn checked_mul(self, o: BigNum) -> Result<BigNum, NumError> {
        if self.sig == 0 || o.sig == 0 {
            return Ok(BigNum::ZERO);
        }
        mul_nonzero(self, o)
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
        // Scale so the exact quotient has 18 digits (`[10^17, 10^18)`) and
        // `0 <= r < o.sig`, then round half-even by comparing `2 * r` to `o.sig`.
        let (scale, shift) = if self.sig >= o.sig {
            (POW10[17], 0i64)
        } else {
            (POW10[18], 1i64)
        };
        let num = self.sig as u128 * scale;
        let (mut q18, r) = div_sig_exact(num, self.sig, scale, o.sig);
        let mut exp = self.exp - o.exp - shift;
        let twice_r = r << 1;
        if twice_r > o.sig || (twice_r == o.sig && (q18 & 1) == 1) {
            q18 += 1;
            if q18 == SIG_LIMIT {
                q18 = SIG_MIN;
                exp += 1;
            }
        }
        finish_i64(q18, exp)
    }

    /// `self^n` by right-to-left square-and-multiply, rounding at every step.
    ///
    /// See the crate documentation for the exact step order. `x^0` is
    /// [`BigNum::ONE`] for every `x`.
    pub fn checked_powi(self, mut n: u32) -> Result<BigNum, NumError> {
        if n == 0 || self == BigNum::ONE {
            return Ok(BigNum::ONE);
        }
        if self.sig == 0 {
            return Ok(BigNum::ZERO);
        }
        let mut base = self;
        while n & 1 == 0 {
            base = mul_nonzero(base, base)?;
            if base.sig == 0 {
                return Ok(BigNum::ZERO);
            }
            n >>= 1;
        }
        let mut acc = base;
        loop {
            n >>= 1;
            if n == 0 {
                return Ok(acc);
            }
            base = mul_nonzero(base, base)?;
            if base.sig == 0 {
                return Ok(BigNum::ZERO);
            }
            if n & 1 == 1 {
                acc = mul_nonzero(acc, base)?;
                if acc.sig == 0 {
                    return Ok(BigNum::ZERO);
                }
            }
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

    /// `div_pow10` against exact `u128` division across all `k = 1..=19` and boundaries.
    #[test]
    fn div_pow10_matches_u128_division() {
        let mut state = 0xD1B5_4A32_D192_ED03u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for k in 1..=19 {
            let p = POW10[k];
            let max_n = POW10[18 + k] - 1;
            let boundaries = [
                0,
                1,
                p - 1,
                p,
                p + 1,
                SIG_MIN as u128 * p - 1,
                SIG_MIN as u128 * p,
                SIG_MIN as u128 * p + 1,
                max_n - p,
                max_n - 1,
                max_n,
            ];
            for n in boundaries {
                let (q, r) = div_pow10(n, k);
                assert_eq!((q as u128, r as u128), (n / p, n % p), "k={k} n={n}");
            }
            for _ in 0..4_000 {
                let hi = (next() as u128) << 64 | next() as u128;
                let n = hi % POW10[18 + k];
                let (q, r) = div_pow10(n, k);
                assert_eq!((q as u128, r as u128), (n / p, n % p), "k={k} n={n}");
            }
        }
    }

    /// `div_pow10_u64` against exact `u64` division across all `k = 1..=17`.
    #[test]
    fn div_pow10_u64_matches_exact_division() {
        let mut state = 0x517C_C1B7_2722_0A95u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for (k, &pow) in POW10.iter().enumerate().take(18).skip(1) {
            let p = pow as u64;
            for n in [
                0,
                1,
                p - 1,
                p,
                p + 1,
                SIG_MIN,
                SIG_MIN + p / 2,
                SIG_LIMIT - 1,
            ] {
                assert_eq!(div_pow10_u64(n, k), (n / p, n % p), "k={k} n={n}");
            }
            for _ in 0..4_000 {
                let n = next() % SIG_LIMIT;
                assert_eq!(div_pow10_u64(n, k), (n / p, n % p), "k={k} n={n}");
            }
        }
    }

    /// `div_sig_exact` against exact `u128` division across boundaries and 200k seeded pairs.
    #[test]
    fn div_sig_exact_matches_u128_division() {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let edges = [
            SIG_MIN,
            SIG_MIN + 1,
            SIG_MIN + 2,
            SIG_LIMIT / 2 - 1,
            SIG_LIMIT / 2,
            SIG_LIMIT / 2 + 1,
            SIG_LIMIT - 2,
            SIG_LIMIT - 1,
        ];
        for &a in &edges {
            for &b in &edges {
                let scale = if a >= b { POW10[17] } else { POW10[18] };
                let num = a as u128 * scale;
                let (q, r) = div_sig_exact(num, a, scale, b);
                assert_eq!(
                    (q as u128, r as u128),
                    (num / b as u128, num % b as u128),
                    "edge a={a} b={b}"
                );
            }
        }
        for _ in 0..200_000 {
            let a = SIG_MIN + next() % (SIG_LIMIT - SIG_MIN);
            let b = SIG_MIN + next() % (SIG_LIMIT - SIG_MIN);
            let scale = if a >= b { POW10[17] } else { POW10[18] };
            let num = a as u128 * scale;
            let (q, r) = div_sig_exact(num, a, scale, b);
            assert_eq!(
                (q as u128, r as u128),
                (num / b as u128, num % b as u128),
                "a={a} b={b}"
            );
        }
    }

    /// Fast `u64`-aligned `checked_add` matches reference `u128` `round_pack` for all `d = 0..=20`.
    #[test]
    fn checked_add_u64_matches_u128_reference() {
        let mut state = 0x6A09_E667_F3BC_C908u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let ref_add = |big: BigNum, small: BigNum| -> Result<BigNum, NumError> {
            let d = (big.exp - small.exp) as usize;
            if d > 19 {
                return Ok(big);
            }
            let n = big.sig as u128 * POW10[d] + small.sig as u128;
            round_pack(n, small.exp as i128 - 17, false)
        };
        for d in 0..=20i64 {
            let special_pairs = [
                (SIG_LIMIT - 1, SIG_LIMIT - 1),
                (SIG_LIMIT - 1, SIG_LIMIT / 2),
                (SIG_LIMIT - 2, SIG_LIMIT / 2),
                (SIG_MIN, SIG_MIN),
                (SIG_MIN + 1, SIG_LIMIT / 2),
            ];
            for (bs, ss) in special_pairs {
                let big = BigNum { sig: bs, exp: d };
                let small = BigNum { sig: ss, exp: 0 };
                assert_eq!(
                    big.checked_add(small),
                    ref_add(big, small),
                    "d={d} {bs}+{ss}"
                );
                assert_eq!(
                    small.checked_add(big),
                    ref_add(big, small),
                    "d={d} {ss}+{bs}"
                );
            }
            for _ in 0..2_000 {
                let bs = SIG_MIN + next() % (SIG_LIMIT - SIG_MIN);
                let ss = SIG_MIN + next() % (SIG_LIMIT - SIG_MIN);
                let big = BigNum { sig: bs, exp: d };
                let small = BigNum { sig: ss, exp: 0 };
                assert_eq!(
                    big.checked_add(small),
                    ref_add(big, small),
                    "d={d} {bs}+{ss}"
                );
            }
        }
    }
}
