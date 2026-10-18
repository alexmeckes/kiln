#[path = "../../engine_features/examples/support/perception.rs"]
#[allow(dead_code)]
mod fixture;
use engine_features::*;
#[test]
fn empty_physical_fallback_world_and_catalog_install_perception() {
    for dimension in ["xy", "xyz"] {
        let mut source = fixture::scene();
        let sensor = source
            .entities
            .get_mut(fixture::SENSOR)
            .unwrap()
            .components
            .get_mut(PERCEPTION)
            .unwrap();
        sensor["occlusion"] = serde_json::json!(true);
        sensor["dimension"] = serde_json::json!(dimension);
        let mut run = engine_runtime::Simulation::new(source, 23).unwrap();
        run.step(Default::default()).unwrap();
        assert_eq!(
            inspect_perception(run.engine().world(), fixture::SENSOR)
                .unwrap()
                .selected
                .as_deref(),
            Some(fixture::TARGET)
        );
    }
    assert!(
        engine_runtime::application_catalog().unwrap()["systems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "features.perception")
    );
}
