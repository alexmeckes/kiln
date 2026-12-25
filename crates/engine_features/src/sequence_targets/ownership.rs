//! Reject implicit double writers before any sequence can sample a property.
use super::{SequenceTarget, SequenceTargetDescriptor, paths_overlap, resolved_write_paths};
use engine_core::EngineWorld;
use engine_model::Scene;

const PHYSICAL_COMPONENTS: &[&str] = &[
    "engine.body@1",
    "engine.rigid_body@1",
    "engine.rigid_body2d@1",
    "engine.character_controller@1",
    "engine.character_controller2d@1",
    "engine.tile_collider2d@1",
];
pub(crate) const EXTRA_PHYSICAL_COMPONENTS: &[&str] = &[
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
        let constraint: crate::TransformConstraint = serde::Deserialize::deserialize(value)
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

fn has_physical_component_live(world: &EngineWorld, id: &str) -> Result<bool, String> {
    if world.get::<engine_core::Body>(id).is_some() {
        return Ok(true);
    }
    for &name in &PHYSICAL_COMPONENTS[1..] {
        if world.model_registry().contains(name) && world.component_json(id, name)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn is_ancestor_live(world: &EngineWorld, candidate: &str, target_ancestor: &str) -> bool {
    let mut ancestor = world.parent(candidate);
    for _ in 0..=engine_model::MAX_ENTITIES {
        let Some(id) = ancestor else {
            return false;
        };
        if id == target_ancestor {
            return true;
        }
        ancestor = world.parent(id);
    }
    false
}

/// Live-world equivalent of [`validate`] without serializing the entire `Scene`.
pub(super) fn validate_world(
    world: &EngineWorld,
    target: &SequenceTarget,
    descriptor: &SequenceTargetDescriptor,
) -> Result<(), String> {
    if !world.contains(&target.entity_id) {
        return Err("Sequence target entity is missing".into());
    }
    if descriptor.component == "engine.transform3d@1" {
        if has_physical_component_live(world, &target.entity_id)? {
            return Err("Physical movement owns this transform; animate an unowned visual child or use the movement API".into());
        }
        if world.get::<crate::Joint>(&target.entity_id).is_some()
            || world.get::<crate::Rig>(&target.entity_id).is_some()
        {
            return Err(
                "Rig pose playback owns this transform; use a separate unowned sequence anchor"
                    .into(),
            );
        }
        for (body_id, _) in world.iter::<engine_core::Body>() {
            if is_ancestor_live(world, body_id, &target.entity_id) {
                return Err("This transform is an ancestor of a physical body; physics owns its movement frame".into());
            }
        }
        let extra_physical: Vec<&str> = PHYSICAL_COMPONENTS[1..]
            .iter()
            .copied()
            .filter(|name| world.model_registry().contains(name))
            .collect();
        if !extra_physical.is_empty() {
            for id in world.ids() {
                if world.parent(&id).is_none() || !is_ancestor_live(world, &id, &target.entity_id) {
                    continue;
                }
                for &name in &extra_physical {
                    if world.component_json(&id, name)?.is_some() {
                        return Err("This transform is an ancestor of a physical body; physics owns its movement frame".into());
                    }
                }
            }
        }
    }
    let paths = resolved_write_paths(descriptor, target);
    if descriptor.component == "engine.transform3d@1"
        && let Some(constraint) = world.get::<crate::TransformConstraint>(&target.entity_id)
        && paths
            .iter()
            .any(|path| crate::transform_constraints::owns(constraint, path))
    {
        return Err("Transform constraint already owns this channel".into());
    }
    if descriptor.component == "engine.transform3d@1"
        && world
            .get::<crate::PathTransform>(&target.entity_id)
            .is_some()
        && paths.iter().any(|path| paths_overlap(path, "/translation"))
    {
        return Err("Path follower already owns this translation".into());
    }
    if let Some(clip) = world.get::<crate::AnimationClip>(&target.entity_id) {
        let legacy_properties: &[(&str, crate::AnimationProperty)] =
            match descriptor.component.as_str() {
                "engine.transform3d@1" => &[
                    ("/translation", crate::AnimationProperty::Translation),
                    ("/rotation", crate::AnimationProperty::Rotation),
                    ("/scale", crate::AnimationProperty::Scale),
                ],
                "engine.material@1" => &[
                    ("/color", crate::AnimationProperty::Color),
                    ("/roughness", crate::AnimationProperty::Roughness),
                    ("/metallic", crate::AnimationProperty::Metallic),
                ],
                "engine.shape@1" => &[("/color", crate::AnimationProperty::Color)],
                _ => &[],
            };
        for &(pointer, property) in legacy_properties {
            if paths.iter().any(|path| paths_overlap(path, pointer))
                && clip.tracks.iter().any(|track| track.property == property)
            {
                return Err("Legacy keyframe animation already owns this property".into());
            }
        }
    }
    if descriptor.component == "engine.ui@1"
        && paths.iter().any(|path| paths_overlap(path, "/rect"))
        && world.get::<crate::UiLayout>(&target.entity_id).is_some()
    {
        return Err(
            "Responsive UI layout owns this rectangle; animate color or an unowned UI element"
                .into(),
        );
    }
    Ok(())
}

fn has_physical_component_read(
    world: &engine_core::ReadWorld<'_>,
    id: &str,
) -> Result<bool, String> {
    if world.get::<engine_core::Body>(id)?.is_some() {
        return Ok(true);
    }
    for &name in EXTRA_PHYSICAL_COMPONENTS {
        if world.is_component_registered(name) && world.has_component_named(id, name)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn is_ancestor_read(
    world: &engine_core::ReadWorld<'_>,
    candidate: &str,
    target_ancestor: &str,
) -> Result<bool, String> {
    let mut ancestor = world.parent(candidate)?;
    for _ in 0..=engine_model::MAX_ENTITIES {
        let Some(id) = ancestor else {
            return Ok(false);
        };
        if id == target_ancestor {
            return Ok(true);
        }
        ancestor = world.parent(id)?;
    }
    Ok(false)
}

/// Access-checked `ReadWorld` equivalent of [`validate_world`].
pub(super) fn validate_world_read(
    world: &engine_core::ReadWorld<'_>,
    target: &SequenceTarget,
    descriptor: &SequenceTargetDescriptor,
) -> Result<(), String> {
    if !world.contains(&target.entity_id)? {
        return Err("Sequence target entity is missing".into());
    }
    if descriptor.component == "engine.transform3d@1" {
        if has_physical_component_read(world, &target.entity_id)? {
            return Err("Physical movement owns this transform; animate an unowned visual child or use the movement API".into());
        }
        if (world.is_component_registered(crate::JOINT)
            && world.get::<crate::Joint>(&target.entity_id)?.is_some())
            || (world.is_component_registered(crate::RIG)
                && world.get::<crate::Rig>(&target.entity_id)?.is_some())
        {
            return Err(
                "Rig pose playback owns this transform; use a separate unowned sequence anchor"
                    .into(),
            );
        }
        for (body_id, _) in world.iter::<engine_core::Body>()? {
            if is_ancestor_read(world, body_id, &target.entity_id)? {
                return Err("This transform is an ancestor of a physical body; physics owns its movement frame".into());
            }
        }
        let extra_physical: Vec<&str> = EXTRA_PHYSICAL_COMPONENTS
            .iter()
            .copied()
            .filter(|name| world.is_component_registered(name))
            .collect();
        if !extra_physical.is_empty() {
            for id in world.ids()? {
                if world.parent(&id)?.is_none() || !is_ancestor_read(world, &id, &target.entity_id)?
                {
                    continue;
                }
                for &name in &extra_physical {
                    if world.has_component_named(&id, name)? {
                        return Err("This transform is an ancestor of a physical body; physics owns its movement frame".into());
                    }
                }
            }
        }
    }
    let paths = resolved_write_paths(descriptor, target);
    if descriptor.component == "engine.transform3d@1"
        && world.is_component_registered(crate::TRANSFORM_CONSTRAINT)
        && let Some(constraint) = world.get::<crate::TransformConstraint>(&target.entity_id)?
        && paths
            .iter()
            .any(|path| crate::transform_constraints::owns(constraint, path))
    {
        return Err("Transform constraint already owns this channel".into());
    }
    if descriptor.component == "engine.transform3d@1"
        && world.is_component_registered(crate::PATH_TRANSFORM)
        && world
            .get::<crate::PathTransform>(&target.entity_id)?
            .is_some()
        && paths.iter().any(|path| paths_overlap(path, "/translation"))
    {
        return Err("Path follower already owns this translation".into());
    }
    if world.is_component_registered(crate::ANIMATION)
        && let Some(clip) = world.get::<crate::AnimationClip>(&target.entity_id)?
    {
        let legacy_properties: &[(&str, crate::AnimationProperty)] =
            match descriptor.component.as_str() {
                "engine.transform3d@1" => &[
                    ("/translation", crate::AnimationProperty::Translation),
                    ("/rotation", crate::AnimationProperty::Rotation),
                    ("/scale", crate::AnimationProperty::Scale),
                ],
                "engine.material@1" => &[
                    ("/color", crate::AnimationProperty::Color),
                    ("/roughness", crate::AnimationProperty::Roughness),
                    ("/metallic", crate::AnimationProperty::Metallic),
                ],
                "engine.shape@1" => &[("/color", crate::AnimationProperty::Color)],
                _ => &[],
            };
        for &(pointer, property) in legacy_properties {
            if paths.iter().any(|path| paths_overlap(path, pointer))
                && clip.tracks.iter().any(|track| track.property == property)
            {
                return Err("Legacy keyframe animation already owns this property".into());
            }
        }
    }
    if descriptor.component == "engine.ui@1"
        && world.is_component_registered(crate::UI_LAYOUT)
        && paths.iter().any(|path| paths_overlap(path, "/rect"))
        && world.get::<crate::UiLayout>(&target.entity_id)?.is_some()
    {
        return Err(
            "Responsive UI layout owns this rectangle; animate color or an unowned UI element"
                .into(),
        );
    }
    Ok(())
}
