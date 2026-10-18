//! These are transport bits, not approximate geometric comparisons. The same
//! fixture runs in native CI; complete native/Wasm physics snapshots cover the
//! runtime path that originally exposed an x86 SIMD reduction difference.
use engine_core::{EngineBuilder, Transform};
use engine_model::{EntityDef, Scene};
use std::collections::BTreeMap;

#[test]
fn physics_rotation_decomposition_has_platform_independent_presentation_bits() {
    // Physics Workshop, seed17, tick60, Domino4. Preserve the input f32 bits so
    // this test isolates matrix/decomposition arithmetic from decimal parsing.
    let transform = Transform {
        rotation: [0x3925790b, 0xba344948, 0xbd1e1808, 0x3f7fcf27].map(f32::from_bits),
        scale: [0x3e800000, 0x4019999a, 0x3f4ccccd].map(f32::from_bits),
        translation: [0xc0678056, 0x3f9a1abe, 0x409ff39f].map(f32::from_bits),
    };
    let id = "1706d03a-bd09-5f85-801e-1c65b8e0789e";
    let scene = Scene {
        schema_version: 1,
        id: "80000000-0000-4000-8000-000000000001".into(),
        label: "Presentation arithmetic regression".into(),
        entities: BTreeMap::from([(
            id.into(),
            EntityDef {
                label: "Domino4".into(),
                parent: None,
                components: BTreeMap::from([(
                    "engine.transform3d@1".into(),
                    serde_json::to_value(&transform).unwrap(),
                )]),
            },
        )]),
    };
    let engine = EngineBuilder::new().build(scene, 17).unwrap();
    let presentation = engine.presentation();
    let entity = &presentation[0];
    assert_eq!(
        entity.translation.map(f32::to_bits),
        transform.translation.map(f32::to_bits)
    );
    assert_eq!(
        entity.scale.map(f32::to_bits),
        [0x3e800000, 0x4019999a, 0x3f4ccccc]
    );
    assert_eq!(
        entity.rotation.map(f32::to_bits),
        [0x3925790c, 0xba34494a, 0xbd1e1809, 0x3f7fcf27]
    );
    let expected_matrix = [
        0x3e7f3cad, 0xbc9df9fa, 0x39b28e20, 0, 0x3e3d921a, 0x40192471, 0x3a67d203, 0, 0xba91661b,
        0xb95c064a, 0x3f4cccbf, 0, 0xc0678056, 0x3f9a1abe, 0x409ff39f, 0x3f800000,
    ];
    assert_eq!(
        entity
            .world_matrix
            .unwrap()
            .into_iter()
            .flatten()
            .map(f32::to_bits)
            .collect::<Vec<_>>(),
        expected_matrix
    );
    // Inspection decomposition is derived; it must not write adjusted values
    // back into authoritative local transforms or checkpoints.
    assert_eq!(engine.world().get::<Transform>(id), Some(&transform));
}

#[test]
fn presentation_and_skin_preserve_left_to_right_hierarchy_arithmetic() {
    let mut entities = BTreeMap::new();
    let ids: Vec<_> = (1..65)
        .map(|index| format!("91000000-0000-4000-8000-{index:012}"))
        .collect();
    for (index, id) in ids.iter().enumerate() {
        let transform = Transform {
            translation: [index as f32 * 0.071, -0.31, 0.0023],
            rotation: glam::Quat::from_euler(glam::EulerRot::XYZ, 0.073, 0.139, -0.111).to_array(),
            scale: [1.031, 0.979, 1.017],
        };
        let mut components = BTreeMap::new();
        // Transform-less anchors must not insert an extra identity multiply.
        if index % 9 != 4 {
            components.insert(
                "engine.transform3d@1".into(),
                serde_json::to_value(transform).unwrap(),
            );
        }
        entities.insert(
            id.clone(),
            EntityDef {
                label: format!("Node {index}"),
                parent: index.checked_sub(1).map(|parent| ids[parent].clone()),
                components,
            },
        );
    }
    let joints = ids
        .iter()
        .enumerate()
        .filter(|(index, _)| index % 9 != 4)
        .map(|(_, id)| id.clone())
        .collect::<Vec<_>>();
    let mesh = entities.get_mut(&ids[0]).unwrap();
    mesh.components.insert(
        "engine.mesh@1".into(),
        serde_json::json!({"asset":"a".repeat(64),"node_index":0}),
    );
    mesh.components.insert(
        "engine.skin@1".into(),
        serde_json::json!({"skin_index":0,"joints":joints}),
    );
    let scene = Scene {
        schema_version: 1,
        id: "91000000-0000-4000-8000-000000000000".into(),
        label: "Deep hierarchy with shear".into(),
        entities,
    };
    let engine = EngineBuilder::new().build(scene, 17).unwrap();
    for entity in engine.presentation_ref() {
        let matrix = engine.world().world_matrix(&entity.id).unwrap();
        let transform = engine.world().world_transform(&entity.id).unwrap();
        assert_eq!(
            entity
                .world_matrix
                .unwrap()
                .map(|column| column.map(f32::to_bits)),
            matrix
                .to_cols_array_2d()
                .map(|column| column.map(f32::to_bits))
        );
        assert_eq!(
            entity.translation.map(f32::to_bits),
            transform.translation.map(f32::to_bits)
        );
        assert_eq!(
            entity.rotation.map(f32::to_bits),
            transform.rotation.map(f32::to_bits)
        );
        assert_eq!(
            entity.scale.map(f32::to_bits),
            transform.scale.map(f32::to_bits)
        );
    }
    let skin = engine.presentation_ref()[0].skin.as_ref().unwrap();
    for (joint, matrix) in joints.iter().zip(&skin.joint_world_matrices) {
        assert_eq!(
            matrix.map(|column| column.map(f32::to_bits)),
            engine
                .world()
                .world_matrix(joint)
                .unwrap()
                .to_cols_array_2d()
                .map(|column| column.map(f32::to_bits))
        );
    }
}

#[test]
fn repeated_projection_observes_edits_and_preserves_nonfinite_errors() {
    use engine_core::SystemDescriptor;
    const ROOT: &str = "92000000-0000-4000-8000-000000000001";
    const CHILD: &str = "92000000-0000-4000-8000-000000000002";
    let scene = Scene {
        schema_version: 1,
        id: "92000000-0000-4000-8000-000000000000".into(),
        label: "Projection edits".into(),
        entities: [(ROOT, None), (CHILD, Some(ROOT))]
            .into_iter()
            .map(|(id, parent)| {
                (
                    id.into(),
                    EntityDef {
                        label: id.into(),
                        parent: parent.map(str::to_owned),
                        components: BTreeMap::from([(
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        )]),
                    },
                )
            })
            .collect(),
    };
    let mut builder = EngineBuilder::new();
    builder
        .add_startup_system(
            SystemDescriptor::new("test.projection_edits"),
            |world, _| {
                assert_eq!(world.presentation()?[1].translation, [0.; 3]);
                world.get_mut::<Transform>(ROOT).unwrap().translation[0] = 4.;
                world.get_mut::<Transform>(CHILD).unwrap().translation[0] = 2.;
                assert_eq!(world.presentation()?[1].translation, [6., 0., 0.]);
                world.remove_component::<Transform>(CHILD)?;
                assert_eq!(world.presentation()?[1].translation, [4., 0., 0.]);
                world.insert(
                    CHILD,
                    Transform {
                        translation: [5., 0., 0.],
                        ..Default::default()
                    },
                )?;
                assert_eq!(world.presentation()?[1].translation, [9., 0., 0.]);
                world.set_parent(CHILD, None)?;
                assert_eq!(world.presentation()?[1].translation, [5., 0., 0.]);
                assert_eq!(
                    world.world_matrix("missing").unwrap_err(),
                    "Unknown parent entity"
                );
                world.get_mut::<Transform>(CHILD).unwrap().translation[0] = f32::NAN;
                assert_eq!(
                    world.presentation().unwrap_err(),
                    format!("Entity {CHILD} has a non-finite world matrix")
                );
                world.get_mut::<Transform>(CHILD).unwrap().translation[0] = 5.;
                world.get_mut::<Transform>(CHILD).unwrap().scale = [0.; 3];
                assert_eq!(
                    world.presentation().unwrap_err(),
                    format!("Entity {CHILD} has a non-finite world transform")
                );
                world.get_mut::<Transform>(CHILD).unwrap().scale = [1.; 3];
                assert_eq!(world.presentation()?[1].translation, [5., 0., 0.]);
                Ok(())
            },
        )
        .unwrap();
    builder.build(scene, 0).unwrap();
}
