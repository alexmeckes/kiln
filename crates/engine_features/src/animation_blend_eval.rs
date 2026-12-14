//! Pure pose evaluation shared by playback and exact restore validation.
use super::*;
use glam::{Quat, Vec3};
type Pose = BTreeMap<String, Transform>;
pub(super) struct Evaluated {
    pub poses: Pose,
    pub weights: BTreeMap<String, BTreeMap<String, f32>>,
}
fn interpolate(a: &Pose, b: &Pose, amount: f32) -> Pose {
    a.iter()
        .map(|(name, pose)| (name.clone(), crate::rig::blend_pose(pose, &b[name], amount)))
        .collect()
}
/// Choose one representative for q and -q, including the ambiguous 180-degree
/// case. Scalar/libm glam math is shared by native and Wasm. Input validation has
/// already excluded nonfinite or degenerate quaternions.
fn canonical_rotation(rotation: Quat) -> Quat {
    let normalized = rotation.normalize();
    let first = [normalized.w, normalized.x, normalized.y, normalized.z]
        .into_iter()
        .find(|component| *component != 0.)
        .unwrap();
    if first < 0. { -normalized } else { normalized }
}
fn additive_pose(
    base: &Transform,
    overlay: &Transform,
    rest: &Transform,
    weight: f32,
) -> Transform {
    // Preserve the entire base exactly at zero weight; this also avoids changing
    // a valid near-unit base quaternion merely by normalizing an inactive layer.
    if weight == 0. {
        return base.clone();
    }
    let mut pose = base.clone();
    if overlay.translation != rest.translation {
        pose.translation = (Vec3::from_array(base.translation)
            + (Vec3::from_array(overlay.translation) - Vec3::from_array(rest.translation))
                * weight)
            .to_array();
    }
    if overlay.scale != rest.scale {
        let ratio = Vec3::from_array(overlay.scale) / Vec3::from_array(rest.scale);
        pose.scale = (Vec3::from_array(base.scale) * Vec3::ONE.lerp(ratio, weight)).to_array();
    }
    let rest_rotation = canonical_rotation(Quat::from_array(rest.rotation));
    let overlay_rotation = canonical_rotation(Quat::from_array(overlay.rotation));
    if overlay_rotation != rest_rotation {
        let delta = canonical_rotation(rest_rotation.conjugate() * overlay_rotation);
        let weighted_delta = if weight == 1. {
            delta
        } else {
            (Quat::IDENTITY * (1. - weight) + delta * weight).normalize()
        };
        // The delta is expressed in the joint's local rest frame. Applying it
        // after the base preserves noncommuting authored/base rotations.
        pose.rotation = (Quat::from_array(base.rotation).normalize() * weighted_delta)
            .normalize()
            .to_array();
    }
    pose
}
fn blend_selection(samples: &[BlendSample], value: f64) -> Result<(&str, &str, f32), String> {
    if value <= samples[0].position as f64 {
        return Ok((&samples[0].node, &samples[0].node, 0.));
    }
    let last = samples.last().unwrap();
    if value >= last.position as f64 {
        return Ok((&last.node, &last.node, 0.));
    }
    let pair = samples
        .windows(2)
        .find(|p| value < p[1].position as f64)
        .ok_or("No 1D blend interval")?;
    let t = ((value - pair[0].position as f64)
        / (pair[1].position as f64 - pair[0].position as f64)) as f32;
    Ok((&pair[0].node, &pair[1].node, t))
}
fn blend_2d_selection(
    parameters: &[String; 2],
    samples: &[BlendSample2d],
    triangles: &[[usize; 3]],
    values: &BTreeMap<String, f64>,
) -> Result<space::Selection, String> {
    let x = *values
        .get(&parameters[0])
        .ok_or("Missing sampled 2D blend parameter")?;
    let y = *values
        .get(&parameters[1])
        .ok_or("Missing sampled 2D blend parameter")?;
    Ok(space::select(samples, triangles, [x, y]))
}
/// Incremental normalized interpolation, ordered by authored sample index. This
/// tends to the same shortest-arc pair blend at a triangle edge; a hemisphere
/// sum referenced to a vanishing third sample can instead jump by 180 degrees.
fn blend_2d_pose(
    selection: &space::Selection,
    samples: &[BlendSample2d],
    poses: &BTreeMap<String, Pose>,
) -> Pose {
    let (first, mut total) = selection.contributors[0];
    let mut result = poses[&samples[first].node].clone();
    for (index, weight) in &selection.contributors[1..] {
        let next = total + weight;
        result = interpolate(&result, &poses[&samples[*index].node], weight / next);
        total = next;
    }
    result
}
fn blend_2d_displacement(
    selection: &space::Selection,
    samples: &[BlendSample2d],
    values: &BTreeMap<String, Vec3>,
) -> Vec3 {
    let (first, mut total) = selection.contributors[0];
    let mut result = values[&samples[first].node];
    for (index, weight) in &selection.contributors[1..] {
        let next = total + weight;
        result = result.lerp(values[&samples[*index].node], weight / next);
        total = next;
    }
    result
}
fn layer_weight(weight: &BlendWeight, parameters: &BTreeMap<String, f64>) -> Result<f32, String> {
    Ok(match weight {
        BlendWeight::Constant { value } => *value,
        BlendWeight::Parameter { parameter } => parameters
            .get(parameter)
            .ok_or("Missing sampled layer parameter")?
            .clamp(0., 1.) as f32,
    })
}

/// Evaluate per-leaf translation deltas with exactly the pose graph's selection,
/// mask and coefficient rules. Root-motion callers supply seam-aware clip deltas;
/// graph parameter changes therefore affect weights, never become displacement.
pub(super) fn evaluate_displacement(
    graph: &AnimationBlendGraph,
    parameters: &BTreeMap<String, f64>,
    joint: &str,
    leaves: &BTreeMap<String, [f32; 3]>,
) -> Result<[f32; 3], String> {
    fn node(
        id: &str,
        graph: &AnimationBlendGraph,
        parameters: &BTreeMap<String, f64>,
        joint: &str,
        leaves: &BTreeMap<String, [f32; 3]>,
        memo: &mut BTreeMap<String, Vec3>,
    ) -> Result<Vec3, String> {
        if let Some(value) = memo.get(id) {
            return Ok(*value);
        }
        let definition = &graph.nodes[id];
        for child in children(definition) {
            node(child, graph, parameters, joint, leaves, memo)?;
        }
        let value = match definition {
            BlendNode::Clip { .. } => {
                Vec3::from_array(*leaves.get(id).ok_or("Missing clip displacement")?)
            }
            BlendNode::Blend1d { parameter, samples } => {
                let (left, right, t) = blend_selection(
                    samples,
                    *parameters
                        .get(parameter)
                        .ok_or("Missing sampled blend parameter")?,
                )?;
                if left == right {
                    memo[left]
                } else {
                    memo[left].lerp(memo[right], t)
                }
            }
            BlendNode::Blend2d {
                parameters: names,
                samples,
                triangles,
            } => {
                let selection = blend_2d_selection(names, samples, triangles, parameters)?;
                blend_2d_displacement(&selection, samples, memo)
            }
            BlendNode::Layer {
                base,
                overlay,
                mask,
                weight,
                mode,
            } => {
                if mask.iter().any(|name| name == joint) {
                    let t = layer_weight(weight, parameters)?;
                    if t == 0. {
                        memo[base]
                    } else {
                        match mode {
                            BlendLayerMode::Override => {
                                if t == 1. {
                                    memo[overlay]
                                } else {
                                    memo[base].lerp(memo[overlay], t)
                                }
                            }
                            BlendLayerMode::Additive => memo[base] + memo[overlay] * t,
                        }
                    }
                } else {
                    memo[base]
                }
            }
        };
        if !value.is_finite() {
            return Err("Nonfinite blended root displacement".into());
        }
        memo.insert(id.into(), value);
        Ok(value)
    }
    node(
        &graph.root,
        graph,
        parameters,
        joint,
        leaves,
        &mut BTreeMap::new(),
    )
    .map(|value| value.to_array())
}
pub(super) fn evaluate(
    graph: &AnimationBlendGraph,
    rig: &Rig,
    joints: &crate::rig::RigJoints,
    state: &AnimationBlendState,
) -> Result<Evaluated, String> {
    // Every node is memoized. A shared leaf is sampled once, and its registered
    // clock is advanced separately exactly once, regardless of incoming edges.
    struct Evaluator<'a> {
        graph: &'a AnimationBlendGraph,
        rig: &'a Rig,
        joints: &'a crate::rig::RigJoints,
        state: &'a AnimationBlendState,
        poses: BTreeMap<String, Pose>,
        weights: BTreeMap<String, BTreeMap<String, f32>>,
    }
    impl Evaluator<'_> {
        fn node(&mut self, id: &str) -> Result<(), String> {
            if self.poses.contains_key(id) {
                return Ok(());
            }
            let node = &self.graph.nodes[id];
            for child in children(node) {
                self.node(child)?;
            }
            let pose = match node {
                BlendNode::Clip { clip } => crate::rig::sample_clip_poses_from_joints(
                    self.joints,
                    &self.rig.clips[clip],
                    self.state.clips[id].position_ticks,
                )?,
                BlendNode::Blend1d { parameter, samples } => {
                    let value = *self
                        .state
                        .sampled_parameters
                        .get(parameter)
                        .ok_or("Missing sampled blend parameter")?;
                    let (left, right, t) = blend_selection(samples, value)?;
                    let mut weights: BTreeMap<_, _> =
                        samples.iter().map(|s| (s.node.clone(), 0.)).collect();
                    let pose = if left == right {
                        weights.insert(left.into(), 1.);
                        self.poses[left].clone()
                    } else {
                        weights.insert(left.into(), 1. - t);
                        weights.insert(right.into(), t);
                        interpolate(&self.poses[left], &self.poses[right], t)
                    };
                    self.weights.insert(id.into(), weights);
                    pose
                }
                BlendNode::Blend2d {
                    parameters,
                    samples,
                    triangles,
                } => {
                    let selection = blend_2d_selection(
                        parameters,
                        samples,
                        triangles,
                        &self.state.sampled_parameters,
                    )?;
                    let mut weights: BTreeMap<_, _> = samples
                        .iter()
                        .map(|sample| (sample.node.clone(), 0.))
                        .collect();
                    for (index, weight) in &selection.contributors {
                        weights.insert(samples[*index].node.clone(), *weight);
                    }
                    let pose = blend_2d_pose(&selection, samples, &self.poses);
                    self.weights.insert(id.into(), weights);
                    pose
                }
                BlendNode::Layer {
                    base,
                    overlay,
                    mask,
                    weight,
                    mode,
                } => {
                    let t = layer_weight(weight, &self.state.sampled_parameters)?;
                    let mut pose = self.poses[base].clone();
                    for name in mask {
                        let a = pose.get_mut(name).ok_or("Layer mask names missing joint")?;
                        *a = match mode {
                            BlendLayerMode::Override => {
                                crate::rig::blend_pose(a, &self.poses[overlay][name], t)
                            }
                            BlendLayerMode::Additive => additive_pose(
                                a,
                                &self.poses[overlay][name],
                                &self.joints[name].1,
                                t,
                            ),
                        };
                    }
                    let base_weight = match mode {
                        BlendLayerMode::Override => 1. - t,
                        BlendLayerMode::Additive => 1.,
                    };
                    self.weights.insert(
                        id.into(),
                        BTreeMap::from([(base.clone(), base_weight), (overlay.clone(), t)]),
                    );
                    pose
                }
            };
            for transform in pose.values() {
                crate::rig::validate_pose(transform)?;
            }
            self.poses.insert(id.into(), pose);
            Ok(())
        }
    }
    let mut evaluator = Evaluator {
        graph,
        rig,
        joints,
        state,
        poses: BTreeMap::new(),
        weights: BTreeMap::new(),
    };
    evaluator.node(&graph.root)?;
    Ok(Evaluated {
        poses: evaluator.poses.remove(&graph.root).unwrap(),
        weights: evaluator.weights,
    })
}
