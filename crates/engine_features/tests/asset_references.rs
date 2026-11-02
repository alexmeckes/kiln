use engine_core::EngineBuilder;
use engine_features::{
    AUDIO_MIXER, AUDIO_SOURCE, AudioMixer, FeaturesPlugin, LEVEL_MAP, PARTICLE_EMITTER,
    validate_audio_mixer,
};
use engine_model::AssetKind;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
}

#[test]
fn feature_declarations_resolve_authored_audio_tiles_and_optional_particle_texture() {
    let builder = builder();
    let registry = builder.model_registry();
    let asset = "a".repeat(64);
    for (component, value, field, kind, declarations) in [
        (
            engine_model::gpu_particles::GPU_PARTICLE_EMITTER,
            json!({"texture":{"asset":asset},"playing":false}),
            "/texture/asset",
            AssetKind::Texture,
            1,
        ),
        (
            AUDIO_SOURCE,
            json!({"asset":asset,"autoplay":false}),
            "/asset",
            AssetKind::Audio,
            1,
        ),
        (
            LEVEL_MAP,
            json!({"tileset":{"texture":asset}}),
            "/tileset/texture",
            AssetKind::Texture,
            1,
        ),
        (
            PARTICLE_EMITTER,
            json!({"texture":{"asset":asset},"autoplay":false}),
            "/texture/asset",
            AssetKind::Texture,
            3,
        ),
        (
            PARTICLE_EMITTER,
            json!({"mesh":asset,"autoplay":false}),
            "/mesh",
            AssetKind::Mesh,
            3,
        ),
        (
            PARTICLE_EMITTER,
            json!({"trail":{"texture":asset},"autoplay":false}),
            "/trail/texture",
            AssetKind::Texture,
            3,
        ),
    ] {
        let references = registry
            .component_asset_references(component, &value)
            .unwrap();
        assert_eq!(references.len(), 1);
        assert_eq!(references[0].component, component);
        assert_eq!(references[0].field, field);
        assert_eq!(references[0].asset_id, asset);
        assert_eq!(references[0].kind, kind);
        assert_eq!(
            builder.catalog()["components"][component]["asset_references"]
                .as_array()
                .unwrap()
                .len(),
            declarations
        );
    }
    for value in [json!({}), json!({"texture":null})] {
        assert!(
            registry
                .component_asset_references(PARTICLE_EMITTER, &value)
                .unwrap()
                .is_empty()
        );
    }
    assert!(
        registry
            .component_asset_references(PARTICLE_EMITTER, &json!({"texture":{}}))
            .is_err()
    );
}

#[test]
fn dormant_mixer_variants_remain_dependencies_without_starting_playback() {
    let builder = builder();
    let first = "a".repeat(64);
    let second = "b".repeat(64);
    let source = json!({
        "buses":{"master":{"mute":true}},
        "cues":{
            "dormant":{"bus":"master","variants":[
                {"asset":first,"duration_ticks":60},
                {"asset":second,"duration_ticks":60}
            ]},
            "unused":{"bus":"master","variants":[
                {"asset":first,"duration_ticks":30}
            ]}
        }
    });
    let mixer: AudioMixer = serde_json::from_value(source.clone()).unwrap();
    validate_audio_mixer(&mixer).unwrap();
    assert!(mixer.music.is_none());
    let references = builder
        .model_registry()
        .component_asset_references(AUDIO_MIXER, &source)
        .unwrap();
    assert!(references.iter().all(|item| item.kind == AssetKind::Audio));
    let found = references
        .into_iter()
        .map(|item| (item.field, item.asset_id))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(
        found,
        BTreeMap::from([
            ("/cues/dormant/variants/0/asset".into(), first.clone()),
            ("/cues/dormant/variants/1/asset".into(), second),
            ("/cues/unused/variants/0/asset".into(), first),
        ])
    );
}

#[test]
fn mixer_reference_traversal_enforces_authored_cue_and_variant_bounds() {
    let builder = builder();
    let registry = builder.model_registry();
    let variant = json!({"asset":"a".repeat(64)});
    let maximum = json!({"cues":{"cue":{"variants":vec![variant.clone();16]}}});
    assert_eq!(
        registry
            .component_asset_references(AUDIO_MIXER, &maximum)
            .unwrap()
            .len(),
        16
    );
    let too_many_variants = json!({"cues":{"cue":{"variants":vec![variant.clone();17]}}});
    assert!(
        registry
            .component_asset_references(AUDIO_MIXER, &too_many_variants)
            .is_err()
    );
    let cues = (0..129)
        .map(|index| (format!("cue_{index}"), json!({"variants":[variant]})))
        .collect::<serde_json::Map<String, Value>>();
    assert!(
        registry
            .component_asset_references(AUDIO_MIXER, &json!({"cues":cues}))
            .is_err()
    );
}
