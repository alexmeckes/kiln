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
