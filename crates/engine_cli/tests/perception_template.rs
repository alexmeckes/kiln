// Compile the actual generated factory in the SDK test target; no disposable game cache.
#[path = "../../engine_features/examples/support/perception.rs"]
#[allow(dead_code)]
mod fixture;
#[allow(dead_code)]
mod template {
    // The real project compiler supplies this identity; the SDK fixture pins its own.
    macro_rules! env {
        ("ENGINE_PROJECT_BUILD_ID") => {
            "perception-template-fixture"
        };
    }
    include!("../templates/game.rs");
}
#[test]
fn generated_factory_runs_perception_in_both_dimensions() {
    for xy in [false, true] {
        fixture::physical_run(template::build().unwrap(), xy).unwrap();
    }
}
