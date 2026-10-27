//! Every oracle vector against its expectation, natively. The same runner code
//! runs in the `bignum_vectors` and `bignum_vectors_wasm` examples; the
//! authoritative error ratios come from `examples/verify_bignum.mjs`.
#[path = "../examples/support/vectors.rs"]
mod vectors;

#[test]
fn every_oracle_vector_matches() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../test-assets/bignum/vectors.json"
    );
    let all = vectors::parse_vectors(&std::fs::read(path).expect("vectors file")).expect("vectors");
    assert!(all.len() >= 20_000, "only {} vectors", all.len());
    let mut failures = Vec::new();
    for (index, vector) in all.iter().enumerate() {
        let outcome = vectors::result_for(vector).and_then(|result| {
            let ratio = vectors::check(vector, &result)?;
            if ratio <= 1.0 {
                Ok(())
            } else {
                Err(format!("error ratio {ratio} for result {result:?}"))
            }
        });
        if let Err(message) = outcome {
            failures.push(format!("vector {index} ({}): {message}", vector.op));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} vectors failed, first: {:?}",
        failures.len(),
        all.len(),
        &failures[..failures.len().min(5)]
    );
}
