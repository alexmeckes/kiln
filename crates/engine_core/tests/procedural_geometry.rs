use engine_core::{EngineBuilder, PROCEDURAL_MESH, ProceduralMesh, ProceduralVertex, Transform};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;
const ID: &str = "dd000000-0000-4000-8000-000000000001";
fn triangle() -> ProceduralMesh {
    ProceduralMesh {
        vertices: [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]]
            .into_iter()
            .map(|position| ProceduralVertex {
                position,
                normal: [0., 0., 1.],
                uv: [position[0], position[1]],
            })
            .collect(),
        indices: vec![0, 1, 2],
    }
}
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "dd000000-0000-4000-8000-000000000000".into(),
        label: "Procedural triangle".into(),
        entities: BTreeMap::from([(
            ID.into(),
            EntityDef {
                label: "Triangle".into(),
                parent: None,
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(Transform::default())),
                    (PROCEDURAL_MESH.into(), json!(triangle())),
                ]),
            },
        )]),
    }
}
#[test]
fn complete_replacement_is_atomic_and_content_identity_changes() {
    let mut source = triangle();
    let before = source.clone();
    assert!(
        source
            .replace(source.vertices.clone(), vec![0, 1, 3])
            .is_err()
    );
    assert_eq!(source, before);
    let mut vertices = source.vertices.clone();
    vertices[1].position[0] = 2.;
    source.replace(vertices, vec![0, 1, 2]).unwrap();
    assert_ne!(
        source.content_hash().unwrap(),
        before.content_hash().unwrap()
    );
    assert_eq!(source.bounds(), ([0.; 3], [2., 1., 0.]));
}
#[test]
fn rejects_invalid_normals_nonfinite_and_degenerate_triangles() {
    let mut mesh = triangle();
    mesh.vertices[0].normal = [0.; 3];
    assert!(mesh.validate().is_err());
    let mut mesh = triangle();
    mesh.vertices[0].uv[0] = f32::INFINITY;
    assert!(mesh.validate().is_err());
    let mut mesh = triangle();
    mesh.indices = vec![0, 0, 2];
    assert!(mesh.validate().is_err());
}
#[test]
fn runtime_update_projects_and_checkpoint_restore_replays_geometry() {
    let mut engine = EngineBuilder::new().build(scene(), 42).unwrap();
    let checkpoint = engine.checkpoint().unwrap();
    let before = engine.snapshot().unwrap();
    engine = engine
        .edited_candidate(|world| {
            let mut replacement = triangle();
            replacement.vertices[1].position[0] = 2.;
            world.insert(ID, replacement)
        })
        .unwrap();
    assert_eq!(
        engine.presentation()[0]
            .procedural_mesh
            .as_ref()
            .unwrap()
            .vertices[1]
            .position[0],
        2.
    );
    engine.restore(checkpoint).unwrap();
    assert_eq!(engine.snapshot().unwrap(), before);
    assert_eq!(
        engine.presentation()[0].procedural_mesh.as_deref(),
        Some(&triangle())
    );
}
#[test]
fn rejects_competing_geometry_and_bad_restore_without_mutation() {
    let mut competing = scene();
    competing.entities.get_mut(ID).unwrap().components.insert(
        "engine.shape@1".into(),
        json!({"kind":"box","color":[1.,1.,1.]}),
    );
    assert!(EngineBuilder::new().build(competing, 0).is_err());
    let mut engine = EngineBuilder::new().build(scene(), 0).unwrap();
    let before = engine.snapshot().unwrap();
    let mut checkpoint = engine.checkpoint().unwrap();
    // Corrupt the serialized component; admission must reject before publication.
    checkpoint
        .scene
        .entities
        .get_mut(ID)
        .unwrap()
        .components
        .get_mut(PROCEDURAL_MESH)
        .unwrap()["indices"] = json!([0, 1, 999]);
    assert!(engine.restore(checkpoint).is_err());
    assert_eq!(engine.snapshot().unwrap(), before);
}

#[test]
fn rejects_aggregate_owner_overflow_and_invalid_runtime_candidate() {
    let mut oversized = scene();
    let prototype = oversized.entities[ID].clone();
    for n in 2..=129 {
        oversized.entities.insert(
            format!("dd000000-0000-4000-8000-{n:012}"),
            prototype.clone(),
        );
    }
    assert!(EngineBuilder::new().build(oversized, 0).is_err());
    let engine = EngineBuilder::new().build(scene(), 0).unwrap();
    let before = engine.snapshot().unwrap();
    assert!(
        engine
            .edited_candidate(|world| {
                let mut invalid = triangle();
                invalid.indices[2] = 500;
                world.insert(ID, invalid)
            })
            .is_err()
    );
    assert_eq!(engine.snapshot().unwrap(), before);
}
