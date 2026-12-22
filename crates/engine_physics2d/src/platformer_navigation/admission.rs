//! Cross-entity admission runs in the model registry, including guarded authoring.
use super::*;
use engine_core::Transform;
use engine_model::{Diagnostic, Scene};
use serde::de::DeserializeOwned;
pub(super) fn component<T: DeserializeOwned>(
    scene: &Scene,
    id: &str,
    key: &str,
) -> Result<T, String> {
    serde_json::from_value(
        scene
            .entities
            .get(id)
            .and_then(|e| e.components.get(key))
            .ok_or_else(|| format!("Platformer binding {id} requires {key}"))?
            .clone(),
    )
    .map_err(|e| e.to_string())
}
pub(super) fn pose(scene: &Scene, id: &str) -> Result<Transform, String> {
    let local: Transform = component(scene, id, "engine.transform3d@1")?;
    let mut ancestors = Vec::new();
    let mut seen = BTreeSet::new();
    let mut parent = scene.entities[id].parent.as_deref();
    while let Some(id) = parent {
        if !seen.insert(id) {
            return Err("Cyclic platformer support ancestry".into());
        }
        let entity = scene
            .entities
            .get(id)
            .ok_or("Platformer ancestor missing")?;
        if let Some(v) = entity.components.get("engine.transform3d@1") {
            ancestors.push(
                <Transform as serde::Deserialize>::deserialize(v).map_err(|e| e.to_string())?,
            );
        }
        parent = entity.parent.as_deref();
    }
    let mut matrix = glam::Mat4::IDENTITY;
    for t in ancestors.iter().rev() {
        matrix *= glam::Mat4::from_scale_rotation_translation(
            glam::Vec3::from_array(t.scale),
            glam::Quat::from_array(t.rotation),
            glam::Vec3::from_array(t.translation),
        );
    }
    crate::geometry::world_transform(
        &local,
        scene.entities[id]
            .parent
            .as_ref()
            .map(|_| matrix.to_cols_array_2d()),
    )
}
pub(super) fn scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    let mut agents = 0;
    let mut graphs = 0;
    for (id, e) in &scene.entities {
        let result: Result<(), String> = (|| {
            if let Some(value) = e.components.get(PLATFORMER_GRAPH2D) {
                graphs += 1;
                let graph: PlatformerGraph2d =
                    serde::Deserialize::deserialize(value).map_err(|e| e.to_string())?;
                surfaces::resolve(scene, &graph)?;
            }
            if let Some(value) = e.components.get(PLATFORMER_AGENT2D) {
                agents += 1;
                let a: PlatformerAgent2d =
                    serde::Deserialize::deserialize(value).map_err(|e| e.to_string())?;
                validate_agent(&a)?;
                let graph: PlatformerGraph2d = component(scene, &a.graph, PLATFORMER_GRAPH2D)?;
                let surfaces = surfaces::resolve(scene, &graph)?;
                let controller: crate::CharacterController2d =
                    component(scene, id, crate::CHARACTER_CONTROLLER2D)?;
                let _: crate::CharacterMotor2d = component(scene, id, crate::CHARACTER_MOTOR2D)?;
                let pose = pose(scene, id)?;
                let radius = pose.scale[0] * 0.5 + controller.skin_width;
                if a.speed > controller.max_speed
                    || a.goal
                        .as_ref()
                        .is_some_and(|g| !graph.nodes.contains_key(g))
                    || e.components.contains_key(crate::TOP_DOWN_CONTROLLER2D)
                {
                    return Err("Platformer policy exceeds speed, lacks goal or conflicts with motor authority".into());
                }
                for n in graph.nodes.values() {
                    let support = &surfaces[&surfaces::key(&graph, n)];
                    if n.x.abs() * support.scale_x + radius > support.scale_x * 0.5
                        || (support.polygon
                            && support.normal[1] < libm::cosf(controller.max_slope_angle))
                    {
                        return Err("Platformer node lacks composed capsule clearance".into());
                    }
                }
                for l in graph.links.values() {
                    if let Some(c) = l.carrier
                        && surfaces[&graph.supports[c]].scale_x * 0.5 < radius
                    {
                        return Err("Platformer carrier lacks composed capsule clearance".into());
                    }
                }
            }
            Ok(())
        })();
        if let Err(message) = result {
            errors.push(Diagnostic::new(
                "platformer_admission",
                format!("/entities/{id}/components"),
                message,
            ));
        }
    }
    if agents > MAX_PLATFORMER_AGENTS2D || graphs > 16 {
        errors.push(Diagnostic::new(
            "platformer_capacity",
            "/entities",
            "At most 16 platformer agents and 16 graphs",
        ));
    }
    errors
}
