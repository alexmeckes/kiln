//! Bakes scalar glTF weight channels at the same fixed clock as joint channels.
use crate::*;
use gltf::animation::{Interpolation, util::ReadOutputs};

pub(crate) struct Channel {
    pub node: usize,
    pub duration: f32,
    width: usize,
    times: Vec<f32>,
    values: Vec<f32>,
    interpolation: Interpolation,
    anim_index: usize,
    channel_index: usize,
}
impl Channel {
    pub fn read(
        channel: &gltf::animation::Channel<'_>,
        blob: &[u8],
        nodes: &[AssetNode],
        keys: &mut usize,
        anim_index: usize,
        channel_index: usize,
    ) -> ParseResult<Self> {
        let target = channel.target().node();
        let node = target.index();
        let width = target
            .mesh()
            .and_then(|m| m.primitives().next())
            .map_or(0, |p| p.morph_targets().count());
        let sampler = channel.sampler();
        let input = sampler.input();
        let output = sampler.output();
        let cubic = sampler.interpolation() == Interpolation::CubicSpline;
        if !nodes[node].active || width == 0 || width > MAX_MORPH_TARGETS {
            return Err(Diagnostic::channel(
                "morph_animation_target",
                anim_index,
                channel_index,
                "Weight channels require an active mesh with 1..32 morph targets",
            ));
        }
        let expected = input
            .count()
            .checked_mul(width)
            .and_then(|n| n.checked_mul(if cubic { 3 } else { 1 }));
        if input.normalized()
            || output.normalized()
            || input.dimensions() != gltf::accessor::Dimensions::Scalar
            || output.dimensions() != gltf::accessor::Dimensions::Scalar
            || input.data_type() != gltf::accessor::DataType::F32
            || output.data_type() != gltf::accessor::DataType::F32
            || expected != Some(output.count())
        {
            return Err(Diagnostic::channel(
                "morph_animation_accessor",
                anim_index,
                channel_index,
                "Weight channels require float scalar times and target-count scalar outputs per key (three sets per cubic key)",
            ));
        }
        *keys = keys.checked_add(input.count() * width).ok_or_else(|| {
            Diagnostic::channel(
                "animation_key_budget",
                anim_index,
                channel_index,
                "Morph animation key overflow",
            )
        })?;
        if *keys > MAX_ANIMATION_KEYS {
            return Err(Diagnostic::channel(
                "animation_key_budget",
                anim_index,
                channel_index,
                "Asset exceeds 250000 source animation keys/weights",
            ));
        }
        let reader = channel.reader(|_| Some(blob));
        let times: Vec<f32> = reader
            .read_inputs()
            .ok_or_else(|| {
                Diagnostic::channel(
                    "animation_input",
                    anim_index,
                    channel_index,
                    "Missing weight times",
                )
            })?
            .collect();
        if times.len() != input.count()
            || times.is_empty()
            || times.windows(2).any(|p| p[0] >= p[1])
            || times.iter().any(|t| {
                !t.is_finite() || *t < 0. || *t > MAX_CLIP_TICKS as f32 / SAMPLE_RATE as f32
            })
        {
            return Err(Diagnostic::channel(
                "animation_times",
                anim_index,
                channel_index,
                "Weight key times must strictly increase in 0..600 seconds",
            ));
        }
        let Some(ReadOutputs::MorphTargetWeights(values)) = reader.read_outputs() else {
            return Err(Diagnostic::channel(
                "animation_output",
                anim_index,
                channel_index,
                "Missing scalar morph output",
            ));
        };
        let values: Vec<f32> = values.into_f32().collect();
        if values.len() != output.count() || values.iter().any(|v| !v.is_finite() || v.abs() > 1e8)
        {
            return Err(Diagnostic::channel(
                "animation_values",
                anim_index,
                channel_index,
                "Invalid morph output data",
            ));
        }
        for chunk in values
            .chunks_exact(width)
            .enumerate()
            .filter(|(i, _)| !cubic || i % 3 == 1)
            .map(|(_, v)| v)
        {
            validate_weights(chunk, anim_index, channel_index)?;
        }
        Ok(Self {
            node,
            duration: *times.last().unwrap(),
            width,
            times,
            values,
            interpolation: sampler.interpolation(),
            anim_index,
            channel_index,
        })
    }
    pub fn bake(self, duration: u32, samples: &mut usize) -> ParseResult<MorphTrack> {
        let count = duration as usize + 1;
        *samples = samples.checked_add(count * self.width).ok_or_else(|| {
            Diagnostic::channel(
                "animation_sample_budget",
                self.anim_index,
                self.channel_index,
                "Morph sample overflow",
            )
        })?;
        if *samples > MAX_BAKED_SAMPLES {
            return Err(Diagnostic::channel(
                "animation_sample_budget",
                self.anim_index,
                self.channel_index,
                "Asset exceeds one million baked transform/weight samples",
            ));
        }
        let mut values = Vec::with_capacity(count);
        let mut cursor = 1usize;
        for tick in 0..=duration {
            let value =
                self.sample_monotonic((tick as f64 / SAMPLE_RATE as f64) as f32, &mut cursor);
            validate_weights(&value, self.anim_index, self.channel_index)?;
            values.push(value);
        }
        Ok(MorphTrack {
            node: self.node,
            samples: values,
        })
    }
    fn sample_monotonic(&self, time: f32, cursor: &mut usize) -> Vec<f32> {
        let cubic = self.interpolation == Interpolation::CubicSpline;
        let key = |index: usize, axis: usize| {
            self.values[(if cubic { index * 3 + 1 } else { index }) * self.width + axis]
        };
        let last = self.times.len() - 1;
        if time <= self.times[0] {
            return (0..self.width).map(|axis| key(0, axis)).collect();
        }
        if time >= self.times[last] {
            return (0..self.width).map(|axis| key(last, axis)).collect();
        }
        while *cursor < last && self.times[*cursor] <= time {
            *cursor += 1;
        }
        let right = *cursor;
        let left = right - 1;
        let dt = self.times[right] - self.times[left];
        let t = (time - self.times[left]) / dt;
        (0..self.width)
            .map(|axis| {
                let a = key(left, axis);
                let b = key(right, axis);
                match self.interpolation {
                    Interpolation::Step => a,
                    Interpolation::Linear => a + (b - a) * t,
                    Interpolation::CubicSpline => {
                        let t2 = t * t;
                        let t3 = t2 * t;
                        (2. * t3 - 3. * t2 + 1.) * a
                            + (t3 - 2. * t2 + t)
                                * dt
                                * self.values[(left * 3 + 2) * self.width + axis]
                            + (-2. * t3 + 3. * t2) * b
                            + (t3 - t2) * dt * self.values[(right * 3) * self.width + axis]
                    }
                }
            })
            .collect()
    }
}
fn validate_weights(weights: &[f32], anim: usize, chan: usize) -> ParseResult<()> {
    if weights.iter().any(|w| !w.is_finite() || w.abs() > 8.) {
        Err(Diagnostic::channel(
            "morph_animation_weights",
            anim,
            chan,
            "Baked and authored weights must lie in [-8,8]",
        ))
    } else {
        Ok(())
    }
}
