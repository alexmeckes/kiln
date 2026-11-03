//! Native half of the admission parity check: prints the parity document to stdout.
//! `verify_admission.mjs` compares it byte for byte with the raw-Wasm build's.
//!
//! Usage: `admission_parity [steps]` (default 600 steps per seeded lane).
#[path = "support/lanes.rs"]
mod lanes;

fn main() {
    let steps = std::env::args()
        .nth(1)
        .and_then(|arg| arg.parse().ok())
        .unwrap_or(lanes::PARITY_STEPS);
    println!("{}", lanes::document(steps));
}
