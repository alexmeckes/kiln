//! Validated dormant witnesses are never merged into live shared resources.
use super::*;
use engine_features::{
    SCENE_ORIGIN, SceneLayerState, SceneOrigin, WORLD_LAYER_ARCHIVE, WorldLayerArchive,
};
use engine_model::EntityDef;

/// Base UUID -> layer UUID -> validated frozen witness. Entity ownership is
/// derived from the witness, not from an independently forgeable membership list.
pub type LayerArchives = BTreeMap<String, BTreeMap<String, ArchivedScene>>;

pub(super) fn policy(bundle: &WorldBundle) -> Result<Option<WorldLayerArchive>, String> {
    let values: Vec<_> = bundle.scenes[&bundle.root_scene]
        .entities
        .values()
        .filter_map(|e| e.components.get(WORLD_LAYER_ARCHIVE))
        .collect();
    match values.as_slice() {
        [] => Ok(None),
        [value] => serde_json::from_value((*value).clone())
            .map(Some)
            .map_err(|e| e.to_string()),
        _ => Err("Only one root layer archive policy is permitted".into()),
    }
}

/// Runtime descendants inherit their nearest layer ancestor's lifetime. Root
/// spawns without a scene origin are deliberately not guessed into a layer.
pub(super) fn ordinary_entities(
    scene: &Scene,
    layer: &str,
) -> Result<BTreeMap<String, EntityDef>, String> {
    let keep = layers::persistent_ids(scene)?;
    let mut ids: BTreeSet<String> = scene
        .entities
        .iter()
        .filter_map(|(id, e)| {
            let origin = e
                .components
                .get(SCENE_ORIGIN)
                .and_then(|v| serde_json::from_value::<SceneOrigin>(v.clone()).ok());
            (origin.is_some_and(|o| o.scene == layer) && !keep.contains(id)).then(|| id.clone())
        })
        .collect();
    loop {
        let count = ids.len();
        for (id, entity) in &scene.entities {
            if entity
                .parent
                .as_ref()
                .is_some_and(|parent| ids.contains(parent))
                && !keep.contains(id)
            {
                if let Some(value) = entity.components.get(SCENE_ORIGIN) {
                    let origin: SceneOrigin =
                        serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
                    if origin.scene != layer {
                        return Err(
                            "A retained layer cannot own a descendant from another layer".into(),
                        );
                    }
                }
                ids.insert(id.clone());
            }
        }
        if ids.len() == count {
            break;
        }
    }
    Ok(ids
        .into_iter()
        .map(|id| (id.clone(), scene.entities[&id].clone()))
        .collect())
}
fn error(message: impl Into<String>) -> SessionError {
    SessionError::new("layer_archive", message, json!({}))
}

impl WorldSession {
    pub(super) fn layer_archive_budget(
        &self,
        archives: &LayerArchives,
    ) -> Result<(), SessionError> {
        if archives.is_empty() {
            return Ok(());
        }
        let policy = policy(&self.bundle)
            .map_err(error)?
            .ok_or_else(|| error("No layer retention policy"))?;
        for (base, entries) in archives {
            if entries.is_empty()
                || entries.iter().any(|(layer, _)| {
                    !policy.layers.contains(layer)
                        || self
                            .layers
                            .source
                            .layers
                            .get(layer)
                            .is_none_or(|s| !s.active_in.contains(base))
                })
            {
                return Err(error(
                    "Dormant layer is outside the declared base/source membership",
                ));
            }
        }
        let bytes = serde_json::to_vec(archives)
            .map_err(|e| error(e.to_string()))?
            .len();
        if bytes > policy.max_bytes as usize {
            return Err(SessionError::new(
                "layer_archive_size",
                "Layer retention budget exceeded; no dormant state was evicted",
                json!({"bytes":bytes,"maximum":policy.max_bytes}),
            ));
        }
        Ok(())
    }

    pub(super) fn capture_layers(
        &self,
        archives: &mut LayerArchives,
        selected: &BTreeSet<String>,
    ) -> Result<(), SessionError> {
        let Some(policy) = policy(&self.bundle).map_err(error)? else {
            return Ok(());
        };
        let selected: Vec<_> = selected.intersection(&policy.layers).collect();
        if selected.is_empty() {
            return Ok(());
        }
        let witness = self.capture_archive()?;
        for layer in selected {
            ordinary_entities(&witness.checkpoint.scene, layer).map_err(error)?;
            archives
                .entry(self.active_scene.clone())
                .or_default()
                .insert(layer.clone(), witness.clone());
        }
        Ok(())
    }

    pub(super) fn take_layer_entities(
        &self,
        archives: &mut LayerArchives,
        base: &str,
        layer: &str,
    ) -> Result<Option<BTreeMap<String, EntityDef>>, String> {
        let Some(witness) = archives
            .get_mut(base)
            .and_then(|entries| entries.remove(layer))
        else {
            return Ok(None);
        };
        if archives[base].is_empty() {
            archives.remove(base);
        }
        let restored = self
            .builder
            .clone()
            .restore_checkpoint(self.bundle.scenes[base].clone(), witness.checkpoint)?;
        let resumed = restored.dormant_candidate(self.session_tick)?;
        ordinary_entities(&resumed.world().scene()?, layer).map(Some)
    }

    pub(super) fn validate_layer_archives(&self) -> Result<(), SessionError> {
        self.layer_archive_budget(&self.layer_archives)?;
        for (base, entries) in &self.layer_archives {
            for (layer, witness) in entries {
                if witness.session_tick > self.session_tick
                    || witness.checkpoint.tick != witness.session_tick
                    || witness.transition_sequence > self.transition_sequence
                    || witness.checkpoint.seed != self.active.engine().seed()
                    || (base == &self.active_scene && self.loaded_layers().contains(layer))
                {
                    return Err(error(
                        "Dormant layer has an invalid clock, identity or active membership",
                    ));
                }
                let restored = self
                    .builder
                    .clone()
                    .restore_checkpoint(
                        self.bundle.scenes[base].clone(),
                        witness.checkpoint.clone(),
                    )
                    .map_err(error)?;
                Self::check_idle_request(&restored)?;
                layers::validate_live(
                    &self.layers,
                    &self.bundle,
                    base,
                    restored.world(),
                    self.builder.model_registry(),
                )
                .map_err(error)?;
                let context = restored
                    .world()
                    .resource::<SessionContext>()
                    .ok_or_else(|| error("Dormant layer context missing"))?;
                let entry_valid = if witness.transition_sequence == 0 {
                    base == &self.definition.entry_scene
                        && context.entry_transition.is_none()
                        && context.entry_anchor.is_none()
                } else {
                    context.entry_transition.as_ref().is_some_and(|edge| {
                        self.definition.transitions.get(edge).is_some_and(|e| {
                            e.to == *base && e.entry_anchor == context.entry_anchor
                        })
                    })
                };
                if !entry_valid
                    || context.world_id != self.bundle.root_scene
                    || context.scene_id != *base
                    || context.transition_sequence != witness.transition_sequence
                    || !restored
                        .world()
                        .resource::<SceneLayerState>()
                        .is_some_and(|s| s.loaded.contains(layer))
                {
                    return Err(error(
                        "Dormant layer witness context or membership disagrees",
                    ));
                }
                ordinary_entities(&restored.world().scene().map_err(error)?, layer)
                    .map_err(error)?;
            }
        }
        Ok(())
    }
}
