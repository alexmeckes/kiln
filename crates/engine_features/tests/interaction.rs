#[path = "../examples/support/interaction.rs"]
mod fixture;
use engine_features::{
    HoldInteraction, HoldInteractionConfig, HoldOutcome, InterruptedProgress,
    within_interaction_radius,
};
use serde_json::json;

#[test]
fn complete_plugin_preserves_pause_hud_effects_and_json_save_continuation() {
    fixture::acceptance().unwrap();
}

#[test]
fn interruption_policies_are_explicit_and_completion_requires_reset() {
    for on_release in [InterruptedProgress::Retain, InterruptedProgress::Reset] {
        for on_ineligible in [InterruptedProgress::Retain, InterruptedProgress::Reset] {
            let mut hold = HoldInteraction::new(HoldInteractionConfig {
                duration_ticks: 3,
                on_release,
                on_ineligible,
            })
            .unwrap();
            assert_eq!(hold.step(true, true).unwrap(), HoldOutcome::Charging);
            assert_eq!(hold.step(true, false).unwrap(), HoldOutcome::Waiting);
            assert_eq!(
                hold.progress_ticks(),
                u32::from(on_release == InterruptedProgress::Retain)
            );
            hold.reset().unwrap();
            hold.step(true, true).unwrap();
            // Ineligibility takes precedence when release happens simultaneously.
            assert_eq!(hold.step(false, false).unwrap(), HoldOutcome::Ineligible);
            assert_eq!(
                hold.progress_ticks(),
                u32::from(on_ineligible == InterruptedProgress::Retain)
            );
            hold.reset().unwrap();
            assert_eq!(hold.progress_percent().unwrap(), 0);
            hold.step(true, true).unwrap();
            hold.step(true, true).unwrap();
            assert_eq!(hold.progress_percent().unwrap(), 66);
            assert_eq!(hold.step(true, true).unwrap(), HoldOutcome::Completed);
            assert_eq!(hold.progress_percent().unwrap(), 100);
            assert_eq!(
                hold.step(false, false).unwrap(),
                HoldOutcome::AlreadyCompleted
            );
            let saved = serde_json::to_string(&hold).unwrap();
            let mut restored: HoldInteraction = serde_json::from_str(&saved).unwrap();
            assert_eq!(
                restored.step(true, true).unwrap(),
                HoldOutcome::AlreadyCompleted
            );
            restored.reset().unwrap();
            assert_eq!(restored.step(true, true).unwrap(), HoldOutcome::Charging);
        }
    }
}

#[test]
fn radius_is_inclusive_finite_and_does_not_overflow_for_finite_positions() {
    assert!(within_interaction_radius([0.; 3], [3., 4., 0.], 5.).unwrap());
    assert!(!within_interaction_radius([0.; 3], [3., 4., 0.], 4.99).unwrap());
    assert!(!within_interaction_radius([-f32::MAX, 0., 0.], [f32::MAX, 0., 0.], f32::MAX).unwrap());
    for radius in [0., -1., f32::NAN, f32::INFINITY] {
        assert!(within_interaction_radius([0.; 3], [0.; 3], radius).is_err());
    }
    assert!(within_interaction_radius([f32::NAN, 0., 0.], [0.; 3], 1.).is_err());
    assert!(within_interaction_radius([0.; 3], [0., f32::INFINITY, 0.], 1.).is_err());
}

#[test]
fn malformed_state_cannot_be_advanced_or_repaired_by_reset() {
    for value in [
        json!({"config":{"duration_ticks":0,"on_release":"retain","on_ineligible":"reset"},"progress_ticks":0}),
        json!({"config":{"duration_ticks":216001,"on_release":"retain","on_ineligible":"reset"},"progress_ticks":0}),
        json!({"config":{"duration_ticks":3,"on_release":"retain","on_ineligible":"reset"},"progress_ticks":4}),
    ] {
        let mut hold: HoldInteraction = serde_json::from_value(value.clone()).unwrap();
        assert!(hold.validate().is_err());
        assert!(hold.step(true, true).is_err());
        assert!(hold.reset().is_err());
        assert!(hold.progress_percent().is_err());
        assert_eq!(serde_json::to_value(hold).unwrap(), value);
    }
    let mut value =
        serde_json::to_value(HoldInteraction::new(HoldInteractionConfig::nearby(3)).unwrap())
            .unwrap();
    value["completed"] = json!(true);
    assert!(serde_json::from_value::<HoldInteraction>(value).is_err());
}

#[test]
fn owning_resource_validator_rejects_inconsistent_effects_and_policy() {
    let engine = fixture::builder()
        .unwrap()
        .build(fixture::scene(), 73)
        .unwrap();
    for replacement in [
        json!({"config":{"duration_ticks":0,"on_release":"retain","on_ineligible":"reset"},"progress_ticks":0}),
        json!({"config":{"duration_ticks":30,"on_release":"retain","on_ineligible":"reset"},"progress_ticks":31}),
        json!({"config":{"duration_ticks":30,"on_release":"reset","on_ineligible":"reset"},"progress_ticks":0}),
        json!({"config":{"duration_ticks":30,"on_release":"retain","on_ineligible":"reset"},"progress_ticks":30}),
    ] {
        let mut save = serde_json::to_value(engine.checkpoint().unwrap()).unwrap();
        // The checkpoint's typed resource admission must reject both malformed
        // helper state and plausible helper state with inconsistent game effects.
        save["resources"][fixture::RESOURCE]["interaction"] = replacement;
        let mut checkpoint: engine_core::Checkpoint = serde_json::from_value(save).unwrap();
        // Reseal only in this corruption test to reach semantic admission rather
        // than stopping at transport-integrity validation.
        checkpoint.checksum = engine_core::canonical_hash(&(
            checkpoint.format,
            &checkpoint.engine,
            &checkpoint.catalog_hash,
            &checkpoint.scene_revision,
            checkpoint.tick,
            checkpoint.seed,
            &checkpoint.scene,
            &checkpoint.resources,
            &checkpoint.events,
        ))
        .unwrap();
        let error = engine
            .restored_candidate(checkpoint)
            .err()
            .expect("Invalid resource admitted");
        assert!(
            error.contains("Hold duration")
                || error.contains("Hold progress")
                || error.contains("Interaction policy"),
            "Unexpected rejection: {error}"
        );
    }
}
