//! Shared bench kernels, included by `bignum_bench` (native) and
//! `bignum_vectors_wasm` (the `bench` export) so both time identical work.
//!
//! Each op runs over 1,000 seeded operand pairs per pass. Operand exponents are
//! kept within [-9, 9] so every add takes the aligned (slow) path.
#![allow(dead_code)]

use engine_numeric::BigNum;
use std::hint::black_box;

/// Operand pairs per pass.
pub const PAIRS: usize = 1_000;
/// The `powi` exponent the design's "pow ≤ 300 ns" target is applied to.
pub const POWI_N: u32 = 37;
/// Bench op ids, in the order the JSON keys are printed.
pub const OPS: [&str; 5] = [
    "checked_add",
    "checked_mul",
    "checked_div",
    "checked_powi",
    "pow_f64",
];

struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn operand(rng: &mut XorShift, exp_span: u64) -> BigNum {
    let sig = 100_000_000_000_000_000 + rng.below(900_000_000_000_000_000);
    let exp = rng.below(2 * exp_span + 1) as i64 - exp_span as i64;
    BigNum::parse_lenient(&format!("{sig}e{}", exp - 17)).unwrap_or(BigNum::ONE)
}

/// Operands for one op: pairs of BigNums, plus an `f64` per pair for `pow_f64`.
pub struct Operands {
    pairs: Vec<(BigNum, BigNum)>,
    powers: Vec<f64>,
}

pub fn prepare(op: u32) -> Operands {
    let mut rng = XorShift(0x9E37_79B9_7F4A_7C15 ^ u64::from(op));
    // powi and pow_f64 bases stay near one so the result stays in range.
    let span = if op >= 3 { 1 } else { 9 };
    let pairs = (0..PAIRS)
        .map(|_| (operand(&mut rng, span), operand(&mut rng, span)))
        .collect();
    let powers = (0..PAIRS)
        .map(|_| rng.below(6_000) as f64 / 1_000.0 - 3.0)
        .collect();
    Operands { pairs, powers }
}

fn fold(acc: u64, r: Result<BigNum, engine_numeric::NumError>) -> u64 {
    let word = match black_box(r) {
        Ok(v) => v.sig() ^ v.exp() as u64,
        Err(_) => 1,
    };
    acc.wrapping_mul(31).wrapping_add(word)
}

/// Run `passes` passes of op `op` and return a checksum of the results.
pub fn run(op: u32, operands: &Operands, passes: u32) -> u64 {
    let mut acc = 0u64;
    for _ in 0..passes {
        for (index, &(a, b)) in operands.pairs.iter().enumerate() {
            let (a, b) = (black_box(a), black_box(b));
            acc = match op {
                0 => fold(acc, a.checked_add(b)),
                1 => fold(acc, a.checked_mul(b)),
                2 => fold(acc, a.checked_div(b)),
                3 => fold(acc, a.checked_powi(black_box(POWI_N))),
                _ => fold(acc, a.pow_f64(black_box(operands.powers[index]))),
            };
        }
    }
    acc
}

/// Prepare and run in one call (the Wasm export).
pub fn bench(op: u32, passes: u32) -> u64 {
    run(op, &prepare(op), passes)
}
