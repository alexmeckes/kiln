use engine_core::{
    AssetKind, AssetPathSegment as Path, AssetReferenceDeclaration as Declaration, Component,
    EngineBuilder,
};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

const COMPONENT: &str = "demo.assets@1";
#[derive(Component, Clone, Serialize, Deserialize)]
struct Assets {
    texture: String,
    other: String,
}

fn builder(kind: AssetKind, path: Path) -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder
        .register_component::<Assets>(
            COMPONENT,
            json!({"fields":{"texture":{"type":"string"},"other":{"type":"string"}}}),
            |_| Ok(()),
        )
        .unwrap();
    builder
        .register_component_asset_references(COMPONENT, vec![Declaration::new(kind, [path])])
        .unwrap();
    builder
}

fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "10000000-0000-4000-8000-000000000001".into(),
        label: "References".into(),
        entities: BTreeMap::from([(
            "10000000-0000-4000-8000-000000000002".into(),
            EntityDef {
                label: "Custom assets".into(),
                parent: None,
                components: BTreeMap::from([(
                    COMPONENT.into(),
                    json!({"texture":"a".repeat(64),"other":"b".repeat(64)}),
                )]),
            },
        )]),
    }
}

#[test]
fn preview_preserves_typed_reference_contract_and_runtime_does_not_read_blobs() {
    let builder = builder(AssetKind::Texture, Path::field("texture"));
    let original = builder.catalog();
    let preview = builder.for_preview();
    assert_eq!(preview.catalog()["components"], original["components"]);
    assert_eq!(
        preview.catalog()["asset_reference_limits"],
        engine_core::asset_reference_limits()
    );
    let engine = preview.build(scene(), 7).unwrap();
    assert!(engine.checkpoint().is_ok());
}

#[test]
fn declaration_kind_selector_and_optionality_change_checkpoint_identity() {
    let engine = builder(AssetKind::Texture, Path::field("texture"))
        .build(scene(), 7)
        .unwrap();
    let checkpoint = engine.checkpoint().unwrap();
    for changed in [
        builder(AssetKind::Mesh, Path::field("texture")),
        builder(AssetKind::Texture, Path::field("other")),
        builder(AssetKind::Texture, Path::optional_field("texture")),
    ] {
        let candidate = changed.build(scene(), 7).unwrap();
        assert_ne!(candidate.catalog_hash(), engine.catalog_hash());
        assert!(candidate.restored_candidate(checkpoint.clone()).is_err());
    }
    assert!(
        builder(AssetKind::Texture, Path::field("texture"))
            .restore_checkpoint(scene(), checkpoint)
            .is_ok()
    );
}

#[test]
fn typed_component_validator_cannot_bypass_declared_asset_shape() {
    let mut scene = scene();
    scene
        .entities
        .values_mut()
        .next()
        .unwrap()
        .components
        .get_mut(COMPONENT)
        .unwrap()["texture"] = json!("invalid");
    let error = match builder(AssetKind::Texture, Path::field("texture")).build(scene, 7) {
        Ok(_) => panic!("malformed declared reference admitted"),
        Err(error) => error,
    };
    assert!(error.contains("invalid_asset_id"), "{error}");
}
