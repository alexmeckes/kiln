#[path = "../examples/support/audio_mixer.rs"]
mod demo;
use engine_core::{EngineBuilder, InputState, Transform};
use engine_features::*;
use engine_model::EntityDef;
use serde_json::json;

#[test]
fn focused_audio_owns_only_audio_and_composes_with_ui_input_tweens() {
    let mut b = EngineBuilder::new();
    b.add_plugin(AudioPlugin).unwrap();
    let catalog = b.catalog();
    assert_eq!(catalog["systems"].as_array().unwrap().len(), 2);
    for missing in [
        UI,
        INPUT_MAP,
        SEQUENCE,
        RIG,
        ANIMATION,
        PARTICLE_EMITTER,
        NAVIGATION_MESH,
    ] {
        assert!(!b.model_registry().contains(missing), "{missing}");
    }
    b.add_plugin(UiPlugin)
        .unwrap()
        .add_plugin(InputPlugin)
        .unwrap()
        .add_plugin(PropertyTargetsPlugin)
        .unwrap()
        .add_plugin(TweenPlugin)
        .unwrap();
    let mut e = b.build(demo::scene(), 41).unwrap();
    e.advance(3, InputState::default()).unwrap();
    assert_eq!(
        e.world().get::<AudioMixerState>(demo::MIXER).unwrap().clock,
        3
    );
    let full = demo::builder().unwrap().build(demo::scene(), 41).unwrap();
    assert!(e.restored_candidate(full.checkpoint().unwrap()).is_err());
}

#[test]
fn types_only_and_duplicate_installation_have_explicit_boundaries() {
    let mut b = EngineBuilder::new();
    b.add_plugin(AudioTypesPlugin).unwrap();
    let before = b.catalog();
    assert!(before["systems"].as_array().unwrap().is_empty());
    assert!(
        b.clone()
            .build(demo::scene(), 41)
            .unwrap()
            .world()
            .get::<AudioMixerState>(demo::MIXER)
            .is_none()
    );
    assert!(b.add_plugin(AudioPlugin).is_err());
    assert!(b.add_plugin(AudioTypesPlugin).is_err());
    assert!(b.add_plugin(FeaturesPlugin).is_err());
    assert_eq!(before, b.catalog());
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin).unwrap();
    let before = b.catalog();
    assert!(b.add_plugin(AudioPlugin).is_err());
    assert!(b.add_plugin(AudioTypesPlugin).is_err());
    assert_eq!(before, b.catalog());
}

#[test]
fn source_bounds_and_spatial_dependencies_match_full_bundle() {
    for focused in [false, true] {
        let b = demo::builder_with_audio(focused).unwrap();
        let mut s = demo::scene();
        let def = EntityDef {
            label: "Source".into(),
            parent: None,
            components: [(
                AUDIO_SOURCE.into(),
                json!({"asset":"a".repeat(64),"spatial":true}),
            )]
            .into(),
        };
        s.entities
            .insert("a0d30000-0000-4000-8000-000000000000".into(), def.clone());
        assert!(
            b.clone()
                .build(s, 41)
                .err()
                .unwrap()
                .contains("Spatial audio requires a transform")
        );
        let mut s = demo::scene();
        let mut def = def;
        def.components.get_mut(AUDIO_SOURCE).unwrap()["spatial"] = json!(false);
        for n in 0..128 {
            s.entities
                .insert(format!("a0d30000-0000-4000-8000-{n:012}"), def.clone());
        }
        b.clone().build(s.clone(), 41).unwrap();
        s.entities
            .insert("a0d30000-0000-4000-8000-000000000128".into(), def);
        assert!(b.build(s, 41).is_err());
    }
}

#[test]
fn dormant_cues_and_legacy_sources_keep_asset_declarations() {
    let full = demo::builder().unwrap();
    let focused = demo::builder_with_audio(true).unwrap();
    for (component, value) in [
        (AUDIO_SOURCE, json!({"asset":"a".repeat(64)})),
        (AUDIO_MIXER, serde_json::to_value(demo::source()).unwrap()),
    ] {
        let a = full
            .model_registry()
            .component_asset_references(component, &value)
            .unwrap();
        let b = focused
            .model_registry()
            .component_asset_references(component, &value)
            .unwrap();
        assert!(!a.is_empty());
        assert_eq!(a, b);
        assert_eq!(
            full.catalog()["components"][component],
            focused.catalog()["components"][component]
        );
    }
}

#[test]
fn physics_occlusion_requires_explicit_listener_and_matching_query_provider() {
    let mut b = demo::builder_with_audio(true).unwrap();
    let mut s = demo::scene();
    s.entities
        .get_mut(demo::MIXER)
        .unwrap()
        .components
        .get_mut(AUDIO_MIXER)
        .unwrap()["cues"]["spatial"]["spatial"]["physics"] =
        json!({"dimension":"xy","gain":0.5,"low_pass_hz":1000});
    assert!(b.clone().build(s.clone(), 41).is_err());
    s.entities.insert(
        "a0d30000-0000-4000-8000-000000000001".into(),
        EntityDef {
            label: "Listener".into(),
            parent: None,
            components: [
                (AUDIO_LISTENER.into(), json!({})),
                ("engine.transform3d@1".into(), json!(Transform::default())),
            ]
            .into(),
        },
    );
    let error = b.clone().build(s.clone(), 41).err().unwrap();
    assert!(
        error.contains("matching dimensional physics plugin"),
        "{error}"
    );
    // A declared read-only provider is sufficient; audio never enables a solver.
    b.register_extension(
        "test.audio.xy@1",
        json!({"scope":"empty fixture"}),
        AudioPhysics2dQuery {
            sample: |_, _| Ok(None),
            scope: "empty fixture",
        },
    )
    .unwrap();
    let mut e = b.build(s, 41).unwrap();
    e.step(demo::input("spatial")).unwrap();
    assert!(
        extract_audio_mix(e.world())
            .unwrap()
            .unwrap()
            .voices
            .iter()
            .any(|v| v.physics_scope.as_deref() == Some("empty fixture"))
    );
}

#[test]
fn invalid_audio_commands_and_forged_restore_do_not_publish() {
    let mut e = demo::builder_with_audio(true)
        .unwrap()
        .build(demo::scene(), 41)
        .unwrap();
    e.step(demo::input("ping")).unwrap();
    let before = e.checkpoint().unwrap();
    assert!(
        e.edited_candidate(|w| {
            play_cue(w, demo::MIXER, "missing", Default::default())?;
            Ok(())
        })
        .is_err()
    );
    assert_eq!(e.checkpoint().unwrap(), before);
    let mut cp = before.clone();
    cp.scene
        .entities
        .get_mut(demo::MIXER)
        .unwrap()
        .components
        .get_mut(AUDIO_MIXER_STATE)
        .unwrap()["source_hash"] = json!("0".repeat(64));
    cp.checksum = engine_core::canonical_hash(&(
        cp.format,
        &cp.engine,
        &cp.catalog_hash,
        &cp.scene_revision,
        cp.tick,
        cp.seed,
        &cp.scene,
        &cp.resources,
        &cp.events,
    ))
    .unwrap();
    assert!(e.restored_candidate(cp).is_err());
    assert_eq!(e.checkpoint().unwrap(), before);
}
