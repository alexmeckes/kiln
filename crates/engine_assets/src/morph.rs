//! Morph deformation is mesh-local and precedes skinning in every consumer.
use crate::*;
use glam::Vec3;

impl Primitive {
    /// Apply bounded explicit weights without mutating source data. Normal and
    /// tangent deltas are added before normalization; handedness is preserved.
    pub fn morphed_vertices(&self, weights: &[f32]) -> Result<Vec<Vertex>, String> {
        morph_vertices(&self.vertices, &self.morph_targets, weights)
    }
}

pub fn morph_vertices(
    vertices: &[Vertex],
    targets: &[MorphTarget],
    weights: &[f32],
) -> Result<Vec<Vertex>, String> {
    if weights.len() != targets.len()
        || weights.len() > MAX_MORPH_TARGETS
        || weights.iter().any(|w| !w.is_finite() || w.abs() > 8.)
        || targets.iter().any(|t| {
            [t.positions.len(), t.normals.len(), t.tangents.len()]
                .iter()
                .any(|n| *n != vertices.len())
        })
    {
        return Err("Morph weights/target arrays must match the source vertex and target counts; weights are finite [-8,8]".into());
    }
    let active: Vec<(&MorphTarget, f32)> = targets
        .iter()
        .zip(weights)
        .filter_map(|(target, &weight)| (weight != 0.).then_some((target, weight)))
        .collect();
    if active.is_empty() {
        return Ok(vertices.to_vec());
    }
    let mut output = vertices.to_vec();
    for (i, vertex) in output.iter_mut().enumerate() {
        let mut position = Vec3::from_array(vertex.position);
        let mut normal = Vec3::from_array(vertex.normal);
        let mut tangent =
            Vec3::from_array([vertex.tangent[0], vertex.tangent[1], vertex.tangent[2]]);
        for &(target, weight) in &active {
            position += Vec3::from_array(target.positions[i]) * weight;
            normal += Vec3::from_array(target.normals[i]) * weight;
            tangent += Vec3::from_array(target.tangents[i]) * weight;
        }
        if !position.is_finite()
            || position.abs().max_element() > 100_000.
            || !normal.is_finite()
            || !tangent.is_finite()
            || normal.length_squared() < 1e-12
        {
            return Err(
                "Morph deformation produced unbounded positions or a singular normal".into(),
            );
        }
        vertex.position = position.to_array();
        vertex.normal = normal.normalize().to_array();
        if tangent.length_squared() > 0. {
            let tangent = tangent.try_normalize().ok_or("Singular morph tangent")?;
            vertex.tangent = [tangent.x, tangent.y, tangent.z, vertex.tangent[3]];
        }
    }
    Ok(output)
}

#[cfg(feature = "gltf-3d")]
pub(crate) fn read(
    primitive: &gltf::Primitive<'_>,
    blob: &[u8],
    count: usize,
    total: &mut usize,
    mesh: usize,
    prim: usize,
) -> ParseResult<Vec<MorphTarget>> {
    let targets: Vec<_> = primitive.morph_targets().collect();
    let vertices = targets
        .len()
        .checked_mul(count)
        .and_then(|v| v.checked_add(*total));
    if targets.len() > MAX_MORPH_TARGETS || vertices.is_none_or(|v| v > MAX_MORPH_VERTICES) {
        return Err(Diagnostic::primitive(
            "morph_budget",
            mesh,
            prim,
            "At most 32 morph targets per primitive and two million morph target vertices per asset",
        ));
    }
    *total = vertices.unwrap();
    for target in &targets {
        for accessor in [target.positions(), target.normals(), target.tangents()]
            .into_iter()
            .flatten()
        {
            if accessor.count() != count
                || accessor.normalized()
                || accessor.dimensions() != gltf::accessor::Dimensions::Vec3
                || accessor.data_type() != gltf::accessor::DataType::F32
            {
                return Err(Diagnostic::primitive(
                    "morph_accessor",
                    mesh,
                    prim,
                    "Morph deltas require matching nonnormalized float3 vertex arrays",
                ));
            }
        }
    }
    let mut output = Vec::with_capacity(targets.len());
    let reader = primitive.reader(|_| Some(blob));
    for (positions, normals, tangents) in reader.read_morph_targets() {
        let target = MorphTarget {
            positions: positions.map_or_else(|| vec![[0.; 3]; count], Iterator::collect),
            normals: normals.map_or_else(|| vec![[0.; 3]; count], Iterator::collect),
            tangents: tangents.map_or_else(|| vec![[0.; 3]; count], Iterator::collect),
        };
        if [&target.positions, &target.normals, &target.tangents]
            .iter()
            .any(|values| {
                values.len() != count
                    || values
                        .iter()
                        .flatten()
                        .any(|v| !v.is_finite() || v.abs() > 100_000.)
            })
        {
            return Err(Diagnostic::primitive(
                "morph_values",
                mesh,
                prim,
                "Morph deltas must be complete finite float3 arrays within +/-100000",
            ));
        }
        output.push(target);
    }
    if output.len() != targets.len() {
        return Err(Diagnostic::primitive(
            "morph_targets",
            mesh,
            prim,
            "Truncated morph target arrays",
        ));
    }
    Ok(output)
}
