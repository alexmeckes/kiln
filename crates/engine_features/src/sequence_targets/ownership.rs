//! Reject implicit double writers before any sequence can sample a property.
use super::{SequenceTarget, SequenceTargetDescriptor, paths_overlap, resolved_write_paths};
use engine_model::Scene;

const PHYSICAL_COMPONENTS: &[&str] = &[
    "engine.body@1",
    "engine.rigid_body@1",
    "engine.rigid_body2d@1",
    "engine.character_controller@1",
    "engine.character_controller2d@1",
    "engine.tile_collider2d@1",
];

pub(super) fn validate(
    scene: &Scene,
    target: &SequenceTarget,
    descriptor: &SequenceTargetDescriptor,
) -> Result<(), String> {
    let entity = scene
        .entities
        .get(&target.entity_id)
        .ok_or("Sequence target entity is missing")?;
    let components = &entity.components;
    // Engine ownership follows declared component writes, including custom
    // aliases. A plugin's extra validator cannot opt out of these authorities.
    if descriptor.component == "engine.transform3d@1" {
        if PHYSICAL_COMPONENTS
            .iter()
            .any(|name| components.contains_key(*name))
        {
            return Err("Physical movement owns this transform; animate an unowned visual child or use the movement API".into());
        }
        if components.contains_key("engine.joint@1") || components.contains_key("engine.rig@1") {
            return Err(
                "Rig pose playback owns this transform; use a separate unowned sequence anchor"
                    .into(),
            );
        }
        // Moving a physical ancestor implicitly moves its bodies. Reject this
        // indirect authority too; positive scale alone does not make it safe.
        for candidate in scene.entities.values().filter(|entity| {
            PHYSICAL_COMPONENTS
                .iter()
                .any(|name| entity.components.contains_key(*name))
        }) {
            let mut ancestor = candidate.parent.as_deref();
            for _ in 0..=scene.entities.len() {
                let Some(id) = ancestor else {
                    break;
                };
                if id == target.entity_id {
                    return Err("This transform is an ancestor of a physical body; physics owns its movement frame".into());
                }
                ancestor = scene
                    .entities
                    .get(id)
                    .and_then(|entity| entity.parent.as_deref());
            }
        }
    }
    let paths = resolved_write_paths(descriptor, target);
    if descriptor.component == "engine.transform3d@1"
        && let Some(value) = components.get(crate::TRANSFORM_CONSTRAINT)
    {
        let constraint: crate::TransformConstraint = serde_json::from_value(value.clone())
            .map_err(|_| "Invalid transform constraint owner")?;
        if paths
            .iter()
            .any(|path| crate::transform_constraints::owns(&constraint, path))
        {
            return Err("Transform constraint already owns this channel".into());
        }
    }
    if descriptor.component == "engine.transform3d@1"
        && components.contains_key("engine.path_transform@1")
        && paths.iter().any(|path| paths_overlap(path, "/translation"))
    {
        return Err("Path follower already owns this translation".into());
    }
    let legacy_properties: &[&str] = match descriptor.component.as_str() {
        "engine.transform3d@1" => &["translation", "rotation", "scale"],
        "engine.material@1" => &["color", "roughness", "metallic"],
        "engine.shape@1" => &["color"],
        _ => &[],
    };
    for property in legacy_properties {
        if paths
            .iter()
            .any(|path| paths_overlap(path, &format!("/{property}")))
            && components
                .get("engine.animation@1")
                .and_then(|clip| clip["tracks"].as_array())
                .is_some_and(|tracks| tracks.iter().any(|track| track["property"] == *property))
        {
            return Err("Legacy keyframe animation already owns this property".into());
        }
    }
    if descriptor.component == "engine.ui@1"
        && paths.iter().any(|path| paths_overlap(path, "/rect"))
        && components.contains_key("engine.ui_layout@1")
    {
        return Err(
            "Responsive UI layout owns this rectangle; animate color or an unowned UI element"
                .into(),
        );
    }
    Ok(())
}
