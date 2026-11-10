//! The validation-shadow fixture game: one component holding a reference to another entity, a scene
//! validator that rejects a reference to a missing entity (a cross-entity rule only complete-world
//! validation checks), and one system that points the reference at a missing entity while the
//! `corrupt` action is held and back at a real entity otherwise.
//!
//! Holding `corrupt` for fewer ticks than the policy's period is a violation written and repaired
//! between two Full points: Full faults, `Periodic` never does. `scripts/check-validation-shadow.py
//! --self-test` must report that as a masked fault.
use bevy_ecs::component::Component;
use engine_core::{EngineBuilder, EngineWorld, SystemDescriptor, TickContext};
use engine_model::{Diagnostic, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;

const LINK: &str = "shadow.link@1";
const OWNER: &str = "5a000000-0000-4000-8000-000000000001";
const TARGET: &str = "5a000000-0000-4000-8000-000000000002";
const MISSING: &str = "5a000000-0000-4000-8000-0000000000ee";

/// A reference to another entity by id.
#[derive(Component, Clone, Serialize, Deserialize)]
struct Link {
    target: String,
}

fn links(scene: &Scene) -> Vec<Diagnostic> {
    scene
        .entities
        .iter()
        .filter_map(|(id, entity)| {
            let target = entity.components.get(LINK)?["target"].as_str()?;
            (!scene.entities.contains_key(target))
                .then(|| Diagnostic::new("shadow_link", id.as_str(), "Link target is missing"))
        })
        .collect()
}

fn drive(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let wanted = if context.input.action("corrupt") > 0. {
        MISSING
    } else {
        TARGET
    };
    if world.get::<Link>(OWNER).is_some_and(|link| link.target != wanted) {
        world.get_mut::<Link>(OWNER).ok_or("owner has no link")?.target = wanted.into();
    }
    Ok(())
}

pub fn build() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.register_component::<Link>(LINK, json!({}), |link| {
        if link.target.len() <= 64 {
            Ok(())
        } else {
            Err("Link target too long".into())
        }
    })?;
    builder.model_registry_mut().register_scene_validator("shadow.links", links)?;
    builder.register_action("corrupt", "Point the link at a missing entity while held", 0., 1.)?;
    builder.add_system(SystemDescriptor::new("shadow.drive"), drive)?;
    Ok(builder)
}

/// Build identity is shared by native and Wasm and participates in checkpoint compatibility.
pub fn application() -> Result<EngineBuilder, String> {
    let mut builder = build()?;
    let local_identity = engine_core::canonical_hash(&"validation-shadow-local-v1")?;
    let local_authoring = engine_core::canonical_hash(&"validation-shadow-authoring-v1")?;
    builder.set_application_identity(
        option_env!("ENGINE_PROJECT_BUILD_ID").unwrap_or(&local_identity),
    )?;
    builder.set_authoring_identity(
        option_env!("ENGINE_PROJECT_AUTHORING_ID").unwrap_or(&local_authoring),
    )?;
    Ok(builder)
}
