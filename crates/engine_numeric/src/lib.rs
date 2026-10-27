//! `engine_numeric`: a deterministic, non-negative decimal big number.
//!
//! [`BigNum`] stores `sig × 10^(exp − 17)` with an 18-digit decimal significand
//! `sig ∈ [10^17, 10^18)` and an `i64` exponent (`|exp| ≤ 9_007_199_254_740_991`),
//! or zero as `(0, 0)`. Basic arithmetic rounds to nearest with ties to even
//! through one rounding routine; powers compose rounded operations, the canonical text has exactly one spelling per
//! value, and the transcendentals use only the pinned `libm` and integer
//! arithmetic, so native and Wasm builds agree bit for bit. The design is frozen
//! in `docs/big-numbers.md`; this crate is a leaf (only `serde` and `libm`) and
//! contains no game rules.
//!
//! ```
//! use engine_numeric::{BigNum, Notation};
//!
//! let balance = BigNum::parse_lenient("1.5e12").unwrap();
//! let income = BigNum::from_u64(2_500);
//! let total = balance.checked_add(income).unwrap();
//! assert_eq!(total.to_canonical(), "1500000002500");
//! assert_eq!(total.display(Notation::Suffix, 3), "1.5T");
//! assert_eq!(BigNum::MAX.checked_add(BigNum::ONE), Ok(BigNum::MAX));
//! assert!(BigNum::MAX.checked_mul(BigNum::from_u64(2)).is_err());
//! ```
//!
//! # Brief decisions
//!
//! The design leaves these points open. They were fixed by the PS-N1 brief and
//! are listed here so the PS gate can confirm or reverse them. The Python
//! oracle (`scripts/bignum-oracle.py`) simulates each of them independently.
//!
//! * **`powi` step order.** Right to left: `acc = ONE; base = x; loop { if n & 1
//!   == 1 { acc = acc × base } n >>= 1; if n == 0 { break } base = base × base }`,
//!   each `×` the rounded [`BigNum::checked_mul`]. An `Overflow` at any step is
//!   the result and a flush to zero propagates. `x^0 = ONE` for every `x`,
//!   `ZERO^0` included. Rounding errors can grow with the exponent: provided
//!   intermediate results remain nonzero and in range, the relative error is
//!   bounded by `(n-1)*u / (1-(n-1)*u)`, `u = 5e-18`, for `n >= 1`.
//!   Squaring amplifies prior errors; there is no logarithmic ULP bound.
//! * **`round`** rounds to the nearest integer with ties to even, like every
//!   other rounding in the type. **`to_u64_checked`** truncates (`floor`) and
//!   returns `None` above `u64::MAX`.
//! * **Transcendental evaluation order**, with `m = (sig as f64) / 1e17`:
//!   `log10(x) = (exp as f64) + libm::log10(m)` except for values in
//!   `[0.5, 10)` (see "Reversed by the gate" below);
//!   `ln(x) = libm::log(m) + (exp as f64) * LN_10`;
//!   `exp10(y)`: `Invalid` unless `y` is finite, `k = floor(y)`, `f = y − k`,
//!   `r = from_f64(libm::exp10(f))?`, then the exponent of `r` plus `k`
//!   (range-checked); `pow_f64(x, p)`: `Invalid` unless `p` is finite, `x = 0`
//!   gives `ZERO` for `p > 0`, `ONE` for `p == 0` and `DivideByZero` for `p < 0`,
//!   otherwise `exp10(p × log10(x))`, where a product that overflows `f64`
//!   follows the range rule (`Overflow` when positive, `ZERO` when negative);
//!   `root(x, n)`: `Invalid` for `n == 0`, `x` for `n == 1`, `ZERO` for
//!   `x = 0`, otherwise `exp10(log10(x) / n)`.
//! * **`from_f64`** formats with `{:e}` (Rust's shortest round-trip form, at
//!   most 17 digits) and parses that text exactly; `-0.0` gives `ZERO`;
//!   subnormals are accepted; NaN, infinities and negatives are `Invalid`.
//!   When the exact value lies exactly halfway between the two neighbours of
//!   the shortest length, `{:e}` takes the upper one (Python's `repr` takes the
//!   even one): `f64::from_bits(0x42ec0e0bdf4d8014)` is `246773234428928.625` and
//!   gives `2.4677323442892863e14` (EI-030; the oracle models this rule).
//! * **`parse_lenient`**: at most 64 characters matching
//!   `^[0-9]+(\.[0-9]+)?([eE][+-]?[0-9]+)?$`; more than 18 significant digits
//!   round half-even (19 digits plus a sticky flag); exponents saturate; a
//!   nonzero value above the range is `Overflow`, below it flushes to `ZERO`.
//! * **Accuracy bounds (EI-029).** `log10`, `ln`, `exp10` and `root` stay within
//!   the design's relative `1e-15 · max(1, |log10 result|)` (`root`'s worst
//!   measured case is 0.57 of it). [`BigNum::pow_f64`] is held to `K = 1.5` times
//!   that, `1.5e-15 · max(1, |log10 result|)`. With `y = p · log10 x`, its
//!   relative error is about `ln 10 · |y| · (ε_L + 2^-53) + ε_E`: `y − floor(y)`
//!   and `from_f64` are exact, `ε_L` is the relative error of `log10 x`
//!   (about `1.1e-16`, up to about `2.6e-16` just below 0.5, where `exp` and
//!   `log10(m)` cancel: `log10(m)` ≈ 0.699 is about 2.3 times the result), `2^-53`
//!   is the rounding of the product, and `ε_E` is `libm::exp10`'s error on
//!   [0, 1). Measured worst cases are 1.15 times the design bound on the
//!   committed vectors and 1.29 times on a 500,000-case stress run, both just
//!   below 0.5, so 1.5 leaves margin; removing the excess would need an
//!   extended-precision `log10`. The oracle holds `pow_f64` to `K` on a
//!   committed sample of five base regions and on that stress run
//!   (`scripts/bignum-oracle.py --stress`).
//! * **Schema pattern**: `^(0|[1-9][0-9]{0,17}|[1-9](\.[0-9]{0,16}[1-9])?e(0|-?[1-9][0-9]{0,15}))$`,
//!   `maxLength` 40 (the longest canonical string is 37 characters). The pattern
//!   admits a few strings that are not canonical (`"1e3"`); deserialization
//!   rejects those by re-formatting.
//! * **Display** never rounds up and keeps `max(digits, integer digits)`
//!   significant digits with trailing zeros stripped; see [`BigNum::display`].
//!   Suffixes follow the mantissa with no space (`"1.5K"`, `"12.3e45"`).
//!
//! # Corrections to the brief
//!
//! * **`div` scale.** The brief writes `q = sig_a × 10^18 / sig_b`. When
//!   `sig_a < sig_b` that quotient has only 18 digits and no guard digit, so
//!   a sticky flag cannot decide the rounding. The implementation scales by
//!   `10^18` when `sig_a ≥ sig_b` and by `10^19` otherwise, so the quotient
//!   always has exactly 19 digits (18 kept, one guard) plus the remainder as
//!   the sticky flag, and is then correctly rounded.
//!
//! # Reversed by the gate
//!
//! * **`pow_f64` accuracy near one: `log1p` path.** Rounding `m = sig / 1e17`
//!   to an `f64` leaves `log10(x)` with an absolute error of about `5e-17`
//!   however close `x` is to one, and `pow_f64` multiplies that error by `|p|`,
//!   so the brief's order missed the design's `1e-15 × max(1, |log10 result|)`
//!   for the usual growth bases (`1.07^n`, `1.001^n`). The builder had widened
//!   the oracle tolerance; the gate reversed that. For values in `[0.5, 10)`
//!   (`exp` 0, or `exp` -1 with `sig ≥ 5 × 10^17`), `log10` now takes
//!   `t = value − 1` from the exact integer offset (`(sig − 10^17) / 1e17`, or
//!   `−(10^18 − sig) / 1e18`) and returns `libm::log1p(t) × LOG10_E`; `pow_f64`
//!   and `root` use it. Values in `[0.1, 0.5)` keep `exp + log10(m)`: there the
//!   two roundings of `t` are amplified by `1 / x` in `log1p` and cost more
//!   than they save (a second gate round found `pow_f64` over the bound for
//!   bases near 0.1). The formula changes at 0.5, 1 and 10, so `log10` is not
//!   guaranteed monotone there. The oracle holds `pow_f64` to the same
//!   tolerance as every other BigNum-valued operation, with bases either side
//!   of one and of 0.5 and in `[0.1, 0.5)`.
//! * **`pow_f64` product overflow.** `p × log10(x)` overflowing `f64` is not
//!   `Invalid`: it is a result outside the range, so `+inf` gives `Overflow`
//!   and `-inf` gives `ZERO`, like a finite product beyond `MAX_EXP`.
//!
//! No `std::ops` impls exist: every call states its overflow behaviour.

#![forbid(unsafe_code)]

mod arith;
mod convert;
mod display;
mod text;
mod transcend;

use core::cmp::Ordering;

pub use display::Notation;

/// Why an operation produced no value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NumError {
    /// The result is above [`BigNum::MAX`].
    Overflow,
    /// Division by zero (also `0` raised to a negative power).
    DivideByZero,
    /// The input is not a number this type can hold (NaN, negative, malformed text).
    Invalid,
}

impl core::fmt::Display for NumError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            NumError::Overflow => "big number overflow",
            NumError::DivideByZero => "big number division by zero",
            NumError::Invalid => "invalid big number",
        })
    }
}

impl std::error::Error for NumError {}

/// A non-negative decimal number with an 18-digit significand and an `i64` exponent.
///
/// The value is `sig × 10^(exp − 17)` with `sig ∈ [10^17, 10^18)`, or zero as
/// `(0, 0)`. The fields are private: every constructor normalizes, so equal
/// values have equal representations and `Eq`, `Hash` and the canonical text
/// agree with numeric equality.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct BigNum {
    sig: u64,
    exp: i64,
}

impl BigNum {
    /// Zero.
    pub const ZERO: BigNum = BigNum { sig: 0, exp: 0 };
    /// One.
    pub const ONE: BigNum = BigNum {
        sig: arith::SIG_MIN,
        exp: 0,
    };
    /// The largest value, `(10^18 − 1) × 10^(MAX_EXP − 17)`.
    pub const MAX: BigNum = BigNum {
        sig: arith::SIG_LIMIT - 1,
        exp: BigNum::MAX_EXP,
    };
    /// The largest exponent; also the bound on `−exp` (smaller values flush to zero).
    pub const MAX_EXP: i64 = 9_007_199_254_740_991;
    /// The JSON Schema of the canonical text form (catalog `numeric_types`).
    pub const JSON_SCHEMA: &'static str = r#"{"type":"string","maxLength":40,"pattern":"^(0|[1-9][0-9]{0,17}|[1-9](\\.[0-9]{0,16}[1-9])?e(0|-?[1-9][0-9]{0,15}))$","x-engine-type":"engine.bignum@1"}"#;

    /// The 18-digit significand (`0` for zero, otherwise in `[10^17, 10^18)`).
    pub fn sig(self) -> u64 {
        self.sig
    }

    /// The decimal exponent of the leading digit (`0` for zero).
    pub fn exp(self) -> i64 {
        self.exp
    }

    /// Whether the value is zero.
    pub fn is_zero(self) -> bool {
        self.sig == 0
    }
}

impl Ord for BigNum {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.sig == 0, other.sig == 0) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => self
                .exp
                .cmp(&other.exp)
                .then_with(|| self.sig.cmp(&other.sig)),
        }
    }
}

impl PartialOrd for BigNum {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
