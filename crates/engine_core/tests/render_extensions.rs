use engine_core::{EngineBuilder, RenderPipeline, Surface};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;

fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "e1000000-0000-4000-8000-000000000000".into(),
        label: "Authored renderer contract".into(),
        entities: BTreeMap::from([(
            "e1000000-0000-4000-8000-000000000001".into(),
            EntityDef {
                label: "Surface".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!({
                            "translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]
                        }),
                    ),
                    (
                        "engine.shape@1".into(),
                        json!({"kind":"box","color":[1,1,1]}),
                    ),
                    (
                        "engine.surface@1".into(),
                        json!({
                            "program":"a".repeat(64), "parameters":{"tint":[0.2,0.5,0.8]}
                        }),
                    ),
                    ("engine.render_pipeline@1".into(), json!({})),
                ]),
            },
        )]),
    }
}

#[test]
fn renderer_declarations_round_trip_without_device_state() {
    let engine = EngineBuilder::new().build(scene(), 17).unwrap();
    let before = engine.checkpoint().unwrap();
    let presentation = engine.presentation();
    let entity = &presentation[0];
    assert_eq!(entity.surface.as_ref().unwrap().program, "a".repeat(64));
    assert_eq!(
        entity.surface.as_ref().unwrap().parameters["tint"],
        json!([0.2, 0.5, 0.8])
    );
    assert!(entity.render_pipeline.is_some());
    assert_eq!(engine.checkpoint().unwrap(), before);

    let restored = engine.restored_candidate(before).unwrap();
    assert_eq!(restored.presentation(), presentation);
    assert_eq!(
        restored.world().get::<Surface>(&entity.id),
        engine.world().get::<Surface>(&entity.id)
    );
    assert_eq!(
        restored.world().get::<RenderPipeline>(&entity.id),
        engine.world().get::<RenderPipeline>(&entity.id)
    );
}

#[test]
fn duplicate_pipeline_owners_and_geometryless_surfaces_are_rejected() {
    let mut source = scene();
    let mut duplicate = source.entities.values().next().unwrap().clone();
    duplicate.components.remove("engine.shape@1");
    source
        .entities
        .insert("e1000000-0000-4000-8000-000000000002".into(), duplicate);
    let diagnostics = source.validate_with_registry(&engine_model::builtin_registry());
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == "render_pipeline_owner")
    );
    assert!(diagnostics.iter().any(|d| d.code == "surface_geometry"));
}

#[test]
fn surface_assets_are_discoverable_with_concrete_typed_addresses() {
    let source = scene();
    let references = engine_model::builtin_registry()
        .entity_asset_references(source.entities.values().next().unwrap())
        .unwrap();
    assert_eq!(references.len(), 1);
    assert_eq!(references[0].component, "engine.surface@1");
    assert_eq!(references[0].field, "/program");
    assert_eq!(references[0].kind, engine_model::AssetKind::MaterialProgram);
}

#[test]
fn runtime_debug_draw_is_explicit_persistent_and_checkpointed() {
    let mut source = scene();
    let id = "e1000000-0000-4000-8000-000000000001";
    source
        .entities
        .get_mut(id)
        .unwrap()
        .components
        .insert("engine.debug_draw@1".into(), json!({}));
    let mut builder = EngineBuilder::new();
    builder
        .register_action("add_debug", "Add line", 0., 1.)
        .unwrap();
    builder
        .register_action("clear_debug", "Clear lines", 0., 1.)
        .unwrap();
    builder
        .add_system(
            engine_core::SystemDescriptor::new("test.debug"),
            |world, context| {
                let draw = world
                    .get_mut::<engine_core::DebugDraw>("e1000000-0000-4000-8000-000000000001")
                    .unwrap();
                if context.input.action("add_debug") > 0. {
                    draw.add_line(engine_core::DebugLine {
                        start: [0.; 3],
                        end: [1., 0., 0.],
                        color: [1.; 3],
                    })?;
                }
                if context.input.action("clear_debug") > 0. {
                    draw.clear();
                }
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(source, 17).unwrap();
    engine
        .step(engine_core::InputState {
            actions: BTreeMap::from([("add_debug".into(), 1.)]),
            ..Default::default()
        })
        .unwrap();
    let before = engine.checkpoint().unwrap();
    let restored = engine.restored_candidate(before.clone()).unwrap();
    assert_eq!(restored.presentation(), engine.presentation());
    assert_eq!(engine.checkpoint().unwrap(), before);
    engine.step(Default::default()).unwrap();
    assert_eq!(
        engine
            .world()
            .get::<engine_core::DebugDraw>(id)
            .unwrap()
            .lines
            .len(),
        1
    );
    engine
        .step(engine_core::InputState {
            actions: BTreeMap::from([("clear_debug".into(), 1.)]),
            ..Default::default()
        })
        .unwrap();
    assert!(
        engine
            .world()
            .get::<engine_core::DebugDraw>(id)
            .unwrap()
            .lines
            .is_empty()
    );
}

#[test]
fn view_textures_validate_sources_and_restore_without_device_handles() {
    let id = "e1000000-0000-4000-8000-000000000001";
    let mut source = scene();
    let components = &mut source.entities.get_mut(id).unwrap().components;
    components.insert("engine.view_texture@1".into(), json!({"view":"portrait"}));
    components.insert(
        "engine.render_pipeline@1".into(),
        json!({"views":[{
            "id":"portrait", "size":[64,64], "camera":{}, "rect":[0,0,1,1], "opacity":0
        }]}),
    );
    let engine = EngineBuilder::new().build(source.clone(), 17).unwrap();
    assert_eq!(
        engine.presentation()[0].view_texture.as_ref().unwrap().view,
        "portrait"
    );
    let restored = engine
        .restored_candidate(engine.checkpoint().unwrap())
        .unwrap();
    assert_eq!(restored.presentation(), engine.presentation());
    source
        .entities
        .get_mut(id)
        .unwrap()
        .components
        .insert("engine.view_texture@1".into(), json!({"view":"missing"}));
    assert!(
        source
            .validate_with_registry(&engine_model::builtin_registry())
            .iter()
            .any(|d| d.code == "view_texture_source")
    );
    source.entities.get_mut(id).unwrap().components.insert(
        "engine.material@1".into(),
        json!({"color":[1,1,1],"roughness":0.5,"metallic":0,"color_texture":"a".repeat(64)}),
    );
    assert!(
        source
            .validate_with_registry(&engine_model::builtin_registry())
            .iter()
            .any(|d| d.code == "view_texture_conflict")
    );
}

#[test]
fn instance_inputs_restore_typed_state_and_keep_dormant_asset_dependencies() {
    use engine_core::SystemDescriptor;
    use engine_core::instances::{InstanceBurst, InstanceSet};
    use engine_model::instances::{INSTANCE_BURST, INSTANCE_SET};
    let mut source: Scene = serde_json::from_str(include_str!(
        "../../../test-assets/instances/instances.scene.json"
    ))
    .unwrap();
    let set_id = source.entities.keys().next().unwrap().clone();
    let burst_id = "8f92e564-daed-441f-bf39-be968e3afc52";
    source.entities.insert(
        burst_id.into(),
        EntityDef {
            label: "Analytic owner".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!({"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}),
                ),
                (
                    INSTANCE_BURST.into(),
                    serde_json::from_str(include_str!("../../../test-assets/instances/burst.json"))
                        .unwrap(),
                ),
            ]),
        },
    );
    let registry = engine_model::builtin_registry();
    let references = registry
        .entity_asset_references(&source.entities[&set_id])
        .unwrap();
    assert_eq!(references.len(), 2);
    assert!(
        references
            .iter()
            .any(|r| r.kind == engine_model::AssetKind::InstanceTable && r.field == "/table")
    );
    assert_eq!(
        registry
            .entity_asset_references(&source.entities[burst_id])
            .unwrap()
            .len(),
        1
    );
    let mut builder = EngineBuilder::new();
    builder
        .add_system(
            SystemDescriptor::new("fixture.instance_inputs")
                .writes(INSTANCE_SET)
                .writes(INSTANCE_BURST),
            |world, _| {
                let owner = "8f92e564-daed-441f-bf39-be968e3afc51";
                let burst_id = "8f92e564-daed-441f-bf39-be968e3afc52";
                world.get_mut::<InstanceSet>(owner).unwrap().0.visible = [0, 13];
                let burst = world.get_mut::<InstanceBurst>(burst_id).unwrap();
                burst.0.bursts[0].seed = burst.0.bursts[0].seed.wrapping_add(1);
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(source, 17).unwrap();
    engine.step(Default::default()).unwrap();
    let before = engine.checkpoint().unwrap();
    let presentation = engine.presentation();
    assert_eq!(engine.checkpoint().unwrap(), before);
    assert_eq!(
        presentation
            .iter()
            .find(|e| e.id == set_id)
            .unwrap()
            .instance_set
            .as_ref()
            .unwrap()
            .visible,
        [0, 13]
    );
    assert_eq!(
        presentation
            .iter()
            .find(|e| e.id == burst_id)
            .unwrap()
            .instance_burst
            .as_deref()
            .unwrap(),
        &engine.world().get::<InstanceBurst>(burst_id).unwrap().0
    );
    let mut restored = engine.restored_candidate(before).unwrap();
    assert_eq!(restored.presentation(), presentation);
    for _ in 0..3 {
        engine.step(Default::default()).unwrap();
        restored.step(Default::default()).unwrap();
        assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
}

#[test]
fn instance_authored_bounds_unknown_fields_and_burst_inputs_are_rejected() {
    use engine_model::instances::{INSTANCE_BURST, INSTANCE_SET};
    let base: Scene = serde_json::from_str(include_str!(
        "../../../test-assets/instances/instances.scene.json"
    ))
    .unwrap();
    for (field, value) in [
        ("visible", json!([65536, 1])),
        ("visible", json!([-1, 1])),
        ("surprise", json!(true)),
        ("mesh", json!("not-a-content-hash")),
    ] {
        let mut source = base.clone();
        source
            .entities
            .values_mut()
            .next()
            .unwrap()
            .components
            .get_mut(INSTANCE_SET)
            .unwrap()[field] = value;
        assert!(EngineBuilder::new().build(source, 17).is_err(), "{field}");
    }
    for (field, value) in [
        ("count", json!(257)),
        ("start_tick", json!(9007199254740992u64)),
        ("spin", json!(65)),
        ("flight_ticks", json!(600)),
        ("surprise", json!(true)),
    ] {
        let mut source = base.clone();
        let entity = source.entities.values_mut().next().unwrap();
        entity.components.remove(INSTANCE_SET);
        let mut burst: serde_json::Value =
            serde_json::from_str(include_str!("../../../test-assets/instances/burst.json"))
                .unwrap();
        burst["bursts"][0][field] = value;
        entity.components.insert(INSTANCE_BURST.into(), burst);
        assert!(EngineBuilder::new().build(source, 17).is_err(), "{field}");
    }
}

const SNAP_ROOT: &str = "e1000000-0000-4000-8000-0000000000a1";
const SNAP_WHEEL: &str = "e1000000-0000-4000-8000-0000000000a2";

fn snap_scene() -> Scene {
    let transform = json!({"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]});
    let part = |label: &str, parent: Option<&str>, snap: serde_json::Value| EntityDef {
        label: label.into(),
        parent: parent.map(Into::into),
        components: BTreeMap::from([
            ("engine.transform3d@1".into(), transform.clone()),
            (
                "engine.shape@1".into(),
                json!({"kind":"box","color":[1,1,1]}),
            ),
            ("engine.pixel_snap@1".into(), snap),
            ("engine.dither_fade@1".into(), json!({"fade":-0.5})),
        ]),
    };
    Scene {
        schema_version: 1,
        id: "e1000000-0000-4000-8000-0000000000a0".into(),
        label: "Snap group".into(),
        entities: BTreeMap::from([
            (SNAP_ROOT.into(), part("Cart", None, json!({}))),
            (
                SNAP_WHEEL.into(),
                part("Wheel", None, json!({"group":SNAP_ROOT})),
            ),
        ]),
    }
}

#[test]
fn stability_components_present_and_survive_group_root_deletion() {
    let engine = EngineBuilder::new().build(snap_scene(), 3).unwrap();
    let presentation = engine.presentation();
    let wheel = presentation.iter().find(|e| e.id == SNAP_WHEEL).unwrap();
    assert_eq!(
        wheel
            .pixel_snap
            .as_ref()
            .unwrap()
            .group
            .unwrap()
            .to_string(),
        SNAP_ROOT
    );
    assert_eq!(wheel.dither_fade.unwrap().fade, -0.5);

    // A member outside the root's subtree survives the root's deletion; the group
    // reference is retained history: checked deletion of the root keeps
    // `group` unchanged (the candidate is validated on publication) and the checkpoint restores.
    let edited = engine
        .edited_candidate(|world| {
            world.apply_entity_batch(engine_core::EntityBatch {
                despawn: [SNAP_ROOT.into()].into(),
                ..Default::default()
            })?;
            Ok(())
        })
        .unwrap();
    let remaining = edited.presentation();
    assert_eq!(remaining.len(), 1);
    assert_eq!(
        remaining[0]
            .pixel_snap
            .as_ref()
            .unwrap()
            .group
            .unwrap()
            .to_string(),
        SNAP_ROOT
    );
    let checkpoint = edited.checkpoint().unwrap();
    let restored = EngineBuilder::new()
        .restore_checkpoint(snap_scene(), checkpoint.clone())
        .unwrap();
    assert_eq!(restored.checkpoint().unwrap(), checkpoint);
    assert_eq!(restored.presentation(), remaining);
}

#[test]
fn pixel_sprite_fields_validate_present_and_checkpoint_identically() {
    let sprite = json!({
        "texture": "a".repeat(64), "orientation": "camera_plane", "pixel_scale": true,
        "depth": "pivot", "alpha": "cutout", "outline_ids": false
    });
    let scene = Scene {
        schema_version: 1,
        id: "e1000000-0000-4000-8000-0000000000b0".into(),
        label: "Pixel sprite".into(),
        entities: BTreeMap::from([(
            "e1000000-0000-4000-8000-0000000000b1".into(),
            EntityDef {
                label: "Sprite".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!({"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}),
                    ),
                    ("engine.sprite@1".into(), sprite),
                ]),
            },
        )]),
    };
    assert!(scene.validate().is_empty(), "{:?}", scene.validate());
    let engine = EngineBuilder::new().build(scene.clone(), 5).unwrap();
    let presented = engine.presentation()[0].sprite.clone().unwrap();
    assert_eq!(
        presented.orientation,
        engine_model::SpriteOrientation::CameraPlane
    );
    assert_eq!(presented.depth, engine_model::SpriteDepth::Pivot);
    assert_eq!(presented.alpha, engine_model::SpriteAlpha::Cutout);
    assert!(presented.pixel_scale && !presented.outline_ids);
    let checkpoint = engine.checkpoint().unwrap();
    let restored = EngineBuilder::new()
        .restore_checkpoint(scene, checkpoint.clone())
        .unwrap();
    assert_eq!(restored.checkpoint().unwrap(), checkpoint);
    assert_eq!(restored.presentation(), engine.presentation());
}
