//! Read-only collider outlines. Physics remains the sole transform authority;
//! no sampled polygon is inserted into the authored scene or checkpoint.
use crate::{COLLIDER2D, Collider2d, ColliderShape2d, RIGID_BODY2D, RigidBody2d};
use engine_core::{
    Component, EngineBuilder, EngineWorld, Light2d, Light2dEnvironment,
    Light2dOccluder as CoreLight2dOccluder, Light2dReceiver, Presentation,
    PresentationModifierScope, RenderEntity, Sprite, Tilemap, Transform,
};
use engine_model::{
    Diagnostic, LIGHT2D_OCCLUDER, Light2dOccluder, MAX_LIGHTS2D, MAX_OCCLUDER_EDGES2D,
    MAX_OCCLUDERS2D, Scene, lighting2d_occluder_vertices, validate_lighting2d_matrix,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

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
            serde::Deserialize::deserialize(value).map_err(|e| e.to_string())?;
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
fn validate_live_lighting2d(
    world: &EngineWorld,
    outlines: &BTreeMap<&str, Light2dOccluder>,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut transform_ids: BTreeSet<&str> = BTreeSet::new();
    for (id, _) in world.iter::<Light2dReceiver>() {
        if world.get::<Sprite>(id).is_none() && world.get::<Tilemap>(id).is_none() {
            diagnostics.push(Diagnostic::new(
                "lighting2d_receiver_geometry",
                format!("/entities/{id}/components"),
                "A 2D lighting receiver requires a sprite or tilemap on the same entity",
            ));
        }
        transform_ids.insert(id);
    }
    for (id, _) in world.iter::<Light2d>() {
        transform_ids.insert(id);
    }
    for (id, _) in world.iter::<CoreLight2dOccluder>() {
        transform_ids.insert(id);
    }
    for &id in outlines.keys() {
        transform_ids.insert(id);
    }
    for id in transform_ids {
        let result = world.world_matrix(id).and_then(|m| {
            let cols = m.to_cols_array_2d();
            validate_lighting2d_matrix(cols)?;
            if let Some(occluder) = outlines
                .get(id)
                .or_else(|| world.get::<CoreLight2dOccluder>(id).map(|v| &v.0))
            {
                lighting2d_occluder_vertices(occluder, cols)?;
            }
            Ok(())
        });
        if let Err(message) = result {
            diagnostics.push(Diagnostic::new(
                "lighting2d_transform",
                format!("/entities/{id}/components"),
                message,
            ));
        }
    }
    let is_active = |id: &str| {
        world
            .get::<Presentation>(id)
            .is_none_or(|presentation| presentation.active)
    };
    let environments = world
        .iter::<Light2dEnvironment>()
        .filter(|(id, _)| is_active(id))
        .count();
    let lights = world
        .iter::<Light2d>()
        .filter(|(id, light)| is_active(id) && light.0.enabled)
        .count();
    let mut occluders = 0_usize;
    let mut edges = 0_usize;
    for (id, occluder) in world.iter::<CoreLight2dOccluder>() {
        if is_active(id) && occluder.0.enabled {
            occluders += 1;
            edges += occluder.0.vertices.len();
        }
    }
    for (&id, occluder) in outlines {
        if is_active(id) && occluder.enabled {
            occluders += 1;
            edges += occluder.vertices.len();
        }
    }
    if lights > MAX_LIGHTS2D
        || occluders > MAX_OCCLUDERS2D
        || edges > MAX_OCCLUDER_EDGES2D
        || environments > 1
    {
        diagnostics.push(Diagnostic::new(
            "lighting2d_budget",
            "/entities",
            format!(
                "2D lighting allows {MAX_LIGHTS2D} active lights, {MAX_OCCLUDERS2D} active occluders, {MAX_OCCLUDER_EDGES2D} total active polygon edges and one active environment"
            ),
        ));
    }
    diagnostics
}

fn project(world: &EngineWorld, entities: &mut [RenderEntity]) -> Result<(), String> {
    if !world.has_component_type::<ColliderOccluder2d>() {
        return Ok(());
    }
    let mut outlines: BTreeMap<&str, Light2dOccluder> = BTreeMap::new();
    for (id, config) in world.iter::<ColliderOccluder2d>() {
        if world.get::<CoreLight2dOccluder>(id).is_some() {
            return Err("Collider shadow and explicit polygon cannot own the same entity".into());
        }
        let collider = world
            .get::<Collider2d>(id)
            .ok_or("Collider shadow needs collider")?;
        if world.get::<RigidBody2d>(id).is_none() {
            return Err("Collider shadow needs a2D rigid body".into());
        }
        let transform = world
            .get::<Transform>(id)
            .ok_or("Collider shadow needs transform")?;
        let outline = collider_occluder2d(collider, transform.scale, config)?;
        outlines.insert(id, outline);
    }
    if outlines.is_empty() {
        return Ok(());
    }
    let diagnostics = validate_live_lighting2d(world, &outlines);
    if !diagnostics.is_empty() {
        return Err(serde_json::to_string(&diagnostics).map_err(|e| e.to_string())?);
    }
    for entity in entities {
        if let Some(outline) = outlines.get(entity.id.as_str()) {
            entity.light2d_occluder = Some(outline.clone());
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
