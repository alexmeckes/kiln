//! Read-only morph sampling: GPU morph target blending handles rendering without
//! per-frame CPU vertex deformation, while lazy CPU sampling feeds exact picking & bounds.
use super::Vertex;
use glam::Vec3;
use std::borrow::Cow;

const PARALLEL_MORPH_THRESHOLD: usize = 2_048;
const PARALLEL_MORPH_MIN_CHUNK: usize = 512;

/// Fast O(MAX_MORPH_TARGETS) weight resolution & validation for the GPU morph path.
/// Returns `Ok(None)` when all effective weights are zero (no morph deformation needed),
/// or `Ok(Some(weights))` when at least one morph target is active.
#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub(super) fn resolve_weights<'a>(
    targets: &[engine_assets::MorphTarget],
    defaults: &'a [f32],
    authored: Option<&'a engine_core::MorphWeights>,
) -> Result<Option<&'a [f32]>, String> {
    let weights = authored
        .map(|value| value.weights.as_slice())
        .unwrap_or(defaults);
    if weights.len() != targets.len()
        || weights.len() > engine_assets::MAX_MORPH_TARGETS
        || weights.iter().any(|v| !v.is_finite() || v.abs() > 8.)
    {
        return Err("Presented morph weight count must match the selected primitive targets; weights are finite [-8,8]".into());
    }
    if weights.iter().all(|v| *v == 0.) {
        return Ok(None);
    }
    Ok(Some(weights))
}

#[inline]
fn deform_vertex(
    vertex: &mut Vertex,
    index: usize,
    active: &[(&engine_assets::MorphTarget, f32)],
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

pub(super) fn vertices<'a>(
    source: &'a [Vertex],
    targets: &[engine_assets::MorphTarget],
    defaults: &[f32],
    authored: Option<&engine_core::MorphWeights>,
) -> Result<Cow<'a, [Vertex]>, String> {
    vertices_impl(source, targets, defaults, authored, true)
}

fn vertices_impl<'a>(
    source: &'a [Vertex],
    targets: &[engine_assets::MorphTarget],
    defaults: &[f32],
    authored: Option<&engine_core::MorphWeights>,
    allow_parallel: bool,
) -> Result<Cow<'a, [Vertex]>, String> {
    let weights = authored
        .map(|value| value.weights.as_slice())
        .unwrap_or(defaults);
    if weights.len() != targets.len() || weights.iter().any(|v| !v.is_finite() || v.abs() > 8.) {
        return Err("Presented morph weight count must match the selected primitive targets; weights are finite [-8,8]".into());
    }
    if weights.iter().all(|v| *v == 0.) {
        return Ok(Cow::Borrowed(source));
    }
    if weights.len() > engine_assets::MAX_MORPH_TARGETS
        || targets.iter().any(|t| {
            [t.positions.len(), t.normals.len(), t.tangents.len()]
                .iter()
                .any(|n| *n != source.len())
        })
    {
        return Err("Morph weights/target arrays must match the source vertex and target counts; weights are finite [-8,8]".into());
    }
    let active: Vec<(&engine_assets::MorphTarget, f32)> = targets
        .iter()
        .zip(weights)
        .filter_map(|(target, &weight)| (weight != 0.).then_some((target, weight)))
        .collect();
    let mut output = source.to_vec();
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
    Ok(Cow::Owned(output))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_morph_matches_engine_assets_bit_for_bit() {
        let source = [
            Vertex {
                position: [1., 2., 3.],
                normal: [0., 1., 0.],
                uv: [0.25, 0.75],
                uv1: [0.5, 0.5],
                joints: [1, 2, 0, 0],
                color: [u16::MAX; 4],
                weights: [0.6, 0.4, 0., 0.],
                tangent: [1., 0., 0., -1.],
            },
            Vertex {
                position: [-0.5, 0.25, 4.],
                normal: [0., 0., 1.],
                uv: [0., 1.],
                uv1: [1., 0.],
                joints: [0; 4],
                color: [u16::MAX; 4],
                weights: [1., 0., 0., 0.],
                tangent: [0., 1., 0., 1.],
            },
        ];
        let targets = vec![
            engine_assets::MorphTarget {
                positions: vec![[0.5, -0.25, 1.], [1., 2., -0.5]],
                normals: vec![[0.2, 0., 0.1], [0., 0.3, 0.]],
                tangents: vec![[0., 0.5, 0.], [0.25, 0., 0.]],
            },
            engine_assets::MorphTarget {
                positions: vec![[10., 10., 10.], [-10., -10., -10.]],
                normals: vec![[0., 0., 0.], [0., 0., 0.]],
                tangents: vec![[0., 0., 0.], [0., 0., 0.]],
            },
            engine_assets::MorphTarget {
                positions: vec![[-0.1, 0.4, 0.2], [0.3, -0.2, 0.1]],
                normals: vec![[0., -0.1, 0.2], [0.1, 0., -0.2]],
                tangents: vec![[0.1, 0., -0.2], [0., -0.1, 0.2]],
            },
        ];
        // All-zero weights borrow source directly without allocating.
        let borrowed = vertices(&source, &targets, &[0., 0., 0.], None).unwrap();
        assert!(matches!(borrowed, Cow::Borrowed(_)));

        let weights = [0.75, 0.0, -0.4];
        let direct = vertices(&source, &targets, &weights, None).unwrap();
        assert!(matches!(direct, Cow::Owned(_)));
        let asset_src: Vec<_> = source
            .iter()
            .map(|v| engine_assets::Vertex {
                position: v.position,
                normal: v.normal,
                uv: v.uv,
                uv1: v.uv1,
                color: engine_assets::DEFAULT_VERTEX_COLOR,
                joints: v.joints,
                weights: v.weights,
                tangent: v.tangent,
            })
            .collect();
        let reference = engine_assets::morph_vertices(&asset_src, &targets, &weights).unwrap();
        assert_eq!(direct.len(), reference.len());
        for (a, b) in direct.iter().zip(&reference) {
            assert_eq!(a.position, b.position);
            assert_eq!(a.normal, b.normal);
            assert_eq!(a.uv, b.uv);
            assert_eq!(a.uv1, b.uv1);
            assert_eq!(a.joints, b.joints);
            assert_eq!(a.weights, b.weights);
            assert_eq!(a.tangent, b.tangent);
        }

        // Singular normal error parity.
        let singular_targets = vec![engine_assets::MorphTarget {
            positions: vec![[0.; 3]; 2],
            normals: vec![[0., -1., 0.], [0., 0., 0.]],
            tangents: vec![[0.; 3]; 2],
        }];
        let err = match vertices(&source, &singular_targets, &[1.0], None) {
            Err(err) => err,
            Ok(_) => panic!("expected singular normal error"),
        };
        assert!(err.contains("singular normal"), "{err}");
    }

    #[test]
    fn parallel_morph_matches_sequential_bit_for_bit_and_preserves_error_order() {
        let count = 4_096usize;
        let source: Vec<Vertex> = (0..count)
            .map(|i| {
                let f = i as f32 * 0.01;
                Vertex {
                    position: [f.sin(), f.cos(), f * 0.5],
                    normal: [0.0, 1.0, 0.0],
                    uv: [(i % 32) as f32 / 32.0, (i / 32) as f32 / 128.0],
                    uv1: [0.0, 0.0],
                    joints: [(i % 4) as u16, 0, 0, 0],
                    color: [u16::MAX; 4],
                    weights: [1.0, 0.0, 0.0, 0.0],
                    tangent: [1.0, 0.0, 0.0, if i % 2 == 0 { 1.0 } else { -1.0 }],
                }
            })
            .collect();
        let make_target = |scale: f32| engine_assets::MorphTarget {
            positions: (0..count)
                .map(|i| [scale * (i % 13) as f32 * 0.01, scale * 0.25, -scale * 0.1])
                .collect(),
            normals: (0..count)
                .map(|i| [scale * 0.05 * ((i % 5) as f32 - 2.0), 0.1 * scale, 0.02])
                .collect(),
            tangents: (0..count)
                .map(|i| [0.0, scale * 0.1, scale * 0.03 * (i % 7) as f32])
                .collect(),
        };
        let targets = vec![make_target(0.5), make_target(1.2), make_target(-0.3)];
        let weights = [0.65, 0.0, -0.35];

        let seq = vertices_impl(&source, &targets, &weights, None, false).unwrap();
        let par = vertices_impl(&source, &targets, &weights, None, true).unwrap();
        assert_eq!(par.len(), seq.len());
        for (a, b) in par.iter().zip(seq.iter()) {
            assert_eq!(a.position.map(f32::to_bits), b.position.map(f32::to_bits));
            assert_eq!(a.normal.map(f32::to_bits), b.normal.map(f32::to_bits));
            assert_eq!(a.tangent.map(f32::to_bits), b.tangent.map(f32::to_bits));
        }

        // Exact error priority parity: singular normal at index 700 beats singular tangent at 2500
        let mut bad_targets = vec![engine_assets::MorphTarget {
            positions: vec![[0.0; 3]; count],
            normals: vec![[0.0; 3]; count],
            tangents: vec![[0.0; 3]; count],
        }];
        bad_targets[0].normals[700] = [0.0, -1.0, 0.0];
        bad_targets[0].tangents[2500] = [-1.0 + 1e-18, 0.0, 0.0];
        let seq_err = match vertices_impl(&source, &bad_targets, &[1.0], None, false) {
            Err(err) => err,
            Ok(_) => panic!("expected sequential morph error"),
        };
        let par_err = match vertices_impl(&source, &bad_targets, &[1.0], None, true) {
            Err(err) => err,
            Ok(_) => panic!("expected parallel morph error"),
        };
        assert_eq!(par_err, seq_err);
    }
}
