//! Public-operation diagnostic; no game crate or independent Cargo target.
use engine_cli::project::Project;
use serde_json::{Value, json};
use std::fs;
const OWNER: &str = "ee110000-0000-4000-8000-000000000001";
fn apply(project: &Project, observed: &Value, operations: Value, id: &str) {
    project.apply("scene.json",serde_json::from_value(json!({"protocol_version":"1.0","request_id":id,"method":"project.apply","params":{"documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},"validation_catalog":observed["validation_catalog"],"operations":operations}})).unwrap()).unwrap();
}
fn main() {
    let root = std::path::PathBuf::from(std::env::args().nth(1).expect("fresh evidence directory"));
    fs::create_dir(&root).unwrap();
    let project = Project::open(&root).unwrap();
    project.create_scene("scene.json", "empty").unwrap();
    let pixels = include_bytes!("../../../test-assets/particles/atlas.png");
    let asset = project.import_asset(pixels).unwrap();
    fs::write(root.join("texture.png"), pixels).unwrap();
    let observed = project.inspect("scene.json").unwrap();
    apply(
        &project,
        &observed,
        json!([{"op":"entity.create","document_id":observed["document_id"],"entity_id":OWNER,"entity":{"label":"Generated sprite chain","parent":null,"components":{"engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},"engine.sprite@1":{"texture":asset["asset_id"],"size":[1,3],"tint":[1,0.1,0.1,1]}}}}]),
        "sprite",
    );
    let observed = project.inspect("scene.json").unwrap();
    let prepared=project.sprites(serde_json::from_value(json!({"action":"auto_rig","scene":"scene.json","request":{"entity":OWNER,"options":{"cells":[8,8],"joints":4,"axis":[0,1]},"document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"]}})).unwrap()).unwrap();
    apply(&project, &observed, prepared["operations"].clone(), "rig");
    let observed = project.inspect("scene.json").unwrap();
    let mut scene: Value =
        serde_json::from_slice(&fs::read(root.join("scene.json")).unwrap()).unwrap();
    scene["entities"][OWNER]["components"]["engine.rig@1"] = json!({"autoplay":"bend","clips":{"bend":{"duration_ticks":60,"looped":true,"tracks":[{"joint":"bone_1","property":"rotation","keys":[{"tick":0,"value":[0,0,0,1]},{"tick":30,"value":[0,0,0.70710677,0.70710677]},{"tick":60,"value":[0,0,0,1]}]}]}}});
    apply(
        &project,
        &observed,
        json!([{"op":"scene.replace","document_id":observed["document_id"],"value":scene}]),
        "motion",
    );
    let mut simulation =
        engine_runtime::Simulation::new(serde_json::from_value(scene.clone()).unwrap(), 51)
            .unwrap();
    for _ in 0..17 {
        simulation.step(Default::default()).unwrap();
    }
    let save = simulation.try_checkpoint().unwrap();
    for _ in 0..28 {
        simulation.step(Default::default()).unwrap();
    }
    let expected = simulation.try_snapshot().unwrap();
    simulation.restore(save).unwrap();
    for _ in 0..28 {
        simulation.step(Default::default()).unwrap();
    }
    assert_eq!(expected, simulation.try_snapshot().unwrap());
    fs::write(root.join("fixture.json"),serde_json::to_vec_pretty(&json!({"owner":OWNER,"scene":scene,"preparation":prepared,"native_json":serde_json::to_string(&simulation.engine().snapshot().unwrap()).unwrap(),"saved_continuation":true})).unwrap()).unwrap();
    println!(
        "{}",
        json!({"passed":true,"fixture":root.join("fixture.json")})
    );
}
