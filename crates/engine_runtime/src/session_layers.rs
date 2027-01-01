//! Additive scenes use the same frozen-source, independently admitted candidate
//! as level travel. Layer loading never runs scene startup or advances a tick.
use super::*;
use engine_features::{
    MAX_PERSISTENT_ENTITIES, PERSISTENT_ENTITY, SCENE_LAYERS, SCENE_ORIGIN, SceneLayerRequest,
    SceneLayerState, SceneLayers, SceneOrigin, layer_entity_id,
};
use engine_model::EntityDef;

/// Immutable derived membership avoids decoding declarations and hashing source
/// UUIDs during every tick. It is rebuilt from validated source, never saved.
pub(super) struct LayerCatalog {
    pub source: SceneLayers,
    pub source_entity_id: Option<String>,
    pub origins: BTreeMap<String, SceneOrigin>,
    pub shared_clock: bool,
    /// Transient cache of the last `(world_instance_id, world_swap_epoch, persistent_epoch, base)`
    /// that passed `validate_live` (never serialized or part of checkpoints).
    validated_live: std::sync::Mutex<Option<(u64, u64, u64, String)>>,
}
impl LayerCatalog {
    pub fn new(bundle: &WorldBundle) -> Result<Self, String> {
        let (source, source_entity_id) = source_with_id(bundle)?;
        let mut origins = BTreeMap::new();
        for scene in source.layers.keys() {
            for local in bundle.scenes[scene].entities.keys() {
                let id = layer_entity_id(scene, local);
                if origins
                    .insert(
                        id,
                        SceneOrigin {
                            scene: scene.clone(),
                            local: local.clone(),
                        },
                    )
                    .is_some()
                {
                    return Err("Layer namespace collision".into());
                }
            }
        }
        Ok(Self {
            source,
            source_entity_id,
            origins,
            shared_clock: uses_shared_clock(bundle),
            validated_live: std::sync::Mutex::new(None),
        })
    }
}

fn source_with_id(bundle: &WorldBundle) -> Result<(SceneLayers, Option<String>), String> {
    let root = bundle
        .scenes
        .get(&bundle.root_scene)
        .ok_or("World root is missing")?;
    let mut found: Option<(&String, &Value)> = None;
    for (id, entity) in &root.entities {
        if let Some(value) = entity.components.get(SCENE_LAYERS) {
            if found.is_some() {
                return Err("Only one root scene-layer source is permitted".into());
            }
            found = Some((id, value));
        }
    }
    match found {
        None => Ok((SceneLayers::default(), None)),
        Some((id, value)) => {
            let parsed = SceneLayers::deserialize(value).map_err(|e| e.to_string())?;
            Ok((parsed, Some(id.clone())))
        }
    }
}

pub(super) fn source(bundle: &WorldBundle) -> Result<SceneLayers, String> {
    source_with_id(bundle).map(|(source, _)| source)
}
pub(super) fn validate_bundle(
    bundle: &WorldBundle,
    definition: &WorldDefinition,
) -> Result<SceneLayers, String> {
    let source = source(bundle)?;
    engine_features::validate_scene_layers(&source)?;
    for (scene_id, scene) in &bundle.scenes {
        for entity in scene.entities.values() {
            if entity.components.contains_key(SCENE_ORIGIN) {
                return Err(
                    "Scene-origin components are runtime-owned and cannot be authored".into(),
                );
            }
            if scene_id != &bundle.root_scene && entity.components.contains_key(SCENE_LAYERS) {
                return Err("Only the world root may define additive layers".into());
            }
        }
    }
    for (id, layer) in &source.layers {
        if !definition.scenes.contains_key(id)
            || id == &bundle.root_scene
            || id == &definition.entry_scene
        {
            return Err(
                "Additive layers require declared non-root, non-entry source scenes".into(),
            );
        }
        if layer
            .active_in
            .iter()
            .any(|base| !definition.scenes.contains_key(base) || source.layers.contains_key(base))
        {
            return Err("Layer active_in must name playable base scenes, not other layers".into());
        }
        if definition
            .transitions
            .values()
            .any(|edge| &edge.from == id || &edge.to == id)
        {
            return Err("Additive layer sources cannot be ordinary transition endpoints".into());
        }
    }
    let mut persistent_owners = BTreeMap::new();
    for (base, scene) in &bundle.scenes {
        if source.layers.contains_key(base) {
            continue;
        }
        for id in persistent_ids(scene)? {
            if let Some(previous) = persistent_owners.insert(id.clone(), base.clone()) {
                return Err(format!(
                    "Persistent UUID {id} is ambiguous across base scenes {previous} and {base}"
                ));
            }
        }
    }
    for base in definition
        .scenes
        .keys()
        .filter(|id| !source.layers.contains_key(*id))
    {
        let count = source
            .layers
            .values()
            .filter(|layer| layer.active_in.contains(base) && layer.initially_loaded)
            .count();
        if count > engine_features::MAX_LOADED_LAYERS {
            return Err("Too many initially loaded layers".into());
        }
    }
    Ok(source)
}

fn remapped_layer(
    bundle: &WorldBundle,
    id: &str,
    registry: &ComponentRegistry,
) -> Result<BTreeMap<String, EntityDef>, String> {
    let scene = bundle.scenes.get(id).ok_or("Unknown layer source")?;
    let map: BTreeMap<_, _> = scene
        .entities
        .keys()
        .map(|local| (local.clone(), layer_entity_id(id, local)))
        .collect();
    scene
        .entities
        .iter()
        .map(|(local, entity)| {
            let mut entity = entity.clone();
            entity.parent = entity.parent.map(|parent| map[&parent].clone());
            engine_features::prefab::remap_entity_references(&mut entity, &map, registry)
                .map_err(|e| serde_json::to_string(&e).unwrap())?;
            entity.components.insert(
                SCENE_ORIGIN.into(),
                serde_json::to_value(SceneOrigin {
                    scene: id.into(),
                    local: local.clone(),
                })
                .unwrap(),
            );
            Ok((map[local].clone(), entity))
        })
        .collect()
}

pub(super) fn persistent_ids(scene: &Scene) -> Result<BTreeSet<String>, String> {
    let mut keep: BTreeSet<_> = scene
        .entities
        .iter()
        .filter(|(_, entity)| entity.components.contains_key(PERSISTENT_ENTITY))
        .map(|(id, _)| id.clone())
        .collect();
    loop {
        let before = keep.len();
        for (id, entity) in &scene.entities {
            if entity
                .parent
                .as_ref()
                .is_some_and(|parent| keep.contains(parent))
            {
                keep.insert(id.clone());
            }
        }
        if keep.len() > MAX_PERSISTENT_ENTITIES {
            return Err("Persistent entity groups exceed 256 entities".into());
        }
        if before == keep.len() {
            break;
        }
    }
    Ok(keep)
}
fn persistent_ids_live(world: &engine_core::EngineWorld) -> Result<BTreeSet<String>, String> {
    if !world.has_component_type::<engine_features::PersistentEntity>() {
        return Ok(BTreeSet::new());
    }
    let mut keep: BTreeSet<String> = world
        .iter::<engine_features::PersistentEntity>()
        .map(|(id, _)| id.to_owned())
        .collect();
    if keep.is_empty() {
        return Ok(keep);
    }
    if keep.len() > MAX_PERSISTENT_ENTITIES {
        return Err("Persistent entity groups exceed 256 entities".into());
    }
    let handles = world.handles();
    loop {
        let before = keep.len();
        for &handle in handles {
            if let Some(parent) = world.parent_by_handle(handle)
                && keep.contains(parent)
                && let Some(id) = world.entity_id(handle)
            {
                keep.insert(id.to_owned());
            }
        }
        if keep.len() > MAX_PERSISTENT_ENTITIES {
            return Err("Persistent entity groups exceed 256 entities".into());
        }
        if before == keep.len() {
            break;
        }
    }
    Ok(keep)
}
pub(super) fn persistent_entities(
    world: &engine_core::EngineWorld,
    registry: &ComponentRegistry,
) -> Result<BTreeMap<String, EntityDef>, String> {
    let ids = persistent_ids_live(world)?;
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let identity: BTreeMap<_, _> = ids.iter().map(|id| (id.clone(), id.clone())).collect();
    ids.into_iter()
        .map(|id| {
            let mut entity = world.encode_entity_checked(&id)?;
            if entity.components.contains_key(WORLD)
                || entity.components.contains_key(SCENE_LAYERS)
                || entity
                    .components
                    .contains_key(engine_features::background::WORLD_BACKGROUND)
            {
                return Err("World definitions cannot be persistent entities".into());
            }
            engine_features::prefab::remap_entity_references(&mut entity, &identity, registry)
                .map_err(|errors| {
                    format!(
                        "Persistent group has outgoing references: {}",
                        serde_json::to_string(&errors).unwrap()
                    )
                })?;
            Ok((id, entity))
        })
        .collect()
}

/// Keep retained group membership authoritative on a reload, including children
/// deliberately despawned while the layer was absent.
pub(super) fn exclude_retained_groups(
    entities: &mut BTreeMap<String, EntityDef>,
    retained: &BTreeSet<String>,
) {
    let mut skip: BTreeSet<String> = entities
        .iter()
        .filter(|(id, e)| retained.contains(*id) && e.components.contains_key(PERSISTENT_ENTITY))
        .map(|(id, _)| id.clone())
        .collect();
    loop {
        let previous = skip.len();
        for (id, entity) in entities.iter() {
            if entity.parent.as_ref().is_some_and(|id| skip.contains(id)) {
                skip.insert(id.clone());
            }
        }
        if previous == skip.len() {
            break;
        }
    }
    entities.retain(|id, _| !skip.contains(id));
}

pub(super) fn initial_entities(
    bundle: &WorldBundle,
    base: &str,
    registry: &ComponentRegistry,
    mut retained: BTreeMap<String, EntityDef>,
) -> Result<(BTreeMap<String, EntityDef>, SceneLayerState), String> {
    let source = source(bundle)?;
    let loaded: BTreeSet<_> = source
        .layers
        .iter()
        .filter(|(_, layer)| layer.active_in.contains(base) && layer.initially_loaded)
        .map(|(id, _)| id.clone())
        .collect();
    let retained_ids = retained.keys().cloned().collect();
    for id in &loaded {
        let mut entities = remapped_layer(bundle, id, registry)?;
        exclude_retained_groups(&mut entities, &retained_ids);
        for (entity_id, entity) in entities {
            // A persistent entity returning to its source layer retains its live
            // component values; it is never replaced by its authored defaults.
            retained.entry(entity_id).or_insert(entity);
        }
    }
    let base_scene = &bundle.scenes[base];
    // Returning persistent roots replace their whole authored group, including
    // deletions. UUIDs belonging to unrelated destination entities cannot merge.
    let mut replaced_roots = base_scene.clone();
    for (id, entity) in &mut replaced_roots.entities {
        if !retained.get(id).is_some_and(|e| {
            e.components.contains_key(PERSISTENT_ENTITY) && !e.components.contains_key(SCENE_ORIGIN)
        }) {
            entity.components.remove(PERSISTENT_ENTITY);
        }
    }
    let returning = persistent_ids(&replaced_roots)?;
    for (id, entity) in &retained {
        if base_scene.entities.contains_key(id)
            && (!returning.contains(id) || entity.components.contains_key(SCENE_ORIGIN))
        {
            return Err(
                "Persistent/additive entity UUID collides with an unrelated destination entity"
                    .into(),
            );
        }
    }
    for (id, entity) in &base_scene.entities {
        if !returning.contains(id) {
            retained.insert(id.clone(), entity.clone());
        }
    }
    Ok((retained, SceneLayerState { loaded }))
}

/// Composition opts into a continuous world clock. Legacy replacement-only
/// campaigns keep their existing scene-relative clock semantics.
pub(super) fn uses_shared_clock(bundle: &WorldBundle) -> bool {
    bundle.scenes.values().any(|scene| {
        scene.entities.values().any(|entity| {
            entity.components.contains_key(SCENE_LAYERS)
                || entity
                    .components
                    .contains_key(engine_features::background::WORLD_BACKGROUND)
                || entity
                    .components
                    .contains_key(engine_features::WORLD_ARCHIVE)
                || entity.components.contains_key(PERSISTENT_ENTITY)
        })
    })
}

pub(super) fn validate_live(
    catalog: &LayerCatalog,
    bundle: &WorldBundle,
    base: &str,
    world: &engine_core::EngineWorld,
    registry: &ComponentRegistry,
) -> Result<(), String> {
    let source = &catalog.source;
    // Streaming focus transform can move every tick without changing persistent/layer epochs.
    let has_streaming_region = source
        .layers
        .values()
        .any(|layer| layer.active_in.contains(base) && layer.region.is_some());
    if has_streaming_region {
        let focus = source
            .focus
            .as_deref()
            .ok_or("Streaming requires an explicit focus")?;
        world
            .world_transform(focus)
            .map_err(|e| format!("Streaming focus {focus}: {e}"))?;
    }
    let cache_key = (
        world.world_instance_id(),
        world.world_swap_epoch(),
        world.persistent_epoch(),
    );
    if catalog
        .validated_live
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .is_some_and(|(wid, swap, persistent, cached_base)| {
            (*wid, *swap, *persistent) == cache_key && cached_base == base
        })
    {
        return Ok(());
    }
    let state = world
        .resource::<SceneLayerState>()
        .ok_or("Missing scene-layer state")?;
    engine_features::validate_layer_state(state)?;
    for id in &state.loaded {
        if source
            .layers
            .get(id)
            .is_none_or(|layer| !layer.active_in.contains(base))
        {
            return Err("Loaded layer is unavailable in this base scene".into());
        }
    }
    let has_persistent = world.has_component_type::<engine_features::PersistentEntity>();
    let persistent = if has_persistent {
        persistent_ids_live(world)?
    } else {
        BTreeSet::new()
    };
    if world.has_component_type::<SceneOrigin>() {
        for (id, origin) in world.iter::<SceneOrigin>() {
            if catalog.origins.get(id) != Some(origin)
                || (!state.loaded.contains(&origin.scene) && !persistent.contains(id))
            {
                return Err(format!("Invalid or unowned additive origin on {id}"));
            }
        }
    }
    for id in catalog.origins.keys() {
        if let Some(view) = world.entity_view(id)
            && view.get::<SceneOrigin>().is_none()
        {
            return Err(format!("Invalid or unowned additive origin on {id}"));
        }
    }
    let valid_source = if world.has_component_type::<SceneLayers>() {
        let mut iter = world.iter::<SceneLayers>();
        match (
            base == bundle.root_scene,
            catalog.source_entity_id.as_deref(),
        ) {
            (true, Some(expected_id)) => matches!(
                (iter.next(), iter.next()),
                (Some((id, live_source)), None) if id == expected_id && live_source == source
            ),
            _ => iter.next().is_none(),
        }
    } else {
        !(base == bundle.root_scene && catalog.source_entity_id.is_some())
    };
    if !valid_source {
        return Err("Runtime scene-layer source differs from its pinned definition".into());
    }
    // Also enforce closed persistent references even before a transition is
    // requested, so corrupted saves do not postpone failure until later travel.
    persistent_entities(world, registry)?;
    *catalog
        .validated_live
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
        Some((cache_key.0, cache_key.1, cache_key.2, base.to_owned()));
    Ok(())
}

impl WorldSession {
    /// Inspect the exact loaded set without exporting the ECS or physics bytes.
    pub fn loaded_layers(&self) -> BTreeSet<String> {
        self.active
            .engine()
            .world()
            .resource::<SceneLayerState>()
            .map(|state| state.loaded.clone())
            .unwrap_or_default()
    }
    /// Prepare one atomic additive load/unload batch against the current epoch.
    /// The returned candidate uses the ordinary take_prepared/activate protocol,
    /// including asset admission and unchanged-source checks in browser hosts.
    pub fn prepare_layers(
        &mut self,
        request: SceneLayerRequest,
        epoch: u32,
    ) -> Result<TransitionTicket, SessionError> {
        self.guard_epoch(epoch)?;
        if self.pending.is_some() || self.failure.is_some() {
            return Err(SessionError::new(
                "transition_busy",
                "Activate or cancel the pending operation first",
                json!({}),
            ));
        }
        engine_features::validate_layer_request(&request)
            .map_err(|e| SessionError::new("layer_request", e, json!({})))?;
        let next_epoch = self.next_epoch()?;
        self.validate_admission()?;
        let result = (|| {
            self.check_context(
                self.active.engine(),
                &self.active_scene,
                self.transition_sequence,
                self.active_entry.as_deref(),
            )?;
            let source = &self.layers.source;
            let mut loaded = self.loaded_layers();
            for id in request.load.iter().chain(&request.unload) {
                if source
                    .layers
                    .get(id)
                    .is_none_or(|layer| !layer.active_in.contains(&self.active_scene))
                {
                    return Err(SessionError::new(
                        "layer_membership",
                        "Layer is not available in this base scene",
                        json!({"layer":id}),
                    ));
                }
            }
            for id in &request.unload {
                loaded.remove(id);
            }
            loaded.extend(request.load.iter().cloned());
            engine_features::validate_layer_state(&SceneLayerState {
                loaded: loaded.clone(),
            })
            .map_err(|e| SessionError::new("layer_budget", e, json!({})))?;
            let previous = self.loaded_layers();
            let unloading: BTreeSet<_> = previous.difference(&loaded).cloned().collect();
            let mut layer_archives = self.layer_archives.clone();
            let mut additions = BTreeMap::new();
            for id in loaded.difference(&previous) {
                let fragment = self
                    .take_layer_entities(&mut layer_archives, &self.active_scene, id)
                    .map_err(|e| {
                        SessionError::new("layer_archive_admission", e, json!({"layer":id}))
                    })?;
                additions.extend(match fragment {
                    Some(fragment) => fragment,
                    None => remapped_layer(&self.bundle, id, self.builder.model_registry())
                        .map_err(|e| SessionError::new("layer_source", e, json!({"layer":id})))?,
                });
            }
            self.capture_layers(&mut layer_archives, &unloading)?;
            let engine = self
                .active
                .engine()
                .edited_candidate(|world| {
                    let keep = persistent_ids_live(world)?;
                    let mut removing: BTreeSet<String> =
                        if world.has_component_type::<SceneOrigin>() {
                            world
                                .iter::<SceneOrigin>()
                                .filter(|(id, origin)| {
                                    unloading.contains(&origin.scene) && !keep.contains(*id)
                                })
                                .map(|(id, _)| id.to_owned())
                                .collect()
                        } else {
                            BTreeSet::new()
                        };
                    // Runtime-spawned descendants share their parent's lifetime.
                    // Explicit persistent roots have no parent and cannot be swept
                    // into this transitive removal by accident.
                    if !removing.is_empty() {
                        let all_ids = world.ids();
                        loop {
                            let count = removing.len();
                            for id in &all_ids {
                                if world
                                    .parent(id)
                                    .is_some_and(|parent| removing.contains(parent))
                                {
                                    removing.insert(id.clone());
                                }
                            }
                            if count == removing.len() {
                                break;
                            }
                        }
                    }
                    for id in &removing {
                        if world.contains(id) {
                            world.despawn(id)?;
                        }
                    }
                    exclude_retained_groups(&mut additions, &keep);
                    additions.retain(|id, _| !keep.contains(id));
                    world.spawn_batch(additions)?;
                    *world
                        .resource_mut::<SceneLayerState>()
                        .ok_or("Missing layer state")? = SceneLayerState { loaded };
                    *world
                        .resource_mut::<SceneLayerRequest>()
                        .ok_or("Missing layer request")? = SceneLayerRequest::default();
                    Ok(())
                })
                .map_err(|e| SessionError::new("layer_admission", e, json!({})))?;
            self.check_context(
                &engine,
                &self.active_scene,
                self.transition_sequence,
                self.active_entry.as_deref(),
            )?;
            self.check_archived_save_admission(
                &engine,
                &self.active_scene,
                self.transition_sequence,
                &self.archives,
                &layer_archives,
            )?;
            let ticket = TransitionTicket {
                kind: SessionOperation::Layers,
                epoch: next_epoch,
                edge: String::new(),
                from: self.active_scene.clone(),
                to: self.active_scene.clone(),
                sequence: self.transition_sequence,
                source_state_hash: self
                    .active
                    .engine()
                    .state_hash()
                    .map_err(|e| SessionError::new("layer_source", e, json!({})))?,
                world_revision: self.revision.clone(),
            };
            Ok(PreparedScene {
                simulation: Simulation { engine },
                ticket,
                owner: self.owner.clone(),
                archives: None,
                layer_archives,
            })
        })();
        self.epoch = next_epoch;
        match result {
            Ok(candidate) => {
                let ticket = candidate.ticket.clone();
                self.pending = Some(ticket.clone());
                self.prepared = Some(candidate);
                Ok(ticket)
            }
            Err(error) => {
                self.failure = Some(error.clone());
                Err(error)
            }
        }
    }
    pub(super) fn prepare_requested_layers(&mut self) -> Result<(), SessionError> {
        let pending_request = self
            .active
            .engine()
            .world()
            .resource::<SceneLayerRequest>()
            .filter(|r| !r.load.is_empty() || !r.unload.is_empty())
            .cloned();
        if let Some(request) = pending_request {
            self.prepare_layers(request, self.epoch)?;
            return Ok(());
        }
        let source = &self.layers.source;
        if !source
            .layers
            .values()
            .any(|layer| layer.active_in.contains(&self.active_scene) && layer.region.is_some())
        {
            return Ok(());
        }
        let focus_id = source.focus.as_deref().ok_or_else(|| {
            SessionError::new(
                "streaming_focus",
                "Streaming requires an explicit focus",
                json!({}),
            )
        })?;
        let focus = self
            .active
            .engine()
            .world()
            .world_transform(focus_id)
            .map_err(|e| SessionError::new("streaming_focus", e, json!({"entity":focus_id})))?
            .translation;
        let loaded = self.loaded_layers();
        let desired =
            engine_features::select_streaming_layers(source, &self.active_scene, &loaded, focus)
                .map_err(|e| SessionError::new("streaming_budget", e, json!({})))?;
        if desired != loaded {
            self.prepare_layers(
                SceneLayerRequest {
                    load: desired.difference(&loaded).cloned().collect(),
                    unload: loaded.difference(&desired).cloned().collect(),
                },
                self.epoch,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod persistent_validation_tests {
    use super::*;
    use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
    use engine_features::FeaturesPlugin;

    const ROOT: &str = "c1000000-0000-4000-8000-000000000001";
    const WORLD_ENTITY: &str = "c1000000-0000-4000-8000-000000000002";
    const HERO: &str = "c1000000-0000-4000-8000-000000000003";
    const CAM: &str = "c1000000-0000-4000-8000-000000000004";
    const PROP: &str = "c1000000-0000-4000-8000-000000000005";

    fn persistent_world_bundle() -> WorldBundle {
        let root_scene: Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": ROOT,
            "label": "Persistent Root",
            "entities": {
                WORLD_ENTITY: {
                    "label": "World",
                    "parent": null,
                    "components": {
                        WORLD: {
                            "entry_scene": ROOT,
                            "scenes": {
                                ROOT: { "path": "root.scene.json" }
                            },
                            "transitions": {}
                        }
                    }
                },
                HERO: {
                    "label": "Hero",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {"translation": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
                        PERSISTENT_ENTITY: {}
                    }
                },
                CAM: {
                    "label": "Cam",
                    "parent": HERO,
                    "components": {
                        "engine.transform3d@1": {"translation": [0, 2, 5], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
                        "engine.follow_camera@1": {"target": HERO, "distance": 5.0, "enabled": true}
                    }
                },
                PROP: {
                    "label": "Prop",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {"translation": [4, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]}
                    }
                }
            }
        }))
        .unwrap();
        WorldBundle {
            format: "engine-world".into(),
            version: 1,
            root_scene: ROOT.into(),
            scenes: BTreeMap::from([(ROOT.into(), root_scene)]),
        }
    }

    #[test]
    fn persistent_validation_caches_clean_ticks_and_catches_mid_session_outgoing_ref() {
        let bundle = persistent_world_bundle();
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder
            .add_system(
                SystemDescriptor::new("step_prop_then_corrupt_persistent")
                    .writes(engine_model::TRANSFORM)
                    .writes("engine.follow_camera@1"),
                |world, ctx| {
                    if let Some(t) = world.get_mut::<Transform>(PROP) {
                        t.translation[0] += 1.0;
                    }
                    // On tick 3, point a persistent child's FollowCamera at a non-persistent entity.
                    if ctx.tick == 2
                        && let Some(cam) = world.get_mut::<engine_features::FollowCamera>(CAM)
                    {
                        cam.target = PROP.into();
                    }
                    Ok(())
                },
            )
            .unwrap();

        let mut session = WorldSession::from_builder(bundle, 1, builder).unwrap();
        let epoch0 = session.active().engine().world().persistent_epoch();

        // Ticks 0 and 1 only mutate PROP Transform: persistent_epoch stays unchanged and validation hits cache.
        session.step(InputState::default()).unwrap();
        assert_eq!(session.active().engine().world().persistent_epoch(), epoch0);
        session.step(InputState::default()).unwrap();
        assert_eq!(session.active().engine().world().persistent_epoch(), epoch0);

        // Tick 2 mutates FollowCamera (an entity-reference component): persistent_epoch advances and catches the outgoing reference.
        let err = session.step(InputState::default()).unwrap_err();
        assert_eq!(err.code, "scene_layers");
        assert!(
            err.message
                .contains("Persistent group has outgoing references"),
            "unexpected error: {err:?}"
        );
    }
}
