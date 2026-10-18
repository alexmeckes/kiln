#[allow(dead_code)]
#[path = "../examples/support/carrier_motion.rs"]
mod fixture;
#[test]
fn rotating_and_fast_carriers_sweep_and_restore() {
    fixture::run().unwrap();
}
#[test]
fn rotating_one_way_and_excessive_tip_speed_reject() {
    for invalid in ["one_way", "speed"] {
        let mut source = fixture::scene("rotate");
        let c = &mut source
            .entities
            .get_mut(fixture::PLATFORM)
            .unwrap()
            .components;
        if invalid == "one_way" {
            c.get_mut(engine_physics2d::CHARACTER_PLATFORM2D).unwrap()["one_way"] =
                serde_json::json!(true);
        } else {
            c.get_mut(engine_physics2d::RIGID_BODY2D).unwrap()["angular_velocity"] =
                serde_json::json!(40);
        }
        assert!(fixture::builder().unwrap().build(source, 19).is_err());
    }
}
