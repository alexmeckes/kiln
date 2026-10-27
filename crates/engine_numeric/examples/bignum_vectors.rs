//! Native vector runner: `bignum_vectors VECTORS.json` prints the results document.
#[path = "support/vectors.rs"]
mod vectors;

fn main() -> Result<(), String> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: bignum_vectors VECTORS.json")?;
    let bytes = std::fs::read(&path).map_err(|e| format!("{path}: {e}"))?;
    let all = vectors::parse_vectors(&bytes)?;
    print!("{}", vectors::results_document(&all)?);
    Ok(())
}
