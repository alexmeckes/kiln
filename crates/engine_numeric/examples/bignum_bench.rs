//! Native bench: median-of-5 nanoseconds per operation, printed as JSON.
//!
//! Targets (docs/big-numbers.md, brief): add and mul <= 60 ns, div <= 150 ns,
//! powi (n = 37) and pow_f64 <= 300 ns, on a release build.
#[path = "support/bench.rs"]
mod bench;

use std::hint::black_box;
use std::time::Instant;

const PASSES: u32 = 1_000;
const TRIALS: usize = 5;

fn main() {
    let mut fields = Vec::new();
    for (index, name) in bench::OPS.iter().enumerate() {
        let op = index as u32;
        let operands = bench::prepare(op);
        black_box(bench::run(op, &operands, 5)); // warm up
        let mut trials: Vec<f64> = (0..TRIALS)
            .map(|_| {
                let start = Instant::now();
                black_box(bench::run(op, black_box(&operands), PASSES));
                start.elapsed().as_secs_f64() * 1e9 / (PASSES as f64 * bench::PAIRS as f64)
            })
            .collect();
        trials.sort_by(f64::total_cmp);
        fields.push(format!("\"{name}\": {:.1}", trials[TRIALS / 2]));
    }
    println!("{{{}}}", fields.join(", "));
}
