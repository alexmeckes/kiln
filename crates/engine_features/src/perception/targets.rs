//! One immutable boundary's declarations and lazily sampled target origins.
//! Sharing positions does not remove out-of-range entries from complete frames.
use super::{PerceptionTarget, validation};
use engine_core::EngineWorld;
use glam::Vec3;

pub(super) struct TargetSample<'world> {
    pub(super) id: String,
    pub(super) groups: u32,
    pub(super) enabled: bool,
    world: &'world EngineWorld,
    position: Option<[f32; 3]>,
}

impl TargetSample<'_> {
    /// Call only after the sensor's self/enabled/group filters. An irrelevant
    /// target's transform is never newly observed or validated by this helper.
    pub(super) fn position(&mut self) -> Result<[f32; 3], String> {
        if let Some(position) = self.position {
            return Ok(position);
        }
        let position = self
            .world
            .world_matrix(&self.id)?
            .transform_point3(Vec3::ZERO)
            .to_array();
        validation::position(position)?;
        self.position = Some(position);
        Ok(position)
    }
}

/// The world borrow prevents editing, stepping or restoring between target
/// reads. The vector is transient, UUID ordered, and discarded before state
/// publication. Disabled declarations still count against the existing bound.
pub(super) fn capture_targets(world: &EngineWorld) -> Result<Vec<TargetSample<'_>>, String> {
    let mut targets = Vec::new();
    for (handle, declaration) in world.iter_handles::<PerceptionTarget>() {
        if targets.len() >= 128 {
            return Err("Perception capacity exceeded".into());
        }
        let id = world.entity_id(handle).unwrap().to_owned();
        targets.push(TargetSample {
            id,
            groups: declaration.groups,
            enabled: declaration.enabled,
            world,
            position: None,
        });
    }
    Ok(targets)
}

pub(super) struct ReadTargetSample<'world> {
    pub(super) id: String,
    pub(super) groups: u32,
    pub(super) enabled: bool,
    world: &'world engine_core::ReadWorld<'world>,
    position: Option<[f32; 3]>,
}

impl ReadTargetSample<'_> {
    pub(super) fn position(&mut self) -> Result<[f32; 3], String> {
        if let Some(position) = self.position {
            return Ok(position);
        }
        let position = self
            .world
            .world_matrix(&self.id)?
            .transform_point3(Vec3::ZERO)
            .to_array();
        validation::position(position)?;
        self.position = Some(position);
        Ok(position)
    }
}

pub(super) fn capture_targets_read<'w>(
    world: &'w engine_core::ReadWorld<'w>,
) -> Result<Vec<ReadTargetSample<'w>>, String> {
    let mut targets = Vec::new();
    for (handle, declaration) in world.iter_handles::<PerceptionTarget>()? {
        if targets.len() >= 128 {
            return Err("Perception capacity exceeded".into());
        }
        let id = world.entity_id(handle)?.unwrap().to_owned();
        targets.push(ReadTargetSample {
            id,
            groups: declaration.groups,
            enabled: declaration.enabled,
            world,
            position: None,
        });
    }
    Ok(targets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{EngineBuilder, Plugin, Transform};
    use engine_model::{EntityDef, Scene};
    use serde_json::json;
    use std::collections::BTreeMap;

    fn entity(x: f32, enabled: bool) -> EntityDef {
        EntityDef {
            label: "Target sample".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [x, 0., 0.],
                        ..Default::default()
                    }),
                ),
                (
                    super::super::PERCEPTION_TARGET.into(),
                    json!({"enabled": enabled}),
                ),
            ]),
        }
    }

    #[test]
    fn declaration_capture_is_uuid_ordered_and_positions_are_lazy_once_per_boundary() {
        let mut builder = EngineBuilder::new();
        crate::FeaturesTypesPlugin.build(&mut builder).unwrap();
        let first = "79110000-0000-4000-8000-000000000001";
        let second = "79110000-0000-4000-8000-000000000002";
        let scene = Scene {
            schema_version: 1,
            id: "79110000-0000-4000-8000-000000000000".into(),
            label: "Target sampling".into(),
            entities: BTreeMap::from([
                (second.into(), entity(3., false)),
                (first.into(), entity(2., true)),
            ]),
        };
        let mut engine = builder.build(scene, 23).unwrap();
        let mut targets = capture_targets(engine.world()).unwrap();
        assert_eq!(
            targets
                .iter()
                .map(|target| target.id.as_str())
                .collect::<Vec<_>>(),
            vec![first, second]
        );
        assert!(targets.iter().all(|target| target.position.is_none()));
        assert!(targets[0].enabled);
        assert!(!targets[1].enabled);
        assert_eq!(targets[0].position().unwrap(), [2., 0., 0.]);
        assert_eq!(targets[0].position().unwrap(), [2., 0., 0.]);
        assert!(targets[0].position.is_some());
        assert!(targets[1].position.is_none());
        drop(targets);

        // Capturing an irrelevant declaration must not read its newly invalid
        // transform. Restore its source before publishing the complete edit.
        engine = engine
            .edited_candidate(|world| {
                world.get_mut::<Transform>(second).unwrap().translation[0] = 200_000.;
                let mut targets = capture_targets(world)?;
                assert_eq!(targets[0].position()?, [2., 0., 0.]);
                assert!(targets[1].position.is_none());
                assert!(targets[1].position().is_err());
                drop(targets);
                world.get_mut::<Transform>(second).unwrap().translation[0] = 4.;
                Ok(())
            })
            .unwrap();
        let mut next = capture_targets(engine.world()).unwrap();
        assert_eq!(next[1].position().unwrap(), [4., 0., 0.]);
    }
}
