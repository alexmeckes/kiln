//! Pure pose evaluation shared by playback and exact restore validation.
use super::*;
use crate::Rig;
use crate::rig::SoaPoseBuffer;
use engine_core::{EngineWorld, Transform};
use glam::{Quat, Vec3};

type Pose = BTreeMap<String, Transform>;

pub(super) struct Evaluated {
    pub poses: Pose,
    pub weights: BTreeMap<String, BTreeMap<String, f32>>,
}

/// Reusable contiguous Structure-of-Arrays (SoA) pose arena for zero-alloc intermediate
/// DAG evaluation.
///
/// Storing evaluated node poses in three parallel flat arrays (`Vec<Vec3>` T, `Vec<Quat>` R,
/// `Vec<Vec3>` S) eliminates per-node `BTreeMap<String, Transform>` allocations, joint-name
/// `String` clones, and AoS stride overhead during 1D, 2D triangle, override, and additive
/// blending.
#[derive(Clone, Debug, Default)]
pub(crate) struct BlendEvalScratch {
    translations: Vec<Vec3>,
    rotations: Vec<Quat>,
    scales: Vec<Vec3>,
    rest_t: Vec<Vec3>,
    rest_r: Vec<Quat>,
    rest_s: Vec<Vec3>,
}

impl BlendEvalScratch {
    #[cfg(test)]
    pub(super) fn pose_arena_capacity(&self) -> usize {
        self.translations.capacity()
    }

    #[inline]
    fn clear_arena(&mut self) {
        self.translations.clear();
        self.rotations.clear();
        self.scales.clear();
    }

    #[inline]
    fn reserve_arena(&mut self, slots_times_joints: usize) {
        self.translations.reserve(slots_times_joints);
        self.rotations.reserve(slots_times_joints);
        self.scales.reserve(slots_times_joints);
    }

    #[inline]
    fn resize_arena(&mut self, len: usize) {
        self.translations.resize(len, Vec3::ZERO);
        self.rotations.resize(len, Quat::IDENTITY);
        self.scales.resize(len, Vec3::ONE);
    }
}

/// Blend two contiguous joint slices into `dst` without intermediate map allocations.
#[cfg(test)]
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
#[cfg(test)]
pub(super) fn interpolate_in_place(acc: &mut [Transform], other: &[Transform], amount: f32) {
    debug_assert_eq!(acc.len(), other.len());
    for (from, to) in acc.iter_mut().zip(other.iter()) {
        *from = crate::rig::blend_pose(from, to, amount);
    }
}

/// Blend two contiguous SoA joint slices into `dst` with bit-identical math to `blend_pose`.
#[allow(clippy::too_many_arguments)]
#[inline]
fn interpolate_soa_into(
    dst_t: &mut [Vec3],
    dst_r: &mut [Quat],
    dst_s: &mut [Vec3],
    a_t: &[Vec3],
    a_r: &[Quat],
    a_s: &[Vec3],
    b_t: &[Vec3],
    b_r: &[Quat],
    b_s: &[Vec3],
    amount: f32,
) {
    if amount == 0.0 {
        dst_t.copy_from_slice(a_t);
        dst_r.copy_from_slice(a_r);
        dst_s.copy_from_slice(a_s);
        return;
    }
    if amount == 1.0 {
        dst_t.copy_from_slice(b_t);
        dst_r.copy_from_slice(b_r);
        dst_s.copy_from_slice(b_s);
        return;
    }
    for ((out, &from), &to) in dst_t.iter_mut().zip(a_t.iter()).zip(b_t.iter()) {
        *out = from.lerp(to, amount);
    }
    for ((out, &from), &to) in dst_r.iter_mut().zip(a_r.iter()).zip(b_r.iter()) {
        let mut b = to;
        if from.dot(b) < 0.0 {
            b = -b;
        }
        *out = (from + (b - from) * amount).normalize();
    }
    for ((out, &from), &to) in dst_s.iter_mut().zip(a_s.iter()).zip(b_s.iter()) {
        *out = from.lerp(to, amount);
    }
}

/// Blend `other` into `acc` in place over contiguous SoA joint slices.
#[inline]
fn interpolate_soa_in_place(
    acc_t: &mut [Vec3],
    acc_r: &mut [Quat],
    acc_s: &mut [Vec3],
    other_t: &[Vec3],
    other_r: &[Quat],
    other_s: &[Vec3],
    amount: f32,
) {
    if amount == 0.0 {
        return;
    }
    if amount == 1.0 {
        acc_t.copy_from_slice(other_t);
        acc_r.copy_from_slice(other_r);
        acc_s.copy_from_slice(other_s);
        return;
    }
    for (from, &to) in acc_t.iter_mut().zip(other_t.iter()) {
        *from = from.lerp(to, amount);
    }
    for (from, &to) in acc_r.iter_mut().zip(other_r.iter()) {
        let mut b = to;
        if from.dot(b) < 0.0 {
            b = -b;
        }
        *from = (*from + (b - *from) * amount).normalize();
    }
    for (from, &to) in acc_s.iter_mut().zip(other_s.iter()) {
        *from = from.lerp(to, amount);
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

#[inline]
fn blend_soa_single(
    from_t: Vec3,
    from_r: Quat,
    from_s: Vec3,
    to_t: Vec3,
    to_r: Quat,
    to_s: Vec3,
    amount: f32,
) -> (Vec3, Quat, Vec3) {
    if amount == 0.0 {
        return (from_t, from_r, from_s);
    }
    if amount == 1.0 {
        return (to_t, to_r, to_s);
    }
    let mut b = to_r;
    if from_r.dot(b) < 0.0 {
        b = -b;
    }
    (
        from_t.lerp(to_t, amount),
        (from_r + (b - from_r) * amount).normalize(),
        from_s.lerp(to_s, amount),
    )
}

#[allow(clippy::too_many_arguments)]
#[inline]
fn additive_soa_single(
    base_t: Vec3,
    base_r: Quat,
    base_s: Vec3,
    overlay_t: Vec3,
    overlay_r: Quat,
    overlay_s: Vec3,
    rest_t: Vec3,
    rest_r: Quat,
    rest_s: Vec3,
    weight: f32,
) -> (Vec3, Quat, Vec3) {
    if weight == 0.0 {
        return (base_t, base_r, base_s);
    }
    let out_t = if overlay_t != rest_t {
        base_t + (overlay_t - rest_t) * weight
    } else {
        base_t
    };
    let out_s = if overlay_s != rest_s {
        let ratio = overlay_s / rest_s;
        base_s * Vec3::ONE.lerp(ratio, weight)
    } else {
        base_s
    };
    let rest_rotation = canonical_rotation(rest_r);
    let overlay_rotation = canonical_rotation(overlay_r);
    let out_r = if overlay_rotation != rest_rotation {
        let delta = canonical_rotation(rest_rotation.conjugate() * overlay_rotation);
        let weighted_delta = if weight == 1.0 {
            delta
        } else {
            (Quat::IDENTITY * (1.0 - weight) + delta * weight).normalize()
        };
        (base_r.normalize() * weighted_delta).normalize()
    } else {
        base_r
    };
    (out_t, out_r, out_s)
}

#[cfg(test)]
pub(super) fn additive_pose(
    base: &Transform,
    overlay: &Transform,
    rest: &Transform,
    weight: f32,
) -> Transform {
    let (t, r, s) = additive_soa_single(
        Vec3::from_array(base.translation),
        Quat::from_array(base.rotation),
        Vec3::from_array(base.scale),
        Vec3::from_array(overlay.translation),
        Quat::from_array(overlay.rotation),
        Vec3::from_array(overlay.scale),
        Vec3::from_array(rest.translation),
        Quat::from_array(rest.rotation),
        Vec3::from_array(rest.scale),
        weight,
    );
    Transform {
        translation: t.to_array(),
        rotation: r.to_array(),
        scale: s.to_array(),
    }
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
pub(crate) struct CompactBlendWeights {
    /// `(graph_node_index, entries_start, entries_len)`
    pub nodes: Vec<(u16, u16, u8)>,
    pub entries: Vec<f32>,
}

impl CompactBlendWeights {
    pub(crate) fn clear(&mut self) {
        self.nodes.clear();
        self.entries.clear();
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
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

    /// Compare compact weights against a checkpointed `BTreeMap` without allocating.
    pub(crate) fn matches_map(
        &self,
        graph: &AnimationBlendGraph,
        saved: &BTreeMap<String, BTreeMap<String, f32>>,
    ) -> bool {
        if saved.len() != self.nodes.len() {
            return false;
        }
        let mut graph_nodes = [("", None::<&BlendNode>); MAX_NODES];
        for (i, (k, v)) in graph.nodes.iter().enumerate() {
            graph_nodes[i] = (k.as_str(), Some(v));
        }
        for &(node_idx, start, len) in &self.nodes {
            let (node_name, node_def) = graph_nodes[usize::from(node_idx)];
            let Some(child_map) = saved.get(node_name) else {
                return false;
            };
            let slice = &self.entries[usize::from(start)..usize::from(start) + usize::from(len)];
            match node_def.unwrap() {
                BlendNode::Blend1d { samples, .. } => {
                    if child_map.len() != samples.len() {
                        return false;
                    }
                    for (sample, &w) in samples.iter().zip(slice.iter()) {
                        if child_map.get(&sample.node) != Some(&w) {
                            return false;
                        }
                    }
                }
                BlendNode::Blend2d { samples, .. } => {
                    if child_map.len() != samples.len() {
                        return false;
                    }
                    for (sample, &w) in samples.iter().zip(slice.iter()) {
                        if child_map.get(&sample.node) != Some(&w) {
                            return false;
                        }
                    }
                }
                BlendNode::Layer { base, overlay, .. } => {
                    if child_map.len() != 2
                        || child_map.get(base) != Some(&slice[0])
                        || child_map.get(overlay) != Some(&slice[1])
                    {
                        return false;
                    }
                }
                BlendNode::Clip { .. } => unreachable!(),
            }
        }
        true
    }

    /// Apply computed weights into `dst`, updating existing `BTreeMap` slots in-place when
    /// keys match (zero allocations in steady state) and rebuilding only on first tick / edit.
    pub(crate) fn write_into(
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
pub(crate) struct DenseEvalInput<'a> {
    pub(crate) bindings_valid: bool,
    pub(crate) leaf_ticks: &'a [(&'a str, u32)],
    pub(crate) sampled_params: &'a [(&'a str, f64)],
}

pub(crate) struct DenseEvalOutput<'a> {
    pub(crate) dst_poses: &'a mut SoaPoseBuffer,
    pub(crate) dst_weights: &'a mut CompactBlendWeights,
    pub(crate) scratch: &'a mut BlendEvalScratch,
}

/// Evaluate a blend graph directly against a cached `DenseRigView` (compiled `SoaTrack`s +
/// pre-resolved `DenseClipBinding`s) into flat SoA `dst_poses` and `dst_weights` buffers with
/// zero heap allocations in steady state.
pub(crate) fn evaluate_dense_soa_with_scratch(
    graph: &AnimationBlendGraph,
    rig: &Rig,
    dense: crate::rig::DenseRigView<'_>,
    input: DenseEvalInput<'_>,
    output: DenseEvalOutput<'_>,
) -> Result<(), String> {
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
    let joint_count = dense.joints.len();
    scratch.clear_arena();
    scratch.reserve_arena(graph.nodes.len() * joint_count);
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
        dense: crate::rig::DenseRigView<'a>,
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
            self.scratch.resize_arena(slot_start + j);
            let (eval_t, dst_t) = self.scratch.translations.split_at_mut(slot_start);
            let (eval_r, dst_r) = self.scratch.rotations.split_at_mut(slot_start);
            let (eval_s, dst_s) = self.scratch.scales.split_at_mut(slot_start);
            let rest_t = self.dense.rest_translations;
            let rest_r = self.dense.rest_rotations;
            let rest_s = self.dense.rest_scales;
            let slots = &self.slots[..self.slot_count];

            match node {
                BlendNode::Clip { clip } => {
                    dst_t.copy_from_slice(rest_t);
                    dst_r.copy_from_slice(rest_r);
                    dst_s.copy_from_slice(rest_s);
                    let tick = leaf_tick_of(self.leaf_ticks, id)
                        .ok_or("Blend state missing a leaf clock")?;
                    let rig_clip = &self.rig.clips[clip];
                    if self.bindings_valid
                        && let Ok(b_idx) = self
                            .dense
                            .clip_bindings
                            .binary_search_by(|b| b.name.as_ref().cmp(clip.as_str()))
                        && self.dense.clip_bindings[b_idx].tracks.len() == rig_clip.tracks.len()
                    {
                        if let Some(compiled) = self.dense.compiled_clips
                            && let Some(soa_clip) = compiled.clips.get(b_idx)
                            && soa_clip.tracks.len() == rig_clip.tracks.len()
                        {
                            crate::rig::apply_clip_tracks_bound_soa(
                                &self.dense.clip_bindings[b_idx].tracks,
                                &soa_clip.tracks,
                                dst_t,
                                dst_r,
                                dst_s,
                                tick,
                            )?;
                        } else {
                            crate::rig::apply_clip_tracks_into_soa_dense(
                                self.dense.joints,
                                dst_t,
                                dst_r,
                                dst_s,
                                rig_clip,
                                tick,
                            )?;
                        }
                    } else {
                        crate::rig::apply_clip_tracks_into_soa_dense(
                            self.dense.joints,
                            dst_t,
                            dst_r,
                            dst_s,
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
                    let l0 = left_slot * j;
                    let l1 = l0 + j;
                    if left == right {
                        for s in samples {
                            self.weights
                                .entries
                                .push(if s.node == left { 1.0 } else { 0.0 });
                        }
                        dst_t.copy_from_slice(&eval_t[l0..l1]);
                        dst_r.copy_from_slice(&eval_r[l0..l1]);
                        dst_s.copy_from_slice(&eval_s[l0..l1]);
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
                        let r0 = right_slot * j;
                        let r1 = r0 + j;
                        interpolate_soa_into(
                            dst_t,
                            dst_r,
                            dst_s,
                            &eval_t[l0..l1],
                            &eval_r[l0..l1],
                            &eval_s[l0..l1],
                            &eval_t[r0..r1],
                            &eval_r[r0..r1],
                            &eval_s[r0..r1],
                            t,
                        );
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
                    let f0 = first_slot * j;
                    let f1 = f0 + j;
                    dst_t.copy_from_slice(&eval_t[f0..f1]);
                    dst_r.copy_from_slice(&eval_r[f0..f1]);
                    dst_s.copy_from_slice(&eval_s[f0..f1]);
                    for &(index, weight) in &contributors[1..] {
                        let next = total + weight;
                        let other_slot = slot_of(slots, &samples[index].node).unwrap();
                        let o0 = other_slot * j;
                        let o1 = o0 + j;
                        interpolate_soa_in_place(
                            dst_t,
                            dst_r,
                            dst_s,
                            &eval_t[o0..o1],
                            &eval_r[o0..o1],
                            &eval_s[o0..o1],
                            weight / next,
                        );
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
                    let b0 = base_slot * j;
                    let b1 = b0 + j;
                    let o0 = overlay_slot * j;
                    dst_t.copy_from_slice(&eval_t[b0..b1]);
                    dst_r.copy_from_slice(&eval_r[b0..b1]);
                    dst_s.copy_from_slice(&eval_s[b0..b1]);
                    for name in mask {
                        let idx = self
                            .dense
                            .joints
                            .binary_search_by(|j| j.name.as_ref().cmp(name.as_str()))
                            .map_err(|_| "Layer mask names missing joint")?;
                        let (nt, nr, ns) = match mode {
                            BlendLayerMode::Override => blend_soa_single(
                                dst_t[idx],
                                dst_r[idx],
                                dst_s[idx],
                                eval_t[o0 + idx],
                                eval_r[o0 + idx],
                                eval_s[o0 + idx],
                                t,
                            ),
                            BlendLayerMode::Additive => additive_soa_single(
                                dst_t[idx],
                                dst_r[idx],
                                dst_s[idx],
                                eval_t[o0 + idx],
                                eval_r[o0 + idx],
                                eval_s[o0 + idx],
                                rest_t[idx],
                                rest_r[idx],
                                rest_s[idx],
                                t,
                            ),
                        };
                        dst_t[idx] = nt;
                        dst_r[idx] = nr;
                        dst_s[idx] = ns;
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

            crate::rig::validate_soa_pose_slices(dst_t, dst_r, dst_s)?;
            self.slots[self.slot_count] = (id, slot);
            self.slot_count += 1;
            Ok(slot)
        }
    }

    let mut evaluator = Evaluator {
        graph_nodes: &graph_nodes[..node_count],
        rig,
        dense,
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
    let r0 = root_slot * joint_count;
    let r1 = r0 + joint_count;
    dst_poses.copy_from_soa_slices(
        &evaluator.scratch.translations[r0..r1],
        &evaluator.scratch.rotations[r0..r1],
        &evaluator.scratch.scales[r0..r1],
    );
    Ok(())
}

/// Validate a live blend graph against its saved `state.weights` and world `Transform`s
/// directly in the flat SoA `scratch` arena, eliminating `BTreeMap` allocations for both
/// poses and weights.
pub(super) fn validate_dense_with_scratch(
    world: &EngineWorld,
    id: &str,
    graph: &AnimationBlendGraph,
    rig: &Rig,
    dense: crate::rig::DenseRigView<'_>,
    state: &AnimationBlendState,
    scratch: &mut BlendEvalScratch,
) -> Result<(), String> {
    let bindings_valid = dense.all_clips_bound && dense.clips_stamp == rig.clips.stamp();
    let mut leaf_ticks = [("", 0u32); MAX_LEAVES];
    let mut leaf_len = 0usize;
    for (k, c) in &state.clips {
        leaf_ticks[leaf_len] = (k.as_str(), c.position_ticks);
        leaf_len += 1;
    }
    let mut sampled_params = [("", 0.0f64); 64];
    let mut param_len = 0usize;
    for (k, &v) in &state.sampled_parameters {
        if param_len >= sampled_params.len() {
            return Err("Blend graph references more than 64 distinct numeric parameters".into());
        }
        sampled_params[param_len] = (k.as_str(), v);
        param_len += 1;
    }
    let mut poses = SoaPoseBuffer::default();
    let mut weights = CompactBlendWeights::default();
    evaluate_dense_soa_with_scratch(
        graph,
        rig,
        dense,
        DenseEvalInput {
            bindings_valid,
            leaf_ticks: &leaf_ticks[..leaf_len],
            sampled_params: &sampled_params[..param_len],
        },
        DenseEvalOutput {
            dst_poses: &mut poses,
            dst_weights: &mut weights,
            scratch,
        },
    )?;
    if !weights.matches_map(graph, &state.weights) {
        return Err("Blend reported weights disagree with sampled parameters".into());
    }
    let has_root_motion = world.get::<crate::RootMotion>(id).is_some();
    let has_ik = crate::ik::owns_rig(world, id);
    if !has_root_motion && !has_ik {
        for (i, joint) in dense.joints.iter().enumerate() {
            let expected = poses.to_transform(i);
            if world.get_by_handle::<Transform>(joint.handle) != Some(&expected) {
                return Err(
                    "Blend joint pose disagrees with checkpointed clocks and sampled parameters"
                        .into(),
                );
            }
        }
        return Ok(());
    }
    if has_root_motion && !has_ik {
        crate::root_motion::strip_pose_soa(world, id, dense.joints, &mut poses)?;
        for (i, joint) in dense.joints.iter().enumerate() {
            let expected = poses.to_transform(i);
            if world.get_by_handle::<Transform>(joint.handle) != Some(&expected) {
                return Err(
                    "Blend joint pose disagrees with checkpointed clocks and sampled parameters"
                        .into(),
                );
            }
        }
        return Ok(());
    }
    let mut pose_map: BTreeMap<String, Transform> = dense
        .joints
        .iter()
        .enumerate()
        .map(|(i, j)| (j.name.to_string(), poses.to_transform(i)))
        .collect();
    crate::root_motion::strip_pose(world, id, &mut pose_map)?;
    crate::ik::validate_sample(world, id, &mut pose_map)?;
    for (joint, (_, pose)) in dense.joints.iter().zip(pose_map) {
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
    let joint_count = joints.len();
    let mut joint_names: Vec<&str> = Vec::with_capacity(joint_count);
    scratch.rest_t.clear();
    scratch.rest_r.clear();
    scratch.rest_s.clear();
    scratch.rest_t.reserve(joint_count);
    scratch.rest_r.reserve(joint_count);
    scratch.rest_s.reserve(joint_count);
    for (name, (_, rest)) in joints {
        joint_names.push(name.as_str());
        scratch.rest_t.push(Vec3::from_array(rest.translation));
        scratch.rest_r.push(Quat::from_array(rest.rotation));
        scratch.rest_s.push(Vec3::from_array(rest.scale));
    }
    scratch.clear_arena();
    scratch.reserve_arena(graph.nodes.len() * joint_count);
    let compiled_soa = rig.clips.compiled_soa_cached();

    struct Evaluator<'a, 's> {
        graph: &'a AnimationBlendGraph,
        rig: &'a Rig,
        compiled_soa: Option<&'a [crate::rig::CompiledSoaClip]>,
        joint_names: &'a [&'a str],
        joint_count: usize,
        state: &'a AnimationBlendState,
        scratch: &'s mut BlendEvalScratch,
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
            self.scratch.resize_arena(slot_start + j);
            let (eval_t, dst_t) = self.scratch.translations.split_at_mut(slot_start);
            let (eval_r, dst_r) = self.scratch.rotations.split_at_mut(slot_start);
            let (eval_s, dst_s) = self.scratch.scales.split_at_mut(slot_start);
            let rest_t = &self.scratch.rest_t;
            let rest_r = &self.scratch.rest_r;
            let rest_s = &self.scratch.rest_s;
            let slots = &self.slots;

            match node {
                BlendNode::Clip { clip } => {
                    dst_t.copy_from_slice(rest_t);
                    dst_r.copy_from_slice(rest_r);
                    dst_s.copy_from_slice(rest_s);
                    let rig_clip = &self.rig.clips[clip];
                    let soa_tracks = self.compiled_soa.and_then(|clips| {
                        clips
                            .binary_search_by(|c| c.name.as_ref().cmp(clip.as_str()))
                            .ok()
                            .map(|idx| clips[idx].tracks.as_slice())
                    });
                    crate::rig::apply_clip_tracks_into_soa_names(
                        self.joint_names,
                        dst_t,
                        dst_r,
                        dst_s,
                        rig_clip,
                        soa_tracks,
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
                    let l0 = left_slot * j;
                    let l1 = l0 + j;
                    if left == right {
                        weights.insert(left.into(), 1.);
                        dst_t.copy_from_slice(&eval_t[l0..l1]);
                        dst_r.copy_from_slice(&eval_r[l0..l1]);
                        dst_s.copy_from_slice(&eval_s[l0..l1]);
                    } else {
                        weights.insert(left.into(), 1. - t);
                        weights.insert(right.into(), t);
                        let right_slot = slot_of(slots, right).unwrap();
                        let r0 = right_slot * j;
                        let r1 = r0 + j;
                        interpolate_soa_into(
                            dst_t,
                            dst_r,
                            dst_s,
                            &eval_t[l0..l1],
                            &eval_r[l0..l1],
                            &eval_s[l0..l1],
                            &eval_t[r0..r1],
                            &eval_r[r0..r1],
                            &eval_s[r0..r1],
                            t,
                        );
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
                    let (first, mut total) = contributors[0];
                    let first_slot = slot_of(slots, &samples[first].node).unwrap();
                    let f0 = first_slot * j;
                    let f1 = f0 + j;
                    dst_t.copy_from_slice(&eval_t[f0..f1]);
                    dst_r.copy_from_slice(&eval_r[f0..f1]);
                    dst_s.copy_from_slice(&eval_s[f0..f1]);
                    for &(index, weight) in &contributors[1..] {
                        let next = total + weight;
                        let other_slot = slot_of(slots, &samples[index].node).unwrap();
                        let o0 = other_slot * j;
                        let o1 = o0 + j;
                        interpolate_soa_in_place(
                            dst_t,
                            dst_r,
                            dst_s,
                            &eval_t[o0..o1],
                            &eval_r[o0..o1],
                            &eval_s[o0..o1],
                            weight / next,
                        );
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
                    let b0 = base_slot * j;
                    let b1 = b0 + j;
                    let o0 = overlay_slot * j;
                    dst_t.copy_from_slice(&eval_t[b0..b1]);
                    dst_r.copy_from_slice(&eval_r[b0..b1]);
                    dst_s.copy_from_slice(&eval_s[b0..b1]);
                    for name in mask {
                        let idx = self
                            .joint_names
                            .binary_search(&name.as_str())
                            .map_err(|_| "Layer mask names missing joint")?;
                        let (nt, nr, ns) = match mode {
                            BlendLayerMode::Override => blend_soa_single(
                                dst_t[idx],
                                dst_r[idx],
                                dst_s[idx],
                                eval_t[o0 + idx],
                                eval_r[o0 + idx],
                                eval_s[o0 + idx],
                                t,
                            ),
                            BlendLayerMode::Additive => additive_soa_single(
                                dst_t[idx],
                                dst_r[idx],
                                dst_s[idx],
                                eval_t[o0 + idx],
                                eval_r[o0 + idx],
                                eval_s[o0 + idx],
                                rest_t[idx],
                                rest_r[idx],
                                rest_s[idx],
                                t,
                            ),
                        };
                        dst_t[idx] = nt;
                        dst_r[idx] = nr;
                        dst_s[idx] = ns;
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

            crate::rig::validate_soa_pose_slices(dst_t, dst_r, dst_s)?;
            self.slots.push((id, slot));
            Ok(slot)
        }
    }

    let mut evaluator = Evaluator {
        graph,
        rig,
        compiled_soa: compiled_soa.as_deref().map(|c| c.clips.as_slice()),
        joint_names: &joint_names,
        joint_count,
        state,
        scratch,
        slots: Vec::with_capacity(graph.nodes.len()),
        weights: BTreeMap::new(),
    };
    let root_slot = evaluator.node(&graph.root)?;
    let r0 = root_slot * joint_count;
    let poses = joint_names
        .iter()
        .enumerate()
        .map(|(i, &name)| {
            (
                name.to_owned(),
                Transform {
                    translation: evaluator.scratch.translations[r0 + i].to_array(),
                    rotation: evaluator.scratch.rotations[r0 + i].to_array(),
                    scale: evaluator.scratch.scales[r0 + i].to_array(),
                },
            )
        })
        .collect();
    Ok(Evaluated {
        poses,
        weights: evaluator.weights,
    })
}
