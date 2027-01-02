//! Authored world graphs and scene-local session control resources.
//!
//! This module validates structure without loading files or running transitions.
//! The session coordinator resolves declared scenes, checks anchors, and consumes
//! transition requests only after a successful completed simulation tick.

use bevy_ecs::prelude::Component;
use engine_core::{EngineBuilder, EngineWorld, HelperWorldMut, MAX_TICK};
use engine_model::{Diagnostic, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

pub const WORLD: &str = "engine.world@1";
pub const SESSION_CONTEXT: &str = "engine.session_context@1";
pub const SESSION_TRANSITION: &str = "engine.session_transition@1";
pub const MAX_WORLD_SCENES: usize = 64;
pub const MAX_WORLD_TRANSITIONS: usize = 256;

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WorldDefinition {
    pub entry_scene: String,
    pub scenes: BTreeMap<String, WorldScene>,
    #[serde(default)]
    pub transitions: BTreeMap<String, WorldTransition>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WorldScene {
    /// Project-relative source path, resolved by project operations rather than Rust systems.
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WorldTransition {
    pub label: String,
    pub from: String,
    pub to: String,
    /// Entity UUID in the destination scene, not a reference inside this document.
    #[serde(default)]
    pub entry_anchor: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SessionContext {
    /// UUID of the ordinary source scene containing the world definition.
    pub world_id: String,
    pub scene_id: String,
    pub entry_transition: Option<String>,
    pub entry_anchor: Option<String>,
    pub transition_sequence: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SessionTransition {
    pub transition: Option<String>,
}

fn canonical_uuid(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|id_value| id_value.to_string() == id)
}

fn scene_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 1024
        && path.ends_with(".scene.json")
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// Validate the bounded graph only. Cycles and self-transitions are valid.
/// File existence, matching source scene UUIDs and destination anchors require
/// the complete project bundle and are checked by the session coordinator.
pub fn validate_world_definition(definition: &WorldDefinition) -> Result<(), String> {
    if definition.scenes.is_empty() || definition.scenes.len() > MAX_WORLD_SCENES {
        return Err(format!("World requires 1..{MAX_WORLD_SCENES} scenes"));
    }
    if definition.transitions.len() > MAX_WORLD_TRANSITIONS {
        return Err(format!(
            "World permits at most {MAX_WORLD_TRANSITIONS} transitions"
        ));
    }
    if !canonical_uuid(&definition.entry_scene)
        || !definition.scenes.contains_key(&definition.entry_scene)
    {
        return Err("World entry_scene must name a declared canonical scene UUID".into());
    }
    for (id, source) in &definition.scenes {
        if !canonical_uuid(id) {
            return Err(format!(
                "World scene {id} must use a canonical lowercase UUID"
            ));
        }
        if !scene_path(&source.path) {
            return Err(format!(
                "World scene {id} path must be a project-relative .scene.json path of at most 1024 bytes, without empty, dot, parent, drive or root segments"
            ));
        }
    }
    for (id, transition) in &definition.transitions {
        if !canonical_uuid(id) {
            return Err(format!(
                "World transition {id} must use a canonical lowercase UUID"
            ));
        }
        if transition.label.is_empty()
            || transition.label.len() > 128
            || transition.label.chars().any(char::is_control)
        {
            return Err(format!(
                "World transition {id} label must contain 1..128 bytes without control characters"
            ));
        }
        if !definition.scenes.contains_key(&transition.from)
            || !definition.scenes.contains_key(&transition.to)
        {
            return Err(format!(
                "World transition {id} from/to must name declared scene UUIDs"
            ));
        }
        if transition
            .entry_anchor
            .as_deref()
            .is_some_and(|anchor| !canonical_uuid(anchor))
        {
            return Err(format!(
                "World transition {id} entry_anchor must be a canonical entity UUID"
            ));
        }
    }
    Ok(())
}

pub fn validate_session_context(context: &SessionContext) -> Result<(), String> {
    if *context == SessionContext::default() {
        return Ok(());
    }
    if !canonical_uuid(&context.world_id)
        || !canonical_uuid(&context.scene_id)
        || context
            .entry_transition
            .as_deref()
            .is_some_and(|id| !canonical_uuid(id))
        || context
            .entry_anchor
            .as_deref()
            .is_some_and(|id| !canonical_uuid(id))
        || context.transition_sequence > MAX_TICK
    {
        return Err("Session context must be entirely default outside a session; active context requires canonical world/scene UUIDs, optional transition/anchor UUIDs and a browser-safe transition sequence".into());
    }
    Ok(())
}

pub fn validate_session_transition(request: &SessionTransition) -> Result<(), String> {
    if request
        .transition
        .as_deref()
        .is_some_and(|id| !canonical_uuid(id))
    {
        Err("Requested scene transition must be a canonical lowercase edge UUID".into())
    } else {
        Ok(())
    }
}

/// Queue one edge after gameplay intent. Repeating that edge is idempotent;
/// conflicting requests fail rather than letting system order silently choose.
/// Graph membership is checked by the session after a successful completed tick.
///
/// A checked system declares a read of `engine.session_context@1` and a write of
/// `engine.session_transition@1`.
pub fn request_scene_transition(
    world: &mut impl HelperWorldMut,
    edge_uuid: &str,
) -> Result<(), String> {
    world.helper_write(&[SESSION_CONTEXT], &[SESSION_TRANSITION], |world| {
        queue_transition(world, edge_uuid)
    })
}

fn queue_transition(world: &mut EngineWorld, edge_uuid: &str) -> Result<(), String> {
    let requested = SessionTransition {
        transition: Some(edge_uuid.into()),
    };
    validate_session_transition(&requested)?;
    let context = world
        .resource::<SessionContext>()
        .ok_or("Session context is not registered")?;
    validate_session_context(context)?;
    if context.world_id.is_empty() {
        return Err("Scene transitions require an active campaign session".into());
    }
    let pending = world
        .resource_mut::<SessionTransition>()
        .ok_or("Session transition resource is not registered")?;
    if pending
        .transition
        .as_deref()
        .is_some_and(|edge| edge != edge_uuid)
    {
        return Err("A different scene transition is already pending".into());
    }
    *pending = requested;
    Ok(())
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<WorldDefinition>(WORLD, json!({
        "description":"Directed campaign graph on at most one entity in a scene; source paths are project-relative and cycles are allowed. The containing scene can also be a playable declared scene. File and destination-anchor admission requires the session bundle.",
        "fields":{
            "entry_scene":{"type":"string","format":"uuid"},
            "scenes":{"type":"object","min_length":1,"max_length":MAX_WORLD_SCENES,"keys":"canonical scene UUID","values":{"path":"project-relative .scene.json"}},
            "transitions":{"type":"object","max_length":MAX_WORLD_TRANSITIONS,"keys":"canonical edge UUID","values":{"label":"1..128 bytes","from":"declared scene UUID","to":"declared scene UUID","entry_anchor":"optional destination entity UUID"}}
        }
    }), validate_world_definition)?;
    builder.register_resource(
        SESSION_CONTEXT,
        SessionContext::default(),
        validate_session_context,
    )?;
    builder.register_resource(
        SESSION_TRANSITION,
        SessionTransition::default(),
        validate_session_transition,
    )?;
    builder.model_registry_mut().register_scene_validator(
        "engine.world.singleton@1",
        |scene: &Scene| {
            if scene
                .entities
                .values()
                .filter(|entity| entity.components.contains_key(WORLD))
                .count()
                > 1
            {
                vec![Diagnostic::new(
                    "world_definition_count",
                    "/entities",
                    "A scene may contain at most one engine.world@1 definition",
                )]
            } else {
                Vec::new()
            }
        },
    )?;
    Ok(())
}
