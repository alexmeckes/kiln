//! I9: bounded, fault-free admission. Seeded garbage yields receipts and never a fault.
mod support;
use engine_core::random::RandomStream;
use engine_platform::state::PlatformState;
use engine_platform::wire::ReceiptCode;
use support::*;

/// The state with the fields garbage may legitimately change blanked.
fn untouched(state: &PlatformState) -> PlatformState {
    let mut state = state.clone();
    state.boundary = 0;
    // Recorded at every boundary, like the boundary count.
    state.facts.clock.last_tick = 0;
    state.receipts = Default::default();
    state
}

#[test]
fn seeded_garbage_yields_receipts_only() {
    let mut engine = engine(fixture_manifest());
    open_session(&mut engine);
    let mut rng = RandomStream::seeded(0x9a7b);
    let mut seen = std::collections::BTreeSet::new();
    for case in 0..10_000 {
        let (message, expected) = garbage(&mut rng, SESSION);
        let before = untouched(platform(&engine));
        let boundary = platform(&engine).boundary;
        engine
            .step(input(vec![message.clone()], &[]))
            .unwrap_or_else(|error| panic!("case {case} faulted: {error}\n{message:?}"));
        let state = platform(&engine);
        assert_eq!(state.boundary, boundary + 1);
        let receipt = state
            .receipts
            .ring
            .last()
            .unwrap_or_else(|| panic!("case {case}: no receipt"));
        assert_eq!(receipt.boundary, boundary + 1, "case {case}: {message:?}");
        assert_eq!(receipt.code, expected, "case {case}: {message:?}");
        assert!(receipt.detail.len() <= 128);
        assert_eq!(
            untouched(state),
            before,
            "case {case} changed state: {message:?}"
        );
        seen.insert(expected);
    }
    assert!(seen.contains(&ReceiptCode::Oversize));
    assert!(seen.contains(&ReceiptCode::Malformed));
    assert!(seen.contains(&ReceiptCode::StaleSession));
}

#[test]
fn mixed_lanes_never_fault() {
    for seed in 100..110 {
        let run = lanes::run(seed, 400);
        assert!(run.errors.is_empty(), "seed {seed}: {:?}", run.errors);
        assert_eq!(run.hashes.len(), 400);
    }
}

#[test]
fn parity_lanes_decode_every_kind_and_every_garbage_case() {
    use engine_platform::wire::{HostKind, decode};
    let mut kinds = std::collections::BTreeSet::new();
    let mut codes = std::collections::BTreeSet::new();
    for seed in lanes::PARITY_SEEDS {
        for frame in lanes::generate(seed, lanes::PARITY_STEPS) {
            for message in &frame.messages {
                match decode(message) {
                    Ok(decoded) => {
                        kinds.insert(decoded.message.kind());
                    }
                    Err(code) => {
                        codes.insert(code);
                    }
                }
            }
        }
    }
    let missing: Vec<_> = HostKind::ALL
        .iter()
        .filter(|kind| !kinds.contains(kind))
        .collect();
    assert!(missing.is_empty(), "lanes never send valid {missing:?}");
    assert!(codes.contains(&ReceiptCode::Oversize) && codes.contains(&ReceiptCode::Malformed));
}
