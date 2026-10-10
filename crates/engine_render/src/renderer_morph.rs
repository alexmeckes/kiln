//! Read-only morph sampling. A per-actor vertex upload is used on both backends;
//! the exact same sampled vertices feed skinning, triangle picking and bounds.
use super::Vertex;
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
    let vertices: Vec<_> = source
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
    Ok(Cow::Owned(
        engine_assets::morph_vertices(&vertices, targets, weights)?
            .into_iter()
            .map(|v| Vertex {
                position: v.position,
                normal: v.normal,
                uv: v.uv,
                uv1: v.uv1,
                joints: v.joints,
                weights: v.weights,
                tangent: v.tangent,
            })
            .collect(),
    ))
}
