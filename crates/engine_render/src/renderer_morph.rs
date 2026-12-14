//! Read-only morph sampling. A per-actor vertex upload is used on both backends;
//! the exact same sampled vertices feed skinning, triangle picking and bounds.
use super::Vertex;
use glam::Vec3;
use std::borrow::Cow;

pub(super) fn vertices<'a>(
    source: &'a [Vertex],
    targets: &[engine_assets::MorphTarget],
    defaults: &[f32],
    authored: Option<&engine_core::MorphWeights>,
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
                weights: [0.6, 0.4, 0., 0.],
                tangent: [1., 0., 0., -1.],
            },
            Vertex {
                position: [-0.5, 0.25, 4.],
                normal: [0., 0., 1.],
                uv: [0., 1.],
                uv1: [1., 0.],
                joints: [0; 4],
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
}
