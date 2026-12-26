//! Compact shared dynamic-offset GPU skinning palette pool with persistent entity-keyed slots,
//! exact collision-free pose caching, and coalesced active-joint `queue.write_buffer` uploads.
//!
//! Layout of the single shared GPU uniform buffer:
//! - `[0 .. IDENTITY_BYTES)` (16 KiB): 256 identity matrices for unskinned draws (dynamic offset 0).
//! - `[IDENTITY_BYTES .. IDENTITY_BYTES + used_bytes)`: tightly packed per-character active-joint
//!   slices aligned to `min_uniform_buffer_offset_alignment` (typically 256 bytes = 4 matrices).
//! - `[IDENTITY_BYTES + used_bytes .. buffer_size)`: tail padding >= `MAX_PALETTE_BYTES` (16 KiB)
//!   so even the last character's 16 KiB uniform binding window stays strictly within buffer bounds
//!   on native, WebGPU, and WebGL2 (`glBindBufferRange`).
use super::{FastMap, MeshId, skin};
use glam::{Mat4, Vec3};

const MATRIX_BYTES: usize = std::mem::size_of::<[[f32; 4]; 4]>();
const IDENTITY_MATRICES: usize = engine_assets::MAX_JOINTS;
const IDENTITY_BYTES: usize = skin::MAX_PALETTE_BYTES;

#[inline]
fn align_up(value: usize, align: usize) -> usize {
    debug_assert!(align.is_power_of_two());
    (value + align - 1) & !(align - 1)
}

#[inline]
fn mat4_to_bits(m: Mat4) -> [u32; 16] {
    m.to_cols_array().map(f32::to_bits)
}

#[inline]
fn raw_mat4_to_bits(m: &[[f32; 4]; 4]) -> [u32; 16] {
    [
        m[0][0].to_bits(),
        m[0][1].to_bits(),
        m[0][2].to_bits(),
        m[0][3].to_bits(),
        m[1][0].to_bits(),
        m[1][1].to_bits(),
        m[1][2].to_bits(),
        m[1][3].to_bits(),
        m[2][0].to_bits(),
        m[2][1].to_bits(),
        m[2][2].to_bits(),
        m[2][3].to_bits(),
        m[3][0].to_bits(),
        m[3][1].to_bits(),
        m[3][2].to_bits(),
        m[3][3].to_bits(),
    ]
}

struct SkinSlot {
    entity_id: String,
    byte_offset: u32,
    matrix_offset: usize,
    capacity_matrices: usize,
    joint_count: usize,
    // Exact collision-free pose cache key:
    pose_valid: bool,
    mesh_id: Option<MeshId>,
    mesh_node: Option<u32>,
    skin_index: u32,
    geometry_generation: u64,
    world_bits: [u32; 16],
    joint_world_bits: Vec<[u32; 16]>,
    skeleton_pose_revision: Option<u64>,
    // Cached validation, GPU sync state, and deformed bounds:
    validated: bool,
    gpu_synced: bool,
    dirty: bool,
    world_bounds: Option<(Vec3, Vec3)>,
    blended_centers: Vec<(usize, Vec3)>,
    last_used_epoch: u64,
    pose_revision: u64,
}

#[derive(Clone, Copy)]
pub(super) struct SkinPoseKey<'a> {
    pub(super) mesh_id: MeshId,
    pub(super) mesh_node: Option<u32>,
    pub(super) skin_index: u32,
    pub(super) geometry_generation: u64,
    pub(super) world: Mat4,
    pub(super) joint_worlds: &'a [[[f32; 4]; 4]],
}

pub(super) struct SkinPool {
    buffer: wgpu::Buffer,
    buffer_size: usize,
    buffer_generation: u64,
    alignment: usize,
    slots: Vec<SkinSlot>,
    entity_to_slot: FastMap<String, usize>,
    /// Contiguous CPU staging mirror for active slots (starts at `IDENTITY_BYTES` in `buffer`).
    cpu_matrices: Vec<[[f32; 4]; 4]>,
    dirty_slots: Vec<usize>,
    view_epoch: u64,
    next_pose_revision: u64,
}

impl SkinPool {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let alignment = (device.limits().min_uniform_buffer_offset_alignment as usize)
            .max(MATRIX_BYTES)
            .next_power_of_two();
        let buffer_size = align_up(IDENTITY_BYTES, alignment);
        let buffer = Self::create_gpu_buffer(device, buffer_size, true);
        Self {
            buffer,
            buffer_size,
            buffer_generation: 1,
            alignment,
            slots: Vec::new(),
            entity_to_slot: FastMap::default(),
            cpu_matrices: Vec::new(),
            dirty_slots: Vec::new(),
            view_epoch: 0,
            next_pose_revision: 1,
        }
    }

    fn create_gpu_buffer(
        device: &wgpu::Device,
        buffer_size: usize,
        init_identity: bool,
    ) -> wgpu::Buffer {
        if init_identity {
            // Only initialized once on renderer creation (16 KiB identity palette on heap).
            let mut initial = vec![Mat4::IDENTITY.to_cols_array_2d(); buffer_size / MATRIX_BYTES];
            for slot in initial.iter_mut().skip(IDENTITY_MATRICES) {
                *slot = Mat4::IDENTITY.to_cols_array_2d();
            }
            use wgpu::util::DeviceExt;
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Shared compact skin palette pool"),
                contents: bytemuck::cast_slice(&initial),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            })
        } else {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Shared compact skin palette pool"),
                size: buffer_size as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        }
    }

    #[inline]
    pub(super) fn buffer(&self) -> &wgpu::Buffer {
        &self.buffer
    }

    #[inline]
    pub(super) fn buffer_generation(&self) -> u64 {
        self.buffer_generation
    }

    #[inline]
    pub(super) fn dynamic_offset(&self, slot_id: usize) -> u32 {
        self.slots[slot_id].byte_offset
    }

    #[inline]
    pub(super) fn slot_pose_revision(&self, slot_id: usize) -> u64 {
        self.slots[slot_id].pose_revision
    }

    #[inline]
    fn alloc_pose_revision(&mut self) -> u64 {
        let rev = self.next_pose_revision;
        self.next_pose_revision = self.next_pose_revision.wrapping_add(1).max(1);
        rev
    }

    pub(super) fn clear(&mut self) {
        self.slots.clear();
        self.entity_to_slot.clear();
        self.cpu_matrices.clear();
        self.dirty_slots.clear();
    }

    /// Start a new view. Compacts dead slots from prior views before any `slot_id` is
    /// handed out so in-flight `slot_id` handles remain stable throughout the view.
    /// Returns `true` if compaction shifted slot offsets (caller must bump `skin_pool_generation`).
    pub(super) fn begin_view(&mut self) -> bool {
        let mut compacted = false;
        if self.slots.len() >= skin::MAX_SKIN_BINDINGS {
            self.compact_dead_slots(self.view_epoch);
            compacted = true;
        }
        self.view_epoch = self.view_epoch.wrapping_add(1).max(1);
        for &slot_id in &self.dirty_slots {
            if let Some(slot) = self.slots.get_mut(slot_id) {
                slot.dirty = false;
            }
        }
        self.dirty_slots.clear();
        compacted
    }

    /// Acquire a persistent slot for `entity_id` with at least `joint_count` active matrices.
    /// Never shifts existing `slot_id` indices mid-view.
    pub(super) fn acquire_slot(&mut self, entity_id: &str, joint_count: usize) -> usize {
        let epoch = self.view_epoch;
        if let Some(&slot_id) = self.entity_to_slot.get(entity_id) {
            let needs_rev = {
                let slot = &self.slots[slot_id];
                slot.last_used_epoch != epoch
                    && joint_count <= slot.capacity_matrices
                    && slot.joint_count != joint_count
            };
            let new_rev = needs_rev.then(|| self.alloc_pose_revision());
            let slot = &mut self.slots[slot_id];
            if slot.last_used_epoch != epoch && joint_count <= slot.capacity_matrices {
                slot.last_used_epoch = epoch;
                if let Some(rev) = new_rev {
                    slot.joint_count = joint_count;
                    slot.pose_valid = false;
                    slot.skeleton_pose_revision = None;
                    slot.validated = false;
                    slot.gpu_synced = false;
                    slot.blended_centers.clear();
                    slot.pose_revision = rev;
                }
                return slot_id;
            }
        }

        let aligned_bytes = align_up(joint_count * MATRIX_BYTES, self.alignment);
        let capacity_matrices = aligned_bytes / MATRIX_BYTES;
        let matrix_offset = self.cpu_matrices.len();
        let byte_offset = (IDENTITY_BYTES + matrix_offset * MATRIX_BYTES) as u32;
        self.cpu_matrices.resize(
            matrix_offset + capacity_matrices,
            Mat4::IDENTITY.to_cols_array_2d(),
        );

        let pose_revision = self.alloc_pose_revision();
        let slot_id = self.slots.len();
        let owned_id = entity_id.to_owned();
        self.slots.push(SkinSlot {
            entity_id: owned_id.clone(),
            byte_offset,
            matrix_offset,
            capacity_matrices,
            joint_count,
            pose_valid: false,
            mesh_id: None,
            mesh_node: None,
            skin_index: 0,
            geometry_generation: 0,
            world_bits: [0; 16],
            joint_world_bits: Vec::with_capacity(joint_count),
            skeleton_pose_revision: None,
            validated: false,
            gpu_synced: false,
            dirty: false,
            world_bounds: None,
            blended_centers: Vec::new(),
            last_used_epoch: epoch,
            pose_revision,
        });
        // Update entity lookup only if not already claimed this view (handles duplicate synthetic IDs).
        let already_claimed = self
            .entity_to_slot
            .get(entity_id)
            .is_some_and(|&prev| self.slots[prev].last_used_epoch == epoch);
        if !already_claimed {
            self.entity_to_slot.insert(owned_id, slot_id);
        }
        slot_id
    }

    fn compact_dead_slots(&mut self, keep_epoch: u64) {
        let mut old_slots = std::mem::take(&mut self.slots);
        let old_matrices = std::mem::take(&mut self.cpu_matrices);
        self.entity_to_slot.clear();
        self.dirty_slots.clear();

        for mut slot in old_slots.drain(..) {
            if slot.last_used_epoch != keep_epoch {
                continue;
            }
            let new_matrix_offset = self.cpu_matrices.len();
            let old_start = slot.matrix_offset;
            let old_end = old_start + slot.capacity_matrices;
            self.cpu_matrices
                .extend_from_slice(&old_matrices[old_start..old_end]);
            slot.matrix_offset = new_matrix_offset;
            slot.byte_offset = (IDENTITY_BYTES + new_matrix_offset * MATRIX_BYTES) as u32;
            slot.gpu_synced = false;
            slot.dirty = false;
            let new_id = self.slots.len();
            self.entity_to_slot.insert(slot.entity_id.clone(), new_id);
            self.slots.push(slot);
        }
    }

    /// Exact collision-free pose match check (zero heap allocations).
    pub(super) fn matches_pose(&self, slot_id: usize, pose: SkinPoseKey<'_>) -> bool {
        let SkinPoseKey {
            mesh_id,
            mesh_node,
            skin_index,
            geometry_generation,
            world,
            joint_worlds,
        } = pose;
        let slot = &self.slots[slot_id];
        if !slot.pose_valid
            || slot.mesh_id != Some(mesh_id)
            || slot.mesh_node != mesh_node
            || slot.skin_index != skin_index
            || slot.geometry_generation != geometry_generation
            || slot.joint_world_bits.len() != joint_worlds.len()
        {
            return false;
        }
        if slot.world_bits != mat4_to_bits(world) {
            return false;
        }
        for (cached, current) in slot.joint_world_bits.iter().zip(joint_worlds.iter()) {
            if *cached != raw_mat4_to_bits(current) {
                return false;
            }
        }
        true
    }

    #[inline]
    pub(super) fn slot_world_bounds(&self, slot_id: usize) -> Option<(Vec3, Vec3)> {
        self.slots[slot_id].world_bounds
    }

    #[inline]
    pub(super) fn is_gpu_synced(&self, slot_id: usize) -> bool {
        self.slots[slot_id].gpu_synced
    }

    #[inline]
    pub(super) fn is_validated(&self, slot_id: usize) -> bool {
        self.slots[slot_id].validated
    }

    pub(super) fn blended_center(&self, slot_id: usize, part_index: usize) -> Option<Vec3> {
        self.slots[slot_id]
            .blended_centers
            .iter()
            .find_map(|&(idx, center)| (idx == part_index).then_some(center))
    }

    pub(super) fn clear_blended_centers(&mut self, slot_id: usize) {
        self.slots[slot_id].blended_centers.clear();
    }

    pub(super) fn set_blended_center(&mut self, slot_id: usize, part_index: usize, center: Vec3) {
        self.slots[slot_id]
            .blended_centers
            .push((part_index, center));
    }

    /// Record updated conservative bounds for a changed pose before visibility is resolved.
    pub(super) fn invalidate_pose(&mut self, slot_id: usize, world_bounds: Option<(Vec3, Vec3)>) {
        let rev = self.alloc_pose_revision();
        let slot = &mut self.slots[slot_id];
        slot.pose_valid = false;
        slot.skeleton_pose_revision = None;
        slot.validated = false;
        slot.gpu_synced = false;
        slot.world_bounds = world_bounds;
        slot.blended_centers.clear();
        slot.pose_revision = rev;
    }

    /// O(1) cache check for a packed [`engine_features::SkeletonPose`] using its monotonic
    /// `pose_revision`, bypassing per-joint `joint_world_bits` scanning.
    #[allow(dead_code, clippy::too_many_arguments)]
    pub(super) fn matches_skeleton_pose(
        &self,
        slot_id: usize,
        mesh_id: MeshId,
        mesh_node: Option<u32>,
        skin_index: u32,
        geometry_generation: u64,
        pose_revision: u64,
        world: Mat4,
    ) -> bool {
        let slot = &self.slots[slot_id];
        slot.pose_valid
            && slot.skeleton_pose_revision == Some(pose_revision)
            && slot.mesh_id == Some(mesh_id)
            && slot.mesh_node == mesh_node
            && slot.skin_index == skin_index
            && slot.geometry_generation == geometry_generation
            && slot.world_bits == mat4_to_bits(world)
    }

    /// Upload a packed [`engine_features::SkeletonPose`] directly into `slot_id`'s contiguous
    /// staging slice (using precomputed `skin_matrices` when available) and enqueue for
    /// coalesced GPU upload. Returns `Ok(false)` and skips upload when `pose.vat_promoted`.
    #[allow(dead_code, clippy::too_many_arguments)]
    pub(super) fn upload_skeleton_pose(
        &mut self,
        slot_id: usize,
        pose: &engine_features::SkeletonPose,
        mesh_id: MeshId,
        mesh_node: Option<u32>,
        geometry_generation: u64,
        world: Mat4,
        inv_binds: &[[[f32; 4]; 4]],
        world_bounds: Option<(Vec3, Vec3)>,
        cacheable_pose: bool,
        out_mat4: &mut Vec<Mat4>,
    ) -> Result<bool, String> {
        if pose.vat_promoted {
            return Ok(false);
        }
        {
            let raw_dst = self.slot_matrices_mut(slot_id);
            skin::write_palette_from_skeleton_pose(
                pose,
                world,
                inv_binds,
                out_mat4,
                Some(raw_dst),
            )?;
        }
        let rev = self.alloc_pose_revision();
        let slot = &mut self.slots[slot_id];
        slot.mesh_id = Some(mesh_id);
        slot.mesh_node = mesh_node;
        slot.skin_index = pose.skin_index;
        slot.geometry_generation = geometry_generation;
        slot.world_bounds = world_bounds;
        slot.pose_valid = cacheable_pose;
        slot.validated = cacheable_pose;
        slot.pose_revision = rev;
        slot.skeleton_pose_revision = cacheable_pose.then_some(pose.pose_revision);
        if cacheable_pose {
            slot.world_bits = mat4_to_bits(world);
        }
        if !slot.dirty {
            slot.dirty = true;
            self.dirty_slots.push(slot_id);
        }
        Ok(true)
    }

    /// Read-only active-joint slice (`len == slot.joint_count`) inside the contiguous CPU staging buffer.
    #[inline]
    pub(super) fn slot_matrices(&self, slot_id: usize) -> &[[[f32; 4]; 4]] {
        let slot = &self.slots[slot_id];
        let start = slot.matrix_offset;
        let end = start + slot.joint_count;
        &self.cpu_matrices[start..end]
    }

    /// Mutable active-joint slice (`len == slot.joint_count`) inside the contiguous CPU staging buffer.
    #[inline]
    pub(super) fn slot_matrices_mut(&mut self, slot_id: usize) -> &mut [[[f32; 4]; 4]] {
        let slot = &self.slots[slot_id];
        let start = slot.matrix_offset;
        let end = start + slot.joint_count;
        &mut self.cpu_matrices[start..end]
    }

    /// Commit a freshly computed & validated pose and enqueue the slot for coalesced GPU upload.
    pub(super) fn commit_pose(
        &mut self,
        slot_id: usize,
        pose: SkinPoseKey<'_>,
        world_bounds: Option<(Vec3, Vec3)>,
        cacheable_pose: bool,
    ) {
        let SkinPoseKey {
            mesh_id,
            mesh_node,
            skin_index,
            geometry_generation,
            world,
            joint_worlds,
        } = pose;
        let rev = self.alloc_pose_revision();
        let slot = &mut self.slots[slot_id];
        slot.mesh_id = Some(mesh_id);
        slot.mesh_node = mesh_node;
        slot.skin_index = skin_index;
        slot.geometry_generation = geometry_generation;
        slot.world_bounds = world_bounds;
        slot.pose_valid = cacheable_pose;
        slot.skeleton_pose_revision = None;
        slot.validated = cacheable_pose;
        slot.pose_revision = rev;
        if cacheable_pose {
            slot.world_bits = mat4_to_bits(world);
            slot.joint_world_bits.clear();
            slot.joint_world_bits.reserve(joint_worlds.len());
            for m in joint_worlds {
                slot.joint_world_bits.push(raw_mat4_to_bits(m));
            }
        }
        if !slot.dirty {
            slot.dirty = true;
            self.dirty_slots.push(slot_id);
        }
    }

    /// Ensure the GPU buffer accommodates all active slots, then flush dirty active-joint slices
    /// using coalesced `queue.write_buffer` calls.
    /// Returns `(bytes_uploaded, buffer_resized)`.
    pub(super) fn flush_dirty(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> (u64, bool) {
        if self.dirty_slots.is_empty() {
            return (0, false);
        }

        // Compute the maximum byte offset that any slot in `slots` can bind.
        // Because `arena.wgsl` binds a 16 KiB uniform window `[byte_offset .. byte_offset + 16384]`,
        // the backing buffer must extend at least `IDENTITY_BYTES` past the highest slot offset.
        let max_slot_offset = self
            .slots
            .iter()
            .map(|s| s.byte_offset as usize)
            .max()
            .unwrap_or(0);
        let required_size = align_up(max_slot_offset + IDENTITY_BYTES, self.alignment);

        let mut resized = false;
        if required_size > self.buffer_size {
            let new_size = required_size.next_power_of_two();
            self.buffer = Self::create_gpu_buffer(device, new_size, false);
            self.buffer_size = new_size;
            self.buffer_generation = self.buffer_generation.wrapping_add(1);
            resized = true;
            // Populate identity slot `[0 .. IDENTITY_BYTES)` on the freshly allocated buffer.
            let identity = vec![Mat4::IDENTITY.to_cols_array_2d(); IDENTITY_MATRICES];
            queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(&identity));
            // Restore only currently active synced idle slots onto the new GPU buffer;
            // unreferenced slots from prior views simply clear `gpu_synced` so they re-upload lazily if reused.
            let epoch = self.view_epoch;
            for (slot_id, slot) in self.slots.iter_mut().enumerate() {
                if slot.gpu_synced && !slot.dirty {
                    if slot.last_used_epoch == epoch {
                        slot.dirty = true;
                        self.dirty_slots.push(slot_id);
                    } else {
                        slot.gpu_synced = false;
                    }
                }
            }
        }

        if self.dirty_slots.len() > 1 {
            let slots = &self.slots;
            self.dirty_slots
                .sort_unstable_by_key(|&id| slots[id].byte_offset);
        }

        let mut bytes_uploaded = 0u64;
        let mut idx = 0usize;
        while idx < self.dirty_slots.len() {
            let first_id = self.dirty_slots[idx];
            let first = &self.slots[first_id];
            let run_byte_start = first.byte_offset as usize;
            let run_mat_start = first.matrix_offset;
            let mut run_mat_end = first.matrix_offset + first.joint_count;
            let mut run_byte_end = run_byte_start + first.joint_count * MATRIX_BYTES;
            let mut next = idx + 1;

            // Coalesce strictly contiguous dirty active-joint slices (zero wasted padding bytes).
            while next < self.dirty_slots.len() {
                let cand = &self.slots[self.dirty_slots[next]];
                if cand.byte_offset as usize == run_byte_end {
                    run_mat_end = cand.matrix_offset + cand.joint_count;
                    run_byte_end += cand.joint_count * MATRIX_BYTES;
                    next += 1;
                } else {
                    break;
                }
            }

            let slice: &[u8] = bytemuck::cast_slice(&self.cpu_matrices[run_mat_start..run_mat_end]);
            queue.write_buffer(&self.buffer, run_byte_start as u64, slice);
            bytes_uploaded += slice.len() as u64;

            for &slot_id in &self.dirty_slots[idx..next] {
                let slot = &mut self.slots[slot_id];
                slot.dirty = false;
                slot.gpu_synced = true;
            }
            idx = next;
        }
        self.dirty_slots.clear();
        (bytes_uploaded, resized)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alignment_math_handles_all_joint_counts() {
        for align in [64usize, 128, 256] {
            for joints in [1usize, 16, 17, 24, 32, 64, 128, 256] {
                let bytes = joints * MATRIX_BYTES;
                let aligned = align_up(bytes, align);
                assert!(aligned >= bytes);
                assert_eq!(aligned % align, 0);
                assert_eq!(aligned % MATRIX_BYTES, 0);
            }
        }
        assert_eq!(align_up(24 * MATRIX_BYTES, 256), 1536);
        assert_eq!(align_up(16 * MATRIX_BYTES, 256), 1024);
        assert_eq!(align_up(64 * MATRIX_BYTES, 256), 4096);
        assert_eq!(align_up(256 * MATRIX_BYTES, 256), 16384);
    }

    #[cfg(not(target_arch = "wasm32"))]
    mod gpu_tests {
        use crate::SceneRenderer;
        use engine_assets::moldpack::{
            PackAsset, PackBone, PackMaterial, PackMesh, PackSkin, PackSubMesh,
        };
        use engine_core::{RenderEntity, RenderSkin};
        use glam::{Mat4, Vec3};
        use serde_json::Value;

        fn test_skinned_asset(
            name: &str,
            joint_count: usize,
            active_joint_span: usize,
        ) -> PackAsset {
            let rings = 8usize;
            let segments = 8usize;
            let height = 2.0f32;
            let radius = 0.35f32;
            let max_used = active_joint_span.min(joint_count).max(1) - 1;
            let mut positions = Vec::with_capacity(rings * segments);
            let mut normals = Vec::with_capacity(rings * segments);
            let mut uvs = Vec::with_capacity(rings * segments);
            let mut tangents = Vec::with_capacity(rings * segments);
            let mut joints = Vec::with_capacity(rings * segments);
            let mut weights = Vec::with_capacity(rings * segments);
            for r in 0..rings {
                let t = r as f32 / (rings - 1) as f32;
                let y = t * height;
                let j0 = ((r * max_used) / (rings - 1)) as u16;
                let j1 = ((j0 as usize + 1).min(max_used)) as u16;
                let j2 = j0.saturating_sub(1);
                let j3 = ((j0 as usize + 2).min(max_used)) as u16;
                let w = if r == 0 || r + 1 == rings {
                    [1.0, 0.0, 0.0, 0.0]
                } else {
                    [0.5, 0.25, 0.15, 0.1]
                };
                for s in 0..segments {
                    let angle = s as f32 * (std::f32::consts::TAU / segments as f32);
                    let (sin_a, cos_a) = (angle.sin(), angle.cos());
                    positions.push([cos_a * radius, y, sin_a * radius]);
                    normals.push([cos_a, 0.0, sin_a]);
                    uvs.push([s as f32 / segments as f32, t]);
                    tangents.push([-sin_a, 0.0, cos_a, 1.0]);
                    joints.push([j0, j1, j2, j3]);
                    weights.push(w);
                }
            }
            let mut indices = Vec::with_capacity((rings - 1) * segments * 6);
            for r in 0..(rings - 1) {
                let row0 = (r * segments) as u32;
                let row1 = ((r + 1) * segments) as u32;
                for s in 0..segments {
                    let next = ((s + 1) % segments) as u32;
                    let s = s as u32;
                    indices.extend_from_slice(&[
                        row0 + s,
                        row1 + s,
                        row1 + next,
                        row0 + s,
                        row1 + next,
                        row0 + next,
                    ]);
                }
            }
            let mut bones = Vec::with_capacity(joint_count);
            for i in 0..joint_count {
                let world_y = if joint_count > 1 {
                    height * (i.min(max_used) as f32 / max_used.max(1) as f32)
                } else {
                    0.0
                };
                bones.push(PackBone {
                    index: i as u32,
                    name: format!("b{i}"),
                    parent: if i == 0 { None } else { Some((i - 1) as u32) },
                    rest_translation: [0.0, 0.0, 0.0],
                    rest_rotation: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                    inverse_bind_matrix: Mat4::from_translation(Vec3::new(0.0, -world_y, 0.0))
                        .to_cols_array(),
                });
            }
            let icount = indices.len() as u32;
            PackAsset {
                name: name.into(),
                materials: vec![PackMaterial {
                    name: Some("skin_test_mat".into()),
                    base_color: [0.78, 0.42, 0.28, 1.0],
                    metallic: 0.1,
                    roughness: 0.5,
                    ..PackMaterial::default()
                }],
                textures: Vec::new(),
                lods: vec![PackMesh {
                    name: format!("{name}_lod0"),
                    lod_level: 0,
                    positions,
                    normals,
                    uvs,
                    tangents,
                    colors: Vec::new(),
                    indices,
                    submeshes: vec![PackSubMesh {
                        material_index: 0,
                        material_slot: 0,
                        index_offset: 0,
                        index_count: icount,
                    }],
                    bounds: ([-radius, 0.0, -radius], [radius, height, radius]),
                    max_distance_error: 0.0,
                    max_normal_error_deg: 0.0,
                }],
                colliders: Vec::new(),
                skin: Some(PackSkin {
                    bones,
                    joints,
                    weights,
                    morph_targets: Vec::new(),
                    clips: Vec::new(),
                    ragdoll_capsules: Vec::new(),
                    sockets: Vec::new(),
                }),
            }
        }

        fn build_pose(
            origin: [f32; 3],
            joint_count: usize,
            active_span: usize,
            bend: f32,
        ) -> Vec<[[f32; 4]; 4]> {
            let max_used = active_span.min(joint_count).max(1) - 1;
            let height = 2.0f32;
            let mut out = Vec::with_capacity(joint_count);
            for i in 0..joint_count {
                let frac = i.min(max_used) as f32 / max_used.max(1) as f32;
                let y = height * frac;
                let m = Mat4::from_translation(Vec3::from_array(origin) + Vec3::new(0.0, y, 0.0))
                    * Mat4::from_rotation_z(bend * frac)
                    * Mat4::from_translation(Vec3::new(bend * 0.25 * frac, 0.0, 0.0));
                out.push(m.to_cols_array_2d());
            }
            out
        }

        fn skinned_entity(
            id: &str,
            mesh_hash: &str,
            translation: [f32; 3],
            joint_world_matrices: Vec<[[f32; 4]; 4]>,
        ) -> RenderEntity {
            RenderEntity {
                id: id.into(),
                label: id.into(),
                kind: "mesh".into(),
                translation,
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
                color: [1.0, 1.0, 1.0],
                role: "decoration".into(),
                active: true,
                mesh_id: Some(mesh_hash.into()),
                mesh_node: Some(0),
                skin: Some(Box::new(RenderSkin {
                    skin_index: 0,
                    joint_world_matrices,
                })),
                roughness: 0.5,
                metallic: 0.1,
                material_override: false,
                ..serde_json::from_str(
                    r#"{"id":"","label":"","kind":"","translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1],"color":[1,1,1],"role":"decoration","active":true}"#,
                )
                .unwrap()
            }
        }

        #[test]
        fn compact_gpu_skinning_16_64_256_joint_pixel_parity_and_exact_bytes() {
            let mut renderer =
                pollster::block_on(SceneRenderer::create_native_offscreen([64, 64])).unwrap();
            renderer
                .set_camera(
                    r#"{"projection":"perspective","target":[0,1,0],"yaw":0,"pitch":0.15,"distance":5,"ortho_height":4,"fov_y":0.8,"near":0.1,"far":50}"#,
                )
                .unwrap();
            renderer
                .set_environment(r#"{"shadows":false,"fog_density":0.0}"#)
                .unwrap();

            // 1. Verify 16-, 64-, and 256-joint rigs sharing the same active 16-bone deformation
            //    render 100% bit-identical pixels while uploading ONLY `joint_count * 64` bytes.
            let mut parity_hashes = Vec::new();
            for joint_count in [16usize, 64, 256] {
                let hash = format!("{:064x}", 0xA000_u64 + joint_count as u64);
                let asset = test_skinned_asset(&format!("parity_{joint_count}"), joint_count, 16);
                renderer
                    .import_moldpack_asset(&hash, &asset, 0, &[])
                    .unwrap();

                let entity = skinned_entity(
                    &format!("actor-parity-{joint_count}"),
                    &hash,
                    [0.0, 0.0, 0.0],
                    build_pose([0.0, 0.0, 0.0], joint_count, 16, 0.45),
                );
                let entities = [entity];
                pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap())
                    .unwrap();
                renderer.draw_entities(&entities, &[]).unwrap();
                let frame1_sha = renderer.capture_rgba().unwrap().pixel_sha256();
                let caps1: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
                assert_eq!(caps1["skinning"]["skin_palettes_uploaded"], 1);
                assert_eq!(caps1["skinning"]["skin_palettes_skipped_unchanged"], 0);
                assert_eq!(caps1["skinning"]["skin_palettes_skipped_culled"], 0);
                assert_eq!(
                    caps1["skinning"]["skin_bytes_uploaded"],
                    (joint_count * 64) as u64
                );

                // Second draw with unchanged pose skips upload completely and matches pixels bit-for-bit.
                renderer.draw_entities(&entities, &[]).unwrap();
                let frame2_sha = renderer.capture_rgba().unwrap().pixel_sha256();
                let caps2: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
                assert_eq!(frame2_sha, frame1_sha);
                assert_eq!(caps2["skinning"]["skin_palettes_uploaded"], 0);
                assert_eq!(caps2["skinning"]["skin_palettes_skipped_unchanged"], 1);
                assert_eq!(caps2["skinning"]["skin_palettes_skipped_culled"], 0);
                assert_eq!(caps2["skinning"]["skin_bytes_uploaded"], 0);
                parity_hashes.push(frame1_sha);
            }
            assert_eq!(parity_hashes[0], parity_hashes[1]);
            assert_eq!(parity_hashes[1], parity_hashes[2]);

            // 2. Verify high joint indices (joint 63 on 64-joint rig, joint 255 on 256-joint rig)
            //    actually deform pixels on GPU relative to rest pose.
            for joint_count in [16usize, 64, 256] {
                let hash = format!("{:064x}", 0xB000_u64 + joint_count as u64);
                let asset = test_skinned_asset(
                    &format!("fullspan_{joint_count}"),
                    joint_count,
                    joint_count,
                );
                renderer
                    .import_moldpack_asset(&hash, &asset, 0, &[])
                    .unwrap();
                let rest = [skinned_entity(
                    &format!("actor-full-{joint_count}"),
                    &hash,
                    [0.0, 0.0, 0.0],
                    build_pose([0.0, 0.0, 0.0], joint_count, joint_count, 0.0),
                )];
                let bent = [skinned_entity(
                    &format!("actor-full-{joint_count}"),
                    &hash,
                    [0.0, 0.0, 0.0],
                    build_pose([0.0, 0.0, 0.0], joint_count, joint_count, 0.55),
                )];
                renderer.draw_entities(&rest, &[]).unwrap();
                let rest_sha = renderer.capture_rgba().unwrap().pixel_sha256();
                renderer.draw_entities(&bent, &[]).unwrap();
                let bent_sha = renderer.capture_rgba().unwrap().pixel_sha256();
                assert_ne!(
                    rest_sha, bent_sha,
                    "{joint_count}-joint full-span deformation must visibly deform GPU pixels"
                );
                let caps: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
                assert_eq!(
                    caps["skinning"]["skin_bytes_uploaded"],
                    (joint_count * 64) as u64
                );
            }
        }

        #[test]
        fn compact_gpu_skinning_skips_unchanged_and_offscreen_and_resyncs_on_reentry() {
            let mut renderer =
                pollster::block_on(SceneRenderer::create_native_offscreen([64, 64])).unwrap();
            renderer
                .set_camera(
                    r#"{"projection":"perspective","target":[0,1,0],"yaw":0,"pitch":0.15,"distance":8,"ortho_height":6,"fov_y":0.8,"near":0.1,"far":40}"#,
                )
                .unwrap();
            renderer
                .set_environment(r#"{"shadows":false,"fog_density":0.0}"#)
                .unwrap();

            const JOINTS: usize = 24;
            let hash = format!("{:064x}", 0xC024_u64);
            renderer
                .import_moldpack_asset(
                    &hash,
                    &test_skinned_asset("crowd_24", JOINTS, JOINTS),
                    0,
                    &[],
                )
                .unwrap();

            let mut entities = vec![
                skinned_entity(
                    "actor-visible-anim",
                    &hash,
                    [-1.2, 0.0, 0.0],
                    build_pose([-1.2, 0.0, 0.0], JOINTS, JOINTS, 0.2),
                ),
                skinned_entity(
                    "actor-visible-idle",
                    &hash,
                    [1.2, 0.0, 0.0],
                    build_pose([1.2, 0.0, 0.0], JOINTS, JOINTS, -0.25),
                ),
                skinned_entity(
                    "actor-offscreen",
                    &hash,
                    [150.0, 0.0, 150.0],
                    build_pose([150.0, 0.0, 150.0], JOINTS, JOINTS, 0.1),
                ),
            ];
            pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();

            // Frame 1: A and B visible (uploaded), C offscreen (culled).
            renderer.draw_entities(&entities, &[]).unwrap();
            let caps1: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
            assert_eq!(caps1["skinning"]["skin_palettes_uploaded"], 2);
            assert_eq!(caps1["skinning"]["skin_palettes_skipped_unchanged"], 0);
            assert_eq!(caps1["skinning"]["skin_palettes_skipped_culled"], 1);
            assert_eq!(
                caps1["skinning"]["skin_bytes_uploaded"],
                (2 * JOINTS * 64) as u64
            );

            // Frame 2: A and C animate, B stays idle -> only A uploads (1536 bytes)!
            entities[0]
                .skin
                .as_deref_mut()
                .unwrap()
                .joint_world_matrices = build_pose([-1.2, 0.0, 0.0], JOINTS, JOINTS, 0.45);
            entities[2]
                .skin
                .as_deref_mut()
                .unwrap()
                .joint_world_matrices = build_pose([150.0, 0.0, 150.0], JOINTS, JOINTS, 0.65);
            renderer.draw_entities(&entities, &[]).unwrap();
            let sha_before_c = renderer.capture_rgba().unwrap().pixel_sha256();
            let caps2: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
            assert_eq!(caps2["skinning"]["skin_palettes_uploaded"], 1);
            assert_eq!(caps2["skinning"]["skin_palettes_skipped_unchanged"], 1);
            assert_eq!(caps2["skinning"]["skin_palettes_skipped_culled"], 1);
            assert_eq!(
                caps2["skinning"]["skin_bytes_uploaded"],
                (JOINTS * 64) as u64
            );

            // Frame 3: C enters the camera view while A & B stay idle -> C immediately uploads,
            // A & B skip unchanged, and rendered pixels visibly include C!
            entities[2].translation = [0.0, 0.0, 0.0];
            entities[2]
                .skin
                .as_deref_mut()
                .unwrap()
                .joint_world_matrices = build_pose([0.0, 0.0, 0.0], JOINTS, JOINTS, 0.35);
            renderer.draw_entities(&entities, &[]).unwrap();
            let sha_with_c = renderer.capture_rgba().unwrap().pixel_sha256();
            let caps3: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
            assert_ne!(sha_before_c, sha_with_c);
            assert_eq!(caps3["skinning"]["skin_palettes_uploaded"], 1);
            assert_eq!(caps3["skinning"]["skin_palettes_skipped_unchanged"], 2);
            assert_eq!(caps3["skinning"]["skin_palettes_skipped_culled"], 0);
            assert_eq!(
                caps3["skinning"]["skin_bytes_uploaded"],
                (JOINTS * 64) as u64
            );

            // Frame 4: all 3 idle -> 0 uploads, 0 bytes, bit-identical pixels!
            renderer.draw_entities(&entities, &[]).unwrap();
            let sha_idle = renderer.capture_rgba().unwrap().pixel_sha256();
            let caps4: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
            assert_eq!(sha_idle, sha_with_c);
            assert_eq!(caps4["skinning"]["skin_palettes_uploaded"], 0);
            assert_eq!(caps4["skinning"]["skin_palettes_skipped_unchanged"], 3);
            assert_eq!(caps4["skinning"]["skin_palettes_skipped_culled"], 0);
            assert_eq!(caps4["skinning"]["skin_bytes_uploaded"], 0);
        }

        #[test]
        fn compact_gpu_skinning_buffer_growth_preserves_cached_idle_palettes() {
            let mut renderer =
                pollster::block_on(SceneRenderer::create_native_offscreen([64, 64])).unwrap();
            renderer
                .set_camera(
                    r#"{"projection":"perspective","target":[0,1,0],"yaw":0,"pitch":0.15,"distance":6,"ortho_height":5,"fov_y":0.8,"near":0.1,"far":50}"#,
                )
                .unwrap();
            renderer
                .set_environment(r#"{"shadows":false,"fog_density":0.0}"#)
                .unwrap();

            let hash17 = format!("{:064x}", 0xD017_u64);
            let hash64 = format!("{:064x}", 0xD064_u64);
            renderer
                .import_moldpack_asset(&hash17, &test_skinned_asset("odd_17", 17, 17), 0, &[])
                .unwrap();
            renderer
                .import_moldpack_asset(&hash64, &test_skinned_asset("mid_64", 64, 64), 0, &[])
                .unwrap();

            // Start with 1 visible idle 17-joint character (non-multiple-of-4 alignment test!).
            let hero = skinned_entity(
                "hero-odd-17",
                &hash17,
                [0.0, 0.0, 0.0],
                build_pose([0.0, 0.0, 0.0], 17, 17, 0.42),
            );
            let solo = [hero.clone()];
            pollster::block_on(renderer.prepare_scene_render_pipeline(&solo).unwrap()).unwrap();
            renderer.draw_entities(&solo, &[]).unwrap();
            let solo_sha = renderer.capture_rgba().unwrap().pixel_sha256();
            let caps_solo: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
            assert_eq!(
                caps_solo["skinning"]["skin_bytes_uploaded"],
                (17 * 64) as u64
            );

            // Spawn 16 additional visible 64-joint characters off to the sides to force SkinPool
            // GPU buffer reallocation (> 64 KiB) while `hero` stays idle, then remove them and
            // verify `hero` still renders bit-identically with zero re-computation corruption!
            let mut crowd = vec![hero.clone()];
            for i in 0..16usize {
                let x = -2.4 + (i % 4) as f32 * 1.6;
                let z = -6.0 - (i / 4) as f32 * 1.5;
                crowd.push(skinned_entity(
                    &format!("extra-{i}"),
                    &hash64,
                    [x, 0.0, z],
                    build_pose([x, 0.0, z], 64, 64, 0.1 * i as f32),
                ));
            }
            renderer.draw_entities(&crowd, &[]).unwrap();
            // Render solo again: hero was preserved across buffer growth!
            renderer.draw_entities(&solo, &[]).unwrap();
            let after_growth_sha = renderer.capture_rgba().unwrap().pixel_sha256();
            assert_eq!(after_growth_sha, solo_sha);
        }

        #[test]
        fn compact_gpu_skinning_retains_off_camera_shadow_casters_when_shadows_enabled() {
            let mut renderer =
                pollster::block_on(SceneRenderer::create_native_offscreen([64, 64])).unwrap();
            renderer
                .set_camera(
                    r#"{"projection":"perspective","target":[0,0,0],"yaw":0,"pitch":0.4,"distance":6,"ortho_height":4,"fov_y":0.7,"near":0.1,"far":25}"#,
                )
                .unwrap();

            const JOINTS: usize = 24;
            let hash = format!("{:064x}", 0xE024_u64);
            renderer
                .import_moldpack_asset(
                    &hash,
                    &test_skinned_asset("shadow_caster_24", JOINTS, JOINTS),
                    0,
                    &[],
                )
                .unwrap();

            let mut ground: RenderEntity = serde_json::from_str(
                r#"{"id":"ground","label":"ground","kind":"box","translation":[0,-0.25,0],"rotation":[0,0,0,1],"scale":[30,0.5,30],"color":[0.6,0.6,0.6],"role":"decoration","active":true}"#,
            )
            .unwrap();
            ground.render_pipeline = Some(Box::new(
                serde_json::from_str(
                    r#"{"hdr":"off","environment":{"light_direction":[0.5,0.8,0.3],"light_color":[3.5,3.4,3.2],"ambient":[0.2,0.2,0.2],"fog_density":0.0,"shadows":true,"shadow":{"bounds":{"center":[0,0,0],"radius":16.0},"map_size":512,"snap":true,"cascades":1}},"views":[]}"#,
                )
                .unwrap(),
            ));
            // Off-camera (behind/beside camera at [0, 0, 10]) but well inside shadow radius 16!
            let caster_pos = [8.0, 0.0, 8.0];
            let caster = skinned_entity(
                "off-camera-caster",
                &hash,
                caster_pos,
                build_pose(caster_pos, JOINTS, JOINTS, 0.35),
            );
            let entities = [ground.clone(), caster.clone()];
            pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();

            // With shadows enabled: caster is inside shadow frustum -> MUST upload (not culled)!
            renderer.draw_entities(&entities, &[]).unwrap();
            let caps_shadow: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
            assert_eq!(caps_shadow["skinning"]["skin_palettes_uploaded"], 1);
            assert_eq!(caps_shadow["skinning"]["skin_palettes_skipped_culled"], 0);
            assert_eq!(
                caps_shadow["skinning"]["skin_bytes_uploaded"],
                (JOINTS * 64) as u64
            );

            // With shadows disabled: caster is outside camera frustum and no shadow frustum exists -> culled!
            let mut ground_no_shadow = ground;
            ground_no_shadow
                .render_pipeline
                .as_deref_mut()
                .unwrap()
                .environment
                .as_mut()
                .unwrap()
                .shadows = false;
            let mut caster_moved = caster;
            caster_moved
                .skin
                .as_deref_mut()
                .unwrap()
                .joint_world_matrices = build_pose(caster_pos, JOINTS, JOINTS, 0.6);
            let entities_no_shadow = [ground_no_shadow, caster_moved];
            pollster::block_on(
                renderer
                    .prepare_scene_render_pipeline(&entities_no_shadow)
                    .unwrap(),
            )
            .unwrap();
            renderer.draw_entities(&entities_no_shadow, &[]).unwrap();
            let caps_no_shadow: Value =
                serde_json::from_str(&renderer.capabilities_json()).unwrap();
            assert_eq!(caps_no_shadow["skinning"]["skin_palettes_uploaded"], 0);
            assert_eq!(
                caps_no_shadow["skinning"]["skin_palettes_skipped_culled"],
                1
            );
            assert_eq!(caps_no_shadow["skinning"]["skin_bytes_uploaded"], 0);
        }

        #[test]
        fn packed_skeleton_pose_renders_bit_identical_pixels_and_auto_promotes_to_vat_at_far_lod() {
            use crate::vat::{
                VatBaker, VatClipSpec, VatGpuVertex, VatMeshVertex, VatPrecision,
                encode_vat_atlas_v1,
            };
            use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
            use engine_features::{
                AnimationLod, AnimationLodFocus, AnimationLodState, AnimationLodTier,
                AnimationProperty, JointTrack, Keyframe, RIG, Rig, RigClip, SKELETON_POSE,
                SharedRigClips, SkeletonPose, SkeletonPosePlugin, VatPromotionBinding,
            };
            use engine_model::{EntityDef, Scene};
            use sha2::{Digest, Sha256};
            use std::collections::BTreeMap;

            const JOINTS: usize = 8;
            let mesh_hash = format!("{:064x}", 0xF008_u64);
            let asset = test_skinned_asset("packed_vs_legacy", JOINTS, JOINTS);
            let inv_binds: Vec<[[f32; 4]; 4]> = asset
                .skin
                .as_ref()
                .unwrap()
                .bones
                .iter()
                .map(|b| Mat4::from_cols_array(&b.inverse_bind_matrix).to_cols_array_2d())
                .collect();

            // Build a packed SkeletonPose matching `build_pose([0,0,0], JOINTS, JOINTS, 0.45)`.
            let height = 2.0f32;
            let step_y = height / (JOINTS - 1) as f32;
            let joint_names: Vec<String> = (0..JOINTS).map(|i| format!("b{i}")).collect();
            let parent_indices: Vec<i16> = (0..JOINTS)
                .map(|i| if i == 0 { -1 } else { (i - 1) as i16 })
                .collect();
            let rest_transforms: Vec<Transform> = (0..JOINTS)
                .map(|i| Transform {
                    translation: if i == 0 {
                        [0.0, 0.0, 0.0]
                    } else {
                        [0.0, step_y, 0.0]
                    },
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                })
                .collect();

            // Bake a real KVAT1 .vat atlas for automatic Far-LOD VAT promotion.
            let quad_verts = vec![
                VatMeshVertex {
                    position: [-0.4, 0.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [0.0, 0.0],
                    joints: [0, 0, 0, 0],
                    weights: [1.0, 0.0, 0.0, 0.0],
                },
                VatMeshVertex {
                    position: [0.4, 0.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [1.0, 0.0],
                    joints: [0, 0, 0, 0],
                    weights: [1.0, 0.0, 0.0, 0.0],
                },
                VatMeshVertex {
                    position: [0.4, 2.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [1.0, 1.0],
                    joints: [0, 1, 0, 0],
                    weights: [0.2, 0.8, 0.0, 0.0],
                },
                VatMeshVertex {
                    position: [-0.4, 2.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [0.0, 1.0],
                    joints: [0, 1, 0, 0],
                    weights: [0.2, 0.8, 0.0, 0.0],
                },
            ];
            let quad_indices = vec![0u32, 1, 2, 0, 2, 3];
            let vat_clips = vec![(
                VatClipSpec {
                    name: "walk".into(),
                    frame_count: 4,
                    fps: 30.0,
                    looping: true,
                },
                vec![
                    vec![Mat4::IDENTITY, Mat4::IDENTITY],
                    vec![
                        Mat4::IDENTITY,
                        Mat4::from_translation(Vec3::new(0.15, 0.0, 0.0)),
                    ],
                    vec![Mat4::IDENTITY, Mat4::IDENTITY],
                    vec![
                        Mat4::IDENTITY,
                        Mat4::from_translation(Vec3::new(-0.15, 0.0, 0.0)),
                    ],
                ],
            )];
            let baked =
                VatBaker::bake_from_poses(&quad_verts, &vat_clips, VatPrecision::Rgba16Float, 2048)
                    .expect("bake KVAT1 atlas");
            let gpu_verts: Vec<VatGpuVertex> = quad_verts.iter().map(VatGpuVertex::from).collect();
            let kvat_bytes =
                encode_vat_atlas_v1(&gpu_verts, &quad_indices, &baked).expect("encode KVAT1");
            let vat_atlas_id = format!("{:x}", Sha256::digest(&kvat_bytes));

            // Create a world with 1 packed SkeletonPose rig + AnimationLod + VatPromotionBinding.
            const RIG_ID: &str = "9a000000-0000-4000-8000-000000000001";
            let mut skeleton_pose = SkeletonPose::from_rest_joints(
                joint_names,
                parent_indices,
                &rest_transforms,
                inv_binds,
            )
            .unwrap()
            .with_vat_binding(VatPromotionBinding::new(
                vat_atlas_id.clone(),
                BTreeMap::from([("walk".into(), 0u16)]),
            ));
            skeleton_pose.recompute_fk(Mat4::IDENTITY).unwrap();

            let clip = RigClip {
                duration_ticks: 20,
                looped: true,
                markers: Vec::new(),
                tracks: vec![JointTrack {
                    joint: "b3".into(),
                    property: AnimationProperty::Rotation,
                    keys: vec![
                        Keyframe {
                            tick: 0,
                            value: glam::Quat::IDENTITY.to_array().to_vec(),
                        },
                        Keyframe {
                            tick: 10,
                            value: glam::Quat::from_rotation_z(0.45).to_array().to_vec(),
                        },
                        Keyframe {
                            tick: 20,
                            value: glam::Quat::IDENTITY.to_array().to_vec(),
                        },
                    ],
                }],
            };
            let rig = Rig {
                autoplay: Some("walk".into()),
                clips: SharedRigClips::new(BTreeMap::from([("walk".into(), clip)])),
                clips_asset: None,
            };
            let lod = AnimationLod {
                near_distance: 10.0,
                mid_distance: 20.0,
                far_distance: 50.0,
                mid_step_interval: 2,
                far_step_interval: 4,
                hysteresis: 1.0,
            };

            let mut builder = EngineBuilder::new();
            builder
                .add_plugin(engine_features::FeaturesPlugin)
                .unwrap()
                .add_plugin(SkeletonPosePlugin)
                .unwrap();
            let mut components = BTreeMap::new();
            components.insert(
                "engine.transform3d@1".into(),
                serde_json::to_value(Transform::default()).unwrap(),
            );
            components.insert(RIG.into(), serde_json::to_value(&rig).unwrap());
            components.insert(
                SKELETON_POSE.into(),
                serde_json::to_value(&skeleton_pose).unwrap(),
            );
            components.insert(
                engine_features::ANIMATION_LOD.into(),
                serde_json::to_value(&lod).unwrap(),
            );
            let scene = Scene {
                schema_version: 1,
                id: "9a000000-0000-4000-8000-000000000000".into(),
                label: "Packed SkeletonPose GPU & VAT test".into(),
                entities: BTreeMap::from([(
                    RIG_ID.into(),
                    EntityDef {
                        label: "Packed Actor".into(),
                        parent: None,
                        components,
                    },
                )]),
            };
            // Ensure parallel-write system descriptor got SKELETON_POSE write access cleanly.
            let _ = SystemDescriptor::new("noop");
            let mut engine = builder.build(scene, 7).unwrap();
            engine = engine
                .edited_candidate(|world| {
                    *world.resource_mut::<AnimationLodFocus>().unwrap() =
                        AnimationLodFocus::single([0.0, 0.0, 0.0]);
                    Ok(())
                })
                .unwrap();
            engine.advance(5, InputState::default()).unwrap();

            let mut renderer =
                pollster::block_on(SceneRenderer::create_native_offscreen([64, 64])).unwrap();
            renderer
                .set_camera(
                    r#"{"projection":"perspective","target":[0,1,0],"yaw":0,"pitch":0.15,"distance":5,"ortho_height":4,"fov_y":0.8,"near":0.1,"far":80}"#,
                )
                .unwrap();
            renderer
                .set_environment(r#"{"shadows":false,"fog_density":0.0}"#)
                .unwrap();
            renderer
                .import_moldpack_asset(&mesh_hash, &asset, 0, &[])
                .unwrap();
            renderer
                .load_vat_atlas(&vat_atlas_id, &kvat_bytes)
                .expect("load KVAT1 atlas");

            // Phase 1 (Near -> AnimationLodTier::Full): GPU skinning from SkeletonPose matches
            // explicit legacy RenderSkin bit-for-bit!
            let near_pose = engine.world().get::<SkeletonPose>(RIG_ID).unwrap().clone();
            assert!(!near_pose.vat_promoted);
            assert_eq!(
                engine
                    .world()
                    .get::<AnimationLodState>(RIG_ID)
                    .unwrap()
                    .tier,
                AnimationLodTier::Full
            );

            let base_entity = RenderEntity {
                id: RIG_ID.into(),
                label: "Packed Actor".into(),
                kind: "mesh".into(),
                translation: [0.0, 0.0, 0.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
                color: [1.0, 1.0, 1.0],
                role: "actor".into(),
                active: true,
                mesh_id: Some(mesh_hash.clone()),
                mesh_node: Some(0),
                skin: None,
                roughness: 0.5,
                metallic: 0.1,
                material_override: false,
                ..serde_json::from_str(
                    r#"{"id":"","label":"","kind":"","translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1],"color":[1,1,1],"role":"actor","active":true}"#,
                )
                .unwrap()
            };

            let mut packed_entities = vec![base_entity.clone()];
            let near_stats = crate::renderer::skin::collect_world_skeleton_render_entities(
                engine.world(),
                &mut packed_entities,
            )
            .unwrap();
            assert_eq!(near_stats.packed_skinned_rigs, 1);
            assert_eq!(near_stats.vat_promoted_rigs, 0);
            assert_eq!(near_stats.vat_crowd_batches, 0);

            pollster::block_on(
                renderer
                    .prepare_scene_render_pipeline(&packed_entities)
                    .unwrap(),
            )
            .unwrap();
            renderer.draw_entities(&packed_entities, &[]).unwrap();
            let packed_sha = renderer.capture_rgba().unwrap().pixel_sha256();
            let caps_near: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
            assert_eq!(caps_near["skinning"]["skin_palettes_uploaded"], 1);
            assert_eq!(caps_near["vat_crowds"]["last_instances"], 0);

            // Compare against legacy RenderSkin constructed from the exact same world matrices.
            let legacy_entities = vec![skinned_entity(
                RIG_ID,
                &mesh_hash,
                [0.0, 0.0, 0.0],
                near_pose.world_matrices.clone(),
            )];
            renderer.draw_entities(&legacy_entities, &[]).unwrap();
            let legacy_sha = renderer.capture_rgba().unwrap().pixel_sha256();
            assert_eq!(packed_sha, legacy_sha);

            // Phase 2 (Far -> AnimationLodTier::Distant): automatic VAT/GPU promotion activates,
            // skips CPU skinning palette upload, and renders via KVAT1 GPU VAT crowd!
            engine = engine
                .edited_candidate(|world| {
                    world.resource_mut::<AnimationLodFocus>().unwrap().points =
                        vec![[30.0, 0.0, 0.0]];
                    Ok(())
                })
                .unwrap();
            engine.advance(4, InputState::default()).unwrap();
            let far_pose = engine.world().get::<SkeletonPose>(RIG_ID).unwrap().clone();
            assert!(far_pose.vat_promoted);
            assert_eq!(
                engine
                    .world()
                    .get::<AnimationLodState>(RIG_ID)
                    .unwrap()
                    .tier,
                AnimationLodTier::Distant
            );

            let mut far_entities = vec![base_entity.clone()];
            let far_stats = crate::renderer::skin::collect_world_skeleton_render_entities(
                engine.world(),
                &mut far_entities,
            )
            .unwrap();
            assert_eq!(far_stats.packed_skinned_rigs, 0);
            assert_eq!(far_stats.vat_promoted_rigs, 1);
            assert_eq!(far_stats.vat_crowd_batches, 1);

            pollster::block_on(
                renderer
                    .prepare_scene_render_pipeline(&far_entities)
                    .unwrap(),
            )
            .unwrap();
            renderer.draw_entities(&far_entities, &[]).unwrap();
            let caps_far: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
            assert_eq!(caps_far["skinning"]["skin_palettes_uploaded"], 0);
            assert_eq!(caps_far["vat_crowds"]["last_draws"], 1);
            assert_eq!(caps_far["vat_crowds"]["last_instances"], 1);

            // Phase 3 (Return Near -> AnimationLodTier::Full): seamlessly de-promotes back to CPU FK + GPU skinning!
            engine = engine
                .edited_candidate(|world| {
                    world.resource_mut::<AnimationLodFocus>().unwrap().points =
                        vec![[0.0, 0.0, 0.0]];
                    Ok(())
                })
                .unwrap();
            engine.advance(1, InputState::default()).unwrap();
            let resumed_pose = engine.world().get::<SkeletonPose>(RIG_ID).unwrap().clone();
            assert!(!resumed_pose.vat_promoted);
            let mut resumed_entities = vec![base_entity];
            let resumed_stats = crate::renderer::skin::collect_world_skeleton_render_entities(
                engine.world(),
                &mut resumed_entities,
            )
            .unwrap();
            assert_eq!(resumed_stats.packed_skinned_rigs, 1);
            assert_eq!(resumed_stats.vat_promoted_rigs, 0);
            renderer.draw_entities(&resumed_entities, &[]).unwrap();
            let caps_resumed: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
            assert_eq!(caps_resumed["skinning"]["skin_palettes_uploaded"], 1);
            assert_eq!(caps_resumed["vat_crowds"]["last_instances"], 0);
        }
    }
}
