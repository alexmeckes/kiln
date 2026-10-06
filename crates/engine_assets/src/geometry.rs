use crate::*;
use glam::{Mat4, Vec3};

pub(crate) fn read(
    document: &gltf::Document,
    blob: &[u8],
    asset: &mut CharacterAsset,
) -> ParseResult<()> {
    let (mut vertex_total, mut index_total) = (0usize, 0usize);
    for node in document.nodes().filter(|n| asset.nodes[n.index()].active) {
        let Some(mesh) = node.mesh() else {
            if node.skin().is_some() {
                return Err(Diagnostic::new(
                    "skin_without_mesh",
                    format!("/nodes/{}", node.index()),
                    "A skin must be attached to a mesh node",
                ));
            }
            continue;
        };
        if mesh.weights().is_some() {
            return Err(Diagnostic::new(
                "unsupported_morph_weights",
                format!("/meshes/{}", mesh.index()),
                "Morph weights are unsupported",
            ));
        }
        for primitive in mesh.primitives() {
            let path = format!("/meshes/{}/primitives/{}", mesh.index(), primitive.index());
            if asset.primitives.len() >= MAX_PRIMITIVES {
                return Err(Diagnostic::new(
                    "primitive_budget",
                    path,
                    "At most 2048 active primitive instances are supported",
                ));
            }
            if primitive.mode() != gltf::mesh::Mode::Triangles
                || primitive.morph_targets().next().is_some()
            {
                return Err(Diagnostic::new(
                    "unsupported_geometry",
                    &path,
                    "Only triangle-list geometry without morph targets is supported",
                ));
            }
            for (semantic, accessor) in primitive.attributes() {
                use gltf::accessor::{DataType, Dimensions};
                let float = accessor.data_type() == DataType::F32 && !accessor.normalized();
                let unsigned = matches!(accessor.data_type(), DataType::U8 | DataType::U16);
                let valid = match semantic {
                    gltf::Semantic::Positions | gltf::Semantic::Normals => {
                        accessor.dimensions() == Dimensions::Vec3 && float
                    }
                    gltf::Semantic::TexCoords(0) => {
                        accessor.dimensions() == Dimensions::Vec2
                            && (float || unsigned && accessor.normalized())
                    }
                    gltf::Semantic::Joints(0) => {
                        accessor.dimensions() == Dimensions::Vec4
                            && unsigned
                            && !accessor.normalized()
                    }
                    gltf::Semantic::Weights(0) => {
                        accessor.dimensions() == Dimensions::Vec4
                            && (float || unsigned && accessor.normalized())
                    }
                    _ => true,
                };
                if !valid {
                    return Err(Diagnostic::new(
                        "attribute_type",
                        format!("{path}/attributes"),
                        format!(
                            "Invalid accessor shape, component type or normalization for {semantic:?}"
                        ),
                    ));
                }
                match semantic {
                    gltf::Semantic::Positions
                    | gltf::Semantic::Normals
                    | gltf::Semantic::TexCoords(0)
                    | gltf::Semantic::Joints(0)
                    | gltf::Semantic::Weights(0) => {}
                    _ => {
                        return Err(Diagnostic::new(
                            "unsupported_vertex_attribute",
                            format!("{path}/attributes"),
                            format!(
                                "Unsupported attribute {semantic:?}; export positions, normals, UV0 and at most four joint influences"
                            ),
                        ));
                    }
                }
            }
            let position_accessor = primitive.get(&gltf::Semantic::Positions).ok_or_else(|| {
                Diagnostic::new(
                    "missing_positions",
                    &path,
                    "Triangle primitive requires POSITION",
                )
            })?;
            let count = position_accessor.count();
            vertex_total = vertex_total
                .checked_add(count)
                .ok_or_else(|| Diagnostic::new("vertex_budget", &path, "Vertex count overflow"))?;
            let index_count = primitive.indices().map(|a| a.count()).unwrap_or(count);
            index_total += index_count;
            if vertex_total > MAX_VERTICES || index_total > MAX_INDICES {
                return Err(Diagnostic::new(
                    "geometry_budget",
                    &path,
                    "Asset exceeds 500000 active vertices or triangles",
                ));
            }
            for semantic in [
                gltf::Semantic::Normals,
                gltf::Semantic::TexCoords(0),
                gltf::Semantic::Joints(0),
                gltf::Semantic::Weights(0),
            ] {
                if primitive
                    .get(&semantic)
                    .is_some_and(|accessor| accessor.count() != count)
                {
                    return Err(Diagnostic::new(
                        "attribute_count",
                        &path,
                        format!("{semantic:?} count differs from POSITION"),
                    ));
                }
            }
            if let Some(indices) = primitive.indices()
                && (indices.dimensions() != gltf::accessor::Dimensions::Scalar
                    || !matches!(
                        indices.data_type(),
                        gltf::accessor::DataType::U8
                            | gltf::accessor::DataType::U16
                            | gltf::accessor::DataType::U32
                    )
                    || indices.normalized())
            {
                return Err(Diagnostic::new(
                    "index_type",
                    format!("{path}/indices"),
                    "Indices require nonnormalized unsigned scalar data",
                ));
            }
            let reader = primitive.reader(|_| Some(blob));
            let positions: Vec<_> = reader
                .read_positions()
                .ok_or_else(|| Diagnostic::new("position_data", &path, "Cannot read positions"))?
                .collect();
            let indices: Vec<_> = if primitive.indices().is_some() {
                reader
                    .read_indices()
                    .ok_or_else(|| Diagnostic::new("index_data", &path, "Cannot read indices"))?
                    .into_u32()
                    .collect()
            } else {
                (0..count as u32).collect()
            };
            if positions.len() != count
                || indices.len() != index_count
                || indices.is_empty()
                || !indices.len().is_multiple_of(3)
                || indices.iter().any(|&index| index as usize >= count)
            {
                return Err(Diagnostic::new(
                    "triangle_indices",
                    &path,
                    "Triangle indices are empty, truncated or out of bounds",
                ));
            }
            let material = material(primitive.material(), &path)?;
            let has_uv = primitive.get(&gltf::Semantic::TexCoords(0)).is_some();
            if material.color_texture.is_some() && !has_uv {
                return Err(Diagnostic::new(
                    "missing_uv",
                    &path,
                    "A base-color texture requires TEXCOORD_0",
                ));
            }
            let uvs: Vec<_> = if has_uv {
                reader
                    .read_tex_coords(0)
                    .ok_or_else(|| Diagnostic::new("uv_data", &path, "Cannot read UV coordinates"))?
                    .into_f32()
                    .collect()
            } else {
                vec![[0.; 2]; count]
            };
            let normals: Vec<Vec3> = if primitive.get(&gltf::Semantic::Normals).is_some() {
                reader
                    .read_normals()
                    .ok_or_else(|| Diagnostic::new("normal_data", &path, "Cannot read normals"))?
                    .map(Vec3::from_array)
                    .collect()
            } else {
                let mut normals = vec![Vec3::ZERO; count];
                for tri in indices.as_chunks::<3>().0 {
                    let [a, b, c] =
                        [tri[0], tri[1], tri[2]].map(|i| Vec3::from_array(positions[i as usize]));
                    let n = (b - a).cross(c - a);
                    for &i in tri {
                        normals[i as usize] += n;
                    }
                }
                asset.warnings.push(Diagnostic::new(
                    "generated_normals",
                    &path,
                    "Missing normals were generated by area-weighted triangle adjacency",
                ));
                normals
            };
            let skin = node.skin().map(|s| s.index());
            let has_joints = primitive.get(&gltf::Semantic::Joints(0)).is_some();
            let has_weights = primitive.get(&gltf::Semantic::Weights(0)).is_some();
            if skin.is_some() != has_joints || skin.is_some() != has_weights {
                return Err(Diagnostic::new(
                    "skin_attributes",
                    &path,
                    "Skinned primitives require both JOINTS_0 and WEIGHTS_0; unskinned nodes must not carry joint attributes",
                ));
            }
            let joints: Vec<_> = if skin.is_some() {
                reader
                    .read_joints(0)
                    .ok_or_else(|| {
                        Diagnostic::new("joint_data", &path, "Cannot read joint indices")
                    })?
                    .into_u16()
                    .collect()
            } else {
                vec![[0; 4]; count]
            };
            let weights: Vec<_> = if skin.is_some() {
                reader
                    .read_weights(0)
                    .ok_or_else(|| {
                        Diagnostic::new("weight_data", &path, "Cannot read skin weights")
                    })?
                    .into_f32()
                    .collect()
            } else {
                vec![[1., 0., 0., 0.]; count]
            };
            if [uvs.len(), normals.len(), joints.len(), weights.len()]
                .iter()
                .any(|&n| n != count)
            {
                return Err(Diagnostic::new(
                    "attribute_data",
                    &path,
                    "Vertex attribute data is truncated",
                ));
            }
            let world = Mat4::from_cols_array_2d(&asset.nodes[node.index()].world_matrix);
            let mut vertices = Vec::with_capacity(count);
            let mut normalized_weights = false;
            for i in 0..count {
                let position = Vec3::from_array(positions[i]);
                let normal = normals[i];
                let sum: f32 = weights[i].iter().sum();
                if !position.is_finite()
                    || position.abs().max_element() > 100_000.
                    || !world.transform_point3(position).is_finite()
                    || !normal.is_finite()
                    || !normal.length_squared().is_finite()
                    || uvs[i].iter().any(|v| !v.is_finite())
                    || weights[i]
                        .iter()
                        .any(|v| !v.is_finite() || *v < 0. || *v > 1.)
                    || !sum.is_finite()
                    || sum <= 0.
                {
                    return Err(Diagnostic::new(
                        "vertex_values",
                        format!("{path}/vertices/{i}"),
                        "Vertex positions/normals/UVs and nonnegative weights must be finite and bounded; weights need a positive sum",
                    ));
                }
                if let Some(skin) = skin
                    && joints[i]
                        .iter()
                        .any(|&joint| joint as usize >= asset.skins[skin].joints.len())
                {
                    return Err(Diagnostic::new(
                        "joint_index",
                        format!("{path}/vertices/{i}/joints"),
                        "Vertex joint index exceeds the associated skin palette",
                    ));
                }
                normalized_weights |= (sum - 1.).abs() > 0.0001;
                let normal = if normal.length_squared() > 1e-20 {
                    normal.normalize()
                } else {
                    Vec3::Y
                };
                vertices.push(Vertex {
                    position: positions[i],
                    normal: normal.to_array(),
                    uv: uvs[i],
                    joints: joints[i],
                    weights: weights[i].map(|w| w / sum),
                });
            }
            if normalized_weights {
                asset.warnings.push(Diagnostic::new(
                    "normalized_weights",
                    &path,
                    "Positive skin weights were normalized to sum to one",
                ));
            }
            asset.primitives.push(Primitive {
                node: node.index(),
                mesh: mesh.index(),
                primitive: primitive.index(),
                skin,
                vertices,
                indices,
                material,
                has_uv,
            });
        }
    }
    Ok(())
}

fn material(material: gltf::Material<'_>, path: &str) -> ParseResult<Material> {
    let pbr = material.pbr_metallic_roughness();
    if pbr.metallic_roughness_texture().is_some()
        || material.normal_texture().is_some()
        || material.emissive_texture().is_some()
        || material.occlusion_texture().is_some()
        || material.emissive_factor().iter().any(|v| *v != 0.)
    {
        return Err(Diagnostic::new(
            "unsupported_material_map",
            format!("{path}/material"),
            "Only base-color textures and metallic/roughness scalar factors are supported",
        ));
    }
    if material.alpha_mode() != gltf::material::AlphaMode::Opaque {
        return Err(Diagnostic::new(
            "unsupported_alpha_mode",
            format!("{path}/material"),
            "Only opaque materials are supported",
        ));
    }
    let factor = pbr.base_color_factor();
    if factor
        .iter()
        .chain([pbr.metallic_factor(), pbr.roughness_factor()].iter())
        .any(|v| !v.is_finite() || !(0. ..=1.).contains(v))
    {
        return Err(Diagnostic::new(
            "material_factors",
            format!("{path}/material"),
            "Material factors must lie within [0,1]",
        ));
    }
    if pbr.base_color_texture().is_some_and(|t| t.tex_coord() != 0) {
        return Err(Diagnostic::new(
            "unsupported_uv_set",
            format!("{path}/material"),
            "Base-color textures must use TEXCOORD_0",
        ));
    }
    Ok(Material {
        color: [factor[0], factor[1], factor[2]],
        roughness: pbr.roughness_factor(),
        metallic: pbr.metallic_factor(),
        color_texture: pbr.base_color_texture().map(|t| t.texture().index()),
        double_sided: material.double_sided(),
    })
}

pub(crate) fn rest_bounds(asset: &CharacterAsset) -> ParseResult<Bounds> {
    let mut minimum = Vec3::splat(f32::INFINITY);
    let mut maximum = Vec3::splat(f32::NEG_INFINITY);
    for primitive in &asset.primitives {
        let mesh_world = Mat4::from_cols_array_2d(&asset.nodes[primitive.node].world_matrix);
        let palette: Vec<Mat4> = primitive
            .skin
            .map(|index| {
                let skin = &asset.skins[index];
                skin.joints
                    .iter()
                    .zip(&skin.inverse_bind_matrices)
                    .map(|(&node, inverse_bind)| {
                        Mat4::from_cols_array_2d(&asset.nodes[node].world_matrix)
                            * Mat4::from_cols_array_2d(inverse_bind)
                    })
                    .collect()
            })
            .unwrap_or_default();
        for vertex in &primitive.vertices {
            let local = Vec3::from_array(vertex.position);
            let position = if primitive.skin.is_some() {
                (0..4).fold(Vec3::ZERO, |sum, influence| {
                    sum + palette[vertex.joints[influence] as usize].transform_point3(local)
                        * vertex.weights[influence]
                })
            } else {
                mesh_world.transform_point3(local)
            };
            if !position.is_finite() || position.abs().max_element() > 100_000. {
                return Err(Diagnostic::new(
                    "deformed_bounds",
                    format!("/nodes/{}", primitive.node),
                    "Deformed rest vertices exceed finite +/-100000 scene coordinates",
                ));
            }
            minimum = minimum.min(position);
            maximum = maximum.max(position);
        }
    }
    if asset.primitives.is_empty() {
        return Err(Diagnostic::new(
            "missing_geometry",
            "/scenes",
            "Selected scene contains no triangle primitives",
        ));
    }
    Ok(Bounds {
        min: minimum.to_array(),
        max: maximum.to_array(),
    })
}
