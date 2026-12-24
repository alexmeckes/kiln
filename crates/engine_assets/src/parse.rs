use crate::*;
use glam::{Mat4, Quat, Vec3};
use std::collections::VecDeque;

pub(crate) fn parse(bytes: &[u8]) -> ParseResult<CharacterAsset> {
    if bytes.len() > MAX_GLB_BYTES || bytes.len() < 20 || bytes.get(..4) != Some(b"glTF") {
        return Err(Diagnostic::new(
            "glb_size_or_header",
            "",
            "Expected a self-contained GLB of at most 64 MiB",
        ));
    }
    let word = |offset| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
    if word(4) != 2 || word(8) != bytes.len() || word(16) != 0x4e4f534a || word(12) > MAX_JSON_BYTES
    {
        return Err(Diagnostic::new(
            "glb_header",
            "",
            "GLB version, declared length or JSON chunk is invalid (JSON limit 8 MiB)",
        ));
    }
    let document = gltf::Gltf::from_slice(bytes)
        .map_err(|e| Diagnostic::with_message("gltf_validation", "", e.to_string()))?;
    if let Some(extension) = document
        .extensions_required()
        .find(|e| *e != "KHR_texture_transform")
    {
        return Err(Diagnostic::with_message(
            "unsupported_extension",
            "/extensionsRequired",
            format!("Required extension {extension} is unsupported"),
        ));
    }
    if let Some(extension) = document
        .extensions_used()
        .find(|e| *e != "KHR_texture_transform")
    {
        return Err(Diagnostic::with_message(
            "unsupported_extension",
            "/extensionsUsed",
            format!("Extension {extension} is unsupported; export core glTF fallback explicitly"),
        ));
    }
    let blob = document
        .blob
        .as_deref()
        .ok_or_else(|| Diagnostic::new("missing_buffer", "/buffers", "GLB has no binary buffer"))?;
    if document.buffers().len() != 1
        || document
            .buffers()
            .any(|b| !matches!(b.source(), gltf::buffer::Source::Bin) || b.length() > blob.len())
    {
        return Err(Diagnostic::new(
            "external_or_truncated_buffer",
            "/buffers",
            "Exactly one embedded, complete binary buffer is required",
        ));
    }
    validate_accessors(&document, blob)?;
    let mut nodes = nodes(&document)?;
    let selected = document
        .default_scene()
        .or_else(|| document.scenes().next())
        .ok_or_else(|| Diagnostic::new("missing_scene", "/scenes", "GLB requires a scene"))?;
    let scene_roots: Vec<_> = selected.nodes().map(|n| n.index()).collect();
    let mut active = vec![false; nodes.len()];
    let mut stack = scene_roots.clone();
    for &root in &scene_roots {
        if nodes[root].parent.is_some() {
            return Err(Diagnostic::indexed(
                "scene_root_parent",
                "nodes",
                root,
                "Selected scene root also has a parent",
            ));
        }
    }
    while let Some(id) = stack.pop() {
        if active[id] {
            return Err(Diagnostic::new(
                "duplicate_scene_node",
                "/scenes",
                "A selected node is reachable more than once",
            ));
        }
        active[id] = true;
        nodes[id].active = true;
        stack.extend(nodes[id].children.iter().copied());
    }
    let skins = skins(&document, blob, &nodes)?;
    let mut asset = CharacterAsset {
        rest_bounds: Bounds {
            min: [0.; 3],
            max: [0.; 3],
        },
        nodes,
        scene_roots,
        skins,
        primitives: Vec::new(),
        clips: Vec::new(),
        textures: BTreeMap::new(),
        images: BTreeMap::new(),
        compressed_images: BTreeMap::new(),
        warnings: Vec::new(),
    };
    crate::geometry::read(&document, blob, &mut asset)?;
    asset.rest_bounds = crate::geometry::rest_bounds(&asset)?;
    crate::textures::read(&document, blob, &mut asset)?;
    asset.clips = crate::animation::read(&document, blob, &asset.nodes)?;
    if asset.primitives.is_empty() {
        return Err(Diagnostic::new(
            "missing_geometry",
            "/scenes",
            "Selected scene contains no triangle primitives",
        ));
    }
    if document.scenes().len() > 1 {
        asset.warnings.push(Diagnostic::with_message(
            "selected_scene_only",
            "/scenes",
            format!(
                "Imported scene {}; other scenes are not rendered",
                selected.index()
            ),
        ));
    }
    Ok(asset)
}

fn validate_accessors(document: &gltf::Document, blob: &[u8]) -> ParseResult<()> {
    let declared = document.buffers().next().unwrap().length();
    for view in document.views() {
        let end = view.offset().checked_add(view.length());
        if end.is_none_or(|end| end > blob.len() || end > declared) {
            return Err(Diagnostic::indexed(
                "buffer_view_bounds",
                "bufferViews",
                view.index(),
                "Buffer view exceeds declared binary data",
            ));
        }
    }
    for accessor in document.accessors() {
        let accessor_idx = accessor.index();
        if accessor.sparse().is_some() {
            return Err(Diagnostic::indexed(
                "unsupported_sparse_accessor",
                "accessors",
                accessor_idx,
                "Sparse accessors are unsupported; export dense data",
            ));
        }
        if accessor.count() == 0 || accessor.count() > MAX_INDICES {
            return Err(Diagnostic::indexed(
                "accessor_budget",
                "accessors",
                accessor_idx,
                "Accessor count must be within 1..1500000",
            ));
        }
        let view = accessor.view().ok_or_else(|| {
            Diagnostic::indexed(
                "missing_buffer_view",
                "accessors",
                accessor_idx,
                "Dense accessor requires a buffer view",
            )
        })?;
        let stride = view.stride().unwrap_or(accessor.size());
        let end = (accessor.count() - 1)
            .checked_mul(stride)
            .and_then(|n| n.checked_add(accessor.offset()))
            .and_then(|n| n.checked_add(accessor.size()));
        if stride < accessor.size() || end.is_none_or(|end| end > view.length()) {
            return Err(Diagnostic::indexed(
                "accessor_bounds",
                "accessors",
                accessor_idx,
                "Accessor stride/count exceeds its buffer view",
            ));
        }
    }
    Ok(())
}

fn nodes(document: &gltf::Document) -> ParseResult<Vec<AssetNode>> {
    let count = document.nodes().len();
    if count == 0 || count > MAX_NODES {
        return Err(Diagnostic::new(
            "node_budget",
            "/nodes",
            "Expected 1..2048 nodes",
        ));
    }
    let mut nodes = Vec::with_capacity(count);
    for node in document.nodes() {
        let node_idx = node.index();
        if node.camera().is_some() {
            return Err(Diagnostic::indexed(
                "unsupported_node_feature",
                "nodes",
                node_idx,
                "Embedded cameras are unsupported",
            ));
        }
        let matrix = Mat4::from_cols_array_2d(&node.transform().matrix());
        if !matrix.is_finite() || matrix.determinant() <= 0. {
            return Err(Diagnostic::indexed(
                "node_transform",
                "nodes",
                node_idx,
                "Node transform must be finite, nonsingular and orientation preserving",
            ));
        }
        if matches!(node.transform(), gltf::scene::Transform::Matrix { .. }) {
            let [x, y, z] = [
                matrix.x_axis.truncate(),
                matrix.y_axis.truncate(),
                matrix.z_axis.truncate(),
            ];
            let sheared = [(x, y), (x, z), (y, z)]
                .iter()
                .any(|(a, b)| a.dot(*b).abs() > 0.00001 * a.length() * b.length());
            if sheared
                || matrix.x_axis.w != 0.
                || matrix.y_axis.w != 0.
                || matrix.z_axis.w != 0.
                || matrix.w_axis.w != 1.
            {
                return Err(Diagnostic::indexed(
                    "unsupported_local_shear",
                    "nodes",
                    node_idx,
                    "Local matrix contains shear or perspective and cannot be authored as TRS",
                ));
            }
        }
        let (scale, rotation, translation) = match node.transform() {
            gltf::scene::Transform::Decomposed {
                translation,
                rotation,
                scale,
            } => (
                Vec3::from_array(scale),
                Quat::from_array(rotation),
                Vec3::from_array(translation),
            ),
            gltf::scene::Transform::Matrix { .. } => matrix.to_scale_rotation_translation(),
        };
        let length = rotation.length_squared();
        if !rotation.is_finite()
            || (length - 1.).abs() > 0.001
            || !translation.is_finite()
            || translation.abs().max_element() > 100_000.
            || !scale.is_finite()
            || scale.min_element() < 0.000001
            || scale.max_element() > 100_000.
        {
            return Err(Diagnostic::indexed(
                "node_transform",
                "nodes",
                node_idx,
                "TRS requires finite bounded translation, positive scale and a unit quaternion",
            ));
        }
        let local = NodeTransform {
            translation: translation.to_array(),
            rotation: rotation.normalize().to_array(),
            scale: scale.to_array(),
        };
        let reconstructed = Mat4::from_cols_array_2d(&local.matrix());
        if matrix
            .to_cols_array()
            .iter()
            .zip(reconstructed.to_cols_array())
            .any(|(a, b)| (a - b).abs() > 0.0001 * a.abs().max(1.))
        {
            return Err(Diagnostic::indexed(
                "unsupported_local_shear",
                "nodes",
                node_idx,
                "Local matrix contains shear or perspective and cannot be authored as TRS",
            ));
        }
        nodes.push(AssetNode {
            index: node_idx,
            name: label(node.name(), "node", node_idx)?,
            parent: None,
            children: node.children().map(|n| n.index()).collect(),
            local,
            world_matrix: Mat4::IDENTITY.to_cols_array_2d(),
            mesh: node.mesh().map(|m| m.index()),
            skin: node.skin().map(|s| s.index()),
            active: false,
        });
    }
    for parent in 0..count {
        let child_count = nodes[parent].children.len();
        for ci in 0..child_count {
            let child = nodes[parent].children[ci];
            if nodes[child].parent.replace(parent).is_some() || child == parent {
                return Err(Diagnostic::indexed(
                    "node_multiple_parents",
                    "nodes",
                    child,
                    "Node hierarchy must be a forest with one parent per node",
                ));
            }
        }
    }
    let mut queue: VecDeque<_> = nodes
        .iter()
        .filter(|n| n.parent.is_none())
        .map(|n| (n.index, 0))
        .collect();
    let mut visited = 0;
    while let Some((id, depth)) = queue.pop_front() {
        if depth > MAX_DEPTH {
            return Err(Diagnostic::indexed(
                "node_depth",
                "nodes",
                id,
                "Node hierarchy exceeds 64 levels",
            ));
        }
        let parent = nodes[id]
            .parent
            .map(|p| Mat4::from_cols_array_2d(&nodes[p].world_matrix))
            .unwrap_or(Mat4::IDENTITY);
        let world = parent * Mat4::from_cols_array_2d(&nodes[id].local.matrix());
        if !world.is_finite()
            || !world.inverse().is_finite()
            || world.to_cols_array().iter().any(|v| v.abs() > 1_000_000.)
        {
            return Err(Diagnostic::indexed(
                "world_transform",
                "nodes",
                id,
                "Composed transform is singular or exceeds finite world bounds",
            ));
        }
        nodes[id].world_matrix = world.to_cols_array_2d();
        queue.extend(nodes[id].children.iter().map(|child| (*child, depth + 1)));
        visited += 1;
    }
    if visited != count {
        return Err(Diagnostic::new(
            "node_cycle",
            "/nodes",
            "Node hierarchy contains a cycle",
        ));
    }
    Ok(nodes)
}

fn skins(
    document: &gltf::Document,
    blob: &[u8],
    nodes: &[AssetNode],
) -> ParseResult<Vec<AssetSkin>> {
    if document.skins().len() > MAX_SKINS {
        return Err(Diagnostic::new(
            "skin_budget",
            "/skins",
            "At most 32 skins are supported",
        ));
    }
    let mut skins = Vec::with_capacity(document.skins().len());
    for skin in document.skins() {
        let skin_idx = skin.index();
        let joints: Vec<_> = skin.joints().map(|n| n.index()).collect();
        let has_duplicate_joint = joints.len() <= MAX_JOINTS && {
            let mut sorted = [0usize; MAX_JOINTS];
            sorted[..joints.len()].copy_from_slice(&joints);
            sorted[..joints.len()].sort_unstable();
            sorted[..joints.len()].windows(2).any(|w| w[0] == w[1])
        };
        if joints.is_empty() || joints.len() > MAX_JOINTS || has_duplicate_joint {
            return Err(Diagnostic::indexed(
                "skin_joints",
                "skins",
                skin_idx,
                "Skin requires 1..64 distinct joints",
            ));
        }
        let active = nodes
            .iter()
            .any(|node| node.active && node.skin == Some(skin_idx));
        if active && joints.iter().any(|&id| !nodes[id].active) {
            return Err(Diagnostic::indexed(
                "skin_joint_outside_scene",
                "skins",
                skin_idx,
                "All joints of an active skin must belong to the selected scene",
            ));
        }
        if let Some(accessor) = skin.inverse_bind_matrices()
            && (accessor.count() != joints.len()
                || accessor.dimensions() != gltf::accessor::Dimensions::Mat4
                || accessor.data_type() != gltf::accessor::DataType::F32)
        {
            return Err(Diagnostic::indexed(
                "inverse_bind_count",
                "skins",
                skin_idx,
                "Inverse bind accessor must contain one float MAT4 per joint",
            ));
        }
        let matrices: Vec<_> = if skin.inverse_bind_matrices().is_some() {
            skin.reader(|_| Some(blob))
                .read_inverse_bind_matrices()
                .ok_or_else(|| {
                    Diagnostic::indexed(
                        "inverse_bind_data",
                        "skins",
                        skin_idx,
                        "Cannot read inverse bind matrices",
                    )
                })?
                .collect()
        } else {
            vec![Mat4::IDENTITY.to_cols_array_2d(); joints.len()]
        };
        for matrix in &matrices {
            let m = Mat4::from_cols_array_2d(matrix);
            if !m.is_finite()
                || !m.inverse().is_finite()
                || m.determinant() == 0.
                || m.x_axis.w != 0.
                || m.y_axis.w != 0.
                || m.z_axis.w != 0.
                || m.w_axis.w != 1.
            {
                return Err(Diagnostic::indexed(
                    "inverse_bind_matrix",
                    "skins",
                    skin_idx,
                    "Inverse binds must be finite, nonsingular affine matrices",
                ));
            }
        }
        skins.push(AssetSkin {
            index: skin_idx,
            name: label(skin.name(), "skin", skin_idx)?,
            joints,
            inverse_bind_matrices: matrices,
            skeleton: skin.skeleton().map(|n| n.index()),
        });
    }
    Ok(skins)
}

pub(crate) fn label(value: Option<&str>, kind: &str, index: usize) -> ParseResult<String> {
    match value.filter(|s| !s.is_empty()) {
        Some(value) if value.len() > 256 || value.chars().any(char::is_control) => {
            Err(Diagnostic::with_path(
                "invalid_name",
                format!("/{kind}/{index}/name"),
                "Asset names must be at most 256 bytes without control characters",
            ))
        }
        Some(value) => Ok(value.into()),
        None => Ok(format!("{kind}_{index}")),
    }
}
