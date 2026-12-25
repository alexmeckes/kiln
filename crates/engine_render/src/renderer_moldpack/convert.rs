//! Conversion from `MOLDPAK1` assets (meshes, materials, skins, KTX2/PNG textures) into
//! Kiln's [`glb::ImportedAsset`] representation ready for staged GPU upload.

use super::super::{Vertex, glb, material, texture};
use engine_assets::moldpack::{
    PackAsset, PackCompressedTexture, PackMaterial, PackSkin, pack_asset_is_foliage_wind,
    pack_material_is_splatmap, parse_ktx2,
};
use glam::{Mat3, Mat4, Quat, Vec3};
use std::collections::BTreeMap;

fn pack_material_to_values(mat: &PackMaterial) -> material::Values {
    let emissive_strength = mat.emissive_strength.unwrap_or(1.0);
    let emissive = [
        mat.emissive_factor[0] * emissive_strength,
        mat.emissive_factor[1] * emissive_strength,
        mat.emissive_factor[2] * emissive_strength,
    ];
    let alpha_mode = match mat.alpha_mode {
        None | Some(engine_assets::moldpack::AlphaMode::Opaque) => 0.0,
        Some(engine_assets::moldpack::AlphaMode::Mask) => 1.0,
        Some(engine_assets::moldpack::AlphaMode::Blend) => 2.0,
    };
    let (clearcoat, clearcoat_roughness) = match mat.clearcoat {
        Some(cc) => (cc.factor.clamp(0.0, 1.0), cc.roughness.clamp(0.0, 1.0)),
        None => (0.0, 0.0),
    };
    let uv_tx = mat
        .uv_transform
        .map_or_else(engine_model::TextureTransform::default, |t| {
            engine_model::TextureTransform {
                offset: t.offset,
                scale: t.scale,
                rotation: t.rotation,
                tex_coord: 0,
            }
        });
    let mut transforms = [uv_tx; 5];
    if let Some(ref r) = mat.base_color_texture {
        transforms[0].tex_coord = r.tex_coord;
    }
    if let Some(ref r) = mat.normal_texture {
        transforms[1].tex_coord = r.tex_coord;
    }
    if let Some(ref r) = mat.metallic_roughness_texture {
        transforms[2].tex_coord = r.tex_coord;
    }
    if let Some(ref r) = mat.emissive_texture {
        transforms[3].tex_coord = r.tex_coord;
    }
    if let Some(ref r) = mat.occlusion_texture {
        transforms[4].tex_coord = r.tex_coord;
    }

    material::Values {
        opacity: mat.base_color[3].clamp(0.0, 1.0),
        emissive,
        normal_scale: mat.normal_scale.unwrap_or(1.0),
        alpha_mode,
        alpha_cutoff: mat.alpha_cutoff,
        double_sided: mat.double_sided,
        use_vertex_color: true,
        foliage_wind: false,
        terrain_splatmap: pack_material_is_splatmap(
            mat.base_color_texture.as_ref().map(|r| r.uri.as_str()),
        ),
        occlusion_strength: mat.occlusion_strength.unwrap_or(1.0),
        clearcoat,
        clearcoat_roughness,
        sheen: 0.0,
        sheen_roughness: 0.0,
        rim: 0.0,
        translucency: 0.0,
        transmission: 0.0,
        ior: 1.5,
        shading: engine_model::MaterialShading::Pbr,
        transforms,
    }
}

fn build_skin_nodes(
    asset_name: &str,
    skin: &PackSkin,
) -> Result<(Vec<engine_assets::AssetNode>, Vec<engine_assets::AssetSkin>), String> {
    if skin.bones.is_empty() || skin.bones.len() > engine_assets::MAX_JOINTS {
        return Err(format!(
            "PackAsset '{asset_name}' skin bone count {} outside 1..={}",
            skin.bones.len(),
            engine_assets::MAX_JOINTS
        ));
    }

    let mut nodes = Vec::with_capacity(skin.bones.len() + 1);
    nodes.push(engine_assets::AssetNode {
        index: 0,
        name: asset_name.to_owned(),
        parent: None,
        children: Vec::new(),
        local: engine_assets::NodeTransform {
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        },
        world_matrix: Mat4::IDENTITY.to_cols_array_2d(),
        mesh: Some(0),
        skin: Some(0),
        active: true,
    });

    let mut local_mats = Vec::with_capacity(skin.bones.len());
    for (bone_idx, bone) in skin.bones.iter().enumerate() {
        let node_idx = bone_idx + 1;
        let parent_node = bone.parent.map(|p| p as usize + 1);
        let rot3 = Mat3::from_cols_array_2d(&[
            [
                bone.rest_rotation[0][0],
                bone.rest_rotation[1][0],
                bone.rest_rotation[2][0],
            ],
            [
                bone.rest_rotation[0][1],
                bone.rest_rotation[1][1],
                bone.rest_rotation[2][1],
            ],
            [
                bone.rest_rotation[0][2],
                bone.rest_rotation[1][2],
                bone.rest_rotation[2][2],
            ],
        ]);
        let quat = Quat::from_mat3(&rot3).normalize();
        let local = engine_assets::NodeTransform {
            translation: bone.rest_translation,
            rotation: quat.to_array(),
            scale: [1.0, 1.0, 1.0],
        };
        local_mats.push(Mat4::from_cols_array_2d(&local.matrix()));
        nodes.push(engine_assets::AssetNode {
            index: node_idx,
            name: bone.name.clone(),
            parent: parent_node,
            children: Vec::new(),
            local,
            world_matrix: Mat4::IDENTITY.to_cols_array_2d(),
            mesh: None,
            skin: None,
            active: true,
        });
    }

    for bone_idx in 0..skin.bones.len() {
        let node_idx = bone_idx + 1;
        if let Some(parent_node) = nodes[node_idx].parent
            && parent_node < nodes.len()
        {
            nodes[parent_node].children.push(node_idx);
        }
    }

    let mut world_mats = vec![Mat4::IDENTITY; skin.bones.len()];
    for bone_idx in 0..skin.bones.len() {
        let world = match skin.bones[bone_idx].parent {
            Some(p) if (p as usize) < bone_idx => world_mats[p as usize] * local_mats[bone_idx],
            _ => local_mats[bone_idx],
        };
        world_mats[bone_idx] = world;
        nodes[bone_idx + 1].world_matrix = world.to_cols_array_2d();
    }

    let joints = (1..=skin.bones.len()).collect();
    let inverse_bind_matrices = skin
        .bones
        .iter()
        .map(|bone| Mat4::from_cols_array(&bone.inverse_bind_matrix).to_cols_array_2d())
        .collect();

    let asset_skin = engine_assets::AssetSkin {
        index: 0,
        name: format!("{asset_name}_skin"),
        joints,
        inverse_bind_matrices,
        skeleton: Some(1),
    };

    Ok((nodes, vec![asset_skin]))
}

/// Convert one `MOLDPAK1` [`PackAsset`] LOD (with optional KTX2 BC1/BC4/BC5/BC7/ETC2 compressed
/// textures) into Kiln's [`glb::ImportedAsset`] representation ready for staged GPU upload.
pub(in super::super) fn convert_pack_asset(
    asset: &PackAsset,
    lod_index: usize,
    compressed_textures: &[PackCompressedTexture],
    bc_textures_supported: bool,
    etc2_textures_supported: bool,
) -> Result<glb::ImportedAsset, String> {
    let mesh = asset.lods.get(lod_index).ok_or_else(|| {
        format!(
            "PackAsset '{}' missing LOD {lod_index} (has {} LODs)",
            asset.name,
            asset.lods.len()
        )
    })?;
    if mesh.positions.is_empty() || mesh.indices.len() < 3 || !mesh.indices.len().is_multiple_of(3)
    {
        return Err(format!(
            "PackAsset '{}' LOD {lod_index} has invalid geometry ({} verts, {} indices)",
            asset.name,
            mesh.positions.len(),
            mesh.indices.len()
        ));
    }

    let (nodes, skins, skin_joints, skin_weights, mut morph_targets) = match &asset.skin {
        Some(skin) if lod_index == 0 => {
            let (nodes, skins) = build_skin_nodes(&asset.name, skin)?;
            let vert_count = mesh.positions.len();
            let morphs = skin
                .morph_targets
                .iter()
                .take(engine_assets::MAX_MORPH_TARGETS)
                .map(|mt| {
                    let mut positions = vec![[0.0_f32; 3]; vert_count];
                    for (dst, &src) in positions.iter_mut().zip(mt.position_deltas.iter()) {
                        *dst = src;
                    }
                    let mut normals = vec![[0.0_f32; 3]; vert_count];
                    for (dst, &src) in normals.iter_mut().zip(mt.normal_deltas.iter()) {
                        *dst = src;
                    }
                    engine_assets::MorphTarget {
                        positions,
                        normals,
                        tangents: vec![[0.0_f32; 3]; vert_count],
                    }
                })
                .collect();
            (
                nodes,
                skins,
                Some(&skin.joints),
                Some(&skin.weights),
                morphs,
            )
        }
        _ => (
            vec![engine_assets::AssetNode {
                index: 0,
                name: asset.name.clone(),
                parent: None,
                children: Vec::new(),
                local: engine_assets::NodeTransform {
                    translation: [0.0, 0.0, 0.0],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                },
                world_matrix: Mat4::IDENTITY.to_cols_array_2d(),
                mesh: Some(0),
                skin: None,
                active: true,
            }],
            Vec::new(),
            None,
            None,
            Vec::new(),
        ),
    };

    let has_uv = mesh.uvs.len() == mesh.positions.len();
    let has_normals = mesh.normals.len() == mesh.positions.len();
    let has_tangents = mesh.tangents.len() == mesh.positions.len();
    let has_colors = mesh.colors.len() == mesh.positions.len();

    let bone_count = skins.first().map_or(0, |s| s.joints.len());
    let mut all_vertices = Vec::with_capacity(mesh.positions.len());
    for i in 0..mesh.positions.len() {
        let joints = skin_joints
            .and_then(|j| j.get(i).copied())
            .unwrap_or([0; 4]);
        if bone_count > 0 && joints.iter().any(|&j| j as usize >= bone_count) {
            return Err(format!(
                "PackAsset '{}' vertex {i} joint index exceeds skin bone count {bone_count}",
                asset.name
            ));
        }
        let weights = skin_weights
            .and_then(|w| w.get(i).copied())
            .unwrap_or([1.0, 0.0, 0.0, 0.0]);
        all_vertices.push(Vertex {
            position: mesh.positions[i],
            normal: if has_normals {
                mesh.normals[i]
            } else {
                [0.0, 1.0, 0.0]
            },
            uv: if has_uv { mesh.uvs[i] } else { [0.0, 0.0] },
            joints,
            color: if has_colors {
                super::super::pack_vertex_color(mesh.colors[i])
            } else {
                super::super::DEFAULT_VERTEX_COLOR
            },
            weights,
            tangent: if has_tangents {
                mesh.tangents[i]
            } else {
                [0.0, 0.0, 0.0, 1.0]
            },
            uv1: [0.0, 0.0],
        });
    }

    // Resolve all referenced textures: prefer KTX2 BC1/BC4/BC5/BC7/ETC2 when present, with
    // automatic CPU fallback if the format family is unsupported on GPU or non-4x4 aligned;
    // otherwise decode embedded PNG.
    let mut uri_to_tex_id: BTreeMap<String, usize> = BTreeMap::new();
    let mut textures: BTreeMap<usize, glb::ImportedTexture> = BTreeMap::new();
    let mut images: BTreeMap<usize, texture::Image> = BTreeMap::new();
    let mut compressed_images: BTreeMap<usize, engine_assets::moldpack::Ktx2Texture> =
        BTreeMap::new();
    let mut warnings = Vec::new();

    let mut resolve_uri = |uri: &str| -> Result<Option<usize>, String> {
        if let Some(&id) = uri_to_tex_id.get(uri) {
            return Ok(Some(id));
        }
        let next_id = uri_to_tex_id.len();
        if let Some(comp) = compressed_textures
            .iter()
            .find(|c| c.asset_name == asset.name && c.uri == uri)
            .or_else(|| compressed_textures.iter().find(|c| c.uri == uri))
        {
            let ktx = parse_ktx2(&comp.ktx2_bytes)?;
            if ktx
                .format
                .supported_by_gpu(bc_textures_supported, etc2_textures_supported)
                && ktx.is_block_aligned()
            {
                compressed_images.insert(next_id, ktx);
            } else {
                let decoded = texture::ktx2_to_rgba_image(&ktx)?;
                images.insert(next_id, decoded);
            }
            textures.insert(
                next_id,
                glb::ImportedTexture {
                    image: next_id,
                    sampler: texture::Sampler::default(),
                },
            );
            uri_to_tex_id.insert(uri.to_owned(), next_id);
            return Ok(Some(next_id));
        }
        if let Some(png_tex) = asset.textures.iter().find(|t| t.uri == uri) {
            #[cfg(not(target_arch = "wasm32"))]
            let decoded = texture::decode_base_only(&png_tex.png_bytes)?;
            #[cfg(target_arch = "wasm32")]
            let decoded = texture::decode(&png_tex.png_bytes)?;
            images.insert(next_id, decoded);
            textures.insert(
                next_id,
                glb::ImportedTexture {
                    image: next_id,
                    sampler: texture::Sampler::default(),
                },
            );
            uri_to_tex_id.insert(uri.to_owned(), next_id);
            return Ok(Some(next_id));
        }
        warnings.push(format!(
            "PackAsset '{}' referenced missing texture URI '{uri}'",
            asset.name
        ));
        Ok(None)
    };

    let submesh_ranges: Vec<(usize, usize, usize)> = if mesh.submeshes.is_empty() {
        vec![(0, 0, mesh.indices.len())]
    } else {
        mesh.submeshes
            .iter()
            .map(|s| {
                (
                    s.material_index as usize,
                    s.index_offset as usize,
                    s.index_count as usize,
                )
            })
            .collect()
    };

    let default_material = PackMaterial::default();
    let total_submeshes = submesh_ranges.len();
    let mut primitives = Vec::with_capacity(total_submeshes);

    for (sub_idx, (mat_idx, idx_offset, idx_count)) in submesh_ranges.into_iter().enumerate() {
        let idx_end = idx_offset
            .checked_add(idx_count)
            .ok_or_else(|| "PackSubMesh index range overflow".to_owned())?;
        let slice = mesh.indices.get(idx_offset..idx_end).ok_or_else(|| {
            format!(
                "PackAsset '{}' submesh {sub_idx} indices {idx_offset}..{idx_end} out of bounds ({})",
                asset.name,
                mesh.indices.len()
            )
        })?;
        if slice.len() < 3 || !slice.len().is_multiple_of(3) {
            continue;
        }
        let mat = asset.materials.get(mat_idx).unwrap_or(&default_material);
        let color_texture = match &mat.base_color_texture {
            Some(r) => resolve_uri(&r.uri)?,
            None => None,
        };
        let normal_texture = match &mat.normal_texture {
            Some(r) => resolve_uri(&r.uri)?,
            None => None,
        };
        let metallic_roughness_texture = match &mat.metallic_roughness_texture {
            Some(r) => resolve_uri(&r.uri)?,
            None => None,
        };
        let emissive_texture = match &mat.emissive_texture {
            Some(r) => resolve_uri(&r.uri)?,
            None => None,
        };
        let occlusion_texture = match &mat.occlusion_texture {
            Some(r) => resolve_uri(&r.uri)?,
            None => None,
        };
        let mut features = pack_material_to_values(mat);
        features.foliage_wind = pack_asset_is_foliage_wind(
            &asset.name,
            mat.name.as_deref(),
            mat.alpha_mode.as_ref(),
            &mesh.colors,
            asset.skin.is_some(),
        );
        let prim_morphs = if sub_idx + 1 == total_submeshes {
            std::mem::take(&mut morph_targets)
        } else {
            morph_targets.clone()
        };
        let morph_weights = vec![0.0; prim_morphs.len()];
        let vertices = if sub_idx + 1 == total_submeshes {
            std::mem::take(&mut all_vertices)
        } else {
            all_vertices.clone()
        };

        primitives.push(glb::ImportedPrimitive {
            node: 0,
            morph_targets: prim_morphs,
            morph_weights,
            source_world: Mat4::IDENTITY,
            vertices,
            indices: slice.to_vec(),
            color: [mat.base_color[0], mat.base_color[1], mat.base_color[2]],
            roughness: mat.roughness,
            metallic: mat.metallic,
            color_texture,
            normal_texture,
            metallic_roughness_texture,
            emissive_texture,
            occlusion_texture,
            features,
            material_name: mat
                .name
                .as_deref()
                .filter(|n| !n.is_empty() && n.len() <= engine_assets::MAX_MATERIAL_NAME_BYTES)
                .map(str::to_owned),
            has_uv,
            has_uv1: false,
            double_sided: mat.double_sided,
        });
    }

    if primitives.is_empty() {
        return Err(format!(
            "PackAsset '{}' LOD {lod_index} produced zero renderable primitives",
            asset.name
        ));
    }

    let animated = asset.skin.as_ref().is_some_and(|s| !s.clips.is_empty());
    Ok(glb::ImportedAsset {
        primitives,
        nodes,
        skins,
        animated,
        min: Vec3::from_array(mesh.bounds.0),
        max: Vec3::from_array(mesh.bounds.1),
        warnings,
        textures,
        images,
        compressed_images,
    })
}
