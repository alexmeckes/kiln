//! Entity capability arguments remain visible to ordinary prefab/world remapping.
use engine_core::{Component, EngineBuilder, InputState};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const OWNER: &str = "b7100000-0000-4000-8000-000000000001";
const OTHER: &str = "b7100000-0000-4000-8000-000000000002";
const REMAPPED: &str = "b7100000-0000-4000-8000-000000000003";

#[derive(Component, Clone, Serialize, Deserialize)]
struct Observation {
    entity: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Observe {
    other: String,
}

fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder
        .register_component::<Observation>("fixture.observation@1", json!({}), |_| Ok(()))
        .unwrap();
    let mut registry = BehaviorRegistry::builtin();
    registry
        .register_command(
            BehaviorCapabilityDescriptor {
                name: "fixture.observe".into(),
                version: 1,
                description: "Resolve an explicit second entity binding".into(),
                arguments: [("other".into(), BehaviorValueType::Entity)].into(),
                required_component: None,
                reads: vec![],
                writes: vec!["fixture.observation@1".into()],
            },
            |_: &Observe| Ok(()),
            |scene, _, args| {
                scene
                    .entities
                    .contains_key(&args.other)
                    .then_some(())
                    .ok_or("Missing observed entity".into())
            },
            |world, owner, args, _| {
                world.insert(
                    owner,
                    Observation {
                        entity: args.other.clone(),
                    },
                )
            },
        )
        .unwrap();
    registry.install(&mut builder).unwrap();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
}
fn scene(argument: Value) -> Scene {
    serde_json::from_value(json!({
        "schema_version":1, "id":"b7100000-0000-4000-8000-000000000000", "label":"Entity argument fixture",
        "entities":{
            OWNER:{"label":"Observer","parent":null,"components":{
                BEHAVIOR:{"initial":"idle","parameters":{"uuid":{"type":"text","value":OTHER}},
                    "bindings":[{"name":"other","entity_id":OTHER}],
                    "states":[{"name":"idle","enter":[{"capability":"fixture.observe","arguments":{"other":argument}}]}]}
            }},
            OTHER:{"label":"Observed","parent":null,"components":{}}
        }
    })).unwrap()
}

#[test]
fn entity_arguments_resolve_named_bindings_and_survive_prefab_remapping() {
    let mut source = scene(json!({"kind":"binding","name":"other"}));
    let builder = builder();
    let mut entity: EntityDef = source.entities.remove(OTHER).unwrap();
    // Entity arguments contain names only. Generic remapping owns the UUID slot.
    let map = [(OTHER.into(), REMAPPED.into())].into();
    remap_entity_references(
        source.entities.get_mut(OWNER).unwrap(),
        &map,
        builder.model_registry(),
    )
    .unwrap();
    entity.label = "Remapped observed entity".into();
    source.entities.insert(REMAPPED.into(), entity);
    assert_eq!(
        source.entities[OWNER].components[BEHAVIOR]["states"][0]["enter"][0]["arguments"]["other"]
            ["name"],
        "other"
    );
    let mut run = builder.build(source, 1).unwrap();
    run.step(InputState::default()).unwrap();
    assert_eq!(
        run.world().get::<Observation>(OWNER).unwrap().entity,
        REMAPPED
    );
    let checkpoint = run.checkpoint().unwrap();
    run.restore(checkpoint).unwrap();
    assert_eq!(
        run.world().get::<Observation>(OWNER).unwrap().entity,
        REMAPPED
    );
}

#[test]
fn entity_arguments_reject_hidden_uuids_and_unknown_bindings() {
    for argument in [
        json!({"kind":"literal","value":{"type":"text","value":OTHER}}),
        json!({"kind":"parameter","name":"uuid"}),
        json!({"kind":"binding","name":"missing"}),
    ] {
        assert!(
            builder().build(scene(argument.clone()), 1).is_err(),
            "accepted {argument}"
        );
    }
}

#[test]
fn bindings_are_not_scalar_values_or_timer_arguments() {
    for timer in [false, true] {
        let mut source = scene(json!({"kind":"binding","name":"other"}));
        let node = &mut source
            .entities
            .get_mut(OWNER)
            .unwrap()
            .components
            .get_mut(BEHAVIOR)
            .unwrap()["states"][0];
        if timer {
            node["transitions"] = json!([{"to":"idle","trigger":{"kind":"after","ticks":{"kind":"binding","name":"other"}}}]);
        } else {
            node["enter"] = json!([{"capability":"signal.broadcast","arguments":{"name":{"kind":"binding","name":"other"}}}]);
        }
        assert!(builder().build(source, 1).is_err());
    }
}
