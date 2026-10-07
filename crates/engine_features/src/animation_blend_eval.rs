//! Pure pose evaluation shared by playback and exact restore validation.
use super::*;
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
pub(super) fn evaluate(
    graph: &AnimationBlendGraph,
    rig: &Rig,
    rest: &Pose,
    state: &AnimationBlendState,
) -> Result<Evaluated, String> {
    // Every node is memoized. A shared leaf is sampled once, and its registered
    // clock is advanced separately exactly once, regardless of incoming edges.
    struct Evaluator<'a> {
        graph: &'a AnimationBlendGraph,
        rig: &'a Rig,
        rest: &'a Pose,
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
                BlendNode::Clip { clip } => crate::rig::sample_clip_poses(
                    self.rest,
                    &self.rig.clips[clip],
                    self.state.clips[id].position_ticks,
                )?,
                BlendNode::Blend1d { parameter, samples } => {
                    let value = *self
                        .state
                        .sampled_parameters
                        .get(parameter)
                        .ok_or("Missing sampled blend parameter")?;
                    let mut weights: BTreeMap<_, _> =
                        samples.iter().map(|s| (s.node.clone(), 0.)).collect();
                    let pose = if value <= samples[0].position as f64 {
                        weights.insert(samples[0].node.clone(), 1.);
                        self.poses[&samples[0].node].clone()
                    } else if value >= samples.last().unwrap().position as f64 {
                        let sample = samples.last().unwrap();
                        weights.insert(sample.node.clone(), 1.);
                        self.poses[&sample.node].clone()
                    } else {
                        let pair = samples
                            .windows(2)
                            .find(|p| value < p[1].position as f64)
                            .ok_or("No 1D blend interval")?;
                        let t = ((value - pair[0].position as f64)
                            / (pair[1].position as f64 - pair[0].position as f64))
                            as f32;
                        weights.insert(pair[0].node.clone(), 1. - t);
                        weights.insert(pair[1].node.clone(), t);
                        interpolate(&self.poses[&pair[0].node], &self.poses[&pair[1].node], t)
                    };
                    self.weights.insert(id.into(), weights);
                    pose
                }
                BlendNode::Layer {
                    base,
                    overlay,
                    mask,
                    weight,
                    ..
                } => {
                    let t = match weight {
                        BlendWeight::Constant { value } => *value,
                        BlendWeight::Parameter { parameter } => {
                            self.state
                                .sampled_parameters
                                .get(parameter)
                                .ok_or("Missing sampled layer parameter")?
                                .clamp(0., 1.) as f32
                        }
                    };
                    let mut pose = self.poses[base].clone();
                    for name in mask {
                        let a = pose.get_mut(name).ok_or("Layer mask names missing joint")?;
                        *a = crate::rig::blend_pose(a, &self.poses[overlay][name], t);
                    }
                    self.weights.insert(
                        id.into(),
                        BTreeMap::from([(base.clone(), 1. - t), (overlay.clone(), t)]),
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
        rest,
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
