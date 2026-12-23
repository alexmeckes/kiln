//! Pure pose evaluation shared by playback and exact restore validation.
use super::*;
use crate::Rig;
use engine_core::{EngineWorld, Transform};
use glam::{Quat, Vec3};

type Pose = BTreeMap<String, Transform>;

pub(super) struct Evaluated {
    pub poses: Pose,
    pub weights: BTreeMap<String, BTreeMap<String, f32>>,
}

/// Reusable contiguous pose arena for zero-alloc intermediate DAG evaluation.
///
/// Storing evaluated node poses in a single flat `Vec<Transform>` eliminates per-node
/// `BTreeMap<String, Transform>` allocations, joint-name `String` clones, and `O(log J)`
/// name lookups during 1D, 2D triangle, override, and additive blending.
#[derive(Clone, Debug, Default)]
pub(super) struct BlendEvalScratch {
    pose_arena: Vec<Transform>,
    rest_poses: Vec<Transform>,
}

impl BlendEvalScratch {
    #[cfg(test)]
    pub(super) fn pose_arena_capacity(&self) -> usize {
        self.pose_arena.capacity()
    }
}

/// Blend two contiguous joint slices into `dst` without intermediate map allocations.
pub(super) fn interpolate_into(
    dst: &mut [Transform],
    a: &[Transform],
    b: &[Transform],
    amount: f32,
) {
    debug_assert_eq!(dst.len(), a.len());
    debug_assert_eq!(dst.len(), b.len());
    for ((out, from), to) in dst.iter_mut().zip(a.iter()).zip(b.iter()) {
        *out = crate::rig::blend_pose(from, to, amount);
    }
}

/// Blend `other` into `acc` in place over contiguous joint slices.
pub(super) fn interpolate_in_place(acc: &mut [Transform], other: &[Transform], amount: f32) {
    debug_assert_eq!(acc.len(), other.len());
    for (from, to) in acc.iter_mut().zip(other.iter()) {
        *from = crate::rig::blend_pose(from, to, amount);
    }
}

/// Choose one representative for q and -q, including the ambiguous 180-degree
/// case. Scalar/libm glam math is shared by native and Wasm. Input validation has
/// already excluded nonfinite or degenerate quaternions.
pub(super) fn canonical_rotation(rotation: Quat) -> Quat {
    let normalized = rotation.normalize();
    let first = [normalized.w, normalized.x, normalized.y, normalized.z]
        .into_iter()
        .find(|component| *component != 0.)
        .unwrap();
    if first < 0. { -normalized } else { normalized }
}

pub(super) fn additive_pose(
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

/// Apply an additive layer in place on the selected joint indices of a contiguous pose slice.
#[cfg(test)]
pub(super) fn additive_into(
    dst: &mut [Transform],
    overlay: &[Transform],
    rest: &[Transform],
    mask_indices: &[usize],
    weight: f32,
) {
    for &idx in mask_indices {
        dst[idx] = additive_pose(&dst[idx], &overlay[idx], &rest[idx], weight);
    }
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

fn blend_2d_displacement(
    selection: &space::Selection,
    samples: &[BlendSample2d],
    memo: &[(&str, Vec3)],
) -> Vec3 {
    let contributors = selection.as_slice();
    let (first, mut total) = contributors[0];
    let lookup = |name: &str| {
        memo.iter()
            .find_map(|&(k, v)| (k == name).then_some(v))
            .unwrap()
    };
    let mut result = lookup(samples[first].node.as_str());
    for &(index, weight) in &contributors[1..] {
        let next = total + weight;
        result = result.lerp(lookup(samples[index].node.as_str()), weight / next);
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
    fn node<'a>(
        id: &'a str,
        graph: &'a AnimationBlendGraph,
        parameters: &BTreeMap<String, f64>,
        joint: &str,
        leaves: &BTreeMap<String, [f32; 3]>,
        memo: &mut [(&'a str, Vec3); MAX_NODES],
        memo_len: &mut usize,
    ) -> Result<Vec3, String> {
        for &(k, v) in &memo[..*memo_len] {
            if k == id {
                return Ok(v);
            }
        }
        let definition = &graph.nodes[id];
        match definition {
            BlendNode::Clip { .. } => {}
            BlendNode::Blend1d { samples, .. } => {
                for sample in samples {
                    node(
                        sample.node.as_str(),
                        graph,
                        parameters,
                        joint,
                        leaves,
                        memo,
                        memo_len,
                    )?;
                }
            }
            BlendNode::Blend2d { samples, .. } => {
                for sample in samples {
                    node(
                        sample.node.as_str(),
                        graph,
                        parameters,
                        joint,
                        leaves,
                        memo,
                        memo_len,
                    )?;
                }
            }
            BlendNode::Layer { base, overlay, .. } => {
                node(
                    base.as_str(),
                    graph,
                    parameters,
                    joint,
                    leaves,
                    memo,
                    memo_len,
                )?;
                node(
                    overlay.as_str(),
                    graph,
                    parameters,
                    joint,
                    leaves,
                    memo,
                    memo_len,
                )?;
            }
        }
        let lookup = |slice: &[(&str, Vec3)], target: &str| {
            slice
                .iter()
                .find_map(|&(k, v)| (k == target).then_some(v))
                .unwrap()
        };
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
                    lookup(&memo[..*memo_len], left)
                } else {
                    lookup(&memo[..*memo_len], left).lerp(lookup(&memo[..*memo_len], right), t)
                }
            }
            BlendNode::Blend2d {
                parameters: names,
                samples,
                triangles,
            } => {
                let selection = blend_2d_selection(names, samples, triangles, parameters)?;
                blend_2d_displacement(&selection, samples, &memo[..*memo_len])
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
                        lookup(&memo[..*memo_len], base.as_str())
                    } else {
                        match mode {
                            BlendLayerMode::Override => {
                                if t == 1. {
                                    lookup(&memo[..*memo_len], overlay.as_str())
                                } else {
                                    lookup(&memo[..*memo_len], base.as_str())
                                        .lerp(lookup(&memo[..*memo_len], overlay.as_str()), t)
                                }
                            }
                            BlendLayerMode::Additive => {
                                lookup(&memo[..*memo_len], base.as_str())
                                    + lookup(&memo[..*memo_len], overlay.as_str()) * t
                            }
                        }
                    }
                } else {
                    lookup(&memo[..*memo_len], base.as_str())
                }
            }
        };
        if !value.is_finite() {
            return Err("Nonfinite blended root displacement".into());
        }
        memo[*memo_len] = (id, value);
        *memo_len += 1;
        Ok(value)
    }
    let mut memo = [("", Vec3::ZERO); MAX_NODES];
    let mut memo_len = 0usize;
    node(
        &graph.root,
        graph,
        parameters,
        joint,
        leaves,
        &mut memo,
        &mut memo_len,
    )
    .map(|value| value.to_array())
}

/// Zero-alloc, `Send` flat weight buffer written during steady-state (and parallel) blend
/// evaluation, then flushed in-place into `AnimationBlendState::weights`.
#[derive(Clone, Debug, Default)]
pub(super) struct CompactBlendWeights {
    /// `(graph_node_index, entries_start, entries_len)`
    pub nodes: Vec<(u16, u16, u8)>,
    pub entries: Vec<f32>,
}

impl CompactBlendWeights {
    pub(super) fn clear(&mut self) {
        self.nodes.clear();
        self.entries.clear();
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        if self.nodes.len() > MAX_NODES {
            return Err("Invalid bounded animation blend observation state".into());
        }
        for &(_, start, len) in &self.nodes {
            if usize::from(len) > 16 {
                return Err("Invalid bounded animation blend observation state".into());
            }
            let slice = &self.entries[usize::from(start)..usize::from(start) + usize::from(len)];
            if slice
                .iter()
                .any(|w| !w.is_finite() || !(0. ..=1.).contains(w))
            {
                return Err("Invalid bounded animation blend observation state".into());
            }
        }
        Ok(())
    }

    /// Apply computed weights into `dst`, updating existing `BTreeMap` slots in-place when
    /// keys match (zero allocations in steady state) and rebuilding only on first tick / edit.
    pub(super) fn write_into(
        &self,
        graph: &AnimationBlendGraph,
        dst: &mut BTreeMap<String, BTreeMap<String, f32>>,
    ) {
        // Fast path: check if every evaluated node and child key already exists in `dst`.
        if dst.len() == self.nodes.len() {
            let mut graph_nodes = [("", None::<&BlendNode>); MAX_NODES];
            for (graph_len, (k, v)) in graph.nodes.iter().enumerate() {
                graph_nodes[graph_len] = (k.as_str(), Some(v));
            }
            let mut all_matched = true;
            for &(node_idx, start, len) in &self.nodes {
                let (node_name, node_def) = graph_nodes[usize::from(node_idx)];
                let Some(child_map) = dst.get_mut(node_name) else {
                    all_matched = false;
                    break;
                };
                let slice =
                    &self.entries[usize::from(start)..usize::from(start) + usize::from(len)];
                match node_def.unwrap() {
                    BlendNode::Blend1d { samples, .. } => {
                        if child_map.len() != samples.len() {
                            all_matched = false;
                            break;
                        }
                        for (sample, &w) in samples.iter().zip(slice.iter()) {
                            if let Some(slot) = child_map.get_mut(&sample.node) {
                                *slot = w;
                            } else {
                                all_matched = false;
                                break;
                            }
                        }
                    }
                    BlendNode::Blend2d { samples, .. } => {
                        if child_map.len() != samples.len() {
                            all_matched = false;
                            break;
                        }
                        for (sample, &w) in samples.iter().zip(slice.iter()) {
                            if let Some(slot) = child_map.get_mut(&sample.node) {
                                *slot = w;
                            } else {
                                all_matched = false;
                                break;
                            }
                        }
                    }
                    BlendNode::Layer { base, overlay, .. } => {
                        if child_map.len() != 2 {
                            all_matched = false;
                            break;
                        }
                        if let Some(slot) = child_map.get_mut(base) {
                            *slot = slice[0];
                        } else {
                            all_matched = false;
                            break;
                        }
                        if let Some(slot) = child_map.get_mut(overlay) {
                            *slot = slice[1];
                        } else {
                            all_matched = false;
                            break;
                        }
                    }
                    BlendNode::Clip { .. } => unreachable!(),
                }
                if !all_matched {
                    break;
                }
            }
            if all_matched {
                return;
            }
        }

        // Cold path (first tick or graph edited): rebuild canonical BTreeMap.
        dst.clear();
        let mut graph_nodes = [("", None::<&BlendNode>); MAX_NODES];
        for (i, (k, v)) in graph.nodes.iter().enumerate() {
            graph_nodes[i] = (k.as_str(), Some(v));
        }
        for &(node_idx, start, len) in &self.nodes {
            let (node_name, node_def) = graph_nodes[usize::from(node_idx)];
            let slice = &self.entries[usize::from(start)..usize::from(start) + usize::from(len)];
            let mut child_map = BTreeMap::new();
            match node_def.unwrap() {
                BlendNode::Blend1d { samples, .. } => {
                    for (sample, &w) in samples.iter().zip(slice.iter()) {
                        child_map.insert(sample.node.clone(), w);
                    }
                }
                BlendNode::Blend2d { samples, .. } => {
                    for (sample, &w) in samples.iter().zip(slice.iter()) {
                        child_map.insert(sample.node.clone(), w);
                    }
                }
                BlendNode::Layer { base, overlay, .. } => {
                    child_map.insert(base.clone(), slice[0]);
                    child_map.insert(overlay.clone(), slice[1]);
                }
                BlendNode::Clip { .. } => unreachable!(),
            }
            dst.insert(node_name.to_owned(), child_map);
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct DenseEvalInput<'a> {
    pub(super) bindings_valid: bool,
    pub(super) leaf_ticks: &'a [(&'a str, u32)],
    pub(super) sampled_params: &'a [(&'a str, f64)],
}

pub(super) struct DenseEvalOutput<'a> {
    pub(super) dst_poses: &'a mut Vec<Transform>,
    pub(super) dst_weights: &'a mut CompactBlendWeights,
    pub(super) scratch: &'a mut BlendEvalScratch,
}

/// Evaluate a blend graph directly against a cached `DenseJoint` slice + pre-resolved
/// `DenseClipBinding`s into reused `dst_poses` and `dst_weights` buffers with zero heap
/// allocations in steady state.
pub(super) fn evaluate_dense_with_scratch(
    graph: &AnimationBlendGraph,
    rig: &Rig,
    dense: crate::rig::DenseRigView<'_>,
    input: DenseEvalInput<'_>,
    output: DenseEvalOutput<'_>,
) -> Result<(), String> {
    let crate::rig::DenseRigView {
        joints,
        rest_poses,
        clip_bindings,
    } = dense;
    let DenseEvalInput {
        bindings_valid,
        leaf_ticks,
        sampled_params,
    } = input;
    let DenseEvalOutput {
        dst_poses,
        dst_weights,
        scratch,
    } = output;
    let joint_count = joints.len();
    scratch.pose_arena.clear();
    scratch.pose_arena.reserve(graph.nodes.len() * joint_count);
    dst_weights.clear();

    // Flatten graph nodes onto stack once (MAX_NODES = 64) in canonical sorted order.
    let mut graph_nodes = [("", None::<&BlendNode>); MAX_NODES];
    let mut node_count = 0usize;
    for (k, v) in &graph.nodes {
        graph_nodes[node_count] = (k.as_str(), Some(v));
        node_count += 1;
    }

    struct Evaluator<'a, 's> {
        graph_nodes: &'a [(&'a str, Option<&'a BlendNode>)],
        rig: &'a Rig,
        joints: &'a [crate::rig::DenseJoint],
        rest_poses: &'a [Transform],
        clip_bindings: &'a [crate::rig::DenseClipBinding],
        bindings_valid: bool,
        leaf_ticks: &'a [(&'a str, u32)],
        sampled_params: &'a [(&'a str, f64)],
        joint_count: usize,
        scratch: &'s mut BlendEvalScratch,
        slots: [(&'a str, usize); MAX_NODES],
        slot_count: usize,
        weights: &'s mut CompactBlendWeights,
    }

    #[inline]
    fn slot_of(slots: &[(&str, usize)], id: &str) -> Option<usize> {
        slots
            .iter()
            .find_map(|&(node_id, slot)| (node_id == id).then_some(slot))
    }

    #[inline]
    fn param_of(params: &[(&str, f64)], name: &str) -> Option<f64> {
        params
            .binary_search_by(|&(k, _)| k.cmp(name))
            .ok()
            .map(|idx| params[idx].1)
    }

    #[inline]
    fn leaf_tick_of(leaves: &[(&str, u32)], id: &str) -> Option<u32> {
        leaves
            .binary_search_by(|&(k, _)| k.cmp(id))
            .ok()
            .map(|idx| leaves[idx].1)
    }

    impl<'a> Evaluator<'a, '_> {
        fn node(&mut self, id: &'a str) -> Result<usize, String> {
            if let Some(slot) = slot_of(&self.slots[..self.slot_count], id) {
                return Ok(slot);
            }
            let node_idx = self
                .graph_nodes
                .binary_search_by(|&(k, _)| k.cmp(id))
                .map_err(|_| "Blend graph references a missing node")?;
            let node = self.graph_nodes[node_idx].1.unwrap();
            match node {
                BlendNode::Clip { .. } => {}
                BlendNode::Blend1d { samples, .. } => {
                    for sample in samples {
                        self.node(sample.node.as_str())?;
                    }
                }
                BlendNode::Blend2d { samples, .. } => {
                    for sample in samples {
                        self.node(sample.node.as_str())?;
                    }
                }
                BlendNode::Layer { base, overlay, .. } => {
                    self.node(base.as_str())?;
                    self.node(overlay.as_str())?;
                }
            }

            let slot = self.slot_count;
            let j = self.joint_count;
            let slot_start = slot * j;
            self.scratch
                .pose_arena
                .resize(slot_start + j, Transform::default());
            let (evaluated, dst) = self.scratch.pose_arena.split_at_mut(slot_start);
            let rest = self.rest_poses;
            let slots = &self.slots[..self.slot_count];

            match node {
                BlendNode::Clip { clip } => {
                    dst.clone_from_slice(rest);
                    let tick = leaf_tick_of(self.leaf_ticks, id)
                        .ok_or("Blend state missing a leaf clock")?;
                    let rig_clip = &self.rig.clips[clip];
                    if self.bindings_valid
                        && let Ok(b_idx) = self
                            .clip_bindings
                            .binary_search_by(|b| b.name.as_ref().cmp(clip.as_str()))
                        && self.clip_bindings[b_idx].tracks.len() == rig_clip.tracks.len()
                    {
                        crate::rig::apply_clip_tracks_bound(
                            &self.clip_bindings[b_idx].tracks,
                            dst,
                            rig_clip,
                            tick,
                        )?;
                    } else {
                        crate::rig::apply_clip_tracks_into_slice_dense(
                            self.joints,
                            dst,
                            rig_clip,
                            tick,
                        )?;
                    }
                }
                BlendNode::Blend1d { parameter, samples } => {
                    let value = param_of(self.sampled_params, parameter.as_str())
                        .ok_or("Missing sampled blend parameter")?;
                    let (left, right, t) = blend_selection(samples, value)?;
                    let w_start = self.weights.entries.len() as u16;
                    let left_slot = slot_of(slots, left).unwrap();
                    let left_slice = &evaluated[left_slot * j..(left_slot + 1) * j];
                    if left == right {
                        for s in samples {
                            self.weights
                                .entries
                                .push(if s.node == left { 1.0 } else { 0.0 });
                        }
                        dst.clone_from_slice(left_slice);
                    } else {
                        for s in samples {
                            let w = if s.node == left {
                                1. - t
                            } else if s.node == right {
                                t
                            } else {
                                0.0
                            };
                            self.weights.entries.push(w);
                        }
                        let right_slot = slot_of(slots, right).unwrap();
                        let right_slice = &evaluated[right_slot * j..(right_slot + 1) * j];
                        interpolate_into(dst, left_slice, right_slice, t);
                    }
                    self.weights
                        .nodes
                        .push((node_idx as u16, w_start, samples.len() as u8));
                }
                BlendNode::Blend2d {
                    parameters,
                    samples,
                    triangles,
                } => {
                    let x = param_of(self.sampled_params, parameters[0].as_str())
                        .ok_or("Missing sampled 2D blend parameter")?;
                    let y = param_of(self.sampled_params, parameters[1].as_str())
                        .ok_or("Missing sampled 2D blend parameter")?;
                    let selection = space::select(samples, triangles, [x, y]);
                    let contributors = selection.as_slice();
                    let w_start = self.weights.entries.len() as u16;
                    for (idx, _) in samples.iter().enumerate() {
                        let w = contributors
                            .iter()
                            .find_map(|&(c_idx, cw)| (c_idx == idx).then_some(cw))
                            .unwrap_or(0.0);
                        self.weights.entries.push(w);
                    }
                    self.weights
                        .nodes
                        .push((node_idx as u16, w_start, samples.len() as u8));
                    let (first, mut total) = contributors[0];
                    let first_slot = slot_of(slots, &samples[first].node).unwrap();
                    dst.clone_from_slice(&evaluated[first_slot * j..(first_slot + 1) * j]);
                    for &(index, weight) in &contributors[1..] {
                        let next = total + weight;
                        let other_slot = slot_of(slots, &samples[index].node).unwrap();
                        let other_slice = &evaluated[other_slot * j..(other_slot + 1) * j];
                        interpolate_in_place(dst, other_slice, weight / next);
                        total = next;
                    }
                }
                BlendNode::Layer {
                    base,
                    overlay,
                    mask,
                    weight,
                    mode,
                } => {
                    let t = match weight {
                        BlendWeight::Constant { value } => *value,
                        BlendWeight::Parameter { parameter } => {
                            param_of(self.sampled_params, parameter.as_str())
                                .ok_or("Missing sampled layer parameter")?
                                .clamp(0., 1.) as f32
                        }
                    };
                    let base_slot = slot_of(slots, base).unwrap();
                    let overlay_slot = slot_of(slots, overlay).unwrap();
                    let base_slice = &evaluated[base_slot * j..(base_slot + 1) * j];
                    let overlay_slice = &evaluated[overlay_slot * j..(overlay_slot + 1) * j];
                    dst.clone_from_slice(base_slice);
                    for name in mask {
                        let idx = self
                            .joints
                            .binary_search_by(|j| j.name.as_ref().cmp(name.as_str()))
                            .map_err(|_| "Layer mask names missing joint")?;
                        dst[idx] = match mode {
                            BlendLayerMode::Override => {
                                crate::rig::blend_pose(&dst[idx], &overlay_slice[idx], t)
                            }
                            BlendLayerMode::Additive => {
                                additive_pose(&dst[idx], &overlay_slice[idx], &rest[idx], t)
                            }
                        };
                    }
                    let base_weight = match mode {
                        BlendLayerMode::Override => 1. - t,
                        BlendLayerMode::Additive => 1.,
                    };
                    let w_start = self.weights.entries.len() as u16;
                    self.weights.entries.push(base_weight);
                    self.weights.entries.push(t);
                    self.weights.nodes.push((node_idx as u16, w_start, 2));
                }
            }

            for transform in dst.iter() {
                crate::rig::validate_pose(transform)?;
            }
            self.slots[self.slot_count] = (id, slot);
            self.slot_count += 1;
            Ok(slot)
        }
    }

    let mut evaluator = Evaluator {
        graph_nodes: &graph_nodes[..node_count],
        rig,
        joints,
        rest_poses,
        clip_bindings,
        bindings_valid,
        leaf_ticks,
        sampled_params,
        joint_count,
        scratch,
        slots: [("", 0); MAX_NODES],
        slot_count: 0,
        weights: dst_weights,
    };
    let root_slot = evaluator.node(&graph.root)?;
    let root_slice =
        &evaluator.scratch.pose_arena[root_slot * joint_count..(root_slot + 1) * joint_count];
    dst_poses.clear();
    dst_poses.extend_from_slice(root_slice);
    Ok(())
}

/// Validate a live blend graph against its saved `state.weights` and world `Transform`s
/// directly in `scratch.pose_arena`, eliminating `BTreeMap` allocations for both poses and weights.
pub(super) fn validate_dense_with_scratch(
    world: &EngineWorld,
    id: &str,
    graph: &AnimationBlendGraph,
    rig: &Rig,
    dense: crate::rig::DenseRigView<'_>,
    state: &AnimationBlendState,
    scratch: &mut BlendEvalScratch,
) -> Result<(), String> {
    let crate::rig::DenseRigView {
        joints,
        rest_poses,
        clip_bindings,
    } = dense;
    let joint_count = joints.len();
    let bindings_valid = clip_bindings.len() == rig.clips.len();
    scratch.pose_arena.clear();
    scratch.pose_arena.reserve(graph.nodes.len() * joint_count);

    struct Validator<'a, 's> {
        graph: &'a AnimationBlendGraph,
        rig: &'a Rig,
        joints: &'a [crate::rig::DenseJoint],
        rest_poses: &'a [Transform],
        clip_bindings: &'a [crate::rig::DenseClipBinding],
        bindings_valid: bool,
        joint_count: usize,
        state: &'a AnimationBlendState,
        scratch: &'s mut BlendEvalScratch,
        slots: [(&'a str, usize); MAX_NODES],
        slot_count: usize,
        weight_nodes_checked: usize,
    }

    #[inline]
    fn slot_of(slots: &[(&str, usize)], id: &str) -> Option<usize> {
        slots
            .iter()
            .find_map(|&(node_id, slot)| (node_id == id).then_some(slot))
    }

    impl<'a> Validator<'a, '_> {
        fn node(&mut self, id: &'a str) -> Result<usize, String> {
            if let Some(slot) = slot_of(&self.slots[..self.slot_count], id) {
                return Ok(slot);
            }
            let node = &self.graph.nodes[id];
            match node {
                BlendNode::Clip { .. } => {}
                BlendNode::Blend1d { samples, .. } => {
                    for sample in samples {
                        self.node(sample.node.as_str())?;
                    }
                }
                BlendNode::Blend2d { samples, .. } => {
                    for sample in samples {
                        self.node(sample.node.as_str())?;
                    }
                }
                BlendNode::Layer { base, overlay, .. } => {
                    self.node(base.as_str())?;
                    self.node(overlay.as_str())?;
                }
            }

            let slot = self.slot_count;
            let j = self.joint_count;
            let slot_start = slot * j;
            self.scratch
                .pose_arena
                .resize(slot_start + j, Transform::default());
            let (evaluated, dst) = self.scratch.pose_arena.split_at_mut(slot_start);
            let rest = self.rest_poses;
            let slots = &self.slots[..self.slot_count];

            match node {
                BlendNode::Clip { clip } => {
                    dst.clone_from_slice(rest);
                    let rig_clip = &self.rig.clips[clip];
                    let tick = self.state.clips[id].position_ticks;
                    if self.bindings_valid
                        && let Ok(b_idx) = self
                            .clip_bindings
                            .binary_search_by(|b| b.name.as_ref().cmp(clip.as_str()))
                        && self.clip_bindings[b_idx].tracks.len() == rig_clip.tracks.len()
                    {
                        crate::rig::apply_clip_tracks_bound(
                            &self.clip_bindings[b_idx].tracks,
                            dst,
                            rig_clip,
                            tick,
                        )?;
                    } else {
                        crate::rig::apply_clip_tracks_into_slice_dense(
                            self.joints,
                            dst,
                            rig_clip,
                            tick,
                        )?;
                    }
                }
                BlendNode::Blend1d { parameter, samples } => {
                    let value = *self
                        .state
                        .sampled_parameters
                        .get(parameter)
                        .ok_or("Missing sampled blend parameter")?;
                    let (left, right, t) = blend_selection(samples, value)?;
                    let saved = self
                        .state
                        .weights
                        .get(id)
                        .ok_or("Blend reported weights disagree with sampled parameters")?;
                    if saved.len() != samples.len() {
                        return Err(
                            "Blend reported weights disagree with sampled parameters".into()
                        );
                    }
                    let left_slot = slot_of(slots, left).unwrap();
                    let left_slice = &evaluated[left_slot * j..(left_slot + 1) * j];
                    if left == right {
                        for s in samples {
                            let expected = if s.node == left { 1.0 } else { 0.0 };
                            if saved.get(&s.node) != Some(&expected) {
                                return Err(
                                    "Blend reported weights disagree with sampled parameters"
                                        .into(),
                                );
                            }
                        }
                        dst.clone_from_slice(left_slice);
                    } else {
                        for s in samples {
                            let expected = if s.node == left {
                                1. - t
                            } else if s.node == right {
                                t
                            } else {
                                0.0
                            };
                            if saved.get(&s.node) != Some(&expected) {
                                return Err(
                                    "Blend reported weights disagree with sampled parameters"
                                        .into(),
                                );
                            }
                        }
                        let right_slot = slot_of(slots, right).unwrap();
                        let right_slice = &evaluated[right_slot * j..(right_slot + 1) * j];
                        interpolate_into(dst, left_slice, right_slice, t);
                    }
                    self.weight_nodes_checked += 1;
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
                    let contributors = selection.as_slice();
                    let saved = self
                        .state
                        .weights
                        .get(id)
                        .ok_or("Blend reported weights disagree with sampled parameters")?;
                    if saved.len() != samples.len() {
                        return Err(
                            "Blend reported weights disagree with sampled parameters".into()
                        );
                    }
                    for (idx, sample) in samples.iter().enumerate() {
                        let expected = contributors
                            .iter()
                            .find_map(|&(c_idx, w)| (c_idx == idx).then_some(w))
                            .unwrap_or(0.0);
                        if saved.get(&sample.node) != Some(&expected) {
                            return Err(
                                "Blend reported weights disagree with sampled parameters".into()
                            );
                        }
                    }
                    self.weight_nodes_checked += 1;
                    let (first, mut total) = contributors[0];
                    let first_slot = slot_of(slots, &samples[first].node).unwrap();
                    dst.clone_from_slice(&evaluated[first_slot * j..(first_slot + 1) * j]);
                    for &(index, weight) in &contributors[1..] {
                        let next = total + weight;
                        let other_slot = slot_of(slots, &samples[index].node).unwrap();
                        let other_slice = &evaluated[other_slot * j..(other_slot + 1) * j];
                        interpolate_in_place(dst, other_slice, weight / next);
                        total = next;
                    }
                }
                BlendNode::Layer {
                    base,
                    overlay,
                    mask,
                    weight,
                    mode,
                } => {
                    let t = layer_weight(weight, &self.state.sampled_parameters)?;
                    let base_slot = slot_of(slots, base).unwrap();
                    let overlay_slot = slot_of(slots, overlay).unwrap();
                    let base_slice = &evaluated[base_slot * j..(base_slot + 1) * j];
                    let overlay_slice = &evaluated[overlay_slot * j..(overlay_slot + 1) * j];
                    dst.clone_from_slice(base_slice);
                    for name in mask {
                        let idx = self
                            .joints
                            .binary_search_by(|j| j.name.as_ref().cmp(name.as_str()))
                            .map_err(|_| "Layer mask names missing joint")?;
                        dst[idx] = match mode {
                            BlendLayerMode::Override => {
                                crate::rig::blend_pose(&dst[idx], &overlay_slice[idx], t)
                            }
                            BlendLayerMode::Additive => {
                                additive_pose(&dst[idx], &overlay_slice[idx], &rest[idx], t)
                            }
                        };
                    }
                    let base_weight = match mode {
                        BlendLayerMode::Override => 1. - t,
                        BlendLayerMode::Additive => 1.,
                    };
                    let saved = self
                        .state
                        .weights
                        .get(id)
                        .ok_or("Blend reported weights disagree with sampled parameters")?;
                    if saved.len() != 2
                        || saved.get(base) != Some(&base_weight)
                        || saved.get(overlay) != Some(&t)
                    {
                        return Err(
                            "Blend reported weights disagree with sampled parameters".into()
                        );
                    }
                    self.weight_nodes_checked += 1;
                }
            }

            for transform in dst.iter() {
                crate::rig::validate_pose(transform)?;
            }
            self.slots[self.slot_count] = (id, slot);
            self.slot_count += 1;
            Ok(slot)
        }
    }

    let mut validator = Validator {
        graph,
        rig,
        joints,
        rest_poses,
        clip_bindings,
        bindings_valid,
        joint_count,
        state,
        scratch,
        slots: [("", 0); MAX_NODES],
        slot_count: 0,
        weight_nodes_checked: 0,
    };
    let root_slot = validator.node(&graph.root)?;
    if validator.weight_nodes_checked != state.weights.len() {
        return Err("Blend reported weights disagree with sampled parameters".into());
    }
    let root_start = root_slot * joint_count;
    let has_root_motion = world.get::<crate::RootMotion>(id).is_some();
    let has_ik = crate::ik::owns_rig(world, id);
    if !has_root_motion && !has_ik {
        let root_slice = &validator.scratch.pose_arena[root_start..root_start + joint_count];
        for (joint, pose) in joints.iter().zip(root_slice.iter()) {
            if world.get_by_handle::<Transform>(joint.handle) != Some(pose) {
                return Err(
                    "Blend joint pose disagrees with checkpointed clocks and sampled parameters"
                        .into(),
                );
            }
        }
        return Ok(());
    }
    if has_root_motion && !has_ik {
        let root_slice = &mut validator.scratch.pose_arena[root_start..root_start + joint_count];
        crate::root_motion::strip_pose_slice(world, id, joints, root_slice)?;
        for (joint, pose) in joints.iter().zip(root_slice.iter()) {
            if world.get_by_handle::<Transform>(joint.handle) != Some(pose) {
                return Err(
                    "Blend joint pose disagrees with checkpointed clocks and sampled parameters"
                        .into(),
                );
            }
        }
        return Ok(());
    }
    let root_slice = &validator.scratch.pose_arena[root_start..root_start + joint_count];
    let mut poses: BTreeMap<String, Transform> = joints
        .iter()
        .zip(root_slice.iter())
        .map(|(j, pose)| (j.name.to_string(), pose.clone()))
        .collect();
    crate::root_motion::strip_pose(world, id, &mut poses)?;
    crate::ik::validate_sample(world, id, &mut poses)?;
    for (joint, (_, pose)) in joints.iter().zip(poses) {
        if world.get_by_handle::<Transform>(joint.handle) != Some(&pose) {
            return Err(
                "Blend joint pose disagrees with checkpointed clocks and sampled parameters".into(),
            );
        }
    }
    Ok(())
}

pub(super) fn evaluate(
    graph: &AnimationBlendGraph,
    rig: &Rig,
    joints: &crate::rig::RigJoints,
    state: &AnimationBlendState,
) -> Result<Evaluated, String> {
    let mut scratch = BlendEvalScratch::default();
    evaluate_with_scratch(graph, rig, joints, state, &mut scratch)
}

pub(super) fn evaluate_with_scratch(
    graph: &AnimationBlendGraph,
    rig: &Rig,
    joints: &crate::rig::RigJoints,
    state: &AnimationBlendState,
    scratch: &mut BlendEvalScratch,
) -> Result<Evaluated, String> {
    // Every node is memoized. A shared leaf is sampled once, and its registered
    // clock is advanced separately exactly once, regardless of incoming edges.
    let joint_count = joints.len();
    let mut joint_names: Vec<&str> = Vec::with_capacity(joint_count);
    scratch.rest_poses.clear();
    scratch.rest_poses.reserve(joint_count);
    for (name, (_, rest)) in joints {
        joint_names.push(name.as_str());
        scratch.rest_poses.push(rest.clone());
    }
    scratch.pose_arena.clear();
    scratch.pose_arena.reserve(graph.nodes.len() * joint_count);

    struct Evaluator<'a, 's> {
        graph: &'a AnimationBlendGraph,
        rig: &'a Rig,
        joint_names: &'a [&'a str],
        joint_count: usize,
        state: &'a AnimationBlendState,
        scratch: &'s mut BlendEvalScratch,
        /// Evaluated node ID -> slot index in `scratch.pose_arena` (at most `MAX_NODES = 64`).
        slots: Vec<(&'a str, usize)>,
        weights: BTreeMap<String, BTreeMap<String, f32>>,
    }

    #[inline]
    fn slot_of(slots: &[(&str, usize)], id: &str) -> Option<usize> {
        slots
            .iter()
            .find_map(|&(node_id, slot)| (node_id == id).then_some(slot))
    }

    impl<'a> Evaluator<'a, '_> {
        fn node(&mut self, id: &'a str) -> Result<usize, String> {
            if let Some(slot) = slot_of(&self.slots, id) {
                return Ok(slot);
            }
            let node = &self.graph.nodes[id];
            match node {
                BlendNode::Clip { .. } => {}
                BlendNode::Blend1d { samples, .. } => {
                    for sample in samples {
                        self.node(sample.node.as_str())?;
                    }
                }
                BlendNode::Blend2d { samples, .. } => {
                    for sample in samples {
                        self.node(sample.node.as_str())?;
                    }
                }
                BlendNode::Layer { base, overlay, .. } => {
                    self.node(base.as_str())?;
                    self.node(overlay.as_str())?;
                }
            }

            let slot = self.slots.len();
            let j = self.joint_count;
            let slot_start = slot * j;
            self.scratch
                .pose_arena
                .resize(slot_start + j, Transform::default());
            let (evaluated, dst) = self.scratch.pose_arena.split_at_mut(slot_start);
            let rest = &self.scratch.rest_poses;
            let slots = &self.slots;

            match node {
                BlendNode::Clip { clip } => {
                    dst.clone_from_slice(rest);
                    crate::rig::apply_clip_tracks_into_slice(
                        self.joint_names,
                        dst,
                        &self.rig.clips[clip],
                        self.state.clips[id].position_ticks,
                    )?;
                }
                BlendNode::Blend1d { parameter, samples } => {
                    let value = *self
                        .state
                        .sampled_parameters
                        .get(parameter)
                        .ok_or("Missing sampled blend parameter")?;
                    let (left, right, t) = blend_selection(samples, value)?;
                    let mut weights: BTreeMap<_, _> =
                        samples.iter().map(|s| (s.node.clone(), 0.)).collect();
                    let left_slot = slot_of(slots, left).unwrap();
                    let left_slice = &evaluated[left_slot * j..(left_slot + 1) * j];
                    if left == right {
                        weights.insert(left.into(), 1.);
                        dst.clone_from_slice(left_slice);
                    } else {
                        weights.insert(left.into(), 1. - t);
                        weights.insert(right.into(), t);
                        let right_slot = slot_of(slots, right).unwrap();
                        let right_slice = &evaluated[right_slot * j..(right_slot + 1) * j];
                        interpolate_into(dst, left_slice, right_slice, t);
                    }
                    self.weights.insert(id.into(), weights);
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
                    let contributors = selection.as_slice();
                    let mut weights: BTreeMap<_, _> = samples
                        .iter()
                        .map(|sample| (sample.node.clone(), 0.))
                        .collect();
                    for &(index, weight) in contributors {
                        weights.insert(samples[index].node.clone(), weight);
                    }
                    // Incremental normalized interpolation ordered by authored sample index.
                    let (first, mut total) = contributors[0];
                    let first_slot = slot_of(slots, &samples[first].node).unwrap();
                    dst.clone_from_slice(&evaluated[first_slot * j..(first_slot + 1) * j]);
                    for &(index, weight) in &contributors[1..] {
                        let next = total + weight;
                        let other_slot = slot_of(slots, &samples[index].node).unwrap();
                        let other_slice = &evaluated[other_slot * j..(other_slot + 1) * j];
                        interpolate_in_place(dst, other_slice, weight / next);
                        total = next;
                    }
                    self.weights.insert(id.into(), weights);
                }
                BlendNode::Layer {
                    base,
                    overlay,
                    mask,
                    weight,
                    mode,
                } => {
                    let t = layer_weight(weight, &self.state.sampled_parameters)?;
                    let base_slot = slot_of(slots, base).unwrap();
                    let overlay_slot = slot_of(slots, overlay).unwrap();
                    let base_slice = &evaluated[base_slot * j..(base_slot + 1) * j];
                    let overlay_slice = &evaluated[overlay_slot * j..(overlay_slot + 1) * j];
                    dst.clone_from_slice(base_slice);
                    for name in mask {
                        let idx = self
                            .joint_names
                            .binary_search(&name.as_str())
                            .map_err(|_| "Layer mask names missing joint")?;
                        dst[idx] = match mode {
                            BlendLayerMode::Override => {
                                crate::rig::blend_pose(&dst[idx], &overlay_slice[idx], t)
                            }
                            BlendLayerMode::Additive => {
                                additive_pose(&dst[idx], &overlay_slice[idx], &rest[idx], t)
                            }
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
                }
            }

            for transform in dst.iter() {
                crate::rig::validate_pose(transform)?;
            }
            self.slots.push((id, slot));
            Ok(slot)
        }
    }

    let mut evaluator = Evaluator {
        graph,
        rig,
        joint_names: &joint_names,
        joint_count,
        state,
        scratch,
        slots: Vec::with_capacity(graph.nodes.len()),
        weights: BTreeMap::new(),
    };
    let root_slot = evaluator.node(&graph.root)?;
    let root_slice =
        &evaluator.scratch.pose_arena[root_slot * joint_count..(root_slot + 1) * joint_count];
    let poses = joint_names
        .iter()
        .zip(root_slice.iter())
        .map(|(&name, pose)| (name.to_owned(), pose.clone()))
        .collect();
    Ok(Evaluated {
        poses,
        weights: evaluator.weights,
    })
}
