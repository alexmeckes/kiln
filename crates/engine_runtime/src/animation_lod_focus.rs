//! Deterministic `AnimationLodFocus` synchronization from owned/player entities.
//!
//! Reads only deterministic simulation state (`NetworkOwner`, `FollowCamera` targets,
//! or `game.player@1` entities) — never presentation camera state — and is a complete
//! no-op for worlds without `engine.animation_lod@1` components.

use engine_core::EngineWorld;
use engine_features::{
    AnimationLod, AnimationLodFocus, FollowCamera, MAX_FOCUS_POINTS, MAX_LOD_DISTANCE,
    validate_animation_lod_focus,
};
use std::collections::BTreeSet;

fn is_valid_focus_point(point: [f32; 3]) -> bool {
    point
        .iter()
        .all(|v| v.is_finite() && v.abs() <= MAX_LOD_DISTANCE)
}

fn push_entity_world_position(world: &EngineWorld, entity_id: &str, out: &mut Vec<[f32; 3]>) {
    if out.len() >= MAX_FOCUS_POINTS || !world.is_entity_active(entity_id) {
        return;
    }
    if let Ok(transform) = world.world_transform(entity_id)
        && is_valid_focus_point(transform.translation)
    {
        out.push(transform.translation);
    }
}

/// Deterministically collect up to [`MAX_FOCUS_POINTS`] world-space focus positions
/// from owned/player entities in `world`.
///
/// Priority order (each source sorted deterministically by entity ID):
/// 1. Active entities with `engine.network_owner@1` (`NetworkOwner`).
/// 2. Active `engine.follow_camera@1` (`FollowCamera`, `enabled == true`) target entities.
/// 3. Active entities carrying `game.player@1`.
///
/// Returns an empty vector when the world has no `AnimationLod` components or no
/// matching active entities.
pub fn collect_player_lod_focus_points(world: &EngineWorld) -> Vec<[f32; 3]> {
    if !world.has_component_type::<AnimationLod>() {
        return Vec::new();
    }

    let mut entity_ids = BTreeSet::new();

    // 1. Owned multiplayer/local-peer entities.
    if world.has_component_type::<crate::network::NetworkOwner>() {
        for (id, _) in world.iter::<crate::network::NetworkOwner>() {
            if world.is_entity_active(id) {
                entity_ids.insert(id.to_owned());
            }
        }
    }

    // 2. Active FollowCamera targets (single-player / local camera rigs).
    if entity_ids.is_empty() && world.has_component_type::<FollowCamera>() {
        for (camera_id, camera) in world.iter::<FollowCamera>() {
            if camera.enabled && world.is_entity_active(camera_id) && !camera.target.is_empty() {
                entity_ids.insert(camera.target.clone());
            }
        }
    }

    // 3. Fallback: entities tagged with `game.player@1`.
    if entity_ids.is_empty() {
        for &handle in world.handles() {
            if let Some(id) = world.entity_id(handle)
                && world.has_component_named(id, "game.player@1")
                && world.is_entity_active(id)
            {
                entity_ids.insert(id.to_owned());
            }
        }
    }

    let mut points = Vec::with_capacity(entity_ids.len().min(MAX_FOCUS_POINTS));
    for id in entity_ids {
        push_entity_world_position(world, &id, &mut points);
        if points.len() >= MAX_FOCUS_POINTS {
            break;
        }
    }
    points
}

/// Update `AnimationLodFocus` from owned/player entities when `world` contains
/// `AnimationLod` components.
///
/// - Zero impact (no-op returning `Ok(false)`) when `world` has no `AnimationLod`
///   components or `AnimationLodFocus` is not registered.
/// - Preserves any manually configured `AnimationLodFocus` when no player/owned
///   entities are present.
/// - Returns `Ok(true)` if the `AnimationLodFocus` resource changed, `Ok(false)`
///   otherwise.
pub fn sync_animation_lod_focus_from_players(world: &mut EngineWorld) -> Result<bool, String> {
    if !world.has_component_type::<AnimationLod>() {
        return Ok(false);
    }
    if world.resource::<AnimationLodFocus>().is_none() {
        return Ok(false);
    }
    let points = collect_player_lod_focus_points(world);
    if points.is_empty() {
        return Ok(false);
    }
    let next = AnimationLodFocus::new(points);
    validate_animation_lod_focus(&next)?;
    if world.resource::<AnimationLodFocus>() == Some(&next) {
        return Ok(false);
    }
    let slot = world
        .resource_mut::<AnimationLodFocus>()
        .ok_or_else(|| "AnimationLodFocus resource missing".to_owned())?;
    *slot = next;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Simulation;
    use engine_core::Transform;
    use engine_features::{
        ANIMATION_LOD, AnimationLodState, AnimationLodTier, AnimationProperty, JOINT, Joint,
        JointTrack, Keyframe, RIG, Rig, RigClip,
    };
    use engine_model::{EntityDef, Scene};
    use serde_json::json;
    use std::collections::BTreeMap;

    fn rig_scene(with_lod: bool, rig_pos: [f32; 3], player_pos: Option<[f32; 3]>) -> Scene {
        let rig_id = "c1000000-0000-4000-8000-000000000001";
        let joint_id = "c1000000-0000-4000-8000-000000000002";
        let player_id = "c1000000-0000-4000-8000-000000000003";

        let clips = BTreeMap::from([(
            "walk".into(),
            RigClip {
                duration_ticks: 30,
                looped: true,
                markers: vec![],
                tracks: vec![JointTrack {
                    joint: "root".into(),
                    property: AnimationProperty::Translation,
                    keys: vec![
                        Keyframe {
                            tick: 0,
                            value: vec![0.0, 0.0, 0.0],
                        },
                        Keyframe {
                            tick: 30,
                            value: vec![1.0, 0.0, 0.0],
                        },
                    ],
                }],
            },
        )]);
        let rig = Rig {
            autoplay: Some("walk".into()),
            clips: clips.into(),
            clips_asset: None,
        };

        let mut rig_components = BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                serde_json::to_value(Transform {
                    translation: rig_pos,
                    ..Default::default()
                })
                .unwrap(),
            ),
            (RIG.into(), serde_json::to_value(&rig).unwrap()),
        ]);
        if with_lod {
            rig_components.insert(
                ANIMATION_LOD.into(),
                serde_json::to_value(AnimationLod::default()).unwrap(),
            );
        }

        let mut entities = BTreeMap::from([
            (
                rig_id.into(),
                EntityDef {
                    label: "Rig".into(),
                    parent: None,
                    components: rig_components,
                },
            ),
            (
                joint_id.into(),
                EntityDef {
                    label: "RootJoint".into(),
                    parent: Some(rig_id.into()),
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (
                            JOINT.into(),
                            serde_json::to_value(Joint {
                                rig: rig_id.into(),
                                name: "root".into(),
                                rest: Transform::default(),
                            })
                            .unwrap(),
                        ),
                    ]),
                },
            ),
        ]);

        if let Some(pos) = player_pos {
            entities.insert(
                player_id.into(),
                EntityDef {
                    label: "Player".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform {
                                translation: pos,
                                ..Default::default()
                            })
                            .unwrap(),
                        ),
                        (
                            crate::network::NETWORK_OWNER.into(),
                            json!({ "peer": "player_1" }),
                        ),
                    ]),
                },
            );
        }

        Scene {
            schema_version: 1,
            id: "c1000000-0000-4000-8000-000000000000".into(),
            label: "AnimationLodFocus sync test".into(),
            entities,
        }
    }

    #[test]
    fn noop_when_scene_has_no_animation_lod_components() {
        let scene = rig_scene(false, [200.0, 0.0, 0.0], Some([1.0, 2.0, 3.0]));
        let sim = Simulation::new(scene, 7).unwrap();
        let before = sim
            .engine()
            .world()
            .resource::<AnimationLodFocus>()
            .cloned();
        let mut updated = false;
        let next_engine = sim
            .engine()
            .edited_candidate(|world| {
                updated = sync_animation_lod_focus_from_players(world)?;
                Ok(())
            })
            .unwrap();
        assert!(!updated);
        assert_eq!(
            next_engine.world().resource::<AnimationLodFocus>().cloned(),
            before
        );
    }

    #[test]
    fn syncs_network_owner_focus_and_drives_default_animation_lod_tiers() {
        // Player at origin, rig at 150m (> far_distance 120m => Frozen).
        let scene = rig_scene(true, [150.0, 0.0, 0.0], Some([0.0, 0.0, 0.0]));
        let sim = Simulation::new(scene, 7).unwrap();
        let mut updated = false;
        let mut engine = sim
            .engine()
            .edited_candidate(|world| {
                updated = sync_animation_lod_focus_from_players(world)?;
                Ok(())
            })
            .unwrap();
        assert!(updated);
        assert_eq!(
            engine
                .world()
                .resource::<AnimationLodFocus>()
                .unwrap()
                .points,
            vec![[0.0, 0.0, 0.0]]
        );
        // Second call without movement is idempotent.
        let mut updated_again = true;
        engine = engine
            .edited_candidate(|world| {
                updated_again = sync_animation_lod_focus_from_players(world)?;
                Ok(())
            })
            .unwrap();
        assert!(!updated_again);

        engine
            .advance(3, engine_core::InputState::default())
            .unwrap();
        let state = engine
            .world()
            .get::<AnimationLodState>("c1000000-0000-4000-8000-000000000001")
            .expect("AnimationLodState populated by default FeaturesPlugin");
        assert_eq!(state.tier, AnimationLodTier::Frozen);
        assert!(state.pose_evals_skipped > 0);
    }

    #[test]
    fn falls_back_to_follow_camera_target_when_no_network_owners() {
        let mut scene = rig_scene(true, [40.0, 0.0, 0.0], None);
        let hero_id = "c1000000-0000-4000-8000-000000000010";
        let cam_id = "c1000000-0000-4000-8000-000000000011";
        scene.entities.insert(
            hero_id.into(),
            EntityDef {
                label: "Hero".into(),
                parent: None,
                components: BTreeMap::from([(
                    "engine.transform3d@1".into(),
                    serde_json::to_value(Transform {
                        translation: [5.0, 0.0, 0.0],
                        ..Default::default()
                    })
                    .unwrap(),
                )]),
            },
        );
        scene.entities.insert(
            cam_id.into(),
            EntityDef {
                label: "Cam".into(),
                parent: None,
                components: BTreeMap::from([(
                    engine_features::FOLLOW_CAMERA.into(),
                    serde_json::to_value(FollowCamera {
                        target: hero_id.into(),
                        ..Default::default()
                    })
                    .unwrap(),
                )]),
            },
        );
        let sim = Simulation::new(scene, 7).unwrap();
        let mut updated = false;
        let engine = sim
            .engine()
            .edited_candidate(|world| {
                updated = sync_animation_lod_focus_from_players(world)?;
                Ok(())
            })
            .unwrap();
        assert!(updated);
        assert_eq!(
            engine
                .world()
                .resource::<AnimationLodFocus>()
                .unwrap()
                .points,
            vec![[5.0, 0.0, 0.0]]
        );
    }
}
