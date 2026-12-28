use engine_core::{
    AlphaMode, EngineBuilder, EngineWorld, InputState, Material, SystemDescriptor, SystemFn,
    TickContext, Transform,
};
use engine_model::{
    EntityDef, MaterialOutline, MaterialShading, MaterialTextureTransforms, Scene, ToonShading,
};
use serde_json::json;
use std::collections::BTreeMap;

fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "85000000-0000-4000-8000-000000000001".into(),
        label: "Material and light contracts".into(),
        entities: BTreeMap::new(),
    }
}
fn entity(value: serde_json::Value) -> EntityDef {
    EntityDef {
        label: "Fixture".into(),
        parent: None,
        components: serde_json::from_value(value).unwrap(),
    }
}

#[test]
fn legacy_material_serialization_stays_exact_and_extended_channels_restore() {
    let legacy = json!({"color":[1,1,1],"roughness":0.5,"metallic":0});
    let material: Material = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&material).unwrap(),
        json!({"color":[1.0,1.0,1.0],"roughness":0.5,"metallic":0.0})
    );
    assert!(material.features().is_none());
    let material = json!({"color":[1,1,1],"roughness":0.5,"metallic":0,
        "normal_texture":"a".repeat(64),"metallic_roughness_texture":"b".repeat(64),
        "emissive_texture":"c".repeat(64),"emissive":[2,0,1],"normal_scale":0.7,
        "opacity":0.4,"alpha_mode":"blend","double_sided":true,"shading":"unlit"});
    let mut authored = scene();
    let id = "85000000-0000-4000-8000-000000000002";
    authored.entities.insert(id.into(),entity(json!({"engine.transform3d@1":Transform::default(),"engine.material@1":material,
        "engine.light@1":{"kind":"spot","color":[1,0.5,0.2],"intensity":80,"range":12,"inner_cone":0.2,"outer_cone":0.6}})));
    let mut engine = EngineBuilder::new().build(authored, 17).unwrap();
    let presentation = engine.presentation();
    assert_eq!(
        presentation[0].material_features.as_ref().unwrap().shading,
        engine_model::MaterialShading::Unlit
    );
    assert_eq!(
        presentation[0].material_features.as_ref().unwrap().emissive,
        [2., 0., 1.]
    );
    assert_eq!(presentation[0].light.as_ref().unwrap().range, 12.);
    let checkpoint = engine.checkpoint().unwrap();
    engine.advance(3, InputState::default()).unwrap();
    engine.restore(checkpoint).unwrap();
    assert_eq!(engine.presentation(), presentation);
}

#[test]
fn shading_is_explicit_bounded_and_default_preserves_legacy_bytes() {
    let registry = engine_model::builtin_registry();
    let legacy = json!({"color":[0.1,0.2,0.3],"roughness":0.5,"metallic":0});
    let plain: Material = serde_json::from_value(legacy.clone()).unwrap();
    let mut explicit = legacy.clone();
    explicit["shading"] = json!("pbr");
    let lit: Material = serde_json::from_value(explicit.clone()).unwrap();
    assert_eq!(plain, lit);
    assert_eq!(
        serde_json::to_vec(&plain).unwrap(),
        serde_json::to_vec(&lit).unwrap()
    );
    assert!(lit.features().is_none());
    explicit["shading"] = json!("unlit");
    assert!(
        registry
            .validate_component("engine.material@1", &explicit)
            .is_empty()
    );
    let unlit: Material = serde_json::from_value(explicit.clone()).unwrap();
    assert_eq!(
        unlit.features().unwrap().shading,
        engine_model::MaterialShading::Unlit
    );
    for value in [
        json!("unknown"),
        json!(null),
        json!(true),
        json!(1),
        json!({}),
    ] {
        explicit["shading"] = value;
        let errors = registry.validate_component("engine.material@1", &explicit);
        assert!(errors.iter().any(|error| error.path.ends_with("/shading")));
        assert!(serde_json::from_value::<Material>(explicit.clone()).is_err());
    }
}

#[test]
fn schemas_reject_bad_channels_unknown_fields_and_light_overflow() {
    let registry = engine_model::builtin_registry();
    let base = json!({"color":[1,1,1],"roughness":0.5,"metallic":0});
    for (field, value) in [
        ("roughness", json!(1.00000001)),
        ("opacity", json!(-0.1)),
        ("normal_scale", json!(17)),
        ("normal_texture", json!("not-a-hash")),
        ("emissive", json!([101, 0, 0])),
        ("alpha_mode", json!("unknown")),
        ("typo", json!(true)),
    ] {
        let mut changed = base.clone();
        changed[field] = value;
        assert!(
            !registry
                .validate_component("engine.material@1", &changed)
                .is_empty(),
            "Accepted {field}"
        );
    }
    let mut authored = scene();
    for i in 2..19 {
        authored.entities.insert(format!("85000000-0000-4000-8000-{i:012}"),entity(json!({"engine.transform3d@1":Transform::default(),"engine.light@1":{"kind":"point","color":[1,1,1],"intensity":20,"range":4}})));
    }
    assert!(
        authored
            .validate_with_registry(&registry)
            .iter()
            .any(|d| d.code == "light_capacity")
    );
    authored
        .entities
        .values_mut()
        .next()
        .unwrap()
        .components
        .get_mut("engine.light@1")
        .unwrap()["enabled"] = json!(false);
    assert!(authored.validate_with_registry(&registry).is_empty());
    let light = json!({"kind":"spot","color":[1,1,1],"intensity":20,"range":4,"inner_cone":0.8,"outer_cone":0.3});
    assert!(
        !registry
            .validate_component("engine.light@1", &light)
            .is_empty()
    );
}

#[test]
fn outline_style_projects_and_restores_without_changing_default_material_bytes() {
    let source = json!({"color":[1,1,1],"roughness":0.5,"metallic":0});
    let plain: Material = serde_json::from_value(source.clone()).unwrap();
    let mut disabled = source.clone();
    disabled["outline"] = serde_json::Value::Null;
    let disabled: Material = serde_json::from_value(disabled).unwrap();
    assert_eq!(
        serde_json::to_vec(&plain).unwrap(),
        serde_json::to_vec(&disabled).unwrap()
    );
    assert!(plain.features().is_none());
    let mut styled = source;
    styled["outline"] = json!({"color":[0.25,0.5,0.75],"width":3});
    // A blended material retains its authored style even though it cannot be
    // an outline source. Render eligibility never deletes checkpoint data.
    styled["alpha_mode"] = json!("blend");
    let material: Material = serde_json::from_value(styled.clone()).unwrap();
    assert_eq!(material.features().unwrap().outline, material.outline);
    let mut authored = scene();
    authored.entities.insert(
        "85000000-0000-4000-8000-000000000021".into(),
        entity(json!({"engine.transform3d@1":Transform::default(),"engine.material@1":styled})),
    );
    let mut engine = EngineBuilder::new().build(authored, 21).unwrap();
    let presentation = engine.presentation();
    assert_eq!(
        presentation[0].material_features.as_ref().unwrap().outline,
        Some(engine_model::MaterialOutline {
            color: [0.25, 0.5, 0.75],
            width: 3,
            ..Default::default()
        })
    );
    let checkpoint = engine.checkpoint().unwrap();
    engine.advance(5, InputState::default()).unwrap();
    engine.restore(checkpoint).unwrap();
    assert_eq!(engine.presentation(), presentation);
}

const HASHED: &str = "85000000-0000-4000-8000-000000000002";

/// A non-default value for every field. No `..`, so a new field must be added here.
fn edited_material() -> Material {
    let mut texture_transforms = MaterialTextureTransforms::default();
    texture_transforms.color.offset = [0.25, 0.5];
    Material {
        shading: MaterialShading::Unlit,
        toon: Some(ToonShading {
            thresholds: vec![0.0, 0.5],
            bands: Some(vec![[0.1; 3], [0.9; 3]]),
            palette: None,
            row: 0,
            row_offset: 0,
            light_scale: 1.0,
            ambient_scale: 1.0,
            texture_mode: Default::default(),
            parts: Default::default(),
            glint: None,
            dither: Default::default(),
        }),
        outline: Some(MaterialOutline::default()),
        color_texture: Some("a".repeat(64)),
        color: [0.5, 0.25, 0.125],
        roughness: 0.75,
        metallic: 0.25,
        opacity: 0.5,
        alpha_mode: AlphaMode::Blend,
        alpha_cutoff: 0.25,
        normal_texture: Some("b".repeat(64)),
        normal_scale: 0.5,
        metallic_roughness_texture: Some("c".repeat(64)),
        emissive: [1.0, 0.0, 0.5],
        emissive_texture: Some("d".repeat(64)),
        double_sided: true,
        use_vertex_color: false,
        occlusion_texture: Some("e".repeat(64)),
        occlusion_strength: 0.5,
        clearcoat: 0.5,
        clearcoat_roughness: 0.5,
        sheen: 0.5,
        sheen_roughness: 0.5,
        rim: 0.5,
        translucency: 0.5,
        transmission: 0.5,
        ior: 1.25,
        uv_scroll: [0.5, -0.25],
        texture_transforms,
    }
}

/// One system per field, each changing only that field. The destructure has no
/// `..`, so a new `Material` field does not compile until it is listed.
macro_rules! field_edits {
    ($($field:ident),* $(,)?) => {{
        let Material { $($field: _),* } = edited_material();
        [$((stringify!($field), {
            let edit: SystemFn = |world: &mut EngineWorld, _: &TickContext| {
                world.get_mut::<Material>(HASHED).ok_or("missing material")?.$field =
                    edited_material().$field;
                Ok(())
            };
            edit
        })),*]
    }};
}

/// (state_hash, fast_state_hash, snapshot state_hash) after one tick.
fn hashes_after(edit: SystemFn) -> (String, [u8; 32], String) {
    let mut authored = scene();
    authored.entities.insert(
        HASHED.into(),
        entity(json!({
            "engine.transform3d@1": Transform::default(),
            "engine.material@1": {"color":[1,1,1],"roughness":0.5,"metallic":0}
        })),
    );
    let mut builder = EngineBuilder::new();
    builder
        .add_system(SystemDescriptor::new("edit"), edit)
        .unwrap();
    let mut engine = builder.build(authored, 17).unwrap();
    engine.advance(1, InputState::default()).unwrap();
    (
        engine.state_hash().unwrap(),
        engine.fast_state_hash().unwrap(),
        engine.snapshot().unwrap().state_hash,
    )
}

#[test]
fn every_material_field_changed_at_runtime_reaches_the_state_hashes() {
    let unedited = hashes_after(|_, _| Ok(()));
    assert_eq!(unedited.0, unedited.2);
    let edits = field_edits!(
        shading,
        toon,
        outline,
        color_texture,
        color,
        roughness,
        metallic,
        opacity,
        alpha_mode,
        alpha_cutoff,
        normal_texture,
        normal_scale,
        metallic_roughness_texture,
        emissive,
        emissive_texture,
        double_sided,
        use_vertex_color,
        occlusion_texture,
        occlusion_strength,
        clearcoat,
        clearcoat_roughness,
        sheen,
        sheen_roughness,
        rim,
        translucency,
        transmission,
        ior,
        uv_scroll,
        texture_transforms,
    );
    for (field, edit) in edits {
        let (state, fast, snapshot) = hashes_after(edit);
        assert_eq!(state, snapshot, "{field}: state_hash differs from snapshot");
        assert_ne!(state, unedited.0, "{field}: state_hash ignores the edit");
        assert_ne!(
            fast, unedited.1,
            "{field}: fast_state_hash ignores the edit"
        );
    }
}
