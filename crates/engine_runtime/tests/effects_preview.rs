#[path = "../examples/support/combined_effects.rs"]
mod fixture;
#[test]
fn combined_effects_collide_sequence_and_restore_exactly() {
    assert!(
        fixture::run(fixture::scene(&"a".repeat(64), &"b".repeat(64), 128)).unwrap()["passed"]
            .as_bool()
            .unwrap()
    );
}
#[test]
fn preview_rejects_game_components_and_bounds_before_sampling() {
    let scene = fixture::scene(&"a".repeat(64), &"b".repeat(64), 128);
    assert!(engine_runtime::effects_preview(scene.clone(), 601, 1).is_err());
    let mut game = scene;
    game.entities
        .values_mut()
        .next()
        .unwrap()
        .components
        .insert("game.rules@1".into(), serde_json::json!({}));
    assert!(
        engine_runtime::effects_preview(game, 0, 1)
            .err()
            .unwrap()
            .contains("engine-only")
    );
}
