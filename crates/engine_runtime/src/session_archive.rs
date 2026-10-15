//! Dormant checkpoints publish only with successful destination activation.
use super::*;
use engine_features::{WORLD_ARCHIVE, WorldArchive};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ArchivedScene {
    pub session_tick: u64,
    pub transition_sequence: u64,
    pub checkpoint: engine_core::Checkpoint,
}

pub(super) fn policy(bundle: &WorldBundle) -> Result<Option<WorldArchive>, String> {
    let values: Vec<_> = bundle.scenes[&bundle.root_scene]
        .entities
        .values()
        .filter_map(|entity| entity.components.get(WORLD_ARCHIVE))
        .collect();
    match values.as_slice() {
        [] => Ok(None),
        [value] => serde_json::from_value((*value).clone())
            .map(Some)
            .map_err(|error| error.to_string()),
        _ => Err("Only one world archive policy is permitted".into()),
    }
}

pub(super) fn validate_policy(
    bundle: &WorldBundle,
    layers: &engine_features::SceneLayers,
) -> Result<(), String> {
    if let Some(policy) = policy(bundle)? {
        for id in &policy.scenes {
            if layers.layers.contains_key(id) {
                return Err("World archives retain complete base scenes; standalone layer unload retention is not selected by this policy".into());
            }
        }
    }
    Ok(())
}

impl WorldSession {
    pub(super) fn archive_budget(
        &self,
        archives: &BTreeMap<String, ArchivedScene>,
    ) -> Result<(), SessionError> {
        let policy =
            policy(&self.bundle).map_err(|e| SessionError::new("archive_policy", e, json!({})))?;
        if archives.is_empty() {
            return Ok(());
        }
        let policy = policy.ok_or_else(|| {
            SessionError::new("archive_policy", "World has no archive policy", json!({}))
        })?;
        if archives.keys().any(|id| !policy.scenes.contains(id)) {
            return Err(SessionError::new(
                "archive_policy",
                "Archive contains an undeclared scene",
                json!({}),
            ));
        }
        let bytes = serde_json::to_vec(archives)
            .map_err(|e| SessionError::new("archive_size", e.to_string(), json!({})))?
            .len();
        if bytes > policy.max_bytes as usize {
            return Err(SessionError::new(
                "archive_size",
                "Dormant scene budget exceeded; no archive was evicted",
                json!({"bytes":bytes,"maximum":policy.max_bytes}),
            ));
        }
        Ok(())
    }

    pub(super) fn capture_archive(&self) -> Result<ArchivedScene, SessionError> {
        let mut source = self
            .active
            .engine()
            .restored_candidate(
                self.active
                    .try_checkpoint()
                    .map_err(|e| SessionError::new("archive_source", e, json!({})))?,
            )
            .map_err(|e| SessionError::new("archive_source", e, json!({})))?;
        // A queued travel request is consumed by admission, never replayed on
        // reentry. Clear only control requests, retaining all game deliveries.
        source
            .replace_resources(BTreeMap::from([
                (
                    SESSION_TRANSITION.into(),
                    json!(SessionTransition::default()),
                ),
                (LAYER_REQUEST.into(), json!(SceneLayerRequest::default())),
            ]))
            .map_err(|e| SessionError::new("archive_source", e, json!({})))?;
        Ok(ArchivedScene {
            session_tick: self.session_tick,
            transition_sequence: self.transition_sequence,
            checkpoint: source
                .checkpoint()
                .map_err(|e| SessionError::new("archive_source", e, json!({})))?,
        })
    }

    pub(super) fn archives_for_transition(
        &self,
        destination: &str,
    ) -> Result<BTreeMap<String, ArchivedScene>, SessionError> {
        let mut archives = self.archives.clone();
        archives.remove(destination);
        if self.active_scene != destination
            && policy(&self.bundle)
                .map_err(|e| SessionError::new("archive_policy", e, json!({})))?
                .is_some_and(|p| p.scenes.contains(&self.active_scene))
        {
            archives.insert(self.active_scene.clone(), self.capture_archive()?);
        }
        self.archive_budget(&archives)?;
        Ok(archives)
    }

    pub(super) fn archived_destination(
        &self,
        destination: &str,
        resources: BTreeMap<String, Value>,
        retained: BTreeMap<String, engine_model::EntityDef>,
    ) -> Result<Option<engine_core::Engine>, String> {
        let current;
        let archive = if destination == self.active_scene
            && policy(&self.bundle)?.is_some_and(|p| p.scenes.contains(destination))
        {
            current = self.capture_archive().map_err(|e| e.to_string())?;
            &current
        } else if let Some(archive) = self.archives.get(destination) {
            archive
        } else {
            return Ok(None);
        };
        let restored = self.builder.clone().restore_checkpoint(
            self.bundle.scenes[destination].clone(),
            archive.checkpoint.clone(),
        )?;
        let restored = restored.dormant_candidate(self.session_tick)?;
        let old_persistent =
            layers::persistent_entities(restored.world(), self.builder.model_registry())?;
        for id in retained.keys() {
            if restored.world().contains(id) && !old_persistent.contains_key(id) {
                return Err(
                    "Retained persistent UUID collides with an archived ordinary entity".into(),
                );
            }
        }
        let restored = restored.edited_candidate_with_resources(resources, |world| {
            for id in old_persistent.keys() {
                if world.contains(id) {
                    world.despawn(id)?;
                }
            }
            world.spawn_batch(retained)?;
            Ok(())
        })?;
        Ok(Some(restored))
    }

    pub(super) fn check_archived_save_admission(
        &self,
        engine: &engine_core::Engine,
        destination: &str,
        sequence: u64,
        archives: &BTreeMap<String, ArchivedScene>,
        layer_archives: &LayerArchives,
    ) -> Result<(), SessionError> {
        self.layer_archive_budget(layer_archives)?;
        if layer_archives.is_empty()
            && policy(&self.bundle)
                .map_err(|e| SessionError::new("archive_policy", e, json!({})))?
                .is_none()
        {
            return Ok(());
        }
        // Preflight a maximum-label envelope before publication. Successful travel
        // must not introduce dormant state that makes an ordinary save impossible.
        Self::check_save_size(&SessionSave {
            format: "engine-session-save".into(),
            version: 1,
            label: "x".repeat(128),
            world_id: self.bundle.root_scene.clone(),
            world_revision: self.revision.clone(),
            active_scene: destination.into(),
            session_tick: self.session_tick,
            transition_sequence: sequence,
            checkpoint: engine
                .checkpoint()
                .map_err(|e| SessionError::new("archive_admission", e, json!({})))?,
            checksum: "0".repeat(64),
            archives: archives.clone(),
            layer_archives: layer_archives.clone(),
        })
    }

    pub(super) fn validate_archives(&self) -> Result<(), SessionError> {
        self.archive_budget(&self.archives)?;
        for (id, archive) in &self.archives {
            if id == &self.active_scene
                || archive.session_tick > self.session_tick
                || archive.checkpoint.tick != archive.session_tick
                || archive.transition_sequence >= self.transition_sequence
                || archive.checkpoint.seed != self.active.engine().seed()
            {
                return Err(SessionError::new(
                    "archive_identity",
                    "Dormant scene identity or clock is invalid",
                    json!({"scene":id}),
                ));
            }
            let restored = self
                .builder
                .clone()
                .restore_checkpoint(self.bundle.scenes[id].clone(), archive.checkpoint.clone())
                .map_err(|e| SessionError::new("archive_restore", e, json!({"scene":id})))?;
            Self::check_idle_request(&restored)?;
            layers::validate_live(
                &self.layers,
                &self.bundle,
                id,
                restored.world(),
                self.builder.model_registry(),
            )
            .map_err(|e| SessionError::new("archive_restore", e, json!({"scene":id})))?;
            let context = restored
                .world()
                .resource::<SessionContext>()
                .ok_or_else(|| {
                    SessionError::new(
                        "archive_context",
                        "Missing dormant session context",
                        json!({"scene":id}),
                    )
                })?;
            let entry_valid = if archive.transition_sequence == 0 {
                id == &self.definition.entry_scene
                    && context.entry_transition.is_none()
                    && context.entry_anchor.is_none()
            } else {
                context.entry_transition.as_ref().is_some_and(|edge| {
                    self.definition.transitions.get(edge).is_some_and(|edge| {
                        edge.to == *id && edge.entry_anchor == context.entry_anchor
                    })
                })
            };
            if !entry_valid
                || context.world_id != self.bundle.root_scene
                || context.scene_id != *id
                || context.transition_sequence != archive.transition_sequence
            {
                return Err(SessionError::new(
                    "archive_context",
                    "Dormant session context disagrees with its archive",
                    json!({"scene":id}),
                ));
            }
        }
        Ok(())
    }
}
