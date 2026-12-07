use engine_core::EngineBuilder;
use engine_model::Scene;
use std::path::Path;

pub fn load(builder: &EngineBuilder, name: &str) -> Scene {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../scenes/{name}.scene.json"));
    let source = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    Scene::from_json_with_registry(&source, builder.model_registry())
        .unwrap_or_else(|errors| panic!("{}: {errors:?}", path.display()))
}
