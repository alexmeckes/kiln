//! Additive scene membership and region-streaming intent. The runtime owns
//! admission; these contracts never load assets or advance simulation clocks.
use engine_core::{Component, EngineBuilder, EngineWorld};
use engine_model::{Diagnostic, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

pub const SCENE_LAYERS: &str = "engine.scene_layers@1";
pub const SCENE_ORIGIN: &str = "engine.scene_origin@1";
pub const PERSISTENT_ENTITY: &str = "engine.persistent_entity@1";
pub const LAYER_STATE: &str = "engine.scene_layer_state@1";
pub const LAYER_REQUEST: &str = "engine.scene_layer_request@1";
pub const MAX_LOADED_LAYERS: usize = 16;
pub const MAX_PERSISTENT_ENTITIES: usize = 256;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StreamingRegion {
    pub min: [f32; 3],
    pub max: [f32; 3],
    #[serde(default)]
    pub load_margin: f32,
    /// Must exceed load_margin: loaded layers survive the hysteresis band.
    pub unload_margin: f32,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SceneLayer {
    /// Declared playable base scenes in which this layer may be loaded.
    pub active_in: BTreeSet<String>,
    #[serde(default)]
    pub initially_loaded: bool,
    #[serde(default)]
    pub region: Option<StreamingRegion>,
}
#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SceneLayers {
    /// Keys are source scene UUIDs declared by the containing world's graph.
    pub layers: BTreeMap<String, SceneLayer>,
    /// Stable entity in the active base scene; only needed for region streaming.
    #[serde(default)]
    pub focus: Option<String>,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SceneOrigin {
    pub scene: String,
    pub local: String,
}
#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PersistentEntity {}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SceneLayerState {
    pub loaded: BTreeSet<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SceneLayerRequest {
    pub load: BTreeSet<String>,
    pub unload: BTreeSet<String>,
}
fn canonical(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id)
}
pub fn validate_scene_layers(source: &SceneLayers) -> Result<(), String> {
    if source.layers.len() > 64 || source.focus.as_deref().is_some_and(|id| !canonical(id)) {
        return Err("Invalid scene layer count or focus UUID".into());
    }
    for (id, layer) in &source.layers {
        if !canonical(id)
            || layer.active_in.is_empty()
            || layer.active_in.len() > 64
            || layer.active_in.iter().any(|id| !canonical(id))
        {
            return Err(
                "Layers require canonical source/base scene UUIDs and 1..64 base scenes".into(),
            );
        }
        if let Some(region) = &layer.region
            && (source.focus.is_none()
                || !region
                    .min
                    .iter()
                    .chain(&region.max)
                    .all(|v| v.is_finite() && v.abs() <= 100000.)
                || (0..3).any(|i| region.min[i] >= region.max[i])
                || !region.load_margin.is_finite()
                || !(0.0..=10000.).contains(&region.load_margin)
                || !region.unload_margin.is_finite()
                || region.unload_margin <= region.load_margin
                || region.unload_margin > 10000.)
        {
            return Err("Streaming regions require focus, ordered finite world bounds and 0 <= load_margin < unload_margin <=10000".into());
        }
    }
    Ok(())
}
pub fn validate_layer_state(state: &SceneLayerState) -> Result<(), String> {
    if state.loaded.len() > MAX_LOADED_LAYERS || state.loaded.iter().any(|id| !canonical(id)) {
        Err("Loaded layers require at most 16 canonical scene UUIDs".into())
    } else {
        Ok(())
    }
}
pub fn validate_layer_request(request: &SceneLayerRequest) -> Result<(), String> {
    if request.load.len() > MAX_LOADED_LAYERS
        || request.unload.len() > MAX_LOADED_LAYERS
        || request
            .load
            .iter()
            .chain(&request.unload)
            .any(|id| !canonical(id))
        || !request.load.is_disjoint(&request.unload)
    {
        Err("Layer requests must contain disjoint bounded canonical load/unload sets".into())
    } else {
        Ok(())
    }
}
/// Queue one explicit set of changes. Conflicting requests fail; equal retries
/// are idempotent. Admission happens only after the current tick completes.
pub fn request_scene_layers(
    world: &mut EngineWorld,
    request: SceneLayerRequest,
) -> Result<(), String> {
    validate_layer_request(&request)?;
    if world
        .resource::<crate::SessionContext>()
        .is_none_or(|v| v.world_id.is_empty())
    {
        return Err("Scene layers require an active world session".into());
    }
    let previous = world
        .resource_mut::<SceneLayerRequest>()
        .ok_or("Scene layers are not registered")?;
    if *previous != SceneLayerRequest::default() && *previous != request {
        return Err("A different layer request is pending".into());
    }
    *previous = request;
    Ok(())
}
/// Stable namespace keeps the same local UUID in two sources distinct and
/// reproduces exactly the same runtime identity on every unload/reload.
pub fn layer_entity_id(scene: &str, local: &str) -> String {
    use sha2::{Digest, Sha256};
    let bytes = Sha256::digest(format!("engine.scene-layer.v1:{scene}:{local}").as_bytes());
    let mut id = [0u8; 16];
    id.copy_from_slice(&bytes[..16]);
    id[6] = (id[6] & 15) | 80;
    id[8] = (id[8] & 63) | 128;
    uuid::Uuid::from_bytes(id).to_string()
}
pub fn select_streaming_layers(
    source: &SceneLayers,
    base: &str,
    loaded: &BTreeSet<String>,
    focus: [f32; 3],
) -> Result<BTreeSet<String>, String> {
    validate_scene_layers(source)?;
    if focus.iter().any(|v| !v.is_finite() || v.abs() > 100000.) {
        return Err("Streaming focus must be finite within world bounds".into());
    }
    let mut desired = BTreeSet::new();
    for (id, layer) in &source.layers {
        if !layer.active_in.contains(base) {
            continue;
        }
        let selected = if let Some(region) = &layer.region {
            let margin = if loaded.contains(id) {
                region.unload_margin
            } else {
                region.load_margin
            };
            (0..3).all(|i| focus[i] >= region.min[i] - margin && focus[i] <= region.max[i] + margin)
        } else {
            loaded.contains(id)
        };
        if selected {
            desired.insert(id.clone());
        }
    }
    validate_layer_state(&SceneLayerState {
        loaded: desired.clone(),
    })?;
    Ok(desired)
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<SceneLayers>(
        SCENE_LAYERS,
        json!({
            "description": "Root-world additive scene declaration; referenced scene UUIDs are world members, not local entity references. Layer sources share one ECS/physics world after admission. Region streaming uses an explicit active-scene focus UUID and hysteresis.",
            "fields": {
                "layers": "map source scene UUID -> {active_in:[base scene UUID],initially_loaded?:bool,region?:{min:float3,max:float3,load_margin?:number,unload_margin:number}}",
                "focus": "optional active base entity UUID"
            },
            "limits": { "loaded": 16, "sources": 64 }
        }),
        validate_scene_layers,
    )?;
    builder.register_component::<SceneOrigin>(
        SCENE_ORIGIN,
        json!({
            "scope": "runtime",
            "description": "Coordinator-owned additive source identity; stable namespaced runtime UUID derives from scene and local. Never author this component."
        }),
        |origin| {
            if canonical(&origin.scene) && canonical(&origin.local) {
                Ok(())
            } else {
                Err("Invalid layer origin".into())
            }
        },
    )?;
    builder.register_component::<PersistentEntity>(
        PERSISTENT_ENTITY,
        json!({
            "description": "Explicit root entity and its transform descendants survive layer unload and world transitions. At most 256 entities; all declared entity references must stay in the retained group. Destination collisions fail admission; no automatic overwrite.",
            "fields": {}
        }),
        |_| Ok(()),
    )?;
    builder.register_resource(
        LAYER_STATE,
        SceneLayerState::default(),
        validate_layer_state,
    )?;
    builder.register_resource(
        LAYER_REQUEST,
        SceneLayerRequest::default(),
        validate_layer_request,
    )?;
    builder.model_registry_mut().register_scene_validator(
        "engine.scene_layers.structure@1",
        |scene: &Scene| {
            let mut errors = Vec::new();
            let declarations = scene
                .entities
                .values()
                .filter(|entity| entity.components.contains_key(SCENE_LAYERS))
                .count();
            if declarations > 1 {
                errors.push(Diagnostic::new(
                    "scene_layers_count",
                    "/entities",
                    "At most one scene-layer source is permitted",
                ));
            }
            for (id, entity) in &scene.entities {
                if entity.components.contains_key(PERSISTENT_ENTITY) && entity.parent.is_some() {
                    errors.push(Diagnostic::new(
                        "persistent_root",
                        format!("/entities/{id}/parent"),
                        "Persistent roots cannot have a parent; descendants are retained automatically",
                    ));
                }
            }
            errors
        },
    )?;
    Ok(())
}
