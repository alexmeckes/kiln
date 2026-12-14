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
    path: String,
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
        let path = format!("/animations/{}", animation.index());
        let name = crate::parse::label(animation.name(), "animation", animation.index())?;
        if !names.insert(name.clone()) {
            return Err(Diagnostic::new(
                "duplicate_clip_name",
                format!("{path}/name"),
                "Clip names must be unique; glTF indices remain their stable identity",
            ));
        }
        let mut targets = BTreeSet::new();
        let mut channels = Vec::new();
        let mut morph_channels = Vec::new();
        let mut morph_nodes = BTreeSet::new();
        let mut duration = 0.0f32;
        for channel in animation.channels() {
            let path = format!("{path}/channels/{}", channel.index());
            let target = channel.target();
            let property = match target.property() {
                Property::Translation => TransformProperty::Translation,
                Property::Rotation => TransformProperty::Rotation,
                Property::Scale => TransformProperty::Scale,
                Property::MorphTargetWeights => {
                    if !morph_nodes.insert(target.node().index()) {
                        return Err(Diagnostic::new(
                            "duplicate_animation_channel",
                            &path,
                            "A clip may target each node weight vector only once",
                        ));
                    }
                    let value = crate::morph_animation::Channel::read(
                        &channel, blob, nodes, &mut keys, &path,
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
                return Err(Diagnostic::new(
                    "animated_matrix_node",
                    &path,
                    "glTF animation targets must use TRS rather than a local matrix",
                ));
            }
            if !nodes[node].active {
                return Err(Diagnostic::new(
                    "animation_outside_scene",
                    &path,
                    "Animation target is outside the selected scene",
                ));
            }
            if !targets.insert((node, property)) {
                return Err(Diagnostic::new(
                    "duplicate_animation_channel",
                    &path,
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
                return Err(Diagnostic::new(
                    "animation_accessor",
                    &path,
                    "Animation requires scalar float times and matching float3/float4 outputs (three outputs per cubic key)",
                ));
            }
            keys += input.count();
            if keys > MAX_ANIMATION_KEYS {
                return Err(Diagnostic::new(
                    "animation_key_budget",
                    &path,
                    "Asset exceeds 250000 source animation keys",
                ));
            }
            let reader = channel.reader(|_| Some(blob));
            let times: Vec<_> = reader
                .read_inputs()
                .ok_or_else(|| {
                    Diagnostic::new("animation_input", &path, "Cannot read animation key times")
                })?
                .collect();
            if times.is_empty()
                || times.len() != input.count()
                || times.iter().any(|t| {
                    !t.is_finite() || *t < 0. || *t > MAX_CLIP_TICKS as f32 / SAMPLE_RATE as f32
                })
                || times.windows(2).any(|w| w[0] >= w[1])
            {
                return Err(Diagnostic::new(
                    "animation_times",
                    &path,
                    "Times must increase strictly within 0..600 seconds",
                ));
            }
            let values: Vec<[f32; 4]> = match reader.read_outputs().ok_or_else(|| {
                Diagnostic::new("animation_output", &path, "Cannot read animation output")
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
                return Err(Diagnostic::new(
                    "animation_values",
                    &path,
                    "Output data is truncated, nonfinite or outside animation bounds",
                ));
            }
            for (index, value) in values.iter().enumerate() {
                if !cubic || index % 3 == 1 {
                    validate_sample(*value, property, &path)?;
                }
            }
            duration = duration.max(*times.last().unwrap());
            channels.push(Channel {
                node,
                property,
                interpolation: sampler.interpolation(),
                times,
                values,
                path,
            });
        }
        if channels.is_empty() && morph_channels.is_empty() {
            return Err(Diagnostic::new(
                "empty_animation",
                &path,
                "Clip requires at least one transform or morph channel",
            ));
        }
        // Compute in f64 so a representable f32 time just beyond a tick does not
        // round down during multiplication. Every retained endpoint is sampled.
        let duration_ticks = ((duration as f64) * SAMPLE_RATE as f64).ceil().max(1.) as u32;
        let count = duration_ticks as usize + 1;
        samples = samples.checked_add(count * channels.len()).ok_or_else(|| {
            Diagnostic::new(
                "animation_sample_budget",
                &path,
                "Animation sample count overflow",
            )
        })?;
        if samples > MAX_BAKED_SAMPLES {
            return Err(Diagnostic::new(
                "animation_sample_budget",
                &path,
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
                validate_sample(value, channel.property, &channel.path)?;
                values.push(value);
            }
            tracks.push(TransformTrack {
                node: channel.node,
                property: channel.property,
                samples: values,
            });
        }
        clips.push(AnimationClip {
            index: animation.index(),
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

fn validate_sample(value: [f32; 4], property: TransformProperty, path: &str) -> ParseResult<()> {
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
        Err(Diagnostic::new(
            "animation_pose",
            path,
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
            return Err(Diagnostic::new(
                "animation_zero_quaternion",
                &channel.path,
                "Quaternion interpolation produced a zero/nonfinite rotation",
            ));
        }
        result = quaternion.normalize().to_array();
    }
    Ok(result)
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
                path: "/test/step".into(),
            },
            Channel {
                node: 0,
                property: TransformProperty::Translation,
                interpolation: Interpolation::Linear,
                times: times.clone(),
                values: trans_values,
                path: "/test/linear".into(),
            },
            Channel {
                node: 0,
                property: TransformProperty::Rotation,
                interpolation: Interpolation::Linear,
                times: times.clone(),
                values: rot_values,
                path: "/test/rot".into(),
            },
            Channel {
                node: 0,
                property: TransformProperty::Translation,
                interpolation: Interpolation::CubicSpline,
                times,
                values: cubic_values,
                path: "/test/cubic".into(),
            },
        ];
        for channel in &channels {
            let mut cursor = 1usize;
            let mut cache = None;
            for tick in 0..=80 {
                let time = (tick as f64 / SAMPLE_RATE as f64) as f32;
                let fast = sample_monotonic(channel, time, &mut cursor, &mut cache).unwrap();
                let reference = sample_binary_search(channel, time).unwrap();
                assert_eq!(fast, reference, "path={} tick={tick}", channel.path);
            }
        }
    }
}
