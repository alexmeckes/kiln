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

const PARALLEL_MORPH_THRESHOLD: usize = 2_048;
const PARALLEL_MORPH_MIN_CHUNK: usize = 512;

#[inline]
fn deform_vertex(
    vertex: &mut Vertex,
    index: usize,
    active: &[(&MorphTarget, f32)],
) -> Result<(), String> {
    let mut position = Vec3::from_array(vertex.position);
    let mut normal = Vec3::from_array(vertex.normal);
    let mut tangent = Vec3::from_array([vertex.tangent[0], vertex.tangent[1], vertex.tangent[2]]);
    for &(target, weight) in active {
        position += Vec3::from_array(target.positions[index]) * weight;
        normal += Vec3::from_array(target.normals[index]) * weight;
        tangent += Vec3::from_array(target.tangents[index]) * weight;
    }
    if !position.is_finite()
        || position.abs().max_element() > 100_000.
        || !normal.is_finite()
        || !tangent.is_finite()
        || normal.length_squared() < 1e-12
    {
        return Err("Morph deformation produced unbounded positions or a singular normal".into());
    }
    vertex.position = position.to_array();
    vertex.normal = normal.normalize().to_array();
    if tangent.length_squared() > 0. {
        let tangent = tangent.try_normalize().ok_or("Singular morph tangent")?;
        vertex.tangent = [tangent.x, tangent.y, tangent.z, vertex.tangent[3]];
    }
    Ok(())
}

pub fn morph_vertices(
    vertices: &[Vertex],
    targets: &[MorphTarget],
    weights: &[f32],
) -> Result<Vec<Vertex>, String> {
    morph_vertices_impl(vertices, targets, weights, true)
}

pub(crate) fn morph_vertices_impl(
    vertices: &[Vertex],
    targets: &[MorphTarget],
    weights: &[f32],
    allow_parallel: bool,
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
    if allow_parallel
        && output.len() >= PARALLEL_MORPH_THRESHOLD
        && crate::parallel::worker_count() > 1
    {
        crate::parallel::try_for_each_chunk_mut(
            &mut output,
            PARALLEL_MORPH_MIN_CHUNK,
            |start, chunk| -> Result<(), String> {
                for (offset, vertex) in chunk.iter_mut().enumerate() {
                    deform_vertex(vertex, start + offset, &active)?;
                }
                Ok(())
            },
        )?;
    } else {
        for (i, vertex) in output.iter_mut().enumerate() {
            deform_vertex(vertex, i, &active)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_morph_vertices_matches_sequential_bit_for_bit() {
        let count = 4_096usize;
        let vertices: Vec<Vertex> = (0..count)
            .map(|i| {
                let f = i as f32 * 0.015;
                Vertex {
                    position: [f.sin(), f.cos(), f * 0.25],
                    normal: [0.0, 1.0, 0.0],
                    uv: [(i % 16) as f32 / 16.0, (i / 16) as f32 / 256.0],
                    uv1: [0.0, 0.0],
                    color: DEFAULT_VERTEX_COLOR,
                    joints: [0; 4],
                    weights: [1.0, 0.0, 0.0, 0.0],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                }
            })
            .collect();
        let targets = vec![
            MorphTarget {
                positions: (0..count)
                    .map(|i| [(i % 9) as f32 * 0.02, -0.1, 0.05])
                    .collect(),
                normals: (0..count)
                    .map(|i| [0.05 * ((i % 3) as f32 - 1.0), 0.1, 0.0])
                    .collect(),
                tangents: (0..count).map(|_| [0.0, 0.1, 0.05]).collect(),
            },
            MorphTarget {
                positions: vec![[0.2, -0.3, 0.1]; count],
                normals: vec![[0.0, 0.0, 0.05]; count],
                tangents: vec![[0.0, -0.05, 0.1]; count],
            },
        ];
        let weights = [0.7, -0.45];

        let seq = morph_vertices_impl(&vertices, &targets, &weights, false).unwrap();
        let par = morph_vertices_impl(&vertices, &targets, &weights, true).unwrap();
        assert_eq!(par.len(), seq.len());
        for (a, b) in par.iter().zip(&seq) {
            assert_eq!(a.position.map(f32::to_bits), b.position.map(f32::to_bits));
            assert_eq!(a.normal.map(f32::to_bits), b.normal.map(f32::to_bits));
            assert_eq!(a.tangent.map(f32::to_bits), b.tangent.map(f32::to_bits));
        }
    }
}
