//! Content-addressed GPU material storage buffer table with dirty-slot coalescing.
//!
//! Packs admitted PBR and toon material parameters into a single persistent GPU
//! storage buffer (`STORAGE | COPY_DST`) up to [`MAX_MATERIAL_TABLE_ENTRIES`] dense
//! slots. Identical material parameter payloads deduplicate to the same slot, and
//! [`GpuMaterialTable::flush`] merges contiguous dirty slot ranges so steady-state
//! frames upload zero bytes.
//!
//! Adapters without shader-stage storage buffers (such as WebGL2) degrade gracefully
//! to a zero-allocation disabled table (`supported == false`).

use bytemuck::{Pod, Zeroable};
use serde::Serialize;
use std::collections::HashMap;

/// Maximum number of deduplicated material slots backed by a single [`GpuMaterialTable`].
pub const MAX_MATERIAL_TABLE_ENTRIES: usize = 4096;

/// Number of `u32` words in `material::Values::parameters` (208 bytes).
pub const MATERIAL_PARAMETER_WORDS: usize = 52;

/// Number of `u32` words in `toon::part_parameters` (`renderer_toon::PARAMETER_COUNT`, 224 bytes).
pub const TOON_PARAMETER_WORDS: usize = 56;

/// Number of trailing `u32` words padding [`GpuMaterialEntry`] to 512 bytes
/// (16-byte WGSL storage stride aligned and 256-byte uniform/storage offset aligned).
pub const MATERIAL_RESERVED_WORDS: usize = 12;

/// Number of `u32` words in `MaterialKey::environment_parameters` (208 bytes).
pub const ENVIRONMENT_PARAMETER_WORDS: usize = 52;

/// Bindless material feature & sRGB-decode bitmask flags packed in `GpuMaterialEntry::tex_aux[1]`.
pub const MATERIAL_FLAG_HAS_BASE_COLOR: u32 = 1 << 0;
pub const MATERIAL_FLAG_HAS_NORMAL: u32 = 1 << 1;
pub const MATERIAL_FLAG_HAS_MR: u32 = 1 << 2;
pub const MATERIAL_FLAG_HAS_EMISSIVE: u32 = 1 << 3;
pub const MATERIAL_FLAG_HAS_OCCLUSION: u32 = 1 << 4;
pub const MATERIAL_FLAG_HAS_ENV: u32 = 1 << 5;
pub const MATERIAL_FLAG_HAS_LIGHTMAP: u32 = 1 << 6;
pub const MATERIAL_FLAG_SRGB_BASE_COLOR: u32 = 1 << 8;
pub const MATERIAL_FLAG_SRGB_EMISSIVE: u32 = 1 << 9;
pub const MATERIAL_FLAG_SRGB_ENV: u32 = 1 << 10;
pub const MATERIAL_FLAG_SRGB_LIGHTMAP: u32 = 1 << 11;

/// Packed 512-byte GPU material parameter entry (16-byte and 256-byte aligned).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Pod, Zeroable)]
pub struct GpuMaterialEntry {
    /// Packed PBR, alpha, occlusion, and five texture transform parameter lanes (208 bytes).
    pub parameters: [u32; MATERIAL_PARAMETER_WORDS],
    /// Packed toon threshold, band, palette, dither, and glint parameter lanes (224 bytes).
    pub toon_parameters: [u32; TOON_PARAMETER_WORDS],
    /// Bindless texture descriptor array slot indices (16 bytes):
    /// `[base_color_slot, normal_slot, metallic_roughness_slot, emissive_slot]`.
    pub tex_slots: [u32; 4],
    /// Auxiliary bindless descriptor metadata (16 bytes):
    /// `[occlusion_slot, flags, 0, 0]`.
    pub tex_aux: [u32; 4],
    /// Reserved zero-initialized extension lanes padding the entry to 512 bytes (48 bytes).
    pub reserved: [u32; MATERIAL_RESERVED_WORDS],
}

const ENTRY_BYTES: usize = std::mem::size_of::<GpuMaterialEntry>();
const _: () = assert!(ENTRY_BYTES == 512);
const _: () = assert!(ENTRY_BYTES.is_multiple_of(16));
const _: () = assert!(ENTRY_BYTES.is_multiple_of(256));
const _: () = assert!(std::mem::offset_of!(GpuMaterialEntry, parameters) == 0);
const _: () = assert!(std::mem::offset_of!(GpuMaterialEntry, toon_parameters) == 208);
const _: () = assert!(std::mem::offset_of!(GpuMaterialEntry, tex_slots) == 432);
const _: () = assert!(std::mem::offset_of!(GpuMaterialEntry, tex_aux) == 448);
const _: () = assert!(std::mem::offset_of!(GpuMaterialEntry, reserved) == 464);

impl Default for GpuMaterialEntry {
    #[inline]
    fn default() -> Self {
        Self::zeroed()
    }
}

impl GpuMaterialEntry {
    /// Build a canonical material table entry from packed PBR and toon parameter lanes
    /// with all bindless texture slots defaulted to fallback slot `0`.
    #[inline]
    pub const fn new(
        parameters: [u32; MATERIAL_PARAMETER_WORDS],
        toon_parameters: [u32; TOON_PARAMETER_WORDS],
    ) -> Self {
        Self::with_textures(parameters, toon_parameters, [0; 4], 0, 0)
    }

    /// Build a canonical material table entry packing PBR parameters, toon parameters,
    /// `[base_color, normal, metallic_roughness, emissive]` bindless texture slots,
    /// `occlusion_slot`, and `flags`.
    #[inline]
    pub const fn with_textures(
        parameters: [u32; MATERIAL_PARAMETER_WORDS],
        toon_parameters: [u32; TOON_PARAMETER_WORDS],
        tex_slots: [u32; 4],
        occlusion_slot: u32,
        flags: u32,
    ) -> Self {
        Self {
            parameters,
            toon_parameters,
            tex_slots,
            tex_aux: [occlusion_slot, flags, 0, 0],
            reserved: [0; MATERIAL_RESERVED_WORDS],
        }
    }

    /// Build a bindless full-PBR material table entry packing `parameters`, 52-word IBL/lightmap
    /// `environment_parameters` (stored in the first 52 words of `toon_parameters`, which are
    /// unused by PBR materials), `[base_color, normal, metallic_roughness, emissive]` slots, and
    /// `[occlusion_slot, flags, env_slot, lightmap_slot]`.
    #[inline]
    pub fn with_bindless_pbr(
        parameters: [u32; MATERIAL_PARAMETER_WORDS],
        environment_parameters: [u32; ENVIRONMENT_PARAMETER_WORDS],
        tex_slots: [u32; 4],
        occlusion_slot: u32,
        flags: u32,
        env_slot: u32,
        lightmap_slot: u32,
    ) -> Self {
        let mut toon_or_env = [0u32; TOON_PARAMETER_WORDS];
        toon_or_env[..ENVIRONMENT_PARAMETER_WORDS].copy_from_slice(&environment_parameters);
        Self {
            parameters,
            toon_parameters: toon_or_env,
            tex_slots,
            tex_aux: [occlusion_slot, flags, env_slot, lightmap_slot],
            reserved: [0; MATERIAL_RESERVED_WORDS],
        }
    }

    /// Bindless slot index for the base-color map (`0` = white fallback).
    #[inline]
    pub const fn base_color_slot(&self) -> u32 {
        self.tex_slots[0]
    }

    /// Bindless slot index for the normal map (`0` = fallback).
    #[inline]
    pub const fn normal_slot(&self) -> u32 {
        self.tex_slots[1]
    }

    /// Bindless slot index for the metallic-roughness map (`0` = white fallback).
    #[inline]
    pub const fn metallic_roughness_slot(&self) -> u32 {
        self.tex_slots[2]
    }

    /// Bindless slot index for the emissive map (`0` = white fallback).
    #[inline]
    pub const fn emissive_slot(&self) -> u32 {
        self.tex_slots[3]
    }

    /// Bindless slot index for the ambient-occlusion map (`0` = white fallback).
    #[inline]
    pub const fn occlusion_slot(&self) -> u32 {
        self.tex_aux[0]
    }

    /// Packed bindless material flags lane.
    #[inline]
    pub const fn flags(&self) -> u32 {
        self.tex_aux[1]
    }
}

/// Telemetry snapshot reported in `SceneRenderer::capabilities_json()["material_table"]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct GpuMaterialTableStats {
    pub supported: bool,
    pub entries: usize,
    pub capacity: usize,
    pub dedup_hits: u64,
    pub uploads: u64,
    pub uploaded_bytes: u64,
    pub skipped_unchanged_frames: u64,
    pub gpu_bytes: usize,
}

/// Pure-CPU deterministic slot allocator, content deduplicator, and dirty-range tracker
/// backing [`GpuMaterialTable`].
#[derive(Debug)]
struct MaterialTableStore {
    capacity: usize,
    slots: Vec<GpuMaterialEntry>,
    occupied: Vec<bool>,
    dirty: Vec<bool>,
    dirty_count: usize,
    live_count: usize,
    free_list: Vec<u32>,
    dedup: HashMap<GpuMaterialEntry, u32>,
    dedup_hits: u64,
    uploads: u64,
    uploaded_bytes: u64,
    skipped_unchanged_frames: u64,
}

impl MaterialTableStore {
    fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.min(MAX_MATERIAL_TABLE_ENTRIES),
            slots: Vec::new(),
            occupied: Vec::new(),
            dirty: Vec::new(),
            dirty_count: 0,
            live_count: 0,
            free_list: Vec::new(),
            dedup: HashMap::new(),
            dedup_hits: 0,
            uploads: 0,
            uploaded_bytes: 0,
            skipped_unchanged_frames: 0,
        }
    }

    #[inline]
    fn len(&self) -> usize {
        self.live_count
    }

    #[inline]
    fn capacity(&self) -> usize {
        self.capacity
    }

    #[inline]
    fn has_dirty(&self) -> bool {
        self.dirty_count > 0
    }

    #[inline]
    fn get(&self, slot: u32) -> Option<&GpuMaterialEntry> {
        let index = slot as usize;
        if self.occupied.get(index).copied().unwrap_or(false) {
            self.slots.get(index)
        } else {
            None
        }
    }

    #[inline]
    fn lookup(&self, entry: &GpuMaterialEntry) -> Option<u32> {
        self.dedup.get(entry).copied()
    }

    #[inline]
    fn note_unchanged_frame(&mut self) {
        if self.capacity > 0 && self.dirty_count == 0 {
            self.skipped_unchanged_frames = self.skipped_unchanged_frames.saturating_add(1);
        }
    }

    fn intern(&mut self, entry: GpuMaterialEntry) -> Option<u32> {
        if self.capacity == 0 {
            return None;
        }
        if let Some(&existing_slot) = self.dedup.get(&entry) {
            self.dedup_hits = self.dedup_hits.saturating_add(1);
            return Some(existing_slot);
        }
        let slot = if let Some(reused) = self.free_list.pop() {
            let index = reused as usize;
            self.slots[index] = entry;
            self.occupied[index] = true;
            if !self.dirty[index] {
                self.dirty[index] = true;
                self.dirty_count = self.dirty_count.saturating_add(1);
            }
            reused
        } else {
            if self.slots.len() >= self.capacity {
                return None;
            }
            let slot = self.slots.len() as u32;
            self.slots.push(entry);
            self.occupied.push(true);
            self.dirty.push(true);
            self.dirty_count = self.dirty_count.saturating_add(1);
            slot
        };
        self.live_count = self.live_count.saturating_add(1);
        self.dedup.insert(entry, slot);
        Some(slot)
    }

    fn release(&mut self, slot: u32) -> bool {
        let index = slot as usize;
        if !self.occupied.get(index).copied().unwrap_or(false) {
            return false;
        }
        let entry = self.slots[index];
        self.dedup.remove(&entry);
        self.occupied[index] = false;
        self.slots[index] = GpuMaterialEntry::zeroed();
        if self.dirty[index] {
            self.dirty[index] = false;
            self.dirty_count = self.dirty_count.saturating_sub(1);
        }
        self.live_count = self.live_count.saturating_sub(1);
        self.free_list.push(slot);
        true
    }

    fn clear(&mut self) {
        self.slots.clear();
        self.occupied.clear();
        self.dirty.clear();
        self.dirty_count = 0;
        self.live_count = 0;
        self.free_list.clear();
        self.dedup.clear();
    }

    /// Coalesce contiguous dirty slot ranges in ascending slot order and invoke `upload`
    /// with `(byte_offset, raw_bytes)` for each contiguous dirty run.
    fn flush_with<F>(&mut self, mut upload: F) -> u64
    where
        F: FnMut(u64, &[u8]),
    {
        if self.capacity == 0 {
            return 0;
        }
        if self.dirty_count == 0 {
            self.skipped_unchanged_frames = self.skipped_unchanged_frames.saturating_add(1);
            return 0;
        }
        let mut total_bytes = 0u64;
        let mut index = 0usize;
        let len = self.dirty.len();
        while index < len {
            if !self.dirty[index] {
                index += 1;
                continue;
            }
            let start = index;
            while index < len && self.dirty[index] {
                self.dirty[index] = false;
                index += 1;
            }
            let end = index;
            let byte_offset = (start * ENTRY_BYTES) as u64;
            let bytes: &[u8] = bytemuck::cast_slice(&self.slots[start..end]);
            upload(byte_offset, bytes);
            let range_bytes = bytes.len() as u64;
            self.uploads = self.uploads.saturating_add(1);
            self.uploaded_bytes = self.uploaded_bytes.saturating_add(range_bytes);
            total_bytes = total_bytes.saturating_add(range_bytes);
        }
        self.dirty_count = 0;
        total_bytes
    }

    fn stats(&self, supported: bool, gpu_bytes: usize) -> GpuMaterialTableStats {
        GpuMaterialTableStats {
            supported,
            entries: self.live_count,
            capacity: self.capacity,
            dedup_hits: self.dedup_hits,
            uploads: self.uploads,
            uploaded_bytes: self.uploaded_bytes,
            skipped_unchanged_frames: self.skipped_unchanged_frames,
            gpu_bytes,
        }
    }
}

/// Persistent GPU storage-buffer material table with content-addressed interning,
/// free-list slot recycling, and contiguous dirty-range upload coalescing.
pub struct GpuMaterialTable {
    supported: bool,
    buffer: Option<wgpu::Buffer>,
    gpu_bytes: usize,
    store: MaterialTableStore,
}

impl GpuMaterialTable {
    /// Allocate a persistent `STORAGE | COPY_DST` material table sized up to
    /// [`MAX_MATERIAL_TABLE_ENTRIES`] within `device.limits()`.
    ///
    /// Gracefully disables itself (`supported == false`, zero GPU allocation) when
    /// `max_storage_buffers_per_shader_stage == 0` (e.g. WebGL2).
    pub fn new(device: &wgpu::Device) -> Self {
        Self::with_capacity(device, MAX_MATERIAL_TABLE_ENTRIES)
    }

    /// Allocate a persistent GPU material table bounded by `max_entries` and device limits.
    pub fn with_capacity(device: &wgpu::Device, max_entries: usize) -> Self {
        let limits = device.limits();
        if limits.max_storage_buffers_per_shader_stage == 0 {
            return Self::disabled();
        }
        let entry_bytes = ENTRY_BYTES as u64;
        let max_by_binding =
            (limits.max_storage_buffer_binding_size / entry_bytes).min(usize::MAX as u64) as usize;
        let max_by_buffer = (limits.max_buffer_size / entry_bytes).min(usize::MAX as u64) as usize;
        let capacity = max_entries
            .min(MAX_MATERIAL_TABLE_ENTRIES)
            .min(max_by_binding)
            .min(max_by_buffer);
        if capacity == 0 {
            return Self::disabled();
        }
        let gpu_bytes = capacity * ENTRY_BYTES;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU deduplicated material parameter table"),
            size: gpu_bytes as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            supported: true,
            buffer: Some(buffer),
            gpu_bytes,
            store: MaterialTableStore::new(capacity),
        }
    }

    /// Construct a zero-allocation disabled table for adapters without storage buffers.
    pub fn disabled() -> Self {
        Self {
            supported: false,
            buffer: None,
            gpu_bytes: 0,
            store: MaterialTableStore::new(0),
        }
    }

    /// Whether this adapter supports the persistent GPU material storage buffer table.
    #[inline]
    pub fn is_supported(&self) -> bool {
        self.supported
    }

    /// Underlying persistent GPU storage buffer (`None` when unsupported).
    #[inline]
    pub fn buffer(&self) -> Option<&wgpu::Buffer> {
        self.buffer.as_ref()
    }

    /// Number of currently occupied deduplicated slots.
    #[inline]
    pub fn len(&self) -> usize {
        self.store.len()
    }

    /// Returns `true` when zero material entries are live.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.store.len() == 0
    }

    /// Maximum slot capacity of this table (`0` when unsupported).
    #[inline]
    pub fn capacity(&self) -> usize {
        self.store.capacity()
    }

    /// Whether any slot has pending changes awaiting [`Self::flush`].
    #[inline]
    pub fn has_dirty(&self) -> bool {
        self.store.has_dirty()
    }

    /// Read back the CPU mirror of a live slot.
    #[inline]
    pub fn get(&self, slot: u32) -> Option<&GpuMaterialEntry> {
        self.store.get(slot)
    }

    /// Look up the already-interned slot index for `entry` without mutating dirty or dedup stats.
    #[inline]
    pub fn lookup(&self, entry: &GpuMaterialEntry) -> Option<u32> {
        self.store.lookup(entry)
    }

    /// Record a steady-state frame where the active bindless table had zero dirty slots
    /// without invoking `queue.write_buffer`.
    #[inline]
    pub fn note_unchanged_frame(&mut self) {
        if self.buffer.is_some() {
            self.store.note_unchanged_frame();
        }
    }

    /// Intern `entry` by exact bit-content equality, returning its dense slot index.
    ///
    /// Identical entries reuse their existing slot (`dedup_hits += 1`) without marking
    /// anything dirty. Returns `None` if unsupported or at full capacity.
    #[inline]
    pub fn intern(&mut self, entry: GpuMaterialEntry) -> Option<u32> {
        self.store.intern(entry)
    }

    /// Release `slot` back to the free list for future reuse. Returns `false` if invalid
    /// or already vacant.
    #[inline]
    pub fn release(&mut self, slot: u32) -> bool {
        self.store.release(slot)
    }

    /// Clear all live slots, free-list entries, and pending dirty markers while retaining
    /// the persistent GPU buffer allocation and cumulative telemetry counters.
    #[inline]
    pub fn clear(&mut self) {
        self.store.clear();
    }

    /// Upload all dirty slots to the persistent GPU buffer, coalescing contiguous dirty
    /// ranges into minimal `queue.write_buffer` calls.
    ///
    /// True no-op (zero `queue.write_buffer` calls) when disabled or when `!self.has_dirty()`.
    pub fn flush(&mut self, queue: &wgpu::Queue) -> u64 {
        let Some(buffer) = &self.buffer else {
            return 0;
        };
        if !self.store.has_dirty() {
            return 0;
        }
        self.store.flush_with(|byte_offset, bytes| {
            queue.write_buffer(buffer, byte_offset, bytes);
        })
    }

    /// Snapshot of current table occupancy and cumulative upload/dedup telemetry.
    #[inline]
    pub fn stats(&self) -> GpuMaterialTableStats {
        self.store.stats(self.supported, self.gpu_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry(tag: u32, toon_tag: u32) -> GpuMaterialEntry {
        let mut parameters = [0u32; MATERIAL_PARAMETER_WORDS];
        parameters[0] = tag;
        parameters[MATERIAL_PARAMETER_WORDS - 1] = tag.wrapping_mul(31);
        let mut toon_parameters = [0u32; TOON_PARAMETER_WORDS];
        toon_parameters[0] = toon_tag;
        toon_parameters[TOON_PARAMETER_WORDS - 1] = toon_tag.wrapping_mul(17);
        GpuMaterialEntry::new(parameters, toon_parameters)
    }

    #[test]
    fn material_table_entry_layout_is_512_byte_and_16_byte_aligned() {
        assert_eq!(std::mem::size_of::<GpuMaterialEntry>(), 512);
        assert_eq!(std::mem::size_of::<GpuMaterialEntry>() % 16, 0);
        assert_eq!(std::mem::size_of::<GpuMaterialEntry>() % 256, 0);
        assert_eq!(std::mem::offset_of!(GpuMaterialEntry, parameters), 0);
        assert_eq!(std::mem::offset_of!(GpuMaterialEntry, toon_parameters), 208);
        assert_eq!(std::mem::offset_of!(GpuMaterialEntry, tex_slots), 432);
        assert_eq!(std::mem::offset_of!(GpuMaterialEntry, tex_aux), 448);
        assert_eq!(std::mem::offset_of!(GpuMaterialEntry, reserved), 464);
        let zero = GpuMaterialEntry::default();
        assert_eq!(bytemuck::bytes_of(&zero).len(), 512);
        assert!(bytemuck::bytes_of(&zero).iter().all(|&b| b == 0));

        let packed = GpuMaterialEntry::with_textures(
            [1u32; MATERIAL_PARAMETER_WORDS],
            [2u32; TOON_PARAMETER_WORDS],
            [11, 22, 33, 44],
            55,
            0x0000_00a5,
        );
        assert_eq!(packed.base_color_slot(), 11);
        assert_eq!(packed.normal_slot(), 22);
        assert_eq!(packed.metallic_roughness_slot(), 33);
        assert_eq!(packed.emissive_slot(), 44);
        assert_eq!(packed.occlusion_slot(), 55);
        assert_eq!(packed.flags(), 0x0000_00a5);
        let raw = bytemuck::bytes_of(&packed);
        assert_eq!(u32::from_le_bytes(raw[432..436].try_into().unwrap()), 11);
        assert_eq!(u32::from_le_bytes(raw[436..440].try_into().unwrap()), 22);
        assert_eq!(u32::from_le_bytes(raw[440..444].try_into().unwrap()), 33);
        assert_eq!(u32::from_le_bytes(raw[444..448].try_into().unwrap()), 44);
        assert_eq!(u32::from_le_bytes(raw[448..452].try_into().unwrap()), 55);
        assert_eq!(
            u32::from_le_bytes(raw[452..456].try_into().unwrap()),
            0x0000_00a5
        );
        assert!(raw[456..512].iter().all(|&b| b == 0));
    }

    #[test]
    fn material_table_distinguishes_distinct_texture_slots_and_dedups_matching_slots() {
        let mut store = MaterialTableStore::new(16);
        let params = [7u32; MATERIAL_PARAMETER_WORDS];
        let toon = [0u32; TOON_PARAMETER_WORDS];
        let e_tex1 = GpuMaterialEntry::with_textures(params, toon, [1, 0, 0, 0], 0, 0);
        let e_tex2 = GpuMaterialEntry::with_textures(params, toon, [2, 0, 0, 0], 0, 0);
        let e_emissive = GpuMaterialEntry::with_textures(params, toon, [1, 0, 0, 3], 0, 0);
        let e_occl = GpuMaterialEntry::with_textures(params, toon, [1, 0, 0, 0], 4, 0);

        let s0 = store.intern(e_tex1).unwrap();
        let s1 = store.intern(e_tex2).unwrap();
        let s2 = store.intern(e_emissive).unwrap();
        let s3 = store.intern(e_occl).unwrap();
        assert_eq!((s0, s1, s2, s3), (0, 1, 2, 3));
        assert_eq!(store.lookup(&e_tex2), Some(1));
        assert_eq!(store.intern(e_tex1), Some(0));
        assert_eq!(store.stats(true, 16 * ENTRY_BYTES).dedup_hits, 1);
    }

    #[test]
    fn material_table_deterministic_interning_and_deduplication() {
        let mut store = MaterialTableStore::new(16);
        let a = sample_entry(1, 10);
        let b = sample_entry(2, 20);
        let c = sample_entry(1, 99); // Same PBR params, distinct toon params.

        let s0 = store.intern(a).expect("slot 0");
        let s1 = store.intern(b).expect("slot 1");
        let s0_dup = store.intern(a).expect("dedup slot 0");
        let s2 = store.intern(c).expect("slot 2");
        let s1_dup = store.intern(b).expect("dedup slot 1");

        assert_eq!(s0, 0);
        assert_eq!(s1, 1);
        assert_eq!(s0_dup, 0);
        assert_eq!(s2, 2);
        assert_eq!(s1_dup, 1);
        assert_eq!(store.len(), 3);
        assert_eq!(store.get(0), Some(&a));
        assert_eq!(store.get(1), Some(&b));
        assert_eq!(store.get(2), Some(&c));
        assert_eq!(store.get(3), None);

        let stats = store.stats(true, 16 * ENTRY_BYTES);
        assert_eq!(stats.entries, 3);
        assert_eq!(stats.dedup_hits, 2);
        assert!(store.has_dirty());
    }

    #[test]
    fn material_table_coalesces_contiguous_dirty_ranges_and_skips_unchanged_frames() {
        let mut store = MaterialTableStore::new(16);
        let e0 = sample_entry(10, 0);
        let e1 = sample_entry(11, 0);
        let e2 = sample_entry(12, 0);
        let e3 = sample_entry(13, 0);
        let e4 = sample_entry(14, 0);

        // Intern five contiguous slots -> must coalesce into a single upload.
        assert_eq!(store.intern(e0), Some(0));
        assert_eq!(store.intern(e1), Some(1));
        assert_eq!(store.intern(e2), Some(2));
        assert_eq!(store.intern(e3), Some(3));
        assert_eq!(store.intern(e4), Some(4));

        let mut writes: Vec<(u64, usize)> = Vec::new();
        let bytes = store.flush_with(|offset, data| writes.push((offset, data.len())));
        assert_eq!(bytes, (5 * ENTRY_BYTES) as u64);
        assert_eq!(writes, vec![(0, 5 * ENTRY_BYTES)]);
        assert!(!store.has_dirty());

        // Steady-state frame: zero dirty slots -> zero writes, skipped_unchanged_frames += 1.
        writes.clear();
        let unchanged = store.flush_with(|offset, data| writes.push((offset, data.len())));
        assert_eq!(unchanged, 0);
        assert!(writes.is_empty());
        let stats = store.stats(true, 16 * ENTRY_BYTES);
        assert_eq!(stats.uploads, 1);
        assert_eq!(stats.uploaded_bytes, (5 * ENTRY_BYTES) as u64);
        assert_eq!(stats.skipped_unchanged_frames, 1);

        // Re-interning an existing material keeps dirty_count == 0 -> still skipped!
        assert_eq!(store.intern(e2), Some(2));
        let still_unchanged = store.flush_with(|offset, data| writes.push((offset, data.len())));
        assert_eq!(still_unchanged, 0);
        assert!(writes.is_empty());
        assert_eq!(
            store.stats(true, 16 * ENTRY_BYTES).skipped_unchanged_frames,
            2
        );

        // Release non-adjacent slots 0, 1 and slot 3, then refill -> two minimal ranges [0..2) and [3..4).
        assert!(store.release(1));
        assert!(store.release(0));
        assert!(store.release(3));
        assert_eq!(store.intern(sample_entry(20, 1)), Some(3));
        assert_eq!(store.intern(sample_entry(21, 1)), Some(0));
        assert_eq!(store.intern(sample_entry(22, 1)), Some(1));

        writes.clear();
        let split_bytes = store.flush_with(|offset, data| writes.push((offset, data.len())));
        assert_eq!(split_bytes, (3 * ENTRY_BYTES) as u64);
        assert_eq!(
            writes,
            vec![
                (0, 2 * ENTRY_BYTES),
                ((3 * ENTRY_BYTES) as u64, ENTRY_BYTES)
            ]
        );
        let final_stats = store.stats(true, 16 * ENTRY_BYTES);
        assert_eq!(final_stats.uploads, 3);
        assert_eq!(final_stats.uploaded_bytes, (8 * ENTRY_BYTES) as u64);
    }

    #[test]
    fn material_table_release_reuse_and_clear() {
        let mut store = MaterialTableStore::new(4);
        let a = sample_entry(1, 0);
        let b = sample_entry(2, 0);
        let c = sample_entry(3, 0);

        let s0 = store.intern(a).unwrap();
        let s1 = store.intern(b).unwrap();
        assert_eq!((s0, s1), (0, 1));

        // Invalid and double release return false cleanly.
        assert!(!store.release(99));
        assert!(store.release(s0));
        assert!(!store.release(s0));
        assert_eq!(store.get(s0), None);
        assert_eq!(store.len(), 1);

        // Releasing a dirty slot before flush clears its dirty flag cleanly.
        let mut writes = Vec::new();
        let bytes = store.flush_with(|offset, data| writes.push((offset, data.len())));
        assert_eq!(bytes, ENTRY_BYTES as u64);
        assert_eq!(writes, vec![(ENTRY_BYTES as u64, ENTRY_BYTES)]);

        // Next intern recycles slot 0 deterministically.
        let s_reused = store.intern(c).unwrap();
        assert_eq!(s_reused, s0);
        assert_eq!(store.get(s_reused), Some(&c));
        assert_eq!(store.len(), 2);

        // Re-interning the previously released `a` allocates a fresh slot (no stale dedup entry).
        let s_a_again = store.intern(a).unwrap();
        assert_eq!(s_a_again, 2);

        // Clear resets occupancy and dirty state while preserving cumulative counters.
        store.clear();
        assert_eq!(store.len(), 0);
        assert!(!store.has_dirty());
        assert_eq!(store.get(0), None);
        assert_eq!(store.intern(a), Some(0));
        assert_eq!(store.stats(true, 4 * ENTRY_BYTES).uploads, 1);
    }

    #[test]
    fn material_table_enforces_capacity_bounds_and_disabled_mode() {
        let mut store = MaterialTableStore::new(3);
        assert_eq!(store.intern(sample_entry(1, 0)), Some(0));
        assert_eq!(store.intern(sample_entry(2, 0)), Some(1));
        assert_eq!(store.intern(sample_entry(3, 0)), Some(2));
        // Capacity reached: distinct entry returns None, existing entry still deduplicates!
        assert_eq!(store.intern(sample_entry(4, 0)), None);
        assert_eq!(store.intern(sample_entry(2, 0)), Some(1));
        assert_eq!(store.len(), 3);

        // Releasing one slot makes room for the new entry.
        assert!(store.release(1));
        assert_eq!(store.intern(sample_entry(4, 0)), Some(1));
        assert_eq!(store.intern(sample_entry(5, 0)), None);

        // Disabled GPU table is a safe zero-allocation no-op.
        let mut disabled = GpuMaterialTable::disabled();
        assert!(!disabled.is_supported());
        assert!(disabled.buffer().is_none());
        assert_eq!(disabled.capacity(), 0);
        assert!(disabled.is_empty());
        assert_eq!(disabled.intern(sample_entry(1, 0)), None);
        assert!(!disabled.release(0));
        assert_eq!(
            disabled.stats(),
            GpuMaterialTableStats {
                supported: false,
                entries: 0,
                capacity: 0,
                dedup_hits: 0,
                uploads: 0,
                uploaded_bytes: 0,
                skipped_unchanged_frames: 0,
                gpu_bytes: 0,
            }
        );
    }
}
