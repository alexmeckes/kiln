use crate::*;
use glam::{Mat4, Vec3};

#[cold]
#[inline(never)]
fn vertex_err(
    code: &str,
    mesh: usize,
    prim: usize,
    vertex: usize,
    suffix: &str,
    message: &str,
) -> Diagnostic {
    let path = if suffix.is_empty() {
        format!("/meshes/{mesh}/primitives/{prim}/vertices/{vertex}")
    } else {
        format!("/meshes/{mesh}/primitives/{prim}/vertices/{vertex}/{suffix}")
    };
    Diagnostic::with_path(code, path, message)
}

#[cold]
#[inline(never)]
fn semantic_err(
    code: &str,
    mesh: usize,
    prim: usize,
    sub: Option<&str>,
    semantic: &gltf::Semantic,
    template: &str,
) -> Diagnostic {
    let path = match sub {
        Some(sub) => format!("/meshes/{mesh}/primitives/{prim}/{sub}"),
        None => format!("/meshes/{mesh}/primitives/{prim}"),
    };
    let message = match template {
        "type" => {
            format!("Invalid accessor shape, component type or normalization for {semantic:?}")
        }
        "unsupported" => format!(
            "Unsupported attribute {semantic:?}; export positions, normals, tangents, UV0/UV1, COLOR_0 and at most four joint influences"
        ),
        _ => format!("{semantic:?} count differs from POSITION"),
    };
    Diagnostic::owned(code, path, message)
}

pub(crate) fn read(
    document: &gltf::Document,
    blob: &[u8],
    asset: &mut CharacterAsset,
) -> ParseResult<()> {
    let (mut vertex_total, mut index_total) = (0usize, 0usize);
    let mut morph_total = 0usize;
    for node in document.nodes().filter(|n| asset.nodes[n.index()].active) {
        let Some(mesh) = node.mesh() else {
            if node.skin().is_some() {
                return Err(Diagnostic::indexed(
                    "skin_without_mesh",
                    "nodes",
                    node.index(),
                    "A skin must be attached to a mesh node",
                ));
            }
            continue;
        };
        let target_count = mesh
            .primitives()
            .next()
            .map_or(0, |p| p.morph_targets().count());
        if mesh
            .primitives()
            .any(|p| p.morph_targets().count() != target_count)
        {
            return Err(Diagnostic::indexed(
                "morph_target_count",
                "meshes",
                mesh.index(),
                "Every primitive of a mesh requires the same target count",
            ));
        }
        let morph_weights = node
            .weights()
            .or_else(|| mesh.weights())
            .map_or_else(|| vec![0.; target_count], <[f32]>::to_vec);
        if morph_weights.len() != target_count
            || morph_weights.iter().any(|w| !w.is_finite() || w.abs() > 8.)
        {
            return Err(Diagnostic::indexed(
                "morph_weights",
                "nodes",
                node.index(),
                "Default morph weights must match target count and lie in [-8,8]",
            ));
        }
        let mesh_idx = mesh.index();
        for primitive in mesh.primitives() {
            let prim_idx = primitive.index();
            if asset.primitives.len() >= MAX_PRIMITIVES {
                return Err(Diagnostic::primitive(
                    "primitive_budget",
                    mesh_idx,
                    prim_idx,
                    "At most 2048 active primitive instances are supported",
                ));
            }
            if primitive.mode() != gltf::mesh::Mode::Triangles {
                return Err(Diagnostic::primitive(
                    "unsupported_geometry",
                    mesh_idx,
                    prim_idx,
                    "Only triangle-list geometry is supported",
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
                    gltf::Semantic::Tangents => accessor.dimensions() == Dimensions::Vec4 && float,
                    gltf::Semantic::TexCoords(0 | 1) => {
                        accessor.dimensions() == Dimensions::Vec2
                            && (float || unsigned && accessor.normalized())
                    }
                    gltf::Semantic::Colors(0) => {
                        matches!(accessor.dimensions(), Dimensions::Vec3 | Dimensions::Vec4)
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
                    return Err(semantic_err(
                        "attribute_type",
                        mesh_idx,
                        prim_idx,
                        Some("attributes"),
                        &semantic,
                        "type",
                    ));
                }
                match semantic {
                    gltf::Semantic::Positions
                    | gltf::Semantic::Normals
                    | gltf::Semantic::Tangents
                    | gltf::Semantic::TexCoords(0 | 1)
                    | gltf::Semantic::Colors(0)
                    | gltf::Semantic::Joints(0)
                    | gltf::Semantic::Weights(0) => {}
                    _ => {
                        return Err(semantic_err(
                            "unsupported_vertex_attribute",
                            mesh_idx,
                            prim_idx,
                            Some("attributes"),
                            &semantic,
                            "unsupported",
                        ));
                    }
                }
            }
            let position_accessor = primitive.get(&gltf::Semantic::Positions).ok_or_else(|| {
                Diagnostic::primitive(
                    "missing_positions",
                    mesh_idx,
                    prim_idx,
                    "Triangle primitive requires POSITION",
                )
            })?;
            let count = position_accessor.count();
            let morph_targets = crate::morph::read(
                &primitive,
                blob,
                count,
                &mut morph_total,
                mesh_idx,
                prim_idx,
            )?;
            vertex_total = vertex_total.checked_add(count).ok_or_else(|| {
                Diagnostic::primitive("vertex_budget", mesh_idx, prim_idx, "Vertex count overflow")
            })?;
            let index_count = primitive.indices().map(|a| a.count()).unwrap_or(count);
            index_total += index_count;
            if vertex_total > MAX_VERTICES || index_total > MAX_INDICES {
                return Err(Diagnostic::primitive(
                    "geometry_budget",
                    mesh_idx,
                    prim_idx,
                    "Asset exceeds 500000 active vertices or triangles",
                ));
            }
            for semantic in [
                gltf::Semantic::Normals,
                gltf::Semantic::Tangents,
                gltf::Semantic::TexCoords(0),
                gltf::Semantic::TexCoords(1),
                gltf::Semantic::Colors(0),
                gltf::Semantic::Joints(0),
                gltf::Semantic::Weights(0),
            ] {
                if primitive
                    .get(&semantic)
                    .is_some_and(|accessor| accessor.count() != count)
                {
                    return Err(semantic_err(
                        "attribute_count",
                        mesh_idx,
                        prim_idx,
                        None,
                        &semantic,
                        "count",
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
                return Err(Diagnostic::primitive_sub(
                    "index_type",
                    mesh_idx,
                    prim_idx,
                    "indices",
                    "Indices require nonnormalized unsigned scalar data",
                ));
            }
            let reader = primitive.reader(|_| Some(blob));
            let positions: Vec<_> = reader
                .read_positions()
                .ok_or_else(|| {
                    Diagnostic::primitive(
                        "position_data",
                        mesh_idx,
                        prim_idx,
                        "Cannot read positions",
                    )
                })?
                .collect();
            let indices: Vec<_> = if primitive.indices().is_some() {
                reader
                    .read_indices()
                    .ok_or_else(|| {
                        Diagnostic::primitive(
                            "index_data",
                            mesh_idx,
                            prim_idx,
                            "Cannot read indices",
                        )
                    })?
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
                return Err(Diagnostic::primitive(
                    "triangle_indices",
                    mesh_idx,
                    prim_idx,
                    "Triangle indices are empty, truncated or out of bounds",
                ));
            }
            let material = material(primitive.material(), mesh_idx, prim_idx)?;
            let has_uv = primitive.get(&gltf::Semantic::TexCoords(0)).is_some();
            let has_uv1 = primitive.get(&gltf::Semantic::TexCoords(1)).is_some();
            let has_color = primitive.get(&gltf::Semantic::Colors(0)).is_some();
            if [
                material.color_texture,
                material.normal_texture,
                material.metallic_roughness_texture,
                material.emissive_texture,
                material.occlusion_texture,
            ]
            .iter()
            .zip(&material.texture_transforms)
            .any(|(map, t)| map.is_some() && if t.tex_coord == 0 { !has_uv } else { !has_uv1 })
            {
                return Err(Diagnostic::primitive(
                    "missing_uv",
                    mesh_idx,
                    prim_idx,
                    "Every sampled material map requires its selected TEXCOORD_0 or TEXCOORD_1",
                ));
            }
            let uvs: Option<Vec<[f32; 2]>> = if has_uv {
                Some(
                    reader
                        .read_tex_coords(0)
                        .ok_or_else(|| {
                            Diagnostic::primitive(
                                "uv_data",
                                mesh_idx,
                                prim_idx,
                                "Cannot read UV coordinates",
                            )
                        })?
                        .into_f32()
                        .collect(),
                )
            } else {
                None
            };
            let uvs1: Option<Vec<[f32; 2]>> = if has_uv1 {
                Some(
                    reader
                        .read_tex_coords(1)
                        .ok_or_else(|| {
                            Diagnostic::primitive(
                                "uv_data",
                                mesh_idx,
                                prim_idx,
                                "Cannot read UV1 coordinates",
                            )
                        })?
                        .into_f32()
                        .collect(),
                )
            } else {
                None
            };
            let colors: Option<Vec<[f32; 4]>> = if has_color {
                Some(
                    reader
                        .read_colors(0)
                        .ok_or_else(|| {
                            Diagnostic::primitive(
                                "color_data",
                                mesh_idx,
                                prim_idx,
                                "Cannot read COLOR_0 vertex colors",
                            )
                        })?
                        .into_rgba_f32()
                        .collect(),
                )
            } else {
                None
            };
            let normals: Vec<Vec3> = if primitive.get(&gltf::Semantic::Normals).is_some() {
                reader
                    .read_normals()
                    .ok_or_else(|| {
                        Diagnostic::primitive(
                            "normal_data",
                            mesh_idx,
                            prim_idx,
                            "Cannot read normals",
                        )
                    })?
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
                asset.warnings.push(Diagnostic::primitive(
                    "generated_normals",
                    mesh_idx,
                    prim_idx,
                    "Missing normals were generated by area-weighted triangle adjacency",
                ));
                normals
            };
            let skin = node.skin().map(|s| s.index());
            let has_tangents = primitive.get(&gltf::Semantic::Tangents).is_some();
            let tangents: Option<Vec<[f32; 4]>> = if has_tangents {
                Some(
                    reader
                        .read_tangents()
                        .ok_or_else(|| {
                            Diagnostic::primitive(
                                "tangent_data",
                                mesh_idx,
                                prim_idx,
                                "Cannot read tangents",
                            )
                        })?
                        .collect(),
                )
            } else {
                None
            };
            let has_joints = primitive.get(&gltf::Semantic::Joints(0)).is_some();
            let has_weights = primitive.get(&gltf::Semantic::Weights(0)).is_some();
            if skin.is_some() != has_joints || skin.is_some() != has_weights {
                return Err(Diagnostic::primitive(
                    "skin_attributes",
                    mesh_idx,
                    prim_idx,
                    "Skinned primitives require both JOINTS_0 and WEIGHTS_0; unskinned nodes must not carry joint attributes",
                ));
            }
            let joints: Option<Vec<[u16; 4]>> = if skin.is_some() {
                Some(
                    reader
                        .read_joints(0)
                        .ok_or_else(|| {
                            Diagnostic::primitive(
                                "joint_data",
                                mesh_idx,
                                prim_idx,
                                "Cannot read joint indices",
                            )
                        })?
                        .into_u16()
                        .collect(),
                )
            } else {
                None
            };
            let weights: Option<Vec<[f32; 4]>> = if skin.is_some() {
                Some(
                    reader
                        .read_weights(0)
                        .ok_or_else(|| {
                            Diagnostic::primitive(
                                "weight_data",
                                mesh_idx,
                                prim_idx,
                                "Cannot read skin weights",
                            )
                        })?
                        .into_f32()
                        .collect(),
                )
            } else {
                None
            };
            if uvs.as_ref().is_some_and(|v| v.len() != count)
                || uvs1.as_ref().is_some_and(|v| v.len() != count)
                || colors.as_ref().is_some_and(|v| v.len() != count)
                || normals.len() != count
                || tangents.as_ref().is_some_and(|v| v.len() != count)
                || joints.as_ref().is_some_and(|v| v.len() != count)
                || weights.as_ref().is_some_and(|v| v.len() != count)
            {
                return Err(Diagnostic::primitive(
                    "attribute_data",
                    mesh_idx,
                    prim_idx,
                    "Vertex attribute data is truncated",
                ));
            }
            let world = Mat4::from_cols_array_2d(&asset.nodes[node.index()].world_matrix);
            let skin_joint_count = skin.map(|idx| asset.skins[idx].joints.len());
            let source = PrimitiveVertexSource {
                mesh_idx,
                prim_idx,
                world,
                skin_joint_count,
                positions: &positions,
                normals: &normals,
                tangents: tangents.as_deref(),
                uvs: uvs.as_deref(),
                uvs1: uvs1.as_deref(),
                colors: colors.as_deref(),
                joints: joints.as_deref(),
                weights: weights.as_deref(),
            };
            let (vertices, normalized_weights) = build_validated_vertices(&source, true)?;
            if normalized_weights {
                asset.warnings.push(Diagnostic::primitive(
                    "normalized_weights",
                    mesh_idx,
                    prim_idx,
                    "Positive skin weights were normalized to sum to one",
                ));
            }
            asset.primitives.push(Primitive {
                node: node.index(),
                mesh: mesh_idx,
                primitive: prim_idx,
                skin,
                vertices,
                indices,
                material,
                has_uv,
                has_uv1,
                has_color,
                morph_targets,
                morph_weights: morph_weights.clone(),
            });
        }
    }
    Ok(())
}

const PARALLEL_VERTEX_THRESHOLD: usize = 2_048;
const PARALLEL_VERTEX_MIN_CHUNK: usize = 512;

#[derive(Clone, Copy)]
struct PrimitiveVertexSource<'a> {
    mesh_idx: usize,
    prim_idx: usize,
    world: Mat4,
    skin_joint_count: Option<usize>,
    positions: &'a [[f32; 3]],
    normals: &'a [Vec3],
    tangents: Option<&'a [[f32; 4]]>,
    uvs: Option<&'a [[f32; 2]]>,
    uvs1: Option<&'a [[f32; 2]]>,
    colors: Option<&'a [[f32; 4]]>,
    joints: Option<&'a [[u16; 4]]>,
    weights: Option<&'a [[f32; 4]]>,
}

#[inline]
fn validate_single_vertex(
    src: &PrimitiveVertexSource<'_>,
    i: usize,
) -> ParseResult<(Vertex, bool)> {
    let PrimitiveVertexSource {
        mesh_idx,
        prim_idx,
        world,
        skin_joint_count,
        positions,
        normals,
        tangents,
        uvs,
        uvs1,
        colors,
        joints,
        weights,
    } = *src;
    let position = Vec3::from_array(positions[i]);
    let normal = normals[i];
    let tangent = if let Some(tangents) = tangents {
        let tangent = tangents[i];
        if tangent.iter().any(|v| !v.is_finite())
            || (Vec3::new(tangent[0], tangent[1], tangent[2]).length_squared() - 1.).abs() > 0.0001
            || !matches!(tangent[3], -1. | 1.)
        {
            return Err(vertex_err(
                "tangent_values",
                mesh_idx,
                prim_idx,
                i,
                "tangent",
                "Tangent requires finite unit XYZ and handedness -1 or 1",
            ));
        }
        tangent
    } else {
        [0., 0., 0., 1.]
    };
    let uv = uvs.map_or([0.; 2], |v| v[i]);
    let uv1 = uvs1.map_or([0.; 2], |v| v[i]);
    let color = colors.map_or(DEFAULT_VERTEX_COLOR, |v| v[i]);
    if color.iter().any(|c| !c.is_finite() || *c < 0. || *c > 1.) {
        return Err(vertex_err(
            "vertex_values",
            mesh_idx,
            prim_idx,
            i,
            "color",
            "Vertex COLOR_0 channels must be finite linear RGBA values in [0,1]",
        ));
    }
    let normal_len_sq = normal.length_squared();
    let mut normalized_weights = false;
    let (vertex_joints, vertex_weights) = if let (Some(joints), Some(weights), Some(joint_count)) =
        (joints, weights, skin_joint_count)
    {
        let w = weights[i];
        let sum: f32 = w[0] + w[1] + w[2] + w[3];
        if !position.is_finite()
            || position.abs().max_element() > 100_000.
            || !world.transform_point3(position).is_finite()
            || !normal.is_finite()
            || !normal_len_sq.is_finite()
            || !uv[0].is_finite()
            || !uv[1].is_finite()
            || !uv1[0].is_finite()
            || !uv1[1].is_finite()
            || w.iter().any(|v| !v.is_finite() || *v < 0. || *v > 1.)
            || !sum.is_finite()
            || sum <= 0.
        {
            return Err(vertex_err(
                "vertex_values",
                mesh_idx,
                prim_idx,
                i,
                "",
                "Vertex positions/normals/UVs and nonnegative weights must be finite and bounded; weights need a positive sum",
            ));
        }
        let j = joints[i];
        if j.iter().any(|&joint| joint as usize >= joint_count) {
            return Err(vertex_err(
                "joint_index",
                mesh_idx,
                prim_idx,
                i,
                "joints",
                "Vertex joint index exceeds the associated skin palette",
            ));
        }
        normalized_weights = (sum - 1.).abs() > 0.0001;
        (j, w.map(|v| v / sum))
    } else {
        if !position.is_finite()
            || position.abs().max_element() > 100_000.
            || !world.transform_point3(position).is_finite()
            || !normal.is_finite()
            || !normal_len_sq.is_finite()
            || !uv[0].is_finite()
            || !uv[1].is_finite()
            || !uv1[0].is_finite()
            || !uv1[1].is_finite()
        {
            return Err(vertex_err(
                "vertex_values",
                mesh_idx,
                prim_idx,
                i,
                "",
                "Vertex positions/normals/UVs and nonnegative weights must be finite and bounded; weights need a positive sum",
            ));
        }
        ([0; 4], [1., 0., 0., 0.])
    };
    let normal = if normal_len_sq > 1e-20 {
        normal.normalize()
    } else {
        Vec3::Y
    };
    Ok((
        Vertex {
            position: positions[i],
            normal: normal.to_array(),
            tangent,
            uv,
            uv1,
            color,
            joints: vertex_joints,
            weights: vertex_weights,
        },
        normalized_weights,
    ))
}

fn build_validated_vertices(
    src: &PrimitiveVertexSource<'_>,
    allow_parallel: bool,
) -> ParseResult<(Vec<Vertex>, bool)> {
    let count = src.positions.len();
    if allow_parallel && count >= PARALLEL_VERTEX_THRESHOLD && crate::parallel::worker_count() > 1 {
        let chunks = crate::parallel::try_map_chunks(
            count,
            PARALLEL_VERTEX_MIN_CHUNK,
            |start, end| -> ParseResult<(Vec<Vertex>, bool)> {
                let mut local = Vec::with_capacity(end - start);
                let mut local_norm = false;
                for i in start..end {
                    let (vertex, norm) = validate_single_vertex(src, i)?;
                    local_norm |= norm;
                    local.push(vertex);
                }
                Ok((local, local_norm))
            },
        )?;
        let mut vertices = Vec::with_capacity(count);
        let mut normalized_weights = false;
        for (chunk, norm) in chunks {
            normalized_weights |= norm;
            vertices.extend(chunk);
        }
        return Ok((vertices, normalized_weights));
    }

    let mut vertices = Vec::with_capacity(count);
    let mut normalized_weights = false;
    for i in 0..count {
        let (vertex, norm) = validate_single_vertex(src, i)?;
        normalized_weights |= norm;
        vertices.push(vertex);
    }
    Ok((vertices, normalized_weights))
}

fn material(material: gltf::Material<'_>, mesh: usize, prim: usize) -> ParseResult<Material> {
    let pbr = material.pbr_metallic_roughness();
    let normal = material.normal_texture();
    let normal_scale = normal.as_ref().map_or(1., |t| t.scale());
    let emissive = material.emissive_factor();
    let alpha_cutoff = material.alpha_cutoff().unwrap_or(0.5);
    if !normal_scale.is_finite()
        || !(0.0..=16.0).contains(&normal_scale)
        || emissive
            .iter()
            .any(|v| !v.is_finite() || !(0.0..=1.0).contains(v))
        || !alpha_cutoff.is_finite()
        || !(0.0..=1.0).contains(&alpha_cutoff)
    {
        return Err(Diagnostic::primitive_sub(
            "material_factors",
            mesh,
            prim,
            "material",
            "Normal scale must be in [0,16], emissive RGB and alpha cutoff in [0,1]",
        ));
    }
    let factor = pbr.base_color_factor();
    if factor
        .iter()
        .chain([pbr.metallic_factor(), pbr.roughness_factor()].iter())
        .any(|v| !v.is_finite() || !(0. ..=1.).contains(v))
    {
        return Err(Diagnostic::primitive_sub(
            "material_factors",
            mesh,
            prim,
            "material",
            "Material factors must lie within [0,1]",
        ));
    }
    let occlusion = material.occlusion_texture();
    let occlusion_strength = occlusion.as_ref().map_or(1., |t| t.strength());
    if !occlusion_strength.is_finite() || !(0. ..=1.).contains(&occlusion_strength) {
        return Err(Diagnostic::primitive(
            "material_factors",
            mesh,
            prim,
            "Occlusion strength must lie in [0,1]",
        ));
    }
    let texture_transforms = [
        texture_transform(pbr.base_color_texture(), mesh, prim)?,
        texture_extension(
            normal.as_ref().map_or(0, |t| t.tex_coord()),
            normal
                .as_ref()
                .and_then(|t| t.extension_value("KHR_texture_transform")),
            mesh,
            prim,
        )?,
        texture_transform(pbr.metallic_roughness_texture(), mesh, prim)?,
        texture_transform(material.emissive_texture(), mesh, prim)?,
        texture_extension(
            occlusion.as_ref().map_or(0, |t| t.tex_coord()),
            occlusion
                .as_ref()
                .and_then(|t| t.extension_value("KHR_texture_transform")),
            mesh,
            prim,
        )?,
    ];
    Ok(Material {
        name: material
            .name()
            .filter(|name| (1..=MAX_MATERIAL_NAME_BYTES).contains(&name.len()))
            .map(str::to_owned),
        color: [factor[0], factor[1], factor[2]],
        roughness: pbr.roughness_factor(),
        metallic: pbr.metallic_factor(),
        color_texture: pbr.base_color_texture().map(|t| t.texture().index()),
        opacity: factor[3],
        alpha_mode: match material.alpha_mode() {
            gltf::material::AlphaMode::Opaque => AlphaMode::Opaque,
            gltf::material::AlphaMode::Mask => AlphaMode::Mask,
            gltf::material::AlphaMode::Blend => AlphaMode::Blend,
        },
        alpha_cutoff,
        normal_texture: normal.as_ref().map(|t| t.texture().index()),
        normal_scale,
        metallic_roughness_texture: pbr
            .metallic_roughness_texture()
            .map(|t| t.texture().index()),
        emissive,
        emissive_texture: material.emissive_texture().map(|t| t.texture().index()),
        double_sided: material.double_sided(),
        occlusion_texture: occlusion.as_ref().map(|t| t.texture().index()),
        occlusion_strength,
        texture_transforms,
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
        let vertices = if primitive.morph_weights.iter().all(|weight| *weight == 0.) {
            std::borrow::Cow::Borrowed(primitive.vertices.as_slice())
        } else {
            std::borrow::Cow::Owned(
                primitive
                    .morphed_vertices(&primitive.morph_weights)
                    .map_err(|e| {
                        Diagnostic::owned(
                            "morph_deformation",
                            format!("/nodes/{}", primitive.node),
                            e,
                        )
                    })?,
            )
        };
        for vertex in vertices.iter() {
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
                return Err(Diagnostic::indexed(
                    "deformed_bounds",
                    "nodes",
                    primitive.node,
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

fn texture_transform(
    info: Option<gltf::texture::Info<'_>>,
    mesh: usize,
    prim: usize,
) -> ParseResult<TextureTransform> {
    let Some(info) = info else {
        return Ok(TextureTransform::default());
    };
    let value = if let Some(t) = info.texture_transform() {
        TextureTransform {
            offset: t.offset(),
            scale: t.scale(),
            rotation: t.rotation(),
            tex_coord: t.tex_coord().unwrap_or(info.tex_coord()),
        }
    } else {
        TextureTransform {
            tex_coord: info.tex_coord(),
            ..TextureTransform::default()
        }
    };
    validate_texture_transform(value, mesh, prim)
}
fn texture_extension(
    tex_coord: u32,
    extension: Option<&serde_json::Value>,
    mesh: usize,
    prim: usize,
) -> ParseResult<TextureTransform> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Extension {
        #[serde(default)]
        offset: [f32; 2],
        #[serde(default = "unit_uv_scale")]
        scale: [f32; 2],
        #[serde(default)]
        rotation: f32,
        tex_coord: Option<u32>,
    }
    let value = if let Some(extension) = extension {
        let t = Extension::deserialize(extension).map_err(|e| {
            Diagnostic::owned(
                "texture_transform",
                format!("/meshes/{mesh}/primitives/{prim}"),
                e.to_string(),
            )
        })?;
        TextureTransform {
            offset: t.offset,
            scale: t.scale,
            rotation: t.rotation,
            tex_coord: t.tex_coord.unwrap_or(tex_coord),
        }
    } else {
        TextureTransform {
            tex_coord,
            ..TextureTransform::default()
        }
    };
    validate_texture_transform(value, mesh, prim)
}
fn unit_uv_scale() -> [f32; 2] {
    [1.; 2]
}
fn validate_texture_transform(
    value: TextureTransform,
    mesh: usize,
    prim: usize,
) -> ParseResult<TextureTransform> {
    if value.tex_coord > 1 {
        return Err(Diagnostic::primitive(
            "unsupported_uv_set",
            mesh,
            prim,
            "Material maps support TEXCOORD_0 and TEXCOORD_1",
        ));
    }
    if value
        .offset
        .iter()
        .chain(&value.scale)
        .chain([&value.rotation])
        .any(|v| !v.is_finite() || v.abs() > 10000.)
    {
        return Err(Diagnostic::primitive(
            "texture_transform",
            mesh,
            prim,
            "Texture transforms must be finite within +/-10000",
        ));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_vertex_validation_matches_sequential_bit_for_bit_and_first_error() {
        let count = 4_096usize;
        let positions: Vec<[f32; 3]> = (0..count)
            .map(|i| [(i % 64) as f32 * 0.1, (i / 64) as f32 * 0.1, 0.25])
            .collect();
        let normals: Vec<Vec3> = (0..count)
            .map(|i| Vec3::new((i % 5) as f32 * 0.1, 1.0, 0.2))
            .collect();
        let tangents: Vec<[f32; 4]> = (0..count)
            .map(|i| [1.0, 0.0, 0.0, if i % 2 == 0 { 1.0 } else { -1.0 }])
            .collect();
        let uvs: Vec<[f32; 2]> = (0..count)
            .map(|i| [(i % 32) as f32 / 32.0, (i / 32) as f32 / 128.0])
            .collect();
        let joints: Vec<[u16; 4]> = (0..count)
            .map(|i| [(i % 8) as u16, ((i + 1) % 8) as u16, 0, 0])
            .collect();
        let mut weights: Vec<[f32; 4]> = (0..count).map(|_| [0.6, 0.4, 0.0, 0.0]).collect();
        weights[3_000] = [0.6, 0.6, 0.0, 0.0]; // triggers normalized_weights

        let world = Mat4::from_translation(Vec3::new(1.0, 2.0, -3.0));
        let source = PrimitiveVertexSource {
            mesh_idx: 0,
            prim_idx: 0,
            world,
            skin_joint_count: Some(8),
            positions: &positions,
            normals: &normals,
            tangents: Some(&tangents),
            uvs: Some(&uvs),
            uvs1: None,
            colors: None,
            joints: Some(&joints),
            weights: Some(&weights),
        };
        let (seq_verts, seq_norm) = build_validated_vertices(&source, false).unwrap();
        let (par_verts, par_norm) = build_validated_vertices(&source, true).unwrap();
        assert_eq!(par_norm, seq_norm);
        assert!(par_norm);
        assert_eq!(par_verts.len(), seq_verts.len());
        for (a, b) in par_verts.iter().zip(&seq_verts) {
            assert_eq!(a.position.map(f32::to_bits), b.position.map(f32::to_bits));
            assert_eq!(a.normal.map(f32::to_bits), b.normal.map(f32::to_bits));
            assert_eq!(a.tangent.map(f32::to_bits), b.tangent.map(f32::to_bits));
            assert_eq!(a.weights.map(f32::to_bits), b.weights.map(f32::to_bits));
            assert_eq!(a.joints, b.joints);
        }

        // Exact first-error diagnostic priority: vertex 600 must beat vertex 2400
        let mut bad_joints = joints.clone();
        bad_joints[600][0] = 99;
        bad_joints[2400][0] = 88;
        let bad_source = PrimitiveVertexSource {
            joints: Some(&bad_joints),
            ..source
        };
        let seq_err = build_validated_vertices(&bad_source, false).unwrap_err();
        let par_err = build_validated_vertices(&bad_source, true).unwrap_err();
        assert_eq!(par_err, seq_err);
        assert!(par_err.path.contains("/vertices/600"), "{par_err:?}");
    }

    fn build_test_glb(color_accessor: Option<(usize, &str, bool, Vec<u8>)>) -> Vec<u8> {
        let positions: Vec<[f32; 3]> = vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]];
        let normals: Vec<[f32; 3]> = vec![[0., 0., 1.]; 3];
        let indices: Vec<u16> = vec![0, 1, 2];
        let mut bin = Vec::new();
        let mut views = Vec::new();
        let mut accessors = Vec::new();
        let mut push_view = |data: &[u8]| -> usize {
            while !bin.len().is_multiple_of(4) {
                bin.push(0);
            }
            let idx = views.len();
            views.push(serde_json::json!({
                "buffer": 0,
                "byteOffset": bin.len(),
                "byteLength": data.len(),
            }));
            bin.extend_from_slice(data);
            idx
        };
        let pos_bytes: Vec<u8> = positions
            .iter()
            .flat_map(|p| p.iter().flat_map(|v| v.to_le_bytes()))
            .collect();
        let pos_view = push_view(&pos_bytes);
        accessors.push(serde_json::json!({
            "bufferView": pos_view, "componentType": 5126, "count": 3, "type": "VEC3",
            "min": [0., 0., 0.], "max": [1., 1., 0.]
        }));
        let norm_bytes: Vec<u8> = normals
            .iter()
            .flat_map(|n| n.iter().flat_map(|v| v.to_le_bytes()))
            .collect();
        let norm_view = push_view(&norm_bytes);
        accessors.push(serde_json::json!({
            "bufferView": norm_view, "componentType": 5126, "count": 3, "type": "VEC3"
        }));
        let idx_bytes: Vec<u8> = indices.iter().flat_map(|i| i.to_le_bytes()).collect();
        let idx_view = push_view(&idx_bytes);
        accessors.push(serde_json::json!({
            "bufferView": idx_view, "componentType": 5123, "count": 3, "type": "SCALAR"
        }));
        let mut attrs = serde_json::json!({"POSITION": 0, "NORMAL": 1});
        if let Some((comp_type, ty, normalized, data)) = color_accessor {
            let color_view = push_view(&data);
            let mut acc = serde_json::json!({
                "bufferView": color_view, "componentType": comp_type, "count": 3, "type": ty
            });
            if normalized {
                acc["normalized"] = serde_json::json!(true);
            }
            attrs["COLOR_0"] = serde_json::json!(accessors.len());
            accessors.push(acc);
        }
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let doc = serde_json::json!({
            "asset": {"version": "2.0"},
            "scene": 0,
            "scenes": [{"nodes": [0]}],
            "nodes": [{"mesh": 0}],
            "meshes": [{"primitives": [{"attributes": attrs, "indices": 2}]}],
            "buffers": [{"byteLength": bin.len()}],
            "bufferViews": views,
            "accessors": accessors
        });
        let mut json_bytes = serde_json::to_vec(&doc).unwrap();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        let total = 12 + 8 + json_bytes.len() + 8 + bin.len();
        let mut glb = Vec::with_capacity(total);
        glb.extend_from_slice(&0x46546C67u32.to_le_bytes());
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&(total as u32).to_le_bytes());
        glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4E4F534Au32.to_le_bytes());
        glb.extend_from_slice(&json_bytes);
        glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x004E4942u32.to_le_bytes());
        glb.extend_from_slice(&bin);
        glb
    }

    #[test]
    fn gltf_color_0_parses_vec3_vec4_defaults_white_and_rejects_invalid() {
        // 1. Omitted COLOR_0 defaults to opaque white with has_color = false.
        let plain = CharacterAsset::parse(&build_test_glb(None)).unwrap();
        assert!(!plain.primitives[0].has_color);
        assert!(
            plain.primitives[0]
                .vertices
                .iter()
                .all(|v| v.color == DEFAULT_VERTEX_COLOR)
        );

        // 2. VEC3 F32 expands alpha to 1.0.
        let rgb_f32: Vec<u8> = [1.0f32, 0.0, 0.25, 0.0, 1.0, 0.5, 0.2, 0.4, 0.8]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        let parsed_vec3 =
            CharacterAsset::parse(&build_test_glb(Some((5126, "VEC3", false, rgb_f32)))).unwrap();
        assert!(parsed_vec3.primitives[0].has_color);
        assert_eq!(
            parsed_vec3.primitives[0].vertices[0].color,
            [1.0, 0.0, 0.25, 1.0]
        );
        assert_eq!(
            parsed_vec3.primitives[0].vertices[2].color,
            [0.2, 0.4, 0.8, 1.0]
        );

        // 3. Normalized U16 VEC4 parses into [0, 1] linear RGBA.
        let rgba_u16: Vec<u8> = [
            u16::MAX,
            0,
            32768,
            u16::MAX,
            0,
            u16::MAX,
            0,
            32768,
            0,
            0,
            u16::MAX,
            u16::MAX,
        ]
        .into_iter()
        .flat_map(u16::to_le_bytes)
        .collect();
        let parsed_u16 =
            CharacterAsset::parse(&build_test_glb(Some((5123, "VEC4", true, rgba_u16)))).unwrap();
        assert!(parsed_u16.primitives[0].has_color);
        assert_eq!(parsed_u16.primitives[0].vertices[0].color[0], 1.0);
        assert_eq!(parsed_u16.primitives[0].vertices[0].color[1], 0.0);
        assert!((parsed_u16.primitives[0].vertices[0].color[2] - 0.5).abs() < 0.001);

        // 4. Out-of-range F32 COLOR_0 is rejected.
        let bad_f32: Vec<u8> = [1.5f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        let err = CharacterAsset::parse(&build_test_glb(Some((5126, "VEC3", false, bad_f32))))
            .unwrap_err();
        assert_eq!(err[0].code, "vertex_values");

        // 5. Unnormalized U8 COLOR_0 is rejected per glTF 2.0 spec.
        let bad_u8 = vec![255u8, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255];
        let err = CharacterAsset::parse(&build_test_glb(Some((5121, "VEC4", false, bad_u8))))
            .unwrap_err();
        assert_eq!(err[0].code, "attribute_type");
    }
}
