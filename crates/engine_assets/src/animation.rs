use crate::*;
use glam::Quat;
use gltf::animation::{Interpolation, Property, util::ReadOutputs};
use std::collections::BTreeSet;

struct Channel {
    node: usize,
    property: TransformProperty,
    interpolation: Interpolation,
    times: Vec<f32>,
    values: Vec<[f32; 4]>,
    anim_index: usize,
    channel_index: usize,
}

pub(crate) fn read(
    document: &gltf::Document,
    blob: &[u8],
    nodes: &[AssetNode],
) -> ParseResult<Vec<AnimationClip>> {
    if document.animations().len() > MAX_CLIPS {
        return Err(Diagnostic::new(
            "animation_budget",
            "/animations",
            "At most 32 animation clips are supported",
        ));
    }
    let (mut keys, mut samples) = (0usize, 0usize);
    let mut names = BTreeSet::new();
    let mut clips = Vec::new();
    for animation in document.animations() {
        let anim_idx = animation.index();
        let name = crate::parse::label(animation.name(), "animation", anim_idx)?;
        if !names.insert(name.clone()) {
            return Err(Diagnostic::with_path(
                "duplicate_clip_name",
                format!("/animations/{anim_idx}/name"),
                "Clip names must be unique; glTF indices remain their stable identity",
            ));
        }
        let mut targets = BTreeSet::new();
        let mut channels = Vec::new();
        let mut morph_channels = Vec::new();
        let mut morph_nodes = BTreeSet::new();
        let mut duration = 0.0f32;
        for channel in animation.channels() {
            let chan_idx = channel.index();
            let target = channel.target();
            let property = match target.property() {
                Property::Translation => TransformProperty::Translation,
                Property::Rotation => TransformProperty::Rotation,
                Property::Scale => TransformProperty::Scale,
                Property::MorphTargetWeights => {
                    if !morph_nodes.insert(target.node().index()) {
                        return Err(Diagnostic::channel(
                            "duplicate_animation_channel",
                            anim_idx,
                            chan_idx,
                            "A clip may target each node weight vector only once",
                        ));
                    }
                    let value = crate::morph_animation::Channel::read(
                        &channel, blob, nodes, &mut keys, anim_idx, chan_idx,
                    )?;
                    duration = duration.max(value.duration);
                    morph_channels.push(value);
                    continue;
                }
            };
            let node = target.node().index();
            if matches!(
                target.node().transform(),
                gltf::scene::Transform::Matrix { .. }
            ) {
                return Err(Diagnostic::channel(
                    "animated_matrix_node",
                    anim_idx,
                    chan_idx,
                    "glTF animation targets must use TRS rather than a local matrix",
                ));
            }
            if !nodes[node].active {
                return Err(Diagnostic::channel(
                    "animation_outside_scene",
                    anim_idx,
                    chan_idx,
                    "Animation target is outside the selected scene",
                ));
            }
            if !targets.insert((node, property)) {
                return Err(Diagnostic::channel(
                    "duplicate_animation_channel",
                    anim_idx,
                    chan_idx,
                    "A clip may target each node/property only once",
                ));
            }
            let sampler = channel.sampler();
            let input = sampler.input();
            let output = sampler.output();
            let expected_dimensions = if property == TransformProperty::Rotation {
                gltf::accessor::Dimensions::Vec4
            } else {
                gltf::accessor::Dimensions::Vec3
            };
            let cubic = sampler.interpolation() == Interpolation::CubicSpline;
            if input.normalized()
                || output.normalized()
                || input.dimensions() != gltf::accessor::Dimensions::Scalar
                || input.data_type() != gltf::accessor::DataType::F32
                || output.dimensions() != expected_dimensions
                || output.data_type() != gltf::accessor::DataType::F32
                || output.count() != input.count() * if cubic { 3 } else { 1 }
            {
                return Err(Diagnostic::channel(
                    "animation_accessor",
                    anim_idx,
                    chan_idx,
                    "Animation requires scalar float times and matching float3/float4 outputs (three outputs per cubic key)",
                ));
            }
            keys += input.count();
            if keys > MAX_ANIMATION_KEYS {
                return Err(Diagnostic::channel(
                    "animation_key_budget",
                    anim_idx,
                    chan_idx,
                    "Asset exceeds 250000 source animation keys",
                ));
            }
            let reader = channel.reader(|_| Some(blob));
            let times: Vec<_> = reader
                .read_inputs()
                .ok_or_else(|| {
                    Diagnostic::channel(
                        "animation_input",
                        anim_idx,
                        chan_idx,
                        "Cannot read animation key times",
                    )
                })?
                .collect();
            if times.is_empty()
                || times.len() != input.count()
                || times.iter().any(|t| {
                    !t.is_finite() || *t < 0. || *t > MAX_CLIP_TICKS as f32 / SAMPLE_RATE as f32
                })
                || times.windows(2).any(|w| w[0] >= w[1])
            {
                return Err(Diagnostic::channel(
                    "animation_times",
                    anim_idx,
                    chan_idx,
                    "Times must increase strictly within 0..600 seconds",
                ));
            }
            let values: Vec<[f32; 4]> = match reader.read_outputs().ok_or_else(|| {
                Diagnostic::channel(
                    "animation_output",
                    anim_idx,
                    chan_idx,
                    "Cannot read animation output",
                )
            })? {
                ReadOutputs::Translations(values) | ReadOutputs::Scales(values) => {
                    values.map(|v| [v[0], v[1], v[2], 0.]).collect()
                }
                ReadOutputs::Rotations(values) => values.into_f32().collect(),
                ReadOutputs::MorphTargetWeights(_) => {
                    unreachable!("Rejected morph channel before reader")
                }
            };
            if values.len() != output.count()
                || values
                    .iter()
                    .flatten()
                    .any(|v| !v.is_finite() || v.abs() > 1e8)
            {
                return Err(Diagnostic::channel(
                    "animation_values",
                    anim_idx,
                    chan_idx,
                    "Output data is truncated, nonfinite or outside animation bounds",
                ));
            }
            for (index, value) in values.iter().enumerate() {
                if !cubic || index % 3 == 1 {
                    validate_sample(*value, property, anim_idx, chan_idx)?;
                }
            }
            duration = duration.max(*times.last().unwrap());
            channels.push(Channel {
                node,
                property,
                interpolation: sampler.interpolation(),
                times,
                values,
                anim_index: anim_idx,
                channel_index: chan_idx,
            });
        }
        if channels.is_empty() && morph_channels.is_empty() {
            return Err(Diagnostic::indexed(
                "empty_animation",
                "animations",
                anim_idx,
                "Clip requires at least one transform or morph channel",
            ));
        }
        // Compute in f64 so a representable f32 time just beyond a tick does not
        // round down during multiplication. Every retained endpoint is sampled.
        let duration_ticks = ((duration as f64) * SAMPLE_RATE as f64).ceil().max(1.) as u32;
        let count = duration_ticks as usize + 1;
        samples = samples.checked_add(count * channels.len()).ok_or_else(|| {
            Diagnostic::indexed(
                "animation_sample_budget",
                "animations",
                anim_idx,
                "Animation sample count overflow",
            )
        })?;
        if samples > MAX_BAKED_SAMPLES {
            return Err(Diagnostic::indexed(
                "animation_sample_budget",
                "animations",
                anim_idx,
                "Asset exceeds one million baked transform samples",
            ));
        }
        let mut tracks = Vec::with_capacity(channels.len());
        for channel in channels {
            let mut values = Vec::with_capacity(count);
            let mut cursor = 1usize;
            let mut cached_rot_span: Option<(usize, Quat, Quat)> = None;
            for tick in 0..=duration_ticks {
                let time = (tick as f64 / SAMPLE_RATE as f64) as f32;
                let value = sample_monotonic(&channel, time, &mut cursor, &mut cached_rot_span)?;
                validate_sample(
                    value,
                    channel.property,
                    channel.anim_index,
                    channel.channel_index,
                )?;
                values.push(value);
            }
            tracks.push(TransformTrack {
                node: channel.node,
                property: channel.property,
                samples: values,
            });
        }
        clips.push(AnimationClip {
            index: anim_idx,
            name,
            duration_ticks,
            tracks,
            morph_tracks: morph_channels
                .into_iter()
                .map(|channel| channel.bake(duration_ticks, &mut samples))
                .collect::<Result<Vec<_>, _>>()?,
        });
    }
    Ok(clips)
}

fn validate_sample(
    value: [f32; 4],
    property: TransformProperty,
    anim: usize,
    chan: usize,
) -> ParseResult<()> {
    let valid = match property {
        TransformProperty::Translation => value[..3]
            .iter()
            .all(|v| v.is_finite() && v.abs() <= 100_000.),
        TransformProperty::Scale => value[..3]
            .iter()
            .all(|v| v.is_finite() && (0.000001..=100_000.).contains(v)),
        TransformProperty::Rotation => {
            value.iter().all(|v| v.is_finite())
                && (Quat::from_array(value).length_squared() - 1.).abs() <= 0.001
        }
    };
    if !valid {
        Err(Diagnostic::channel(
            "animation_pose",
            anim,
            chan,
            "Animation pose must have bounded translation, positive scale and normalized rotation",
        ))
    } else {
        Ok(())
    }
}

fn sample_monotonic(
    channel: &Channel,
    time: f32,
    cursor: &mut usize,
    cached_rot_span: &mut Option<(usize, Quat, Quat)>,
) -> ParseResult<[f32; 4]> {
    let cubic = channel.interpolation == Interpolation::CubicSpline;
    let key = |index: usize| channel.values[if cubic { index * 3 + 1 } else { index }];
    let last = channel.times.len() - 1;
    let mut result = if time <= channel.times[0] {
        key(0)
    } else if time >= channel.times[last] {
        key(last)
    } else {
        while *cursor < last && channel.times[*cursor] <= time {
            *cursor += 1;
        }
        let right = *cursor;
        let left = right - 1;
        let dt = channel.times[right] - channel.times[left];
        let t = (time - channel.times[left]) / dt;
        match channel.interpolation {
            Interpolation::Step => key(left),
            Interpolation::Linear if channel.property == TransformProperty::Rotation => {
                let (qa, qb) = match *cached_rot_span {
                    Some((cached_left, qa, qb)) if cached_left == left => (qa, qb),
                    _ => {
                        let qa = Quat::from_array(key(left)).normalize();
                        let qb = Quat::from_array(key(right)).normalize();
                        *cached_rot_span = Some((left, qa, qb));
                        (qa, qb)
                    }
                };
                qa.slerp(qb, t).to_array()
            }
            Interpolation::Linear => {
                let a = key(left);
                let b = key(right);
                std::array::from_fn(|axis| a[axis] + (b[axis] - a[axis]) * t)
            }
            Interpolation::CubicSpline => {
                let a = key(left);
                let b = key(right);
                let t2 = t * t;
                let t3 = t2 * t;
                let out_tangent = channel.values[left * 3 + 2];
                let in_tangent = channel.values[right * 3];
                // glTF cubic quaternion tangents are four component derivatives.
                // Do not apply shortest-arc sign flips to Hermite control values.
                std::array::from_fn(|axis| {
                    (2. * t3 - 3. * t2 + 1.) * a[axis]
                        + (t3 - 2. * t2 + t) * dt * out_tangent[axis]
                        + (-2. * t3 + 3. * t2) * b[axis]
                        + (t3 - t2) * dt * in_tangent[axis]
                })
            }
        }
    };
    if channel.property == TransformProperty::Rotation {
        let quaternion = Quat::from_array(result);
        if !quaternion.is_finite() || quaternion.length_squared() < 1e-12 {
            return Err(Diagnostic::channel(
                "animation_zero_quaternion",
                channel.anim_index,
                channel.channel_index,
                "Quaternion interpolation produced a zero/nonfinite rotation",
            ));
        }
        result = quaternion.normalize().to_array();
    }
    Ok(result)
}

/// Tolerances for deterministic error-bounded pruning and constant-track collapsing
/// of baked 60 Hz [`TransformTrack`] streams.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackReductionConfig {
    /// Maximum allowed Euclidean translation error in asset units (default `0.0005` = 0.5 mm).
    pub translation_tolerance: f32,
    /// Maximum allowed rotation angular error in radians (default `0.0008726646` ≈ 0.05°).
    pub rotation_tolerance_rad: f32,
    /// Maximum allowed Euclidean scale error (default `0.0005`).
    pub scale_tolerance: f32,
}

impl Default for TrackReductionConfig {
    fn default() -> Self {
        Self {
            translation_tolerance: 0.0005,
            rotation_tolerance_rad: 0.0008726646,
            scale_tolerance: 0.0005,
        }
    }
}

#[inline]
fn normalize_quat_libm(q: [f32; 4]) -> [f32; 4] {
    let len_sq = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
    if !len_sq.is_finite() || len_sq <= 1e-24 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let inv = 1.0 / libm::sqrtf(len_sq);
    [q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv]
}

#[inline]
fn quat_dot_libm(a: [f32; 4], b: [f32; 4]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]
}

fn quat_angle_rad_libm(a: [f32; 4], b: [f32; 4]) -> f32 {
    let na = normalize_quat_libm(a);
    let mut nb = normalize_quat_libm(b);
    if quat_dot_libm(na, nb) < 0.0 {
        nb = [-nb[0], -nb[1], -nb[2], -nb[3]];
    }
    let diff_sq = (na[0] - nb[0]) * (na[0] - nb[0])
        + (na[1] - nb[1]) * (na[1] - nb[1])
        + (na[2] - nb[2]) * (na[2] - nb[2])
        + (na[3] - nb[3]) * (na[3] - nb[3]);
    let sum_sq = (na[0] + nb[0]) * (na[0] + nb[0])
        + (na[1] + nb[1]) * (na[1] + nb[1])
        + (na[2] + nb[2]) * (na[2] + nb[2])
        + (na[3] + nb[3]) * (na[3] + nb[3]);
    2.0 * libm::atan2f(libm::sqrtf(diff_sq.max(0.0)), libm::sqrtf(sum_sq.max(0.0)))
}

fn slerp_libm(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let qa = normalize_quat_libm(a);
    let mut qb = normalize_quat_libm(b);
    let mut dot = quat_dot_libm(qa, qb);
    if dot < 0.0 {
        qb = [-qb[0], -qb[1], -qb[2], -qb[3]];
        dot = -dot;
    }
    if dot > 0.9995 {
        return normalize_quat_libm([
            qa[0] + (qb[0] - qa[0]) * t,
            qa[1] + (qb[1] - qa[1]) * t,
            qa[2] + (qb[2] - qa[2]) * t,
            qa[3] + (qb[3] - qa[3]) * t,
        ]);
    }
    let theta_0 = libm::acosf(dot.clamp(-1.0, 1.0));
    let sin_theta_0 = libm::sinf(theta_0);
    if sin_theta_0 <= 1e-6 {
        return qa;
    }
    let theta = theta_0 * t;
    let s0 = libm::sinf(theta_0 - theta) / sin_theta_0;
    let s1 = libm::sinf(theta) / sin_theta_0;
    normalize_quat_libm([
        qa[0] * s0 + qb[0] * s1,
        qa[1] * s0 + qb[1] * s1,
        qa[2] * s0 + qb[2] * s1,
        qa[3] * s0 + qb[3] * s1,
    ])
}

fn nlerp_libm(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let qa = normalize_quat_libm(a);
    let mut qb = normalize_quat_libm(b);
    if quat_dot_libm(qa, qb) < 0.0 {
        qb = [-qb[0], -qb[1], -qb[2], -qb[3]];
    }
    normalize_quat_libm([
        qa[0] + (qb[0] - qa[0]) * t,
        qa[1] + (qb[1] - qa[1]) * t,
        qa[2] + (qb[2] - qa[2]) * t,
        qa[3] + (qb[3] - qa[3]) * t,
    ])
}

#[inline]
fn dist3_libm(a: [f32; 4], b: [f32; 4]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    libm::sqrtf(dx * dx + dy * dy + dz * dz)
}

#[inline]
fn lerp3_libm(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        0.0,
    ]
}

fn canonical_sample(property: TransformProperty, sample: [f32; 4]) -> [f32; 4] {
    if property == TransformProperty::Rotation {
        normalize_quat_libm(sample)
    } else {
        [sample[0], sample[1], sample[2], 0.0]
    }
}

fn sample_value_error(property: TransformProperty, a: [f32; 4], b: [f32; 4]) -> f32 {
    match property {
        TransformProperty::Translation | TransformProperty::Scale => dist3_libm(a, b),
        TransformProperty::Rotation => quat_angle_rad_libm(a, b),
    }
}

fn sample_span_error(
    property: TransformProperty,
    a: [f32; 4],
    b: [f32; 4],
    factor: f32,
    actual: [f32; 4],
) -> f32 {
    match property {
        TransformProperty::Translation | TransformProperty::Scale => {
            dist3_libm(lerp3_libm(a, b, factor), actual)
        }
        TransformProperty::Rotation => {
            let err_slerp = quat_angle_rad_libm(slerp_libm(a, b, factor), actual);
            let err_nlerp = quat_angle_rad_libm(nlerp_libm(a, b, factor), actual);
            err_slerp.max(err_nlerp)
        }
    }
}

/// Deterministically reduce a dense 60 Hz baked [`TransformTrack`] into sparse
/// `(tick, value)` keyframes bounded by [`TrackReductionConfig`].
///
/// - If all samples lie within tolerance of tick `0`, collapses the track to a single
///   keyframe `(0, sample[0])`.
/// - Otherwise applies iterative Ramer-Douglas-Peucker midpoint splitting using exact
///   `libm` interpolation (linear for translation/scale; shortest-arc slerp and runtime
///   nlerp for rotation), preserving tick `0` and the final tick while guaranteeing
///   every baked tick reconstructs within tolerance.
pub fn reduce_baked_transform_track(
    track: &TransformTrack,
    config: TrackReductionConfig,
) -> Vec<(u32, [f32; 4])> {
    let samples = &track.samples;
    if samples.is_empty() {
        return Vec::new();
    }
    let raw_tol = match track.property {
        TransformProperty::Translation => config.translation_tolerance,
        TransformProperty::Rotation => config.rotation_tolerance_rad,
        TransformProperty::Scale => config.scale_tolerance,
    };
    let tol = if raw_tol.is_finite() && raw_tol >= 0.0 {
        raw_tol
    } else {
        0.0
    };
    if samples.len() == 1 {
        return vec![(0, canonical_sample(track.property, samples[0]))];
    }

    let first = canonical_sample(track.property, samples[0]);
    if samples[1..]
        .iter()
        .all(|&s| sample_value_error(track.property, first, s) <= tol)
    {
        return vec![(0, first)];
    }

    let n = samples.len();
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;

    let mut stack = Vec::with_capacity(64);
    stack.push((0usize, n - 1));
    while let Some((start, end)) = stack.pop() {
        if end <= start + 1 {
            continue;
        }
        let inv_span = 1.0 / ((end - start) as f32);
        let mut worst_idx = start;
        let mut worst_err = -1.0f32;
        for (offset, &sample) in samples[(start + 1)..end].iter().enumerate() {
            let idx = start + 1 + offset;
            let factor = ((idx - start) as f32) * inv_span;
            let err =
                sample_span_error(track.property, samples[start], samples[end], factor, sample);
            if err > worst_err {
                worst_err = err;
                worst_idx = idx;
            }
        }
        if worst_err > tol && worst_idx > start && worst_idx < end {
            keep[worst_idx] = true;
            stack.push((worst_idx, end));
            stack.push((start, worst_idx));
        }
    }

    let mut out = Vec::new();
    for (idx, &sample) in samples.iter().enumerate() {
        if keep[idx] {
            out.push((idx as u32, canonical_sample(track.property, sample)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_binary_search(channel: &Channel, time: f32) -> ParseResult<[f32; 4]> {
        let mut cursor = channel.times.partition_point(|t| *t <= time);
        if cursor == 0 {
            cursor = 1;
        }
        let mut cache = None;
        sample_monotonic(channel, time, &mut cursor, &mut cache)
    }

    #[test]
    fn monotonic_sampling_matches_binary_search_across_interpolations() {
        let times = vec![0.1, 0.25, 0.25, 0.6, 1.0];
        let trans_values = vec![
            [0., 1., 2., 0.],
            [3., 4., 5., 0.],
            [6., 7., 8., 0.],
            [9., 10., 11., 0.],
            [12., 13., 14., 0.],
        ];
        let rot_values = vec![
            Quat::from_rotation_y(0.0).to_array(),
            Quat::from_rotation_y(0.7).to_array(),
            Quat::from_rotation_x(0.4).to_array(),
            Quat::from_rotation_z(1.2).to_array(),
            Quat::from_rotation_y(2.1).to_array(),
        ];
        let cubic_values: Vec<[f32; 4]> = (0..times.len() * 3)
            .map(|i| [i as f32 * 0.1, i as f32 * -0.05, 1. + i as f32 * 0.02, 0.])
            .collect();
        let channels = [
            Channel {
                node: 0,
                property: TransformProperty::Translation,
                interpolation: Interpolation::Step,
                times: times.clone(),
                values: trans_values.clone(),
                anim_index: 0,
                channel_index: 0,
            },
            Channel {
                node: 0,
                property: TransformProperty::Translation,
                interpolation: Interpolation::Linear,
                times: times.clone(),
                values: trans_values,
                anim_index: 0,
                channel_index: 1,
            },
            Channel {
                node: 0,
                property: TransformProperty::Rotation,
                interpolation: Interpolation::Linear,
                times: times.clone(),
                values: rot_values,
                anim_index: 0,
                channel_index: 2,
            },
            Channel {
                node: 0,
                property: TransformProperty::Translation,
                interpolation: Interpolation::CubicSpline,
                times,
                values: cubic_values,
                anim_index: 0,
                channel_index: 3,
            },
        ];
        for channel in &channels {
            let mut cursor = 1usize;
            let mut cache = None;
            for tick in 0..=80 {
                let time = (tick as f64 / SAMPLE_RATE as f64) as f32;
                let fast = sample_monotonic(channel, time, &mut cursor, &mut cache).unwrap();
                let reference = sample_binary_search(channel, time).unwrap();
                assert_eq!(
                    fast, reference,
                    "channel={} tick={tick}",
                    channel.channel_index
                );
            }
        }
    }

    fn eval_sparse(property: TransformProperty, keys: &[(u32, [f32; 4])], tick: u32) -> [f32; 4] {
        let end = keys.partition_point(|(t, _)| *t <= tick);
        if end == 0 {
            return keys[0].1;
        }
        if end == keys.len() {
            return keys.last().unwrap().1;
        }
        let (t0, a) = keys[end - 1];
        let (t1, b) = keys[end];
        let factor = (tick - t0) as f32 / (t1 - t0) as f32;
        match property {
            TransformProperty::Translation | TransformProperty::Scale => lerp3_libm(a, b, factor),
            TransformProperty::Rotation => slerp_libm(a, b, factor),
        }
    }

    #[test]
    fn reduce_baked_transform_track_collapses_constant_and_bounds_curve_error() {
        let config = TrackReductionConfig::default();

        // 1. Nearly constant translation track (micro-jitter below 0.5 mm) collapses to tick 0.
        let const_track = TransformTrack {
            node: 0,
            property: TransformProperty::Translation,
            samples: (0..=120)
                .map(|t| [1.0 + (t as f32 * 1e-6), 2.0, -0.5, 0.0])
                .collect(),
        };
        let const_reduced = reduce_baked_transform_track(&const_track, config);
        assert_eq!(const_reduced.len(), 1);
        assert_eq!(const_reduced[0].0, 0);

        // 2. Smooth 60 Hz locomotion translation track prunes significantly and stays within tolerance.
        let trans_track = TransformTrack {
            node: 1,
            property: TransformProperty::Translation,
            samples: (0..=120)
                .map(|t| {
                    let phase = (t as f32 / 120.0) * std::f32::consts::TAU;
                    [
                        libm::sinf(phase) * 0.06,
                        0.9 + libm::cosf(phase) * 0.03,
                        t as f32 * 0.02,
                        0.0,
                    ]
                })
                .collect(),
        };
        let trans_reduced = reduce_baked_transform_track(&trans_track, config);
        assert!(
            trans_reduced.len() < trans_track.samples.len() / 2,
            "expected >2x translation pruning, got {} of {}",
            trans_reduced.len(),
            trans_track.samples.len()
        );
        assert_eq!(trans_reduced.first().unwrap().0, 0);
        assert_eq!(trans_reduced.last().unwrap().0, 120);
        for (tick, &orig) in trans_track.samples.iter().enumerate() {
            let pred = eval_sparse(TransformProperty::Translation, &trans_reduced, tick as u32);
            let err = dist3_libm(orig, pred);
            assert!(
                err <= config.translation_tolerance + 1e-6,
                "tick {tick}: translation err {err} > {}",
                config.translation_tolerance
            );
        }

        // 3. Smooth 60 Hz rotation track (with antipodal sign flip halfway) prunes and stays bounded.
        let rot_track = TransformTrack {
            node: 2,
            property: TransformProperty::Rotation,
            samples: (0..=120)
                .map(|t| {
                    let angle = libm::sinf((t as f32 / 120.0) * std::f32::consts::TAU) * 0.25;
                    let half = angle * 0.5;
                    let mut q = [0.0, libm::sinf(half), 0.0, libm::cosf(half)];
                    if t >= 60 {
                        q = [-q[0], -q[1], -q[2], -q[3]];
                    }
                    q
                })
                .collect(),
        };
        let rot_reduced = reduce_baked_transform_track(&rot_track, config);
        assert!(
            rot_reduced.len() < rot_track.samples.len() / 2,
            "expected >2x rotation pruning, got {} of {}",
            rot_reduced.len(),
            rot_track.samples.len()
        );
        assert_eq!(rot_reduced.first().unwrap().0, 0);
        assert_eq!(rot_reduced.last().unwrap().0, 120);
        for (tick, &orig) in rot_track.samples.iter().enumerate() {
            let pred = eval_sparse(TransformProperty::Rotation, &rot_reduced, tick as u32);
            let err = quat_angle_rad_libm(orig, pred);
            assert!(
                err <= config.rotation_tolerance_rad + 1e-6,
                "tick {tick}: rotation err {err} > {}",
                config.rotation_tolerance_rad
            );
        }

        // 4. Constant scale track collapses cleanly.
        let scale_track = TransformTrack {
            node: 3,
            property: TransformProperty::Scale,
            samples: vec![[1.0, 1.0, 1.0, 0.0]; 121],
        };
        let scale_reduced = reduce_baked_transform_track(&scale_track, config);
        assert_eq!(scale_reduced, vec![(0, [1.0, 1.0, 1.0, 0.0])]);
    }
}
