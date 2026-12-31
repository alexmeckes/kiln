//! Flat, allocation-reusing AABB Bounding Volume Hierarchy for camera and shadow
//! frustum culling over both 3D batches and large multi-instance dynamic batches.
//!
//! All traversal and construction are strictly iterative (`[u32; 64]` stack) with
//! `#![forbid(unsafe_code)]`, deterministic ordering, and generation/content caching
//! so unchanged scenes and multi-view frames pay zero BVH rebuild cost.

use super::{Batch, gpu_bounds, staging};
use glam::Vec3;

/// Maximum primitives stored in a BVH leaf before subdividing.
const LEAF_SIZE: usize = 8;
/// Minimum finite-bounded items required before constructing a BVH tree.
pub(super) const MIN_BVH_ITEMS: usize = 16;
/// Maximum subdivision depth, strictly below the 64-entry iterative stack capacity.
const MAX_DEPTH: usize = 48;

#[derive(Clone, Copy, Debug)]
pub(super) struct BvhNode {
    pub(super) min: Vec3,
    /// `u32::MAX` for leaves; otherwise index of left child (`right = left_child + 1`).
    pub(super) left_child: u32,
    pub(super) max: Vec3,
    /// Contiguous range `first..(first + leaf_count)` inside `indices` covering every
    /// primitive in this node's subtree.
    pub(super) first: u32,
    pub(super) leaf_count: u32,
    /// Sum of instance counts across all leaves in this subtree for O(1) culled-instance accounting.
    pub(super) instance_count: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BatchKey {
    batch_idx: u32,
    casts_shadow: bool,
    instance_count: u32,
    has_bounds: bool,
    min_bits: [u32; 3],
    max_bits: [u32; 3],
}

impl BatchKey {
    #[inline]
    fn from_batch(batch_idx: u32, batch: &Batch) -> Self {
        let (has_bounds, min_bits, max_bits) = match batch.world_bounds {
            Some((min, max)) => (
                true,
                min.to_array().map(f32::to_bits),
                max.to_array().map(f32::to_bits),
            ),
            None => (false, [0; 3], [0; 3]),
        };
        Self {
            batch_idx,
            casts_shadow: batch.casts_shadow,
            instance_count: batch.end.saturating_sub(batch.start),
            has_bounds,
            min_bits,
            max_bits,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct InstanceBatchSpec {
    batch_idx: u32,
    start: u32,
    end: u32,
}

#[derive(Clone, Copy)]
struct InstanceBvhRoot {
    root_node: u32,
    unbounded_start: u32,
    unbounded_len: u32,
}

#[derive(Clone, Copy)]
struct BuildItem {
    min: Vec3,
    max: Vec3,
    centroid: Vec3,
    instance_count: u32,
}

#[inline]
fn aabb_is_finite(min: Vec3, max: Vec3) -> bool {
    min.is_finite() && max.is_finite()
}

/// Build a flat AABB BVH subtree in-place over `indices[first..first + count]`,
/// appending nodes to `nodes` and returning the root node index.
fn build_flat_subtree(
    nodes: &mut Vec<BvhNode>,
    indices: &mut [u32],
    items: &[BuildItem],
    base_index: u32,
    first: u32,
    count: u32,
) -> u32 {
    debug_assert!(count > 0);
    let root_node = nodes.len() as u32;
    nodes.push(BvhNode {
        min: Vec3::ZERO,
        left_child: u32::MAX,
        max: Vec3::ZERO,
        first,
        leaf_count: count,
        instance_count: 0,
    });
    // Iterative build stack: (node_idx, first_offset_in_indices, item_count, depth).
    let mut stack = [(0u32, 0u32, 0u32, 0u8); 64];
    let mut sp = 1usize;
    stack[0] = (root_node, first, count, 0);

    while sp > 0 {
        sp -= 1;
        let (node_idx, node_first, node_count, depth) = stack[sp];
        let slice = &mut indices[node_first as usize..(node_first + node_count) as usize];

        let mut bmin = Vec3::splat(f32::INFINITY);
        let mut bmax = Vec3::splat(f32::NEG_INFINITY);
        let mut cmin = Vec3::splat(f32::INFINITY);
        let mut cmax = Vec3::splat(f32::NEG_INFINITY);
        let mut total_instances = 0u32;

        for &id in slice.iter() {
            let item = &items[(id - base_index) as usize];
            bmin = bmin.min(item.min);
            bmax = bmax.max(item.max);
            cmin = cmin.min(item.centroid);
            cmax = cmax.max(item.centroid);
            total_instances = total_instances.saturating_add(item.instance_count);
        }

        let node = &mut nodes[node_idx as usize];
        node.min = bmin;
        node.max = bmax;
        node.first = node_first;
        node.leaf_count = node_count;
        node.instance_count = total_instances;

        if (node_count as usize) <= LEAF_SIZE || (depth as usize) >= MAX_DEPTH {
            node.left_child = u32::MAX;
            continue;
        }

        let extent = cmax - cmin;
        let axis = if extent.x >= extent.y && extent.x >= extent.z {
            0usize
        } else if extent.y >= extent.z {
            1usize
        } else {
            2usize
        };
        let split_val = 0.5 * (cmin[axis] + cmax[axis]);

        // In-place partition around midpoint on the longest centroid axis.
        let mut left = 0usize;
        let mut right = slice.len();
        while left < right {
            let id = slice[left];
            let c = items[(id - base_index) as usize].centroid[axis];
            if c < split_val {
                left += 1;
            } else {
                right -= 1;
                slice.swap(left, right);
            }
        }
        let left_count = if left == 0 || left == slice.len() {
            slice.len() / 2
        } else {
            left
        } as u32;
        let right_count = node_count - left_count;

        let left_node = nodes.len() as u32;
        nodes.push(BvhNode {
            min: Vec3::ZERO,
            left_child: u32::MAX,
            max: Vec3::ZERO,
            first: node_first,
            leaf_count: left_count,
            instance_count: 0,
        });
        nodes.push(BvhNode {
            min: Vec3::ZERO,
            left_child: u32::MAX,
            max: Vec3::ZERO,
            first: node_first + left_count,
            leaf_count: right_count,
            instance_count: 0,
        });
        nodes[node_idx as usize].left_child = left_node;

        let next_depth = depth + 1;
        stack[sp] = (
            left_node + 1,
            node_first + left_count,
            right_count,
            next_depth,
        );
        sp += 1;
        stack[sp] = (left_node, node_first, left_count, next_depth);
        sp += 1;
    }

    root_node
}

#[derive(Default)]
struct FlatBatchBvh {
    nodes: Vec<BvhNode>,
    indices: Vec<u32>,
    unbounded: Vec<u32>,
    items_scratch: Vec<BuildItem>,
}

impl FlatBatchBvh {
    fn clear(&mut self) {
        self.nodes.clear();
        self.indices.clear();
        self.unbounded.clear();
        self.items_scratch.clear();
    }

    fn build(&mut self, batches: &[Batch], shadow_only: bool, is_dynamic_tier: bool) {
        self.clear();
        self.items_scratch.resize(
            batches.len(),
            BuildItem {
                min: Vec3::ZERO,
                max: Vec3::ZERO,
                centroid: Vec3::ZERO,
                instance_count: 0,
            },
        );
        for (idx, batch) in batches.iter().enumerate() {
            if batch.blended
                || batch.is_dynamic != is_dynamic_tier
                || (shadow_only && !batch.casts_shadow)
            {
                continue;
            }
            if let Some((min, max)) = batch.world_bounds
                && aabb_is_finite(min, max)
            {
                self.items_scratch[idx] = BuildItem {
                    min,
                    max,
                    centroid: (min + max) * 0.5,
                    instance_count: batch.end.saturating_sub(batch.start),
                };
                self.indices.push(idx as u32);
            } else {
                self.unbounded.push(idx as u32);
            }
        }
        let bounded_count = self.indices.len();
        if bounded_count >= MIN_BVH_ITEMS {
            self.nodes.reserve(bounded_count * 2);
            build_flat_subtree(
                &mut self.nodes,
                &mut self.indices,
                &self.items_scratch,
                0,
                0,
                bounded_count as u32,
            );
        }
    }

    /// Query visible batches intersecting `frustum`, appending `(batch_idx, is_fully_inside)`
    /// into `out_visible` (without clearing it) and returning `(culled_draws, culled_instances)`.
    fn query_append(
        &self,
        frustum: &gpu_bounds::FrustumPlanes,
        batches: &[Batch],
        out_visible: &mut Vec<(usize, bool)>,
    ) -> (u32, u32) {
        for &idx in &self.unbounded {
            out_visible.push((idx as usize, false));
        }
        let mut culled_draws = 0u32;
        let mut culled_instances = 0u32;
        if self.nodes.is_empty() {
            for &idx in &self.indices {
                let batch = &batches[idx as usize];
                let (bmin, bmax) = batch.world_bounds.expect("bounded batch");
                match frustum.classify_aabb(bmin, bmax) {
                    gpu_bounds::FrustumContainment::Outside => {
                        culled_draws = culled_draws.saturating_add(1);
                        culled_instances =
                            culled_instances.saturating_add(batch.end.saturating_sub(batch.start));
                    }
                    gpu_bounds::FrustumContainment::Inside => {
                        out_visible.push((idx as usize, true));
                    }
                    gpu_bounds::FrustumContainment::Intersecting => {
                        out_visible.push((idx as usize, false));
                    }
                }
            }
            return (culled_draws, culled_instances);
        }

        let mut stack = [0u32; 64];
        let mut sp = 1usize;
        stack[0] = 0;

        while sp > 0 {
            sp -= 1;
            let node = &self.nodes[stack[sp] as usize];
            match frustum.classify_aabb(node.min, node.max) {
                gpu_bounds::FrustumContainment::Outside => {
                    culled_draws = culled_draws.saturating_add(node.leaf_count);
                    culled_instances = culled_instances.saturating_add(node.instance_count);
                }
                gpu_bounds::FrustumContainment::Inside => {
                    let start = node.first as usize;
                    let end = start + node.leaf_count as usize;
                    for &idx in &self.indices[start..end] {
                        out_visible.push((idx as usize, true));
                    }
                }
                gpu_bounds::FrustumContainment::Intersecting => {
                    if node.left_child == u32::MAX {
                        let start = node.first as usize;
                        let end = start + node.leaf_count as usize;
                        for &idx in &self.indices[start..end] {
                            let batch = &batches[idx as usize];
                            let (bmin, bmax) = batch.world_bounds.expect("bounded batch");
                            match frustum.classify_aabb(bmin, bmax) {
                                gpu_bounds::FrustumContainment::Outside => {
                                    culled_draws = culled_draws.saturating_add(1);
                                    culled_instances = culled_instances
                                        .saturating_add(batch.end.saturating_sub(batch.start));
                                }
                                gpu_bounds::FrustumContainment::Inside => {
                                    out_visible.push((idx as usize, true));
                                }
                                gpu_bounds::FrustumContainment::Intersecting => {
                                    out_visible.push((idx as usize, false));
                                }
                            }
                        }
                    } else {
                        stack[sp] = node.left_child + 1;
                        sp += 1;
                        stack[sp] = node.left_child;
                        sp += 1;
                    }
                }
            }
        }
        (culled_draws, culled_instances)
    }
}

/// Independent BVH tier (either static or dynamic) holding both batch-level BVHs
/// and per-batch instance BVH forests so moving dynamic actors never rebuild static BVHs.
#[derive(Default)]
struct TierBvh {
    cached_batch_keys: Vec<BatchKey>,
    camera_batches: FlatBatchBvh,
    shadow_batches: FlatBatchBvh,
    all_opaque_cast_shadows: bool,

    cached_inst_specs: Vec<InstanceBatchSpec>,
    cached_inst_bounds: Vec<[[u32; 3]; 2]>,
    inst_nodes: Vec<BvhNode>,
    inst_indices: Vec<u32>,
    inst_unbounded: Vec<u32>,
    batch_inst_roots: Vec<Option<InstanceBvhRoot>>,
    inst_items_scratch: Vec<BuildItem>,

    #[cfg(test)]
    batch_rebuilds: u64,
    #[cfg(test)]
    instance_rebuilds: u64,
}

impl TierBvh {
    fn sync_batches(&mut self, batches: &[Batch], is_dynamic_tier: bool) {
        let mut pos = 0usize;
        let mut unchanged = true;
        for (idx, batch) in batches.iter().enumerate() {
            if batch.blended || batch.is_dynamic != is_dynamic_tier {
                continue;
            }
            let key = BatchKey::from_batch(idx as u32, batch);
            if self.cached_batch_keys.get(pos) != Some(&key) {
                unchanged = false;
                break;
            }
            pos += 1;
        }
        if unchanged && pos == self.cached_batch_keys.len() {
            return;
        }

        self.cached_batch_keys.clear();
        let mut all_cast_shadows = true;
        for (idx, batch) in batches.iter().enumerate() {
            if batch.blended || batch.is_dynamic != is_dynamic_tier {
                continue;
            }
            all_cast_shadows &= batch.casts_shadow;
            self.cached_batch_keys
                .push(BatchKey::from_batch(idx as u32, batch));
        }
        self.all_opaque_cast_shadows = all_cast_shadows;
        self.camera_batches.build(batches, false, is_dynamic_tier);
        if all_cast_shadows {
            self.shadow_batches.clear();
        } else {
            self.shadow_batches.build(batches, true, is_dynamic_tier);
        }
        #[cfg(test)]
        {
            self.batch_rebuilds += 1;
        }
    }

    fn sync_instances(
        &mut self,
        batches: &[Batch],
        instance_world_bounds: &[(Vec3, Vec3)],
        is_dynamic_tier: bool,
    ) {
        let mut spec_pos = 0usize;
        let mut specs_match = true;
        let mut total_spec_instances = 0usize;
        for (idx, batch) in batches.iter().enumerate() {
            if batch.blended
                || batch.is_dynamic != is_dynamic_tier
                || batch.static_instances.is_some()
                || batch.world_bounds.is_none()
                || (batch.end.saturating_sub(batch.start) as usize) < MIN_BVH_ITEMS
                || (batch.end as usize) > instance_world_bounds.len()
            {
                continue;
            }
            let spec = InstanceBatchSpec {
                batch_idx: idx as u32,
                start: batch.start,
                end: batch.end,
            };
            if self.cached_inst_specs.get(spec_pos) != Some(&spec) {
                specs_match = false;
                break;
            }
            total_spec_instances += (batch.end - batch.start) as usize;
            spec_pos += 1;
        }
        if specs_match && spec_pos == self.cached_inst_specs.len() {
            if self.cached_inst_specs.is_empty() {
                if self.batch_inst_roots.len() < batches.len() {
                    self.batch_inst_roots.resize(batches.len(), None);
                }
                return;
            }
            if self.cached_inst_bounds.len() == total_spec_instances {
                let mut cursor = 0usize;
                let mut bounds_match = true;
                'check: for spec in &self.cached_inst_specs {
                    for &(min, max) in
                        &instance_world_bounds[spec.start as usize..spec.end as usize]
                    {
                        let cached = self.cached_inst_bounds[cursor];
                        if cached[0] != min.to_array().map(f32::to_bits)
                            || cached[1] != max.to_array().map(f32::to_bits)
                        {
                            bounds_match = false;
                            break 'check;
                        }
                        cursor += 1;
                    }
                }
                if bounds_match {
                    if self.batch_inst_roots.len() < batches.len() {
                        self.batch_inst_roots.resize(batches.len(), None);
                    }
                    return;
                }
            }
        }

        self.cached_inst_specs.clear();
        self.inst_nodes.clear();
        self.inst_indices.clear();
        self.inst_unbounded.clear();
        self.batch_inst_roots.clear();
        self.batch_inst_roots.resize(batches.len(), None);

        let mut total_insts = 0usize;
        for (idx, batch) in batches.iter().enumerate() {
            if batch.blended
                || batch.is_dynamic != is_dynamic_tier
                || batch.static_instances.is_some()
                || batch.world_bounds.is_none()
                || (batch.end.saturating_sub(batch.start) as usize) < MIN_BVH_ITEMS
                || (batch.end as usize) > instance_world_bounds.len()
            {
                continue;
            }
            self.cached_inst_specs.push(InstanceBatchSpec {
                batch_idx: idx as u32,
                start: batch.start,
                end: batch.end,
            });
            total_insts += (batch.end - batch.start) as usize;
        }

        let cache_bytes = total_insts * std::mem::size_of::<[[u32; 3]; 2]>();
        self.cached_inst_bounds.clear();
        if total_insts > 0 && cache_bytes <= staging::PER_BUFFER_LIMIT {
            self.cached_inst_bounds.reserve(total_insts);
            for spec in &self.cached_inst_specs {
                self.cached_inst_bounds.extend(
                    instance_world_bounds[spec.start as usize..spec.end as usize]
                        .iter()
                        .map(|&(min, max)| {
                            [
                                min.to_array().map(f32::to_bits),
                                max.to_array().map(f32::to_bits),
                            ]
                        }),
                );
            }
        } else if self.cached_inst_bounds.capacity() * std::mem::size_of::<[[u32; 3]; 2]>()
            > staging::PER_BUFFER_LIMIT
        {
            self.cached_inst_bounds = Vec::new();
        }

        for i in 0..self.cached_inst_specs.len() {
            let spec = self.cached_inst_specs[i];
            let len = (spec.end - spec.start) as usize;
            self.inst_items_scratch.clear();
            self.inst_items_scratch.reserve(len);
            let first_idx = self.inst_indices.len() as u32;
            let unbounded_start = self.inst_unbounded.len() as u32;

            for inst_idx in spec.start..spec.end {
                let (min, max) = instance_world_bounds[inst_idx as usize];
                self.inst_items_scratch.push(BuildItem {
                    min,
                    max,
                    centroid: (min + max) * 0.5,
                    instance_count: 1,
                });
                if aabb_is_finite(min, max) {
                    self.inst_indices.push(inst_idx);
                } else {
                    self.inst_unbounded.push(inst_idx);
                }
            }
            let finite_count = (self.inst_indices.len() as u32) - first_idx;
            let unbounded_len = (self.inst_unbounded.len() as u32) - unbounded_start;
            let root_node = if (finite_count as usize) >= MIN_BVH_ITEMS {
                build_flat_subtree(
                    &mut self.inst_nodes,
                    &mut self.inst_indices,
                    &self.inst_items_scratch,
                    spec.start,
                    first_idx,
                    finite_count,
                )
            } else {
                self.inst_indices.truncate(first_idx as usize);
                self.inst_unbounded.truncate(unbounded_start as usize);
                continue;
            };
            self.batch_inst_roots[spec.batch_idx as usize] = Some(InstanceBvhRoot {
                root_node,
                unbounded_start,
                unbounded_len,
            });
        }
        #[cfg(test)]
        {
            self.instance_rebuilds += 1;
        }
    }

    fn query_camera_append(
        &self,
        frustum: &gpu_bounds::FrustumPlanes,
        batches: &[Batch],
        out_visible: &mut Vec<(usize, bool)>,
    ) -> (u32, u32) {
        self.camera_batches
            .query_append(frustum, batches, out_visible)
    }

    fn query_shadow_append(
        &self,
        frustum: &gpu_bounds::FrustumPlanes,
        batches: &[Batch],
        out_visible: &mut Vec<(usize, bool)>,
    ) -> (u32, u32) {
        let bvh = if self.all_opaque_cast_shadows {
            &self.camera_batches
        } else {
            &self.shadow_batches
        };
        bvh.query_append(frustum, batches, out_visible)
    }

    fn query_batch_instances(
        &self,
        batch_idx: usize,
        frustum: &gpu_bounds::FrustumPlanes,
        instance_world_bounds: &[(Vec3, Vec3)],
        out_visible: &mut Vec<u32>,
    ) -> bool {
        let Some(Some(root)) = self.batch_inst_roots.get(batch_idx) else {
            return false;
        };
        out_visible.clear();
        if root.unbounded_len > 0 {
            let u0 = root.unbounded_start as usize;
            let u1 = u0 + root.unbounded_len as usize;
            out_visible.extend_from_slice(&self.inst_unbounded[u0..u1]);
        }

        let mut stack = [0u32; 64];
        let mut sp = 1usize;
        stack[0] = root.root_node;

        while sp > 0 {
            sp -= 1;
            let node = &self.inst_nodes[stack[sp] as usize];
            match frustum.classify_aabb(node.min, node.max) {
                gpu_bounds::FrustumContainment::Outside => {}
                gpu_bounds::FrustumContainment::Inside => {
                    let start = node.first as usize;
                    let end = start + node.leaf_count as usize;
                    out_visible.extend_from_slice(&self.inst_indices[start..end]);
                }
                gpu_bounds::FrustumContainment::Intersecting => {
                    if node.left_child == u32::MAX {
                        let start = node.first as usize;
                        let end = start + node.leaf_count as usize;
                        for &inst_idx in &self.inst_indices[start..end] {
                            let (imin, imax) = instance_world_bounds[inst_idx as usize];
                            if frustum.intersects_aabb(imin, imax) {
                                out_visible.push(inst_idx);
                            }
                        }
                    } else {
                        stack[sp] = node.left_child + 1;
                        sp += 1;
                        stack[sp] = node.left_child;
                        sp += 1;
                    }
                }
            }
        }
        out_visible.sort_unstable();
        true
    }
}

/// Persistent two-tier (static + dynamic) hierarchical BVH cache owned by `SceneRenderer`
/// across views and frames. Moving dynamic actors only updates the small `dynamic_tier`
/// and never rebuilds `static_tier` batch or instance BVHs.
#[derive(Default)]
pub(super) struct SceneBvh {
    static_tier: TierBvh,
    dynamic_tier: TierBvh,
    /// Token of the last sync, for the O(1) skip of the static instance bounds when
    /// `RetainedScene` confirms that its static tier is unchanged.
    cached_static_sync: Option<(u64, u64, usize)>,

    #[cfg(test)]
    pub(super) batch_rebuilds: u64,
    #[cfg(test)]
    pub(super) instance_rebuilds: u64,
}

impl SceneBvh {
    /// Synchronize both static and dynamic batch-level and per-batch instance BVHs.
    #[cfg(test)]
    pub(super) fn sync(&mut self, batches: &[Batch], instance_world_bounds: &[(Vec3, Vec3)]) {
        self.sync_partitioned(batches, instance_world_bounds, None);
    }

    /// Synchronize with an optional `(static_structural_rev, static_promotion_rev, static_batch_count)`
    /// token from `RetainedScene` to skip even scanning static instance bounds in O(1)!
    ///
    /// The token describes only the retained static tier. `batches` also holds batches it knows
    /// nothing about: instance sets are static too, sit behind the retained dynamic batches, and
    /// come and go with the camera and their visible range. So the batch keys are compared on
    /// every sync (`O(batches)`), and the token stands only for the retained instance bounds.
    pub(super) fn sync_partitioned(
        &mut self,
        batches: &[Batch],
        instance_world_bounds: &[(Vec3, Vec3)],
        static_token: Option<(u64, u64, usize)>,
    ) {
        self.static_tier.sync_batches(batches, false);
        let skip_static_instances = static_token.is_some()
            && self.cached_static_sync == static_token
            && self.static_tier.batch_inst_roots.len() >= batches.len();
        if !skip_static_instances {
            self.static_tier
                .sync_instances(batches, instance_world_bounds, false);
            self.cached_static_sync = static_token;
        }
        self.dynamic_tier.sync_batches(batches, true);
        self.dynamic_tier
            .sync_instances(batches, instance_world_bounds, true);
        #[cfg(test)]
        {
            self.batch_rebuilds =
                self.static_tier.batch_rebuilds + self.dynamic_tier.batch_rebuilds;
            self.instance_rebuilds =
                self.static_tier.instance_rebuilds + self.dynamic_tier.instance_rebuilds;
        }
    }

    #[cfg(test)]
    pub(super) fn static_batch_rebuilds(&self) -> u64 {
        self.static_tier.batch_rebuilds
    }

    #[cfg(test)]
    pub(super) fn static_instance_rebuilds(&self) -> u64 {
        self.static_tier.instance_rebuilds
    }

    /// Query visible opaque batches (static + dynamic) for the camera pass.
    pub(super) fn query_camera_batches(
        &self,
        frustum: &gpu_bounds::FrustumPlanes,
        batches: &[Batch],
        out_visible: &mut Vec<(usize, bool)>,
    ) -> (u32, u32) {
        out_visible.clear();
        let (scd, sci) = self
            .static_tier
            .query_camera_append(frustum, batches, out_visible);
        let (dcd, dci) = self
            .dynamic_tier
            .query_camera_append(frustum, batches, out_visible);
        (scd.saturating_add(dcd), sci.saturating_add(dci))
    }

    /// Query visible shadow-casting opaque batches (static + dynamic) for a shadow frustum.
    #[cfg(test)]
    pub(super) fn query_shadow_batches(
        &self,
        frustum: &gpu_bounds::FrustumPlanes,
        batches: &[Batch],
        out_visible: &mut Vec<(usize, bool)>,
    ) -> (u32, u32) {
        out_visible.clear();
        let (scd, sci) = self
            .static_tier
            .query_shadow_append(frustum, batches, out_visible);
        let (dcd, dci) = self
            .dynamic_tier
            .query_shadow_append(frustum, batches, out_visible);
        (scd.saturating_add(dcd), sci.saturating_add(dci))
    }

    /// Query ONLY static shadow-casting batches intersecting `frustum`.
    pub(super) fn query_static_shadow_batches(
        &self,
        frustum: &gpu_bounds::FrustumPlanes,
        batches: &[Batch],
        out_visible: &mut Vec<(usize, bool)>,
    ) -> (u32, u32) {
        out_visible.clear();
        self.static_tier
            .query_shadow_append(frustum, batches, out_visible)
    }

    /// Query ONLY dynamic shadow-casting batches intersecting `frustum`.
    pub(super) fn query_dynamic_shadow_batches(
        &self,
        frustum: &gpu_bounds::FrustumPlanes,
        batches: &[Batch],
        out_visible: &mut Vec<(usize, bool)>,
    ) -> (u32, u32) {
        out_visible.clear();
        self.dynamic_tier
            .query_shadow_append(frustum, batches, out_visible)
    }

    /// Query visible instance indices inside `batch_idx` when it has an instance BVH.
    /// Returns `true` and fills `out_visible` sorted ascending in canonical instance order;
    /// returns `false` if `batch_idx` has no instance BVH (small batch -> caller scans linearly).
    pub(super) fn query_batch_instances(
        &self,
        batch_idx: usize,
        frustum: &gpu_bounds::FrustumPlanes,
        instance_world_bounds: &[(Vec3, Vec3)],
        out_visible: &mut Vec<u32>,
    ) -> bool {
        if self.static_tier.query_batch_instances(
            batch_idx,
            frustum,
            instance_world_bounds,
            out_visible,
        ) {
            return true;
        }
        self.dynamic_tier.query_batch_instances(
            batch_idx,
            frustum,
            instance_world_bounds,
            out_visible,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::containers::{Geometry, MaterialKey, TextureKey};
    use glam::Mat4;
    use std::sync::Arc;

    fn make_batch(start: u32, end: u32, bounds: Option<(Vec3, Vec3)>, casts_shadow: bool) -> Batch {
        Batch {
            static_instances: None,
            static_buffer_id: 0,
            static_bounds: None,
            lod_chain: None,
            casts_shadow,
            is_dynamic: false,
            world_bounds: bounds,
            skin: None,
            morph: None,
            material: Arc::new(MaterialKey::new([TextureKey::White; 5], [0; 52])),
            material_slot: 0,
            bindless_material_slot: None,
            baked_bindless_slot: None,
            has_splatmap: false,
            blended: false,
            cull_back: true,
            geometry: Geometry::Cube,
            start,
            end,
        }
    }

    #[test]
    fn batch_bvh_matches_bruteforce_and_skips_redundant_rebuilds() {
        let mut batches = Vec::new();
        for i in 0..128usize {
            let x = (i % 16) as f32 * 6.0 - 45.0;
            let z = (i / 16) as f32 * 6.0 - 24.0;
            let min = Vec3::new(x - 1.0, -1.0, z - 1.0);
            let max = Vec3::new(x + 1.0, 1.0, z + 1.0);
            let casts_shadow = i % 7 != 0;
            batches.push(make_batch(
                i as u32 * 4,
                (i as u32 + 1) * 4,
                Some((min, max)),
                casts_shadow,
            ));
        }
        // Include an unbounded batch and a non-finite batch to confirm fail-open behavior.
        batches.push(make_batch(512, 514, None, true));
        batches.push(make_batch(
            514,
            516,
            Some((Vec3::splat(f32::NAN), Vec3::ONE)),
            true,
        ));

        let mut bvh = SceneBvh::default();
        bvh.sync(&batches, &[]);
        assert_eq!(bvh.batch_rebuilds, 1);

        // Second sync with unchanged batches must be a zero-rebuild cache hit.
        bvh.sync(&batches, &[]);
        assert_eq!(bvh.batch_rebuilds, 1);

        // Verify exact match against brute-force across multiple perspective and ortho frustums.
        let projections = [
            Mat4::perspective_rh(0.8, 1.2, 0.1, 45.0)
                * Mat4::look_at_rh(Vec3::new(0.0, 8.0, 20.0), Vec3::ZERO, Vec3::Y),
            Mat4::perspective_rh(1.0, 1.0, 0.1, 30.0)
                * Mat4::look_at_rh(
                    Vec3::new(25.0, 6.0, -10.0),
                    Vec3::new(15.0, 0.0, -5.0),
                    Vec3::Y,
                ),
            Mat4::orthographic_rh(-18.0, 18.0, -18.0, 18.0, 0.1, 80.0)
                * Mat4::look_at_rh(Vec3::new(10.0, 30.0, 10.0), Vec3::ZERO, Vec3::Y),
        ];
        let mut visible = Vec::new();
        for proj in projections {
            let frustum = gpu_bounds::FrustumPlanes::new(proj);
            let (bvh_cd, bvh_ci) = bvh.query_camera_batches(&frustum, &batches, &mut visible);
            let mut bvh_indices: Vec<usize> = visible.iter().map(|&(idx, _)| idx).collect();
            bvh_indices.sort_unstable();

            let mut brute_indices = Vec::new();
            let mut brute_cd = 0u32;
            let mut brute_ci = 0u32;
            for (idx, b) in batches.iter().enumerate() {
                if let Some((min, max)) = b.world_bounds
                    && frustum.classify_aabb(min, max) == gpu_bounds::FrustumContainment::Outside
                {
                    brute_cd += 1;
                    brute_ci += b.end - b.start;
                } else {
                    brute_indices.push(idx);
                }
            }
            assert_eq!(bvh_indices, brute_indices);
            assert_eq!(bvh_cd, brute_cd);
            assert_eq!(bvh_ci, brute_ci);
            assert!(bvh_cd > 0, "expected partial culling on test frustum");

            // Also verify shadow-only query matches brute force.
            let (scd, sci) = bvh.query_shadow_batches(&frustum, &batches, &mut visible);
            let mut s_indices: Vec<usize> = visible.iter().map(|&(idx, _)| idx).collect();
            s_indices.sort_unstable();
            let mut brute_s = Vec::new();
            let mut brute_scd = 0u32;
            let mut brute_sci = 0u32;
            for (idx, b) in batches.iter().enumerate().filter(|(_, b)| b.casts_shadow) {
                if let Some((min, max)) = b.world_bounds
                    && frustum.classify_aabb(min, max) == gpu_bounds::FrustumContainment::Outside
                {
                    brute_scd += 1;
                    brute_sci += b.end - b.start;
                } else {
                    brute_s.push(idx);
                }
            }
            assert_eq!(s_indices, brute_s);
            assert_eq!(scd, brute_scd);
            assert_eq!(sci, brute_sci);
        }

        // Mutating one batch's bounds must trigger exactly one rebuild.
        batches[0].world_bounds = Some((Vec3::new(90.0, 0.0, 90.0), Vec3::new(92.0, 2.0, 92.0)));
        bvh.sync(&batches, &[]);
        assert_eq!(bvh.batch_rebuilds, 2);
    }

    #[test]
    fn instance_bvh_forest_matches_bruteforce_and_handles_coincident_and_nonfinite() {
        let mut instance_bounds = Vec::new();
        let mut bmin = Vec3::splat(f32::INFINITY);
        let mut bmax = Vec3::splat(f32::NEG_INFINITY);
        for i in 0..512usize {
            let (min, max) = if i == 400 {
                (Vec3::splat(f32::NAN), Vec3::ONE)
            } else if i >= 450 {
                // Coincident cluster to test median fallback split.
                (Vec3::new(-0.5, -0.5, -0.5), Vec3::new(0.5, 0.5, 0.5))
            } else {
                let x = (i % 32) as f32 * 4.0 - 64.0;
                let z = (i / 32) as f32 * 4.0 - 32.0;
                (
                    Vec3::new(x - 0.5, -0.5, z - 0.5),
                    Vec3::new(x + 0.5, 0.5, z + 0.5),
                )
            };
            if min.is_finite() && max.is_finite() {
                bmin = bmin.min(min);
                bmax = bmax.max(max);
            }
            instance_bounds.push((min, max));
        }
        let batches = vec![make_batch(0, 512, Some((bmin, bmax)), true)];

        let mut bvh = SceneBvh::default();
        bvh.sync(&batches, &instance_bounds);
        assert_eq!(bvh.instance_rebuilds, 1);
        bvh.sync(&batches, &instance_bounds);
        assert_eq!(
            bvh.instance_rebuilds, 1,
            "unchanged instances must hit cache"
        );

        let proj = Mat4::perspective_rh(0.85, 1.0, 0.1, 40.0)
            * Mat4::look_at_rh(Vec3::new(0.0, 6.0, 18.0), Vec3::ZERO, Vec3::Y);
        let frustum = gpu_bounds::FrustumPlanes::new(proj);

        let mut bvh_vis = Vec::new();
        assert!(bvh.query_batch_instances(0, &frustum, &instance_bounds, &mut bvh_vis));

        let brute_vis: Vec<u32> = (0..512u32)
            .filter(|&i| {
                let (min, max) = instance_bounds[i as usize];
                frustum.intersects_aabb(min, max)
            })
            .collect();
        assert_eq!(bvh_vis, brute_vis);
        assert!(
            bvh_vis.contains(&400),
            "non-finite instance must never be culled"
        );
        assert!(bvh_vis.len() < 512, "expected substantial frustum culling");

        // Changing a single instance's bounds must rebuild.
        instance_bounds[10] = (Vec3::new(500.0, 0.0, 500.0), Vec3::new(501.0, 1.0, 501.0));
        bvh.sync(&batches, &instance_bounds);
        assert_eq!(bvh.instance_rebuilds, 2);
    }

    #[test]
    fn two_tier_bvh_preserves_static_tier_while_dynamic_batches_move() {
        let mut instance_bounds = Vec::new();
        let mut batches = Vec::new();
        // 24 static batches (each with 16 instances -> builds both static batch BVH and static instance BVHs).
        for b in 0..24u32 {
            let start = instance_bounds.len() as u32;
            let mut bmin = Vec3::splat(f32::INFINITY);
            let mut bmax = Vec3::splat(f32::NEG_INFINITY);
            for i in 0..16u32 {
                let x = b as f32 * 4.0 - 48.0;
                let z = i as f32 * 2.0 - 16.0;
                let lo = Vec3::new(x - 0.5, -0.5, z - 0.5);
                let hi = Vec3::new(x + 0.5, 0.5, z + 0.5);
                bmin = bmin.min(lo);
                bmax = bmax.max(hi);
                instance_bounds.push((lo, hi));
            }
            let end = instance_bounds.len() as u32;
            batches.push(make_batch(start, end, Some((bmin, bmax)), true));
        }
        // 1 dynamic batch with 5 moving actors.
        let dyn_start = instance_bounds.len() as u32;
        for a in 0..5u32 {
            let x = -20.0 + a as f32;
            instance_bounds.push((Vec3::new(x - 0.5, 0.0, -0.5), Vec3::new(x + 0.5, 1.0, 0.5)));
        }
        let dyn_end = instance_bounds.len() as u32;
        let mut dyn_batch = make_batch(
            dyn_start,
            dyn_end,
            Some((Vec3::new(-20.5, 0.0, -0.5), Vec3::new(-15.5, 1.0, 0.5))),
            true,
        );
        dyn_batch.is_dynamic = true;
        batches.push(dyn_batch);

        let mut bvh = SceneBvh::default();
        bvh.sync_partitioned(&batches, &instance_bounds, Some((1, 0, 24)));
        assert_eq!(bvh.static_batch_rebuilds(), 1);
        assert_eq!(bvh.static_instance_rebuilds(), 1);

        // Move the dynamic actors across 10 frames: static BVHs must NEVER rebuild!
        for step in 1..=10u32 {
            let mut dmin = Vec3::splat(f32::INFINITY);
            let mut dmax = Vec3::splat(f32::NEG_INFINITY);
            for a in 0..5u32 {
                let x = -20.0 + a as f32 + step as f32 * 0.5;
                let lo = Vec3::new(x - 0.5, 0.0, -0.5);
                let hi = Vec3::new(x + 0.5, 1.0, 0.5);
                instance_bounds[(dyn_start + a) as usize] = (lo, hi);
                dmin = dmin.min(lo);
                dmax = dmax.max(hi);
            }
            batches.last_mut().unwrap().world_bounds = Some((dmin, dmax));
            bvh.sync_partitioned(&batches, &instance_bounds, Some((1, 0, 24)));
        }
        assert_eq!(
            bvh.static_batch_rebuilds(),
            1,
            "moving dynamic batches must never rebuild static batch BVH"
        );
        assert_eq!(
            bvh.static_instance_rebuilds(),
            1,
            "moving dynamic batches must never rebuild static instance BVH forest"
        );
        // The token stands for the static instance bounds: they are read only when it moves.
        instance_bounds[0].0.x -= 1.0;
        bvh.sync_partitioned(&batches, &instance_bounds, Some((1, 0, 24)));
        assert_eq!(bvh.static_instance_rebuilds(), 1);
        bvh.sync_partitioned(&batches, &instance_bounds, Some((1, 1, 24)));
        assert_eq!(bvh.static_instance_rebuilds(), 2);

        // Verify partitioned static + dynamic shadow queries cover all visible batches.
        let proj = Mat4::orthographic_rh(-30.0, 30.0, -30.0, 30.0, 0.1, 80.0)
            * Mat4::look_at_rh(Vec3::new(0.0, 25.0, 0.0), Vec3::ZERO, Vec3::Z);
        let frustum = gpu_bounds::FrustumPlanes::new(proj);
        let mut static_vis = Vec::new();
        let mut dyn_vis = Vec::new();
        let mut all_vis = Vec::new();
        bvh.query_static_shadow_batches(&frustum, &batches, &mut static_vis);
        bvh.query_dynamic_shadow_batches(&frustum, &batches, &mut dyn_vis);
        bvh.query_shadow_batches(&frustum, &batches, &mut all_vis);
        assert!(!static_vis.is_empty());
        assert_eq!(dyn_vis.len(), 1);
        assert_eq!(static_vis.len() + dyn_vis.len(), all_vis.len());
    }
}
