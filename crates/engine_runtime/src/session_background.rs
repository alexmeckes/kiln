//! Pinned policy admission for reduced offscreen models. All value stepping is
//! performed by FeaturesPlugin; this layer owns source and world identity.
use super::{SessionError, WorldBundle};
use engine_core::{Engine, EngineBuilder, ResourceScope};
use engine_features::background::{
    BACKGROUND_STATE, BackgroundModels, BackgroundState, WORLD_BACKGROUND, WorldBackground,
};
use serde::Deserialize;
use serde_json::json;
pub(super) fn policy(bundle: &WorldBundle) -> Result<Option<WorldBackground>, String> {
    let mut policy = None;
    for (scene_id, scene) in &bundle.scenes {
        for entity in scene.entities.values() {
            if let Some(value) = entity.components.get(WORLD_BACKGROUND) {
                if scene_id != &bundle.root_scene || policy.is_some() {
                    return Err("Only one world-root background policy is permitted".into());
                }
                let source = WorldBackground::deserialize(value).map_err(|e| e.to_string())?;
                engine_features::background::validate_source(&source)?;
                if source
                    .regions
                    .keys()
                    .any(|id| !bundle.scenes.contains_key(id))
                {
                    return Err("Background region is absent from world bundle".into());
                }
                policy = Some(source);
            }
        }
    }
    Ok(policy)
}
pub(super) fn initial(
    root_scene: &str,
    policy: Option<&WorldBackground>,
    builder: &EngineBuilder,
) -> Result<BackgroundState, String> {
    let Some(policy) = policy else {
        return Ok(BackgroundState::default());
    };
    if builder.resource_scope(BACKGROUND_STATE) != Some(ResourceScope::Session) {
        return Err("Background state must be a session resource".into());
    }
    let models = builder
        .extension::<BackgroundModels>()
        .ok_or("Background model registry is missing")?;
    engine_features::background::seed(root_scene, policy.clone(), models)
}
pub(super) fn validate_live(
    root_scene: &str,
    expected: Option<&WorldBackground>,
    engine: &Engine,
) -> Result<(), SessionError> {
    let validate = || -> Result<(), String> {
        let state = engine
            .world()
            .resource::<BackgroundState>()
            .ok_or("Background state missing")?;
        match expected {
            None if *state == BackgroundState::default() => Ok(()),
            Some(expected)
                if state.source == *expected
                    && state.world_id == root_scene
                    && state.completed_tick == Some(engine.tick()) =>
            {
                let on_root = engine
                    .world()
                    .resource::<engine_features::SessionContext>()
                    .is_some_and(|context| context.scene_id == root_scene);
                let mut count = 0usize;
                let mut matches = true;
                if engine.world().has_component_type::<WorldBackground>() {
                    for (_, bg) in engine.world().iter::<WorldBackground>() {
                        count += 1;
                        if bg != expected {
                            matches = false;
                            break;
                        }
                    }
                }
                if !matches || count != usize::from(on_root) {
                    return Err("Runtime background source differs from pinned policy".into());
                }
                Ok(())
            }
            _ => Err("Runtime background policy differs from pinned world source/clock".into()),
        }
    };
    validate().map_err(|e| SessionError::new("background_state", e, json!({})))
}
