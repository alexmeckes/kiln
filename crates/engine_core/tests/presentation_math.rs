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
