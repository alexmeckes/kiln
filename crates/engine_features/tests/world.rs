use engine_core::{EngineBuilder, ResourceScope, SystemDescriptor};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;

const HUB: &str = "c0000000-0000-4000-8000-000000000001";
const ROOM: &str = "c0000000-0000-4000-8000-000000000002";
const OUT: &str = "c0000000-0000-4000-8000-000000000003";
const BACK: &str = "c0000000-0000-4000-8000-000000000004";
const META: &str = "c0000000-0000-4000-8000-000000000005";
const ANCHOR: &str = "c0000000-0000-4000-8000-000000000006";

fn graph() -> WorldDefinition {
    WorldDefinition {
        entry_scene: HUB.into(),
        scenes: BTreeMap::from([
            (
                HUB.into(),
                WorldScene {
                    path: "scenes/hub.scene.json".into(),
                },
            ),
            (
                ROOM.into(),
                WorldScene {
                    path: "scenes/room.scene.json".into(),
                },
            ),
        ]),
        transitions: BTreeMap::from([
            (
                OUT.into(),
                WorldTransition {
                    label: "Enter room".into(),
                    from: HUB.into(),
                    to: ROOM.into(),
                    entry_anchor: Some(ANCHOR.into()),
                },
            ),
            (
                BACK.into(),
                WorldTransition {
                    label: "Return".into(),
                    from: ROOM.into(),
                    to: HUB.into(),
                    entry_anchor: None,
                },
            ),
        ]),
    }
}
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: HUB.into(),
        label: "Playable hub".into(),
        entities: BTreeMap::from([(
            META.into(),
            EntityDef {
                label: "World graph".into(),
                parent: None,
                components: BTreeMap::from([(
                    WORLD.into(),
                    serde_json::to_value(graph()).unwrap(),
                )]),
            },
        )]),
    }
}
fn context() -> SessionContext {
    SessionContext {
        world_id: HUB.into(),
        scene_id: HUB.into(),
        ..Default::default()
    }
}
fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    builder
}

#[test]
fn graph_is_structural_allows_cycles_and_does_not_resolve_external_anchors() {
    let builder = builder();
    assert!(
        scene()
            .validate_with_registry(builder.model_registry())
            .is_empty()
    );
    validate_world_definition(&graph()).unwrap();
    let mut self_loop = graph();
    self_loop.transitions.get_mut(OUT).unwrap().to = HUB.into();
    validate_world_definition(&self_loop).unwrap();
    assert_eq!(
        builder.resource_scope(SESSION_CONTEXT),
        Some(ResourceScope::Scene)
    );
    assert_eq!(
        builder.resource_scope(SESSION_TRANSITION),
        Some(ResourceScope::Scene)
    );
    assert!(builder.catalog()["components"][WORLD]["entity_references"].is_null());
}

#[test]
fn unsafe_paths_unknown_endpoints_and_invalid_ids_are_rejected() {
    for path in [
        "/root.scene.json",
        "../room.scene.json",
        "scenes/../room.scene.json",
        "./room.scene.json",
        "scenes//room.scene.json",
        "C:/room.scene.json",
        "scenes\\room.scene.json",
        "https://host/room.scene.json",
        "scenes/room.json",
        "scenes/\nroom.scene.json",
    ] {
        let mut definition = graph();
        definition.scenes.get_mut(ROOM).unwrap().path = path.into();
        assert!(validate_world_definition(&definition).is_err(), "{path:?}");
    }
    let mut unknown = graph();
    unknown.transitions.get_mut(OUT).unwrap().to = ANCHOR.into();
    assert!(
        validate_world_definition(&unknown)
            .unwrap_err()
            .contains("from/to")
    );
    let mut bad_anchor = graph();
    bad_anchor.transitions.get_mut(OUT).unwrap().entry_anchor = Some("not-an-id".into());
    assert!(
        validate_world_definition(&bad_anchor)
            .unwrap_err()
            .contains("entry_anchor")
    );
    let mut bad_entry = graph();
    bad_entry.entry_scene = HUB.to_uppercase();
    assert!(validate_world_definition(&bad_entry).is_err());
}

#[test]
fn graph_capacity_and_single_definition_are_admitted_before_startup() {
    let mut definition = graph();
    for id in 0..MAX_WORLD_SCENES {
        definition.scenes.insert(
            format!("d0000000-0000-4000-8000-{id:012x}"),
            WorldScene {
                path: format!("scenes/{id}.scene.json"),
            },
        );
    }
    assert!(validate_world_definition(&definition).is_err());
    let mut definition = graph();
    for id in 0..MAX_WORLD_TRANSITIONS {
        definition.transitions.insert(
            format!("d0000000-0000-4000-8000-{id:012x}"),
            WorldTransition {
                label: "Extra".into(),
                from: HUB.into(),
                to: ROOM.into(),
                entry_anchor: None,
            },
        );
    }
    assert!(validate_world_definition(&definition).is_err());
    let mut duplicate = scene();
    duplicate
        .entities
        .insert(ANCHOR.into(), duplicate.entities[META].clone());
    assert!(
        duplicate
            .validate_with_registry(builder().model_registry())
            .iter()
            .any(|d| d.code == "world_definition_count")
    );
    assert!(builder().build(duplicate, 17).is_err());
    let mut bad_field = serde_json::to_value(graph()).unwrap();
    bad_field["invented"] = json!(true);
    assert!(serde_json::from_value::<WorldDefinition>(bad_field).is_err());
}

#[test]
fn session_context_requires_coherent_identity_and_browser_safe_sequence() {
    validate_session_context(&SessionContext::default()).unwrap();
    validate_session_context(&context()).unwrap();
    let mut invalid = context();
    invalid.scene_id.clear();
    assert!(validate_session_context(&invalid).is_err());
    let invalid = SessionContext {
        transition_sequence: 1,
        ..Default::default()
    };
    assert!(validate_session_context(&invalid).is_err());
    let mut invalid = context();
    invalid.transition_sequence = engine_core::MAX_TICK + 1;
    assert!(validate_session_context(&invalid).is_err());
}

#[test]
fn requests_are_idempotent_conflicts_fail_and_checkpoint_preserves_pending_edge() {
    let mut builder = builder();
    builder
        .add_system(SystemDescriptor::new("fixture.request"), |world, _| {
            request_scene_transition(world, OUT)?;
            request_scene_transition(world, OUT)?;
            assert!(request_scene_transition(world, BACK).is_err());
            assert!(request_scene_transition(world, "bad-edge").is_err());
            assert_eq!(
                world
                    .resource::<SessionTransition>()
                    .unwrap()
                    .transition
                    .as_deref(),
                Some(OUT)
            );
            Ok(())
        })
        .unwrap();
    let source = scene();
    let initial = BTreeMap::from([(
        SESSION_CONTEXT.into(),
        serde_json::to_value(context()).unwrap(),
    )]);
    let mut engine = builder
        .clone()
        .build_with_resources(source.clone(), 17, initial)
        .unwrap();
    engine.step(Default::default()).unwrap();
    let checkpoint = engine.checkpoint().unwrap();
    let mut restored = builder.build(source, 17).unwrap();
    restored.restore(checkpoint).unwrap();
    assert_eq!(restored.snapshot().unwrap(), engine.snapshot().unwrap());
    restored
        .replace_resources(BTreeMap::from([(
            SESSION_TRANSITION.into(),
            json!({"transition":null}),
        )]))
        .unwrap();
    assert_eq!(
        restored.world().resource::<SessionTransition>().unwrap(),
        &SessionTransition::default()
    );
}

#[test]
fn ordinary_simulations_do_not_accidentally_request_campaign_changes() {
    let mut builder = builder();
    builder
        .add_system(SystemDescriptor::new("fixture.outside"), |world, _| {
            assert!(
                request_scene_transition(world, OUT)
                    .unwrap_err()
                    .contains("active campaign")
            );
            assert_eq!(
                world.resource::<SessionTransition>().unwrap(),
                &SessionTransition::default()
            );
            Ok(())
        })
        .unwrap();
    builder
        .build(scene(), 17)
        .unwrap()
        .step(Default::default())
        .unwrap();
    let mut full = EngineBuilder::new();
    full.add_plugin(FeaturesPlugin).unwrap();
    assert!(full.build(scene(), 17).is_ok());
}
