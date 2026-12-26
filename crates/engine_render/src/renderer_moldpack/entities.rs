//! Builders for GPU-skinned `MOLDPAK1` character and bone-socket [`RenderEntity`] records.

use engine_assets::moldpack::{
    EvaluatedPose, MoldPackBoneSockets, MoldPackPoseEvaluator, ResolvedSocketTransform,
};
use engine_core::{RenderEntity, RenderSkin};

/// Build a Kiln [`RenderEntity`] for a GPU-skinned `MOLDPAK1` asset using a pose evaluated by
/// [`MoldPackPoseEvaluator`] or [`MoldPackAnimBlender`].
pub fn moldpack_skinned_render_entity(
    entity_id: &str,
    asset_id: &str,
    transform: &engine_assets::NodeTransform,
    pose: &EvaluatedPose,
) -> RenderEntity {
    let entity_world = transform.matrix();
    let joint_world_matrices = pose.joint_world_matrices_for_entity(entity_world);
    let mut entity =
        base_moldpack_render_entity(entity_id, asset_id, transform, Some(entity_world));
    entity.mesh_node = Some(0);
    entity.skin = Some(Box::new(RenderSkin {
        skin_index: 0,
        joint_world_matrices,
    }));
    entity
}

/// Build Kiln [`RenderEntity`] items for every resolved bone-socket attachment (weapons, shields,
/// helmets, armor pieces) tracking live animated bones.
pub fn moldpack_socket_render_entities(resolved: &[ResolvedSocketTransform]) -> Vec<RenderEntity> {
    resolved
        .iter()
        .map(|att| {
            let transform = engine_assets::NodeTransform {
                translation: att.translation,
                rotation: att.rotation,
                scale: att.scale,
            };
            let entity_id = format!("{}:socket:{}", att.owner_id, att.attachment_id);
            base_moldpack_render_entity(
                &entity_id,
                &att.child_asset_id,
                &transform,
                Some(att.world_matrix),
            )
        })
        .collect()
}

/// Build the complete [`RenderEntity`] list for a GPU-skinned `MOLDPAK1` character plus all
/// socket-attached props bound in [`MoldPackBoneSockets`].
pub fn build_moldpack_character_entities(
    owner_id: &str,
    character_asset_id: &str,
    transform: &engine_assets::NodeTransform,
    evaluator: &MoldPackPoseEvaluator,
    pose: &EvaluatedPose,
    sockets: &MoldPackBoneSockets,
) -> Vec<RenderEntity> {
    let owner_world = transform.matrix();
    let resolved = sockets.resolve_owner_attachments(owner_id, evaluator, pose, owner_world);
    let mut entities = Vec::with_capacity(1 + resolved.len());
    entities.push(moldpack_skinned_render_entity(
        owner_id,
        character_asset_id,
        transform,
        pose,
    ));
    entities.extend(moldpack_socket_render_entities(&resolved));
    entities
}

/// Build a Kiln [`RenderEntity`] directly from a packed [`engine_features::SkeletonPose`],
/// bypassing per-joint ECS entity traversal. When `pose.vat_promoted` is true, returns a
/// deactivated entity without `skin` (use [`build_skeleton_pose_or_vat_render_entities`] to
/// automatically batch promoted distant rigs into GPU `KVAT1` `engine.vat_crowd@1` draws).
#[allow(dead_code)]
pub fn skeleton_pose_skinned_render_entity(
    entity_id: &str,
    asset_id: &str,
    transform: &engine_assets::NodeTransform,
    pose: &engine_features::SkeletonPose,
) -> RenderEntity {
    let entity_world = transform.matrix();
    let mut entity =
        base_moldpack_render_entity(entity_id, asset_id, transform, Some(entity_world));
    if pose.vat_promoted {
        entity.active = false;
        entity.skin = None;
    } else if let Some(render_skin) = pose.to_render_skin() {
        entity.mesh_node = Some(0);
        entity.skin = Some(Box::new(render_skin));
    }
    entity
}

/// Build [`RenderEntity`] records for a slice of packed [`engine_features::SkeletonPose`]
/// rigs: near/mid rigs emit GPU-skinned [`RenderEntity`] records directly from
/// `SkeletonPose::world_matrices`, while distant `vat_promoted == true` rigs are grouped by
/// `KVAT1` `atlas_asset` into compact GPU-instanced `engine.vat_crowd@1` draws.
#[allow(dead_code)]
pub fn build_skeleton_pose_or_vat_render_entities(
    rigs: &[(
        &str,
        &str,
        engine_assets::NodeTransform,
        &engine_features::SkeletonPose,
    )],
) -> Vec<RenderEntity> {
    let mut out = Vec::with_capacity(rigs.len());
    let mut vat_batches: std::collections::BTreeMap<
        String,
        Vec<engine_model::vat_crowd::VatCrowdEntry>,
    > = std::collections::BTreeMap::new();

    for (entity_id, asset_id, transform, pose) in rigs {
        if pose.vat_promoted {
            let core_transform = engine_core::Transform {
                translation: transform.translation,
                rotation: transform.rotation,
                scale: transform.scale,
            };
            if let Some((atlas_asset, entry)) = pose.to_vat_crowd_entry(&core_transform) {
                vat_batches
                    .entry(atlas_asset.to_owned())
                    .or_default()
                    .push(entry);
                continue;
            }
        }
        out.push(skeleton_pose_skinned_render_entity(
            entity_id, asset_id, transform, pose,
        ));
    }

    for (batch_idx, (atlas_asset, instances)) in vat_batches.into_iter().enumerate() {
        out.push(vat_crowd_render_entity(
            &format!("__vat_promoted_batch_{batch_idx}"),
            atlas_asset,
            instances,
        ));
    }
    out
}

#[allow(dead_code)]
pub(crate) fn vat_crowd_render_entity(
    entity_id: &str,
    atlas_asset: String,
    instances: Vec<engine_model::vat_crowd::VatCrowdEntry>,
) -> RenderEntity {
    let identity = engine_assets::NodeTransform {
        translation: [0.0, 0.0, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0, 1.0, 1.0],
    };
    let mut entity = base_moldpack_render_entity(entity_id, "", &identity, None);
    entity.mesh_id = None;
    entity.kind = "vat_crowd".into();
    entity.vat_crowd = Some(Box::new(engine_model::vat_crowd::VatCrowd {
        atlas_asset,
        instances,
        cast_shadows: true,
    }));
    entity
}

pub(super) fn base_moldpack_render_entity(
    entity_id: &str,
    asset_id: &str,
    transform: &engine_assets::NodeTransform,
    world_matrix: Option<[[f32; 4]; 4]>,
) -> RenderEntity {
    RenderEntity {
        id: entity_id.to_owned(),
        label: entity_id.to_owned(),
        kind: "mesh".to_owned(),
        translation: transform.translation,
        rotation: transform.rotation,
        scale: transform.scale,
        color: [1.0, 1.0, 1.0],
        role: "actor".to_owned(),
        active: true,
        mesh_id: Some(asset_id.to_owned()),
        procedural_mesh: None,
        instance_set: None,
        instance_burst: None,
        vat_crowd: None,
        gpu_particle_emitter: None,
        gpu_particle_state: None,
        terrain: None,
        environment_lighting: None,
        reflection_probe: None,
        lightmap: None,
        debug_draw: None,
        decal: None,
        mesh_node: None,
        skin: None,
        sprite_skin: None,
        morph_weights: None,
        roughness: 0.5,
        metallic: 0.0,
        material_override: false,
        color_texture: None,
        material_features: None,
        surface: None,
        render_pipeline: None,
        view_texture: None,
        light: None,
        light2d: None,
        light2d_environment: None,
        light2d_receiver: None,
        light2d_occluder: None,
        lod: None,
        mesh_lod: None,
        pixel_snap: None,
        dither_fade: None,
        world_matrix,
        sprite: None,
        tilemap: None,
        camera2d: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_features::{SkeletonPose, VatPromotionBinding};
    use std::collections::BTreeMap;

    #[test]
    fn skeleton_pose_entity_builder_emits_skin_for_near_and_vat_batch_for_promoted() {
        let rest = vec![engine_core::Transform::default(); 2];
        let near_pose = SkeletonPose::from_rest_joints(
            vec!["root".into(), "tip".into()],
            vec![-1, 0],
            &rest,
            vec![glam::Mat4::IDENTITY.to_cols_array_2d(); 2],
        )
        .unwrap();
        let atlas_id = "a".repeat(64);
        let mut far_pose = near_pose.clone().with_vat_binding(VatPromotionBinding::new(
            atlas_id.clone(),
            BTreeMap::from([("walk".into(), 1u16)]),
        ));
        far_pose.apply_vat_promotion(Some("walk"), 15, 60);

        let entities = build_skeleton_pose_or_vat_render_entities(&[
            (
                "near-rig",
                "mesh-hash",
                engine_assets::NodeTransform {
                    translation: [0.0, 0.0, 0.0],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                },
                &near_pose,
            ),
            (
                "far-rig",
                "mesh-hash",
                engine_assets::NodeTransform {
                    translation: [40.0, 0.0, 0.0],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                },
                &far_pose,
            ),
        ]);
        assert_eq!(entities.len(), 2);
        assert_eq!(entities[0].id, "near-rig");
        assert!(entities[0].active);
        assert_eq!(
            entities[0]
                .skin
                .as_deref()
                .unwrap()
                .joint_world_matrices
                .len(),
            2
        );
        assert!(entities[0].vat_crowd.is_none());

        let crowd = entities[1].vat_crowd.as_deref().unwrap();
        assert_eq!(crowd.atlas_asset, atlas_id);
        assert_eq!(crowd.instances.len(), 1);
        assert_eq!(crowd.instances[0].translation, [40.0, 0.0, 0.0]);
        assert_eq!(crowd.instances[0].clip_index, 1);
        assert!((crowd.instances[0].phase - 0.25).abs() < 1e-6);
    }
}
