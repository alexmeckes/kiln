//! Read-only collider outlines. Physics remains the sole transform authority;
//! no sampled polygon is inserted into the authored scene or checkpoint.
use crate::{COLLIDER2D, Collider2d, ColliderShape2d, RIGID_BODY2D};
use engine_core::{
    Component, EngineBuilder, EngineWorld, PresentationModifierScope, RenderEntity, Transform,
};
use engine_model::{Diagnostic, LIGHT2D_OCCLUDER, Light2dOccluder, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const COLLIDER_OCCLUDER2D: &str = "engine.collider_occluder2d@1";
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ColliderOccluder2d {
    pub mask: u16,
    pub enabled: bool,
}
impl Default for ColliderOccluder2d {
    fn default() -> Self {
        Self {
            mask: 1,
            enabled: true,
        }
    }
}
/// Box/polygon silhouettes are exact. Curved silhouettes are explicit inscribed
/// 16-vertex approximations. Reject compounds rather than inventing a convex hull.
pub fn collider_occluder2d(
    collider: &Collider2d,
    scale: [f32; 3],
    settings: &ColliderOccluder2d,
) -> Result<Light2dOccluder, String> {
    crate::types::validate_collider(collider)?;
    if !scale.iter().all(|v| v.is_finite() && *v > 0.) {
        return Err("Collider shadow needs positive finite scale".into());
    }
    let vertices = match collider.shape {
        ColliderShape2d::Box => vec![[-0.5,-0.5],[0.5,-0.5],[0.5,0.5],[-0.5,0.5]],
        ColliderShape2d::Polygon => collider.vertices.clone(),
        ColliderShape2d::Circle | ColliderShape2d::Capsule if scale[0] == scale[1] => (0..16).map(|i| {
            let p=glam::Quat::from_rotation_z(i as f32*std::f32::consts::TAU/16.)*glam::Vec3::X*0.5;
            [p.x,p.y]
        }).collect(),
        ColliderShape2d::Circle => return Err("Circle shadow needs equal XY scale".into()),
        ColliderShape2d::Capsule => {
            if scale[1]<scale[0] { return Err("Collider shadow capsule height must cover width".into()); }
            let radius=scale[0]/scale[1]*0.5;
            (0..16).map(|i| {
                let top=i<8;
                let angle=(i%8) as f32*std::f32::consts::PI/7. + if top {0.} else {std::f32::consts::PI};
                let p=glam::Quat::from_rotation_z(angle)*glam::Vec3::X;
                [p.x*0.5,p.y*radius+if top {0.5-radius} else {radius-0.5}]
            }).collect()
        }
        ColliderShape2d::Compound => return Err("Collider shadows support box, circle, capsule and polygons up to16 vertices; compound silhouettes require explicit polygon occluders".into()),
    };
    let result = Light2dOccluder {
        vertices,
        mask: settings.mask,
        enabled: settings.enabled,
    };
    result.validate()?;
    Ok(result)
}
fn expanded(scene: &Scene) -> Result<Scene, String> {
    let mut candidate = scene.clone();
    for entity in candidate.entities.values_mut() {
        let Some(value) = entity.components.get(COLLIDER_OCCLUDER2D) else {
            continue;
        };
        if entity.components.contains_key(LIGHT2D_OCCLUDER) {
            return Err("Collider shadow and explicit polygon cannot own the same entity".into());
        }
        let config: ColliderOccluder2d =
            serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        let collider: Collider2d = serde_json::from_value(
            entity
                .components
                .get(COLLIDER2D)
                .ok_or("Collider shadow needs collider")?
                .clone(),
        )
        .map_err(|e| e.to_string())?;
        if !entity.components.contains_key(RIGID_BODY2D) {
            return Err("Collider shadow needs a2D rigid body".into());
        }
        let transform: Transform = serde_json::from_value(
            entity
                .components
                .get(engine_model::TRANSFORM)
                .ok_or("Collider shadow needs transform")?
                .clone(),
        )
        .map_err(|e| e.to_string())?;
        let outline = collider_occluder2d(&collider, transform.scale, &config)?;
        entity.components.insert(
            LIGHT2D_OCCLUDER.into(),
            serde_json::to_value(outline).map_err(|e| e.to_string())?,
        );
    }
    Ok(candidate)
}
fn validate(scene: &Scene) -> Vec<Diagnostic> {
    if !scene
        .entities
        .values()
        .any(|e| e.components.contains_key(COLLIDER_OCCLUDER2D))
    {
        return vec![];
    }
    match expanded(scene) {
        Ok(candidate) => engine_model::validate_lighting2d_scene(&candidate),
        Err(message) => vec![Diagnostic::new("collider_shadow2d", "/entities", message)],
    }
}
fn project(world: &EngineWorld, entities: &mut [RenderEntity]) -> Result<(), String> {
    if !world
        .ids()
        .iter()
        .any(|id| world.get::<ColliderOccluder2d>(id).is_some())
    {
        return Ok(());
    }
    let candidate = expanded(&world.scene()?)?;
    let diagnostics = engine_model::validate_lighting2d_scene(&candidate);
    if !diagnostics.is_empty() {
        return Err(serde_json::to_string(&diagnostics).map_err(|e| e.to_string())?);
    }
    for entity in entities {
        if world.get::<ColliderOccluder2d>(&entity.id).is_some() {
            entity.light2d_occluder = Some(
                serde_json::from_value(
                    candidate.entities[&entity.id].components[LIGHT2D_OCCLUDER].clone(),
                )
                .map_err(|e| e.to_string())?,
            );
        }
    }
    Ok(())
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<ColliderOccluder2d>(COLLIDER_OCCLUDER2D,json!({"requires":[COLLIDER2D,RIGID_BODY2D,engine_model::TRANSFORM],"description":"Read-only shadow silhouette from2D collider. Box/polygon<=16 exact; circle/capsule16 vertices. No compounds. Cannot coexist with explicit light2d_occluder. Combined lighting capacity enforced.","fields":{"mask":{"type":"integer","minimum":0,"maximum":65535,"default":1},"enabled":{"type":"boolean","default":true}}}), |_|Ok(()))?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.collider_shadow2d@1", validate)?;
    // World, gated (CONT-5): `project` reads the whole scene, but returns before
    // touching any row when no entity has a collider occluder.
    builder.add_scoped_presentation_modifier(
        "engine.collider_shadow2d@1",
        PresentationModifierScope::World {
            when_present: Some(COLLIDER_OCCLUDER2D.into()),
        },
        project,
    )?;
    Ok(())
}
