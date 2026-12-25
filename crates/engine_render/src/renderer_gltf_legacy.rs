use super::{Vertex, texture};
use glam::{Mat4, Vec3};
use std::collections::BTreeMap;

pub(super) struct ImportedPrimitive {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub color: [f32; 3],
    pub roughness: f32,
    pub metallic: f32,
    pub color_texture: Option<usize>,
    pub has_uv: bool,
}
pub(super) struct ImportedTexture {
    pub image: usize,
    pub sampler: texture::Sampler,
}
pub(super) struct ImportedAsset {
    pub primitives: Vec<ImportedPrimitive>,
    pub min: Vec3,
    pub max: Vec3,
    pub warnings: Vec<String>,
    pub textures: BTreeMap<usize, ImportedTexture>,
    pub images: BTreeMap<usize, texture::Image>,
}

pub(super) fn parse(bytes: &[u8]) -> Result<ImportedAsset, String> {
    if bytes.len() > 64 * 1024 * 1024 {
        return Err("GLB exceeds the 64 MiB import limit".into());
    }
    if bytes.get(..4) != Some(b"glTF") {
        return Err("Only self-contained glTF 2.0 binary (.glb) files are supported".into());
    }
    if bytes.len() < 20
        || u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize
            > engine_assets::MAX_JSON_BYTES
    {
        return Err("GLB JSON exceeds the 8 MiB limit or is truncated".into());
    }
    let document = gltf::Gltf::from_slice(bytes).map_err(|e| format!("Invalid glTF: {e}"))?;
    if let Some(extension) = document.extensions_required().next() {
        return Err(format!(
            "Required GLB extension {extension} is not supported"
        ));
    }
    let blob = document.blob.as_ref().ok_or("GLB has no binary buffer")?;
    if document
        .buffers()
        .any(|b| !matches!(b.source(), gltf::buffer::Source::Bin))
    {
        return Err("External glTF buffers are unsupported; export a self-contained GLB".into());
    }
    if document.buffers().any(|b| b.length() > blob.len()) {
        return Err("GLB binary buffer is truncated".into());
    }
    if document.skins().next().is_some() {
        return Err("Skinned GLB meshes are not yet supported; export a static mesh".into());
    }
    let mut result = ImportedAsset {
        primitives: Vec::new(),
        min: Vec3::splat(f32::INFINITY),
        max: Vec3::splat(f32::NEG_INFINITY),
        warnings: Vec::new(),
        textures: BTreeMap::new(),
        images: BTreeMap::new(),
    };
    if document.animations().next().is_some() {
        result.warnings.push(
            "Animation tracks are not imported; the authored static node transforms are used."
                .into(),
        );
    }
    for extension in document.extensions_used() {
        if extension == "KHR_texture_transform" {
            return Err("Legacy reflected/sheared static imports cannot discard KHR_texture_transform; use a decomposable source transform".into());
        }
        result.warnings.push(format!(
            "Optional extension {extension} is not imported; glTF core fallback values are used."
        ));
    }
    let scene = document
        .default_scene()
        .or_else(|| document.scenes().next())
        .ok_or("GLB has no scene")?;
    for node in scene.nodes() {
        visit(node, Mat4::IDENTITY, blob, &mut result, 0)?;
    }
    if result.primitives.is_empty() {
        return Err("GLB scene contains no triangle geometry".into());
    }
    let required: std::collections::BTreeSet<_> = result
        .primitives
        .iter()
        .filter_map(|p| p.color_texture)
        .collect();
    for t in document
        .textures()
        .filter(|t| required.contains(&t.index()))
    {
        if result.textures.len() >= 128 {
            return Err("GLB exceeds 128 sampled textures".into());
        }
        let source = t.source();
        if !result.images.contains_key(&source.index()) {
            if result.images.len() >= 64 {
                return Err("GLB exceeds 64 decoded images".into());
            }
            let (view, mime) = match source.source() {
                gltf::image::Source::View { view, mime_type } => (view, mime_type),
                _ => return Err("GLB textures must embed PNG/JPEG images in buffer views; external/data URIs are unsupported".into()),
            };
            if mime != "image/png" && mime != "image/jpeg" {
                return Err("GLB image MIME must be image/png or image/jpeg".into());
            }
            let image_bytes = blob
                .get(
                    view.offset()
                        ..view
                            .offset()
                            .checked_add(view.length())
                            .ok_or("GLB image range overflow")?,
                )
                .ok_or("GLB image buffer view exceeds binary data")?;
            let expected = if mime == "image/png" {
                image::ImageFormat::Png
            } else {
                image::ImageFormat::Jpeg
            };
            if image::guess_format(image_bytes).ok() != Some(expected) {
                return Err("GLB image bytes do not match declared MIME type".into());
            }
            let used: usize = result.images.values().map(texture::Image::bytes).sum();
            #[cfg(not(target_arch = "wasm32"))]
            let image = texture::decode_base_only_with_budget(
                image_bytes,
                texture::MAX_TEXTURE_CACHE_BYTES - used,
            )?;
            #[cfg(target_arch = "wasm32")]
            let image =
                texture::decode_with_budget(image_bytes, texture::MAX_TEXTURE_CACHE_BYTES - used)?;
            result.images.insert(source.index(), image);
        }
        result.textures.insert(
            t.index(),
            ImportedTexture {
                image: source.index(),
                sampler: texture::Sampler::from_gltf(t.sampler()),
            },
        );
    }
    Ok(result)
}

fn visit(
    node: gltf::Node<'_>,
    parent: Mat4,
    blob: &[u8],
    asset: &mut ImportedAsset,
    depth: usize,
) -> Result<(), String> {
    if depth > 64 {
        return Err("GLB node hierarchy exceeds 64 levels".into());
    }
    let transform = parent * Mat4::from_cols_array_2d(&node.transform().matrix());
    if !transform.is_finite() || transform.determinant().abs() < 1.0e-10 {
        return Err("GLB node has a nonfinite or singular transform".into());
    }
    if transform.x_axis.w != 0.
        || transform.y_axis.w != 0.
        || transform.z_axis.w != 0.
        || transform.w_axis.w != 1.
    {
        return Err("Legacy static node transforms must be affine".into());
    }
    let normal_matrix = transform.inverse().transpose();
    if let Some(mesh) = node.mesh() {
        for primitive in mesh.primitives() {
            if primitive.mode() != gltf::mesh::Mode::Triangles {
                return Err("GLB supports triangle-list primitives only".into());
            }
            if primitive.morph_targets().next().is_some() {
                return Err("GLB morph targets are not yet supported".into());
            }
            let material = primitive.material();
            let pbr = material.pbr_metallic_roughness();
            if pbr.metallic_roughness_texture().is_some()
                || material.normal_texture().is_some()
                || material.emissive_texture().is_some()
                || material.occlusion_texture().is_some()
            {
                return Err("GLB currently supports base-color textures only; metallic/roughness, normal, emissive, and occlusion texture maps are unsupported".into());
            }
            if material.alpha_mode() != gltf::material::AlphaMode::Opaque {
                return Err("Transparent/masked GLB materials are not yet supported".into());
            }
            if primitive.get(&gltf::Semantic::Colors(0)).is_some() {
                return Err(
                    "GLB vertex colors are not yet supported; use material color factors".into(),
                );
            }
            if material.emissive_factor().iter().any(|v| *v != 0.0) {
                return Err("GLB emissive materials are not yet supported".into());
            }
            let color_texture = pbr.base_color_texture();
            if color_texture.as_ref().is_some_and(|t| t.tex_coord() != 0) {
                return Err(
                    "GLB base-color textures require TEXCOORD_0; other UV sets are unsupported"
                        .into(),
                );
            }
            // Shared import reached a legacy node-transform error before visiting geometry.
            // Validate each typed accessor before gltf's readers: those readers assume matching
            // dimensions and may panic on a JSON-valid but semantically malformed accessor.
            for (semantic, accessor) in primitive.attributes() {
                let valid = match semantic {
                    gltf::Semantic::Positions | gltf::Semantic::Normals => {
                        accessor.dimensions() == gltf::accessor::Dimensions::Vec3
                            && accessor.data_type() == gltf::accessor::DataType::F32
                            && !accessor.normalized()
                    }
                    gltf::Semantic::TexCoords(0) => {
                        accessor.dimensions() == gltf::accessor::Dimensions::Vec2
                            && match accessor.data_type() {
                                gltf::accessor::DataType::F32 => !accessor.normalized(),
                                gltf::accessor::DataType::U8 | gltf::accessor::DataType::U16 => {
                                    accessor.normalized()
                                }
                                _ => false,
                            }
                    }
                    _ => true, // Unconsumed legacy attributes never enter typed readers.
                };
                if !valid {
                    return Err("Legacy static attribute_type: accessor dimensions or scalar type are invalid".into());
                }
            }
            if primitive.indices().is_some_and(|a| {
                a.dimensions() != gltf::accessor::Dimensions::Scalar
                    || a.normalized()
                    || !matches!(
                        a.data_type(),
                        gltf::accessor::DataType::U8
                            | gltf::accessor::DataType::U16
                            | gltf::accessor::DataType::U32
                    )
            }) {
                return Err("Legacy static index accessor type is invalid".into());
            }
            let prior_vertices: usize = asset.primitives.iter().map(|p| p.vertices.len()).sum();
            let position_count = primitive
                .get(&gltf::Semantic::Positions)
                .ok_or("GLB triangle primitive is missing POSITION")?
                .count();
            if position_count == 0 || position_count.saturating_add(prior_vertices) > 500_000 {
                return Err(
                    "GLB exceeds the 500,000 vertex import budget or has empty geometry".into(),
                );
            }
            let prior_indices: usize = asset.primitives.iter().map(|p| p.indices.len()).sum();
            let index_count = primitive
                .indices()
                .map(|a| a.count())
                .unwrap_or(position_count);
            if index_count.saturating_add(prior_indices) > 1_500_000 {
                return Err("GLB exceeds the 500,000 triangle import budget".into());
            }
            let reader = primitive.reader(|buffer| match buffer.source() {
                gltf::buffer::Source::Bin => Some(blob),
                _ => None,
            });
            let positions: Vec<[f32; 3]> = reader
                .read_positions()
                .ok_or("GLB triangle primitive is missing POSITION")?
                .collect();
            if positions.is_empty() || positions.len() + prior_vertices > 500_000 {
                return Err(
                    "GLB exceeds the 500,000 vertex import budget or has empty geometry".into(),
                );
            }
            let indices: Vec<u32> = if primitive.indices().is_some() {
                reader
                    .read_indices()
                    .ok_or("GLB index accessor exceeds its binary buffer")?
                    .into_u32()
                    .collect()
            } else {
                (0..positions.len() as u32).collect()
            };
            if indices.is_empty()
                || !indices.len().is_multiple_of(3)
                || indices.len() + prior_indices > 1_500_000
                || indices.iter().any(|&i| i as usize >= positions.len())
            {
                return Err(
                    "GLB triangle indices are invalid or exceed the 500,000 triangle budget".into(),
                );
            }
            let mut normals: Vec<Vec3> =
                if let Some(accessor) = primitive.get(&gltf::Semantic::Normals) {
                    if accessor.count() != positions.len() {
                        return Err("GLB normal count does not match position count".into());
                    }
                    let normals = reader
                        .read_normals()
                        .ok_or("GLB normal accessor exceeds its binary buffer")?;
                    let n: Vec<Vec3> = normals.map(Vec3::from_array).collect();
                    if n.len() != positions.len() {
                        return Err("GLB normal count does not match position count".into());
                    }
                    n
                } else {
                    let mut n = vec![Vec3::ZERO; positions.len()];
                    for tri in indices.as_chunks::<3>().0 {
                        let a = Vec3::from_array(positions[tri[0] as usize]);
                        let b = Vec3::from_array(positions[tri[1] as usize]);
                        let c = Vec3::from_array(positions[tri[2] as usize]);
                        let normal = (b - a).cross(c - a);
                        for &i in tri {
                            n[i as usize] += normal;
                        }
                    }
                    n
                };
            let uv_accessor = primitive.get(&gltf::Semantic::TexCoords(0));
            let has_uv = uv_accessor.is_some();
            if color_texture.is_some() && !has_uv {
                return Err("Textured GLB primitive is missing TEXCOORD_0".into());
            }
            if uv_accessor
                .as_ref()
                .is_some_and(|a| a.count() != positions.len())
            {
                return Err("GLB UV count does not match position count".into());
            }
            let uvs: Vec<[f32; 2]> = if has_uv {
                reader
                    .read_tex_coords(0)
                    .ok_or("GLB UV accessor exceeds binary buffer")?
                    .into_f32()
                    .collect()
            } else {
                vec![[0., 0.]; positions.len()]
            };
            if uvs.len() != positions.len() || uvs.iter().flatten().any(|v| !v.is_finite()) {
                return Err("GLB UV coordinates must be finite and match positions".into());
            }
            let mut vertices = Vec::with_capacity(positions.len());
            for ((position, normal), uv) in positions.into_iter().zip(normals.drain(..)).zip(uvs) {
                if !normal.is_finite() || !normal.length_squared().is_finite() {
                    return Err("GLB normals contain invalid floating-point data".into());
                }
                let position = transform.transform_point3(Vec3::from_array(position));
                let normal = normal_matrix.transform_vector3(normal).normalize_or_zero();
                if !position.is_finite()
                    || !normal.is_finite()
                    || position.abs().max_element() > 100_000.0
                {
                    return Err(
                        "GLB positions/normals must be finite and within 100,000 meters".into(),
                    );
                }
                asset.min = asset.min.min(position);
                asset.max = asset.max.max(position);
                vertices.push(Vertex {
                    uv,
                    joints: [0; 4],
                    color: [u16::MAX; 4],
                    weights: [1., 0., 0., 0.],
                    tangent: [0., 0., 0., 1.],
                    position: position.to_array(),
                    uv1: [0.; 2],
                    normal: if normal.length_squared() > 0.0 {
                        normal.to_array()
                    } else {
                        Vec3::Y.to_array()
                    },
                });
            }
            let factor = pbr.base_color_factor();
            let color = [factor[0], factor[1], factor[2]];
            if color.iter().any(|v| !v.is_finite() || *v < 0.0 || *v > 1.0)
                || !(0.0..=1.0).contains(&pbr.roughness_factor())
                || !(0.0..=1.0).contains(&pbr.metallic_factor())
            {
                return Err("GLB material factors must be finite and normalized".into());
            }
            // Baking a reflection reverses winding. Keep the authored outward normals and
            // front-face convention coherent when the shared shader performs material culling.
            let mut indices = indices;
            if transform.determinant() < 0. {
                for triangle in indices.as_chunks_mut::<3>().0 {
                    triangle.swap(1, 2);
                }
            }
            asset.primitives.push(ImportedPrimitive {
                vertices,
                indices,
                color,
                roughness: pbr.roughness_factor(),
                metallic: pbr.metallic_factor(),
                color_texture: color_texture.map(|t| t.texture().index()),
                has_uv,
            });
            if asset.primitives.len() > 2048 {
                return Err("GLB exceeds 2,048 primitive draw parts".into());
            }
        }
    }
    for child in node.children() {
        visit(child, transform, blob, asset, depth + 1)?;
    }
    Ok(())
}
