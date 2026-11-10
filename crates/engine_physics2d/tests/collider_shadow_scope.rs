//! CONT-5: the collider shadow modifier is `World { when_present: collider occluder }`.
//! While an occluder exists it re-derives every row at every step; without one it never
//! runs. Both publish the bytes of the legacy full pass (`PresentationMode::PerTick`).
#[allow(dead_code)]
#[path = "../examples/support/lighting.rs"]
mod fixture;
use engine_core::{Engine, EngineWorld, FullPresentationReason, InputState, PresentationMode};
use engine_physics2d::*;

const SHADOW: &str = "engine.collider_shadow2d@1";

fn step(dirty: &mut Engine, legacy: &mut Engine) {
    assert_eq!(
        dirty.step(InputState::default()),
        legacy.step(InputState::default())
    );
    assert_eq!(
        engine_core::canonical_hash(&dirty.presentation_ref()).unwrap(),
        engine_core::canonical_hash(&legacy.presentation_ref()).unwrap(),
        "tick {}",
        legacy.tick()
    );
}

#[test]
fn collider_shadow_gate_matches_the_legacy_pass() {
    let source = fixture::scene();
    let mut dirty = fixture::builder()
        .unwrap()
        .build(source.clone(), 7)
        .unwrap();
    let mut legacy = fixture::builder().unwrap().build(source, 7).unwrap();
    legacy.set_presentation_mode(PresentationMode::PerTick);
    for _ in 0..20 {
        step(&mut dirty, &mut legacy);
    }
    let receipt = dirty.presentation_receipt();
    assert_eq!(
        receipt.last_full_reason,
        Some(FullPresentationReason::Modifier(SHADOW.into())),
        "the gate holds while the body has an occluder"
    );
    assert!(
        dirty
            .presentation_ref()
            .iter()
            .any(|row| row.light2d_occluder.is_some())
    );

    // Removing the last occluder closes the gate: the shadow output disappears and the
    // modifier no longer forces a full pass.
    let remove = |world: &mut EngineWorld| {
        world
            .remove_component::<ColliderOccluder2d>(fixture::BODY)
            .map(|_| ())
    };
    dirty = dirty.edited_candidate(remove).unwrap();
    legacy = legacy.edited_candidate(remove).unwrap();
    for _ in 0..3 {
        step(&mut dirty, &mut legacy);
    }
    let passes = dirty.presentation_receipt().full_passes;
    for _ in 0..20 {
        step(&mut dirty, &mut legacy);
    }
    let receipt = dirty.presentation_receipt();
    assert_eq!(receipt.full_passes, passes, "no pass without an occluder");
    assert_ne!(
        receipt.last_full_reason,
        Some(FullPresentationReason::Modifier(SHADOW.into()))
    );
    assert!(
        dirty
            .presentation_ref()
            .iter()
            .all(|row| row.light2d_occluder.is_none())
    );
}
