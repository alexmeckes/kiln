//! Focused regressions found while reviewing character/platform query ordering.
#[allow(dead_code)]
#[path = "../examples/support/fixture.rs"]
mod fixture;
#[allow(dead_code)]
#[path = "../examples/support/platforms.rs"]
mod platforms;
use engine_core::InputState;
use engine_physics2d::*;
use platforms::*;
use serde_json::json;

#[test]
fn first_descending_tick_at_apex_can_land_on_a_thin_skin_one_way_surface() {
    let mut source = scene(false);
    let components = &mut source.entities.get_mut(PLAYER).unwrap().components;
    components.get_mut("engine.transform3d@1").unwrap()["translation"] = json!([0., 4.101, 2.]);
    components.get_mut(CHARACTER_CONTROLLER2D).unwrap()["skin_width"] = json!(0.001);
    components.get_mut(CHARACTER_MOTOR2D).unwrap()["vertical_velocity"] = json!(0.1);
    let mut run = builder().unwrap().build(source, 17).unwrap();
    // Gravity turns a small positive incoming velocity into descent this tick.
    // Filtering by the incoming velocity would miss the surface, then classify
    // the capsule as below its top on every subsequent tick.
    run.step(InputState::default()).unwrap();
    assert_eq!(motor(&run).support.as_deref(), Some(UPPER));
    run.advance(10, InputState::default()).unwrap();
    assert_eq!(motor(&run).support.as_deref(), Some(UPPER));
    assert!(position(&run, PLAYER)[1] >= 4.1);
}

#[test]
fn carry_blocking_never_pushes_the_character_through_a_ceiling() {
    const CEILING: &str = "c2d00000-0000-4000-8000-000000000080";
    for one_way in [false, true] {
        for speed in [1.5, 100.] {
            let mut source = scene(true);
            source
                .entities
                .get_mut(PLAYER)
                .unwrap()
                .components
                .get_mut("engine.transform3d@1")
                .unwrap()["translation"] = json!([0., 4.12, 2.]);
            source
                .entities
                .get_mut(UPPER)
                .unwrap()
                .components
                .get_mut(CHARACTER_PLATFORM2D)
                .unwrap()["one_way"] = json!(one_way);
            source.entities.insert(
                CEILING.into(),
                fixture::entity(
                    [0., 5.45, 0.],
                    [8., 0.25, 1.],
                    BodyKind2d::Fixed,
                    ColliderShape2d::Box,
                ),
            );
            // The bare physics fixture leaves authored velocity unchanged.
            source
                .entities
                .get_mut(UPPER)
                .unwrap()
                .components
                .get_mut(RIGID_BODY2D)
                .unwrap()["velocity"] = json!([0., speed]);
            let mut run = fixture::builder().unwrap().build(source, 17).unwrap();
            for tick in 0..20 {
                run.step(InputState::default()).unwrap();
                let top = position(&run, PLAYER)[1] + 0.9;
                assert!(
                    top <= 5.325 + 0.001,
                    "ceiling penetrated: one_way={one_way}, speed={speed}, tick={tick}, top={top}, motor={:?}",
                    motor(&run)
                );
            }
        }
    }
}
