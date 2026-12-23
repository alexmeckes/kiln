// Compile the actual generated factory in the SDK test target; no disposable game cache.
#[path = "../../engine_features/examples/support/perception.rs"]
mod fixture;
mod template {
    // Bare Cargo uses the generated factory's explicit local-development identity.
    include!("../templates/game.rs");
}
#[test]
fn generated_factory_runs_perception_in_both_dimensions() {
    for xy in [false, true] {
        fixture::physical_run(template::build().unwrap(), xy).unwrap();
    }
    fixture::physical_run(template::application().unwrap(), false).unwrap();
}
