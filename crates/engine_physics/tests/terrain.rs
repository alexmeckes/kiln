#[allow(dead_code)]
#[path = "../examples/support/terrain.rs"]
mod fixture;
use engine_physics::*;
#[test]
fn heightfield_collision_continuation_and_zero_time_rebuild() {
    fixture::run().unwrap();
}
#[test]
fn fixed_nonsensor_and_single_source_are_required() {
    let b = fixture::builder();
    for (key, value) in [
        (RIGID_BODY, serde_json::json!(RigidBody::default())),
        (
            COLLIDER,
            serde_json::json!({"shape":"heightfield","sensor":true}),
        ),
        (COLLIDER, serde_json::json!({"shape":"box","sensor":false})),
    ] {
        let mut s = fixture::scene();
        s.entities
            .get_mut(fixture::GROUND)
            .unwrap()
            .components
            .insert(key.into(), value);
        assert!(b.clone().build(s, 1).is_err());
    }
    let mut s = fixture::scene();
    s.entities
        .get_mut(fixture::GROUND)
        .unwrap()
        .components
        .remove(engine_model::TERRAIN);
    assert!(b.build(s, 1).is_err());
}
#[test]
fn terrain_restore_rejects_source_tampering_without_mutating_runtime() {
    let mut e = fixture::builder().build(fixture::scene(), 17).unwrap();
    let before = e.checkpoint().unwrap();
    let mut value = serde_json::to_value(&before).unwrap();
    // Locate the authored component independently of private backend encoding.
    fn tamper(value: &mut serde_json::Value) -> bool {
        match value {
            serde_json::Value::Object(map) => {
                if let Some(source) = map.get_mut(engine_model::TERRAIN) {
                    source["heights"][0] = serde_json::json!(9);
                    return true;
                }
                map.values_mut().any(tamper)
            }
            serde_json::Value::Array(values) => values.iter_mut().any(tamper),
            _ => false,
        }
    }
    assert!(tamper(&mut value));
    let forged = serde_json::from_value(value).unwrap();
    assert!(e.restore(forged).is_err());
    assert_eq!(before, e.checkpoint().unwrap());
}
