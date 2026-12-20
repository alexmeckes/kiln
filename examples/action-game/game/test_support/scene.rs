use engine_core::EngineBuilder;
use engine_model::Scene;
use std::path::Path;

pub fn load(builder: &EngineBuilder, name: &str) -> Scene {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = manifest_dir.join(format!("../scenes/{name}.scene.json"));
    let source = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let mut scene = Scene::from_json_with_registry(&source, builder.model_registry())
        .unwrap_or_else(|errors| panic!("{}: {errors:?}", path.display()));
    engine_features::rig::hydrate_scene_rig_clips(&mut scene, |id| {
        std::fs::read(manifest_dir.join(format!("../assets/{id}.rig")))
    })
    .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let diagnostics = scene.validate_with_registry(builder.model_registry());
    assert!(
        diagnostics.is_empty(),
        "{}: hydrated scene failed validation: {diagnostics:?}",
        path.display()
    );
    scene
}
