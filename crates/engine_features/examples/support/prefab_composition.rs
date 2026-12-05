//! Engine-only 2D/3D assemblies shared by native/Wasm and browser acceptance.
use engine_core::{EngineBuilder, InputState, Transform};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const PART: &str = "c8000000-0000-4000-8000-000000000000";
const OBJECT: &str = "c8000000-0000-4000-8000-000000000001";
const SEQUENCE_OWNER: &str = "c8000000-0000-4000-8000-000000000002";
const EMITTER: &str = "c8000000-0000-4000-8000-000000000003";
const ASSEMBLY: &str = "c9000000-0000-4000-8000-000000000000";
const LEFT: &str = "c9000000-0000-4000-8000-000000000001";
const RIGHT: &str = "c9000000-0000-4000-8000-000000000002";
const UI: &str = "c9000000-0000-4000-8000-000000000003";
const CAMERA: &str = "c9000000-0000-4000-8000-000000000004";
const VARIANT: &str = "ca000000-0000-4000-8000-000000000000";
const INSTANCE: &str = "cb000000-0000-4000-8000-000000000001";
const TEXTURE_ID: &str = "3c834a669532b23e92a60a4782e0f37d8fd961b4e346ccb7650b10c3025a0134";
const TEXTURE_BYTES: &[u8] = include_bytes!(
    "../../../../assets/3c834a669532b23e92a60a4782e0f37d8fd961b4e346ccb7650b10c3025a0134.png"
);

fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    Ok(builder)
}

fn entity(label: &str, components: Value) -> EntityDef {
    EntityDef {
        label: label.into(),
        parent: None,
        components: serde_json::from_value(components).expect("Fixture component map"),
    }
}

fn source(
    id: &str,
    label: &str,
    entities: BTreeMap<String, EntityDef>,
    composition: PrefabComposition,
) -> PrefabSource {
    PrefabSource {
        schema_version: 1,
        id: id.into(),
        label: label.into(),
        entities,
        composition: Some(composition),
    }
}

fn parameter(
    entity: &str,
    component: &str,
    path: &str,
    kind: PrefabParameterKind,
    default: Value,
) -> PrefabParameter {
    PrefabParameter {
        kind,
        default,
        minimum: None,
        maximum: None,
        choices: Vec::new(),
        bindings: vec![PrefabParameterBinding {
            entity: entity.into(),
            component: component.into(),
            path: path.into(),
        }],
    }
}

fn add_source(
    sources: &mut BTreeMap<String, PinnedPrefabSource>,
    path: &str,
    source: PrefabSource,
) -> Result<PrefabSourceReference, String> {
    let revision = prefab_source_revision(&source)?;
    sources.insert(
        path.into(),
        PinnedPrefabSource {
            revision: revision.clone(),
            source,
        },
    );
    Ok(PrefabSourceReference {
        path: path.into(),
        revision,
    })
}

fn diagnostics(errors: Vec<engine_model::Diagnostic>) -> String {
    serde_json::to_string(&errors).expect("Diagnostics serialize")
}

pub fn run_case(planar: bool) -> Result<Value, String> {
    let mut sources = BTreeMap::new();
    let transform = json!(Transform::default());
    let mut object = entity(
        "Animated reusable part",
        json!({"engine.transform3d@1":transform}),
    );
    let (property, kind, from, to) = if planar {
        object.components.insert(
            "engine.sprite@1".into(),
            json!({"texture":TEXTURE_ID,"size":[1.6,1.6],"tint":[0.2,0.7,1,1]}),
        );
        (
            "sprite.tint",
            "vec4",
            json!([0.2, 0.7, 1, 1]),
            json!([1, 0.4, 0.2, 1]),
        )
    } else {
        object.components.insert(
            "engine.shape@1".into(),
            json!({"kind":"box","color":[0.2,0.7,1]}),
        );
        object.components.insert(
            "engine.material@1".into(),
            json!({"color":[0.2,0.7,1],"roughness":0.4,"metallic":0}),
        );
        (
            "material.color",
            "vec3",
            json!([0.2, 0.7, 1]),
            json!([1, 0.4, 0.2]),
        )
    };
    let part = source(
        PART,
        "Animated module",
        BTreeMap::from([
            (OBJECT.into(), object),
            (
                SEQUENCE_OWNER.into(),
                entity(
                    "Module sequence",
                    json!({"engine.sequence@1":{
                        "duration_ticks":20,"looped":true,
                        "tracks":[{"target":{"entity_id":OBJECT,"property":property},"keys":[
                            {"tick":0,"value":{"type":kind,"value":from}},
                            {"tick":20,"value":{"type":kind,"value":to},"easing":"smooth_step"}
                        ]}],
                        "cues":[{"tick":5,"action":{"kind":"particles","entity_id":EMITTER,"count":3}},{"tick":10,"action":{"kind":"marker","name":"module_midpoint"}}]
                    }}),
                ),
            ),
            (
                EMITTER.into(),
                entity(
                    "Module effect",
                    json!({"engine.transform3d@1":transform,"engine.particle_emitter@1":{"capacity":16,"autoplay":false,"lifetime_ticks":[30,30]}}),
                ),
            ),
        ]),
        PrefabComposition {
            parameters: BTreeMap::from([(
                "particleCapacity".into(),
                parameter(
                    EMITTER,
                    "engine.particle_emitter@1",
                    "/capacity",
                    PrefabParameterKind::Integer,
                    json!(16),
                ),
            )]),
            ..Default::default()
        },
    );
    let part_ref = add_source(&mut sources, "prefabs/module.prefab.json", part)?;
    let slots = [(LEFT, -1.5), (RIGHT, 1.5)]
        .into_iter()
        .map(|(id, x)| PrefabNestedInstance {
            id: id.into(),
            source: part_ref.clone(),
            parent: None,
            transform: Transform {
                translation: [x, 0., 0.],
                ..Default::default()
            },
            parameters: BTreeMap::from([("particleCapacity".into(), json!(24.0))]),
            overrides: Vec::new(),
        })
        .collect();
    let left_object = prefab_entity_id(PART, LEFT, OBJECT)?;
    let mut entities = BTreeMap::from([(
        UI.into(),
        entity(
            "Assembly title",
            json!({"engine.ui@1":{"kind":"text","text":"Reusable assembly","font_size":24}}),
        ),
    )]);
    if planar {
        entities.insert(
            CAMERA.into(),
            entity(
                "2D assembly camera",
                json!({"engine.transform3d@1":transform,"engine.camera2d@1":{"height":7}}),
            ),
        );
    } else {
        entities.insert(CAMERA.into(), entity("Assembly light", json!({"engine.transform3d@1":{"translation":[2,4,4],"rotation":[0,0,0,1],"scale":[1,1,1]},"engine.light@1":{"kind":"point","color":[1,1,1],"intensity":3,"range":20,"inner_cone":0,"outer_cone":0.5,"enabled":true}})));
    }
    let assembly = source(
        ASSEMBLY,
        "Two-module assembly",
        entities,
        PrefabComposition {
            nested: slots,
            parameters: BTreeMap::from([(
                "leftScale".into(),
                parameter(
                    &left_object,
                    "engine.transform3d@1",
                    "/scale",
                    PrefabParameterKind::Vec3,
                    json!([1, 1, 1]),
                ),
            )]),
            ..Default::default()
        },
    );
    let assembly_ref = add_source(&mut sources, "prefabs/assembly.prefab.json", assembly)?;
    let variant = source(
        VARIANT,
        "Specialized assembly",
        BTreeMap::new(),
        PrefabComposition {
            base: Some(assembly_ref),
            overrides: vec![PrefabOverride::SetProperty {
                entity: UI.into(),
                component: "engine.ui@1".into(),
                path: "/text".into(),
                value: json!(if planar {
                    "2D reusable assembly"
                } else {
                    "3D reusable assembly"
                }),
            }],
            ..Default::default()
        },
    );
    add_source(&mut sources, "prefabs/variant.prefab.json", variant)?;
    let builder = builder()?;
    let resolved = resolve_prefab(
        "prefabs/variant.prefab.json",
        &sources,
        builder.model_registry(),
    )
    .map_err(diagnostics)?;
    let instance = PrefabInstance {
        id: INSTANCE.into(),
        template_id: VARIANT.into(),
        parent: None,
        transform: Transform::default(),
        source: Some("prefabs/variant.prefab.json".into()),
        overrides: vec![PrefabOverride::SetLabel {
            entity: LEFT.into(),
            label: "Instance left module".into(),
        }],
    };
    let arguments = BTreeMap::from([("leftScale".into(), json!([1.2, 0.8, 1]))]);
    let expanded =
        expand_resolved_prefab(&resolved, &instance, &arguments, builder.model_registry())
            .map_err(diagnostics)?;
    let scene = Scene {
        schema_version: 1,
        id: "cc000000-0000-4000-8000-000000000000".into(),
        label: if planar {
            "2D composition"
        } else {
            "3D composition"
        }
        .into(),
        entities: expanded.expansion.entities.clone(),
    };
    let parameter_candidate_scene = update_resolved_prefab_parameters(
        &resolved,
        &scene,
        INSTANCE,
        &BTreeMap::from([("leftScale".into(), json!([0.5, 1.7, 1]))]),
        builder.model_registry(),
    )
    .map_err(diagnostics)?;
    let mut engine = builder.build(scene.clone(), 73)?;
    let initial = engine.snapshot()?;
    engine.advance(11, InputState::default())?;
    let checkpoint = engine.checkpoint()?;
    engine.advance(17, InputState::default())?;
    let continued = engine.snapshot()?;
    engine.restore(checkpoint.clone())?;
    engine.advance(17, InputState::default())?;
    let restored = engine.snapshot()?;
    if restored != continued {
        return Err("Composed assembly checkpoint continuation diverged".into());
    }
    let textures = if planar {
        vec![json!({"asset_id":TEXTURE_ID,"bytes":TEXTURE_BYTES})]
    } else {
        Vec::new()
    };
    Ok(
        json!({"sources":sources,"resolved":resolved,"instance":instance,"arguments":arguments,"expansion":expanded,"scene":scene,"textures":textures,"parameter_candidate_scene":parameter_candidate_scene,"initial":initial,"checkpoint":checkpoint,"continued":continued,"restored":restored,"checkpoint_roundtrip":true}),
    )
}

/// A nested moving part needs only prefab metadata and the authored clip player.
pub fn run_moving_part(focused: bool) -> Result<Value, String> {
    let mut builder = EngineBuilder::new();
    if focused {
        builder.add_plugin(PrefabTypesPlugin)?;
        builder.add_plugin(AnimationPlugin)?;
    } else {
        builder.add_plugin(FeaturesPlugin)?;
    }
    let mut sources = BTreeMap::new();
    let part = source(
        PART,
        "Moving part",
        BTreeMap::from([(
            OBJECT.into(),
            entity(
                "Animated child",
                json!({
                    "engine.transform3d@1": Transform::default(),
                    ANIMATION: {"duration_ticks": 8, "tracks": [{
                        "property": "translation", "keys": [{"tick": 0, "value": [0,0,0]}, {"tick": 8, "value": [8,0,0]}]
                    }]}
                }),
            ),
        )]),
        Default::default(),
    );
    let part_ref = add_source(&mut sources, "prefabs/part.prefab.json", part)?;
    let assembly = source(
        ASSEMBLY,
        "Assembly",
        BTreeMap::new(),
        PrefabComposition {
            nested: vec![PrefabNestedInstance {
                id: LEFT.into(),
                source: part_ref,
                parent: None,
                transform: Transform::default(),
                parameters: Default::default(),
                overrides: Vec::new(),
            }],
            ..Default::default()
        },
    );
    let path = "prefabs/assembly.prefab.json";
    add_source(&mut sources, path, assembly)?;
    let registry = builder.model_registry();
    let resolved = resolve_prefab(path, &sources, registry).map_err(diagnostics)?;
    let instance = PrefabInstance {
        id: INSTANCE.into(),
        template_id: ASSEMBLY.into(),
        parent: None,
        transform: Transform::default(),
        source: Some(path.into()),
        overrides: Vec::new(),
    };
    let expanded = expand_resolved_prefab(&resolved, &instance, &BTreeMap::new(), registry)
        .map_err(diagnostics)?;
    let scene = Scene {
        schema_version: 1,
        id: VARIANT.into(),
        label: "Moving part".into(),
        entities: expanded.expansion.entities,
    };
    let mut engine = builder.build(scene, 73)?;
    engine.advance(3, InputState::default())?;
    let checkpoint = engine.checkpoint()?;
    engine.advance(4, InputState::default())?;
    let continued = engine.snapshot()?;
    engine.restore(checkpoint.clone())?;
    engine.advance(4, InputState::default())?;
    if engine.snapshot()? != continued {
        return Err("Nested moving part checkpoint continuation diverged".into());
    }
    Ok(json!({"checkpoint":checkpoint, "scene":continued.scene, "events":continued.events}))
}
