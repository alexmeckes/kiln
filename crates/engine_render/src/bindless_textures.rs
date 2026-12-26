//! Opt-in bindless 2D texture descriptor array table for desktop native backends.
//!
//! When the active adapter exposes `TEXTURE_BINDING_ARRAY` and
//! `SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING` with at least
//! [`MIN_BINDLESS_TEXTURES`] binding-array elements per shader stage, [`BindlessTextureTable`]
//! maintains a deterministic slot table (`0` permanently reserved for the renderer's 1x1 white
//! fallback texture, `1..capacity` assigned to resident external textures with lowest-free-slot
//! reuse) and lazily builds a padded `wgpu::BindGroup` so Metal, Vulkan, and DX12 validation
//! never observe unbound array slots.
//!
//! On `wasm32`, WebGL2, or adapters lacking binding-array support, [`detect_bindless_support`]
//! reports `supported: false` and [`BindlessTextureTable`] degrades cleanly to a zero-allocation
//! no-op.
#![forbid(unsafe_code)]

use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;

/// Maximum number of 2D texture slots (including reserved fallback slot `0`) backed by one
/// [`BindlessTextureTable`].
pub const MAX_BINDLESS_TEXTURES: u32 = 1024;

/// Key identifying a 2D texture resident in [`BindlessTextureTable`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BindlessTextureKey {
    /// External texture registered via `import_texture` / `admit_hdr_environment`.
    External(u32),
    /// Embedded texture belonging to GLB mesh `(mesh_id, texture_index)`.
    Embedded(u32, u32),
    /// GGX-prefiltered roughness mip chain generated for an LDR equirectangular environment texture.
    EnvPrefiltered(u32),
}

/// Minimum `max_binding_array_elements_per_shader_stage` limit required to enable bindless
/// texture indexing on an adapter.
pub const MIN_BINDLESS_TEXTURES: u32 = 64;

/// Permanently reserved bindless descriptor slot bound to the renderer's 1x1 white fallback
/// texture.
pub const FALLBACK_TEXTURE_SLOT: u32 = 0;

/// Adapter/device feature set required for non-uniformly indexed 2D texture binding arrays.
pub const REQUIRED_BINDLESS_FEATURES: wgpu::Features = wgpu::Features::TEXTURE_BINDING_ARRAY
    .union(wgpu::Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING);

/// Adapter capability report for opt-in bindless 2D texture descriptor tables.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct BindlessSupport {
    pub supported: bool,
    pub capacity: u32,
    pub max_binding_array_elements: u32,
}

/// Detect whether `features` and `limits` support an opt-in bindless 2D texture descriptor table.
///
/// Always reports unsupported on `wasm32` (WebGPU/WebGL2) or when either required feature or
/// `limits.max_binding_array_elements_per_shader_stage >= MIN_BINDLESS_TEXTURES` is absent.
pub fn detect_bindless_support(features: wgpu::Features, limits: &wgpu::Limits) -> BindlessSupport {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (features, limits);
        BindlessSupport {
            supported: false,
            capacity: 0,
            max_binding_array_elements: 0,
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let max_elements = limits.max_binding_array_elements_per_shader_stage;
        if features.contains(REQUIRED_BINDLESS_FEATURES) && max_elements >= MIN_BINDLESS_TEXTURES {
            BindlessSupport {
                supported: true,
                capacity: max_elements.min(MAX_BINDLESS_TEXTURES),
                max_binding_array_elements: max_elements,
            }
        } else {
            BindlessSupport {
                supported: false,
                capacity: 0,
                max_binding_array_elements: max_elements,
            }
        }
    }
}

/// Telemetry snapshot reported in `SceneRenderer::capabilities_json()["bindless_textures"]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct BindlessTextureStats {
    pub supported: bool,
    pub enabled: bool,
    pub capacity: u32,
    pub active_slots: u32,
    pub rebuilds: u64,
    pub overflow_fallbacks: u64,
    pub bindless_material_draws: u64,
}

/// Pure-CPU deterministic slot allocator backing [`BindlessTextureTable`].
///
/// Slot `0` is permanently reserved for the fallback texture (`slots[0]` always stays `None`),
/// and freed slots are recycled in deterministic ascending order via a `BTreeSet`.
#[derive(Debug)]
struct SlotTable<T, K = u32> {
    capacity: u32,
    slots: Vec<Option<T>>,
    id_to_slot: BTreeMap<K, u32>,
    free_slots: BTreeSet<u32>,
    next_slot: u32,
    dirty: bool,
    overflow_fallbacks: u64,
}

impl<T, K: Ord + Copy> SlotTable<T, K> {
    fn new(capacity: u32) -> Self {
        let cap = capacity.min(MAX_BINDLESS_TEXTURES);
        let slots = (0..cap).map(|_| None).collect();
        Self {
            capacity: cap,
            slots,
            id_to_slot: BTreeMap::new(),
            free_slots: BTreeSet::new(),
            next_slot: 1,
            dirty: cap > 0,
            overflow_fallbacks: 0,
        }
    }

    #[inline]
    fn active_slots(&self) -> u32 {
        self.id_to_slot.len() as u32
    }

    fn register(&mut self, id: K, value: T) -> Option<u32> {
        if self.capacity <= 1 {
            return None;
        }
        if let Some(&existing_slot) = self.id_to_slot.get(&id) {
            self.slots[existing_slot as usize] = Some(value);
            self.dirty = true;
            return Some(existing_slot);
        }
        let slot = if let Some(reused) = self.free_slots.pop_first() {
            reused
        } else if self.next_slot < self.capacity {
            let allocated = self.next_slot;
            self.next_slot = self.next_slot.saturating_add(1);
            allocated
        } else {
            self.overflow_fallbacks = self.overflow_fallbacks.saturating_add(1);
            return None;
        };
        debug_assert!(slot >= 1 && slot < self.capacity);
        self.slots[slot as usize] = Some(value);
        self.id_to_slot.insert(id, slot);
        self.dirty = true;
        Some(slot)
    }

    fn update(&mut self, id: K, value: T) -> Option<u32> {
        if self.capacity <= 1 {
            return None;
        }
        let &slot = self.id_to_slot.get(&id)?;
        self.slots[slot as usize] = Some(value);
        self.dirty = true;
        Some(slot)
    }

    fn unregister(&mut self, id: K) -> Option<u32> {
        let slot = self.id_to_slot.remove(&id)?;
        self.slots[slot as usize] = None;
        self.free_slots.insert(slot);
        self.dirty = true;
        Some(slot)
    }

    fn clear(&mut self) {
        self.id_to_slot.clear();
        self.free_slots.clear();
        self.next_slot = 1;
        for slot in &mut self.slots {
            *slot = None;
        }
        self.dirty = self.capacity > 0;
    }

    #[inline]
    fn slot_for(&self, id: K) -> Option<u32> {
        self.id_to_slot.get(&id).copied()
    }

    #[inline]
    fn entry_for(&self, id: K) -> Option<&T> {
        let slot = self.slot_for(id)?;
        self.slots[slot as usize].as_ref()
    }

    #[inline]
    fn slot_or_fallback(&self, id: Option<K>) -> u32 {
        id.and_then(|id| self.slot_for(id))
            .unwrap_or(FALLBACK_TEXTURE_SLOT)
    }

    #[cfg(test)]
    fn padded_entries<'a>(&'a self, fallback: &'a T) -> Vec<&'a T> {
        let mut out = Vec::with_capacity(self.capacity as usize);
        for index in 0..self.capacity as usize {
            if index == FALLBACK_TEXTURE_SLOT as usize {
                out.push(fallback);
            } else {
                out.push(self.slots[index].as_ref().unwrap_or(fallback));
            }
        }
        out
    }

    fn padded_mapped<'a, U>(
        &'a self,
        fallback: &'a U,
        project: impl Fn(&'a T) -> &'a U,
    ) -> Vec<&'a U> {
        let mut out = Vec::with_capacity(self.capacity as usize);
        for index in 0..self.capacity as usize {
            if index == FALLBACK_TEXTURE_SLOT as usize {
                out.push(fallback);
            } else {
                out.push(self.slots[index].as_ref().map(&project).unwrap_or(fallback));
            }
        }
        out
    }
}

struct SlotEntry {
    view: wgpu::TextureView,
    is_linear: bool,
    is_hdr: bool,
}

/// Opt-in bindless 2D texture descriptor array with deterministic slot reuse,
/// fallback-padded lazy `wgpu::BindGroup` construction, and zero-cost unsupported fallback.
pub struct BindlessTextureTable {
    supported: bool,
    enabled: bool,
    table: SlotTable<SlotEntry, BindlessTextureKey>,
    bind_group_layout: Option<wgpu::BindGroupLayout>,
    bind_group: Option<wgpu::BindGroup>,
    material_bind_group_layout: Option<wgpu::BindGroupLayout>,
    material_bind_group: Option<wgpu::BindGroup>,
    material_dirty: bool,
    material_bind_group_generation: u64,
    rebuilds: u64,
    bindless_material_draws: u64,
}

impl BindlessTextureTable {
    /// Construct a bindless table from adapter/device [`BindlessSupport`].
    ///
    /// Auto-enables when `support.supported` is true and `support.capacity >= 2` (at least
    /// reserved fallback slot `0` plus one usable external slot); otherwise starts gracefully
    /// disabled with zero GPU allocations.
    pub fn new(support: BindlessSupport) -> Self {
        let capacity = if support.supported && support.capacity >= 2 {
            support.capacity.min(MAX_BINDLESS_TEXTURES)
        } else {
            0
        };
        let supported = capacity >= 2;
        Self {
            supported,
            enabled: supported,
            table: SlotTable::new(capacity),
            bind_group_layout: None,
            bind_group: None,
            material_bind_group_layout: None,
            material_bind_group: None,
            material_dirty: supported,
            material_bind_group_generation: 0,
            rebuilds: 0,
            bindless_material_draws: 0,
        }
    }

    /// Construct a zero-allocation disabled table for unsupported adapters.
    pub fn disabled() -> Self {
        Self::new(BindlessSupport::default())
    }

    /// Whether the active device supports bindless texture binding arrays.
    #[inline]
    pub fn is_supported(&self) -> bool {
        self.supported
    }

    /// Whether bindless texture indexing is currently enabled.
    #[inline]
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Toggle bindless texture table usage at runtime (no-op when unsupported).
    pub fn set_enabled(&mut self, enabled: bool) {
        if !self.supported {
            self.enabled = false;
            return;
        }
        if self.enabled != enabled {
            self.enabled = enabled;
            self.material_bind_group_generation =
                self.material_bind_group_generation.wrapping_add(1);
            if !enabled {
                self.bind_group = None;
                self.material_bind_group = None;
                self.table.dirty = true;
                self.material_dirty = true;
            }
        }
    }

    /// Total descriptor array capacity including reserved fallback slot `0` (`0` when unsupported).
    #[inline]
    pub fn capacity(&self) -> u32 {
        self.table.capacity
    }

    /// Number of currently registered external textures in slots `1..capacity`.
    #[inline]
    pub fn active_slots(&self) -> u32 {
        self.table.active_slots()
    }

    /// Whether the cached GPU `BindGroup` requires a lazy rebuild on next use.
    #[inline]
    pub fn is_dirty(&self) -> bool {
        self.table.dirty
    }

    /// Register `view` under interned external texture `id`, returning its assigned slot in `1..capacity`.
    ///
    /// If `id` is already registered, updates its view in place without changing its slot.
    /// Returns `None` if unsupported or if all `capacity - 1` usable slots are occupied
    /// (incrementing `overflow_fallbacks` on overflow).
    pub fn register(&mut self, id: u32, view: wgpu::TextureView) -> Option<u32> {
        self.register_with_flags(BindlessTextureKey::External(id), view, false, false)
    }

    /// Register `view` under `key` with explicit linear/HDR color-space flags.
    pub fn register_with_flags(
        &mut self,
        key: BindlessTextureKey,
        view: wgpu::TextureView,
        is_linear: bool,
        is_hdr: bool,
    ) -> Option<u32> {
        if !self.supported {
            return None;
        }
        let slot = self.table.register(
            key,
            SlotEntry {
                view,
                is_linear,
                is_hdr,
            },
        );
        if slot.is_some() {
            self.material_dirty = true;
        }
        slot
    }

    /// Replace the `wgpu::TextureView` for an already-registered external `id` in place.
    ///
    /// Returns `Some(slot)` on success, or `None` if unsupported or `id` is not registered.
    pub fn update(&mut self, id: u32, view: wgpu::TextureView) -> Option<u32> {
        self.update_with_flags(BindlessTextureKey::External(id), view, false, false)
    }

    /// Replace the `wgpu::TextureView` and color-space flags for an already-registered `key`.
    pub fn update_with_flags(
        &mut self,
        key: BindlessTextureKey,
        view: wgpu::TextureView,
        is_linear: bool,
        is_hdr: bool,
    ) -> Option<u32> {
        if !self.supported {
            return None;
        }
        let slot = self.table.update(
            key,
            SlotEntry {
                view,
                is_linear,
                is_hdr,
            },
        );
        if slot.is_some() {
            self.material_dirty = true;
        }
        slot
    }

    /// Ensure an already-registered `key` binds a linear `TextureView` so normal,
    /// metallic-roughness, and occlusion reads observe undecoded linear bytes. Color channels
    /// sharing the same texture check [`Self::needs_srgb_decode`] and decode sRGB in shader.
    pub fn ensure_linear_view(
        &mut self,
        key: BindlessTextureKey,
        linear_view: impl FnOnce() -> wgpu::TextureView,
    ) -> Option<u32> {
        if !self.supported {
            return None;
        }
        let slot = self.table.slot_for(key)?;
        let already_linear = self
            .table
            .entry_for(key)
            .is_some_and(|entry| entry.is_linear);
        if already_linear {
            return Some(slot);
        }
        let is_hdr = self.table.entry_for(key).is_some_and(|entry| entry.is_hdr);
        self.update_with_flags(key, linear_view(), true, is_hdr)
    }

    /// Unregister an arbitrary [`BindlessTextureKey`] without touching other keys.
    pub fn unregister_key(&mut self, key: BindlessTextureKey) -> Option<u32> {
        if !self.supported {
            return None;
        }
        let slot = self.table.unregister(key);
        if slot.is_some() {
            self.material_dirty = true;
        }
        slot
    }

    /// Unregister external texture `id` (and any associated prefiltered environment slot) and
    /// return its freed slot to the deterministic lowest-slot free list.
    pub fn unregister(&mut self, id: u32) -> Option<u32> {
        if !self.supported {
            return None;
        }
        let env_removed = self
            .table
            .unregister(BindlessTextureKey::EnvPrefiltered(id));
        let slot = self.table.unregister(BindlessTextureKey::External(id));
        if slot.is_some() || env_removed.is_some() {
            self.material_dirty = true;
        }
        slot
    }

    /// Unregister all embedded GLB textures belonging to `mesh_id`.
    pub fn unregister_mesh(&mut self, mesh_id: u32) -> usize {
        if !self.supported {
            return 0;
        }
        let keys: Vec<BindlessTextureKey> = self
            .table
            .id_to_slot
            .range(
                BindlessTextureKey::Embedded(mesh_id, 0)
                    ..=BindlessTextureKey::Embedded(mesh_id, u32::MAX),
            )
            .map(|(&k, _)| k)
            .collect();
        let count = keys.len();
        for key in keys {
            let _ = self.table.unregister(key);
        }
        if count > 0 {
            self.material_dirty = true;
        }
        count
    }

    /// Clear all registered textures and drop the cached GPU bind group while retaining the
    /// layout, capacity, enabled flag, and cumulative telemetry counters.
    pub fn clear(&mut self) {
        self.table.clear();
        self.bind_group = None;
        self.material_bind_group = None;
        self.material_dirty = self.table.capacity > 0;
        self.material_bind_group_generation = self.material_bind_group_generation.wrapping_add(1);
    }

    /// Resolve the bindless slot index for external texture `id`, returning `None` when disabled,
    /// unsupported, or unregistered.
    #[inline]
    pub fn slot_for(&self, id: u32) -> Option<u32> {
        self.slot_for_key(BindlessTextureKey::External(id))
    }

    /// Resolve the bindless slot index for `key`, returning `None` when disabled, unsupported,
    /// or unregistered.
    #[inline]
    pub fn slot_for_key(&self, key: BindlessTextureKey) -> Option<u32> {
        if !self.enabled {
            return None;
        }
        self.table.slot_for(key)
    }

    /// Returns `true` when `key` is bound as a non-HDR linear view and therefore requires
    /// shader-side sRGB-to-linear decoding when sampled as color, emissive, LDR IBL, or lightmap.
    #[inline]
    pub fn needs_srgb_decode(&self, key: BindlessTextureKey) -> bool {
        if !self.enabled {
            return false;
        }
        self.table
            .entry_for(key)
            .is_some_and(|entry| entry.is_linear && !entry.is_hdr)
    }

    /// Resolve the bindless slot index for external texture `id`, falling back to reserved white
    /// slot `0` when `id` is `None`, disabled, unsupported, or unregistered.
    #[inline]
    pub fn slot_or_fallback(&self, id: Option<u32>) -> u32 {
        if !self.enabled {
            return FALLBACK_TEXTURE_SLOT;
        }
        self.table
            .slot_or_fallback(id.map(BindlessTextureKey::External))
    }

    /// Lazily create and return the bindless descriptor `wgpu::BindGroupLayout`:
    /// - `binding 0`: `Texture { sample_type: Float { filterable: true }, view_dimension: D2, count: Some(capacity) }`
    /// - `binding 1`: `Sampler(Filtering)`
    pub fn ensure_bind_group_layout(
        &mut self,
        device: &wgpu::Device,
    ) -> Option<&wgpu::BindGroupLayout> {
        if !self.supported || self.table.capacity == 0 {
            return None;
        }
        let count = NonZeroU32::new(self.table.capacity)?;
        let layout = self.bind_group_layout.get_or_insert_with(|| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Bindless 2D texture descriptor table layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: Some(count),
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            })
        });
        Some(layout)
    }

    /// Lazily build (or return cached) `wgpu::BindGroup` containing all `0..capacity` slots,
    /// padding reserved slot `0` and every vacant slot with `fallback_view` so Metal, Vulkan,
    /// and DX12 validation never see unbound array entries.
    pub fn ensure_bind_group(
        &mut self,
        device: &wgpu::Device,
        fallback_view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
    ) -> Option<&wgpu::BindGroup> {
        if !self.supported || !self.enabled || self.table.capacity == 0 {
            return None;
        }
        if self.bind_group.is_none() || self.table.dirty {
            let _ = self.ensure_bind_group_layout(device)?;
            let layout = self
                .bind_group_layout
                .as_ref()
                .expect("bindless layout initialized");
            let views = self.table.padded_mapped(fallback_view, |entry| &entry.view);
            debug_assert_eq!(views.len(), self.table.capacity as usize);
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Bindless 2D texture descriptor table"),
                layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureViewArray(&views),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                ],
            });
            self.bind_group = Some(bind_group);
            self.table.dirty = false;
            self.rebuilds = self.rebuilds.saturating_add(1);
        }
        self.bind_group.as_ref()
    }

    /// Lazily create and return the combined bindless material + texture-array
    /// `wgpu::BindGroupLayout` used by native bindless PBR pipelines:
    /// - `binding 0`: read-only storage buffer (`array<GpuMaterialEntry>`)
    /// - `binding 1`: `Texture { sample_type: Float { filterable: true }, view_dimension: D2, count: Some(capacity) }`
    /// - `binding 2`: `Sampler(Filtering)` (material texture sampler)
    /// - `binding 3`: `Texture { sample_type: Float { filterable: true }, view_dimension: D2 }` (IBL BRDF LUT)
    /// - `binding 4`: `Sampler(Filtering)` (IBL BRDF LUT sampler)
    /// - `binding 5`: `Sampler(Filtering)` (equirectangular environment clamp-V sampler)
    pub fn ensure_material_bind_group_layout(
        &mut self,
        device: &wgpu::Device,
    ) -> Option<&wgpu::BindGroupLayout> {
        if !self.supported || self.table.capacity == 0 {
            return None;
        }
        let count = NonZeroU32::new(self.table.capacity)?;
        let min_entry =
            wgpu::BufferSize::new(std::mem::size_of::<crate::GpuMaterialEntry>() as u64);
        let layout = self.material_bind_group_layout.get_or_insert_with(|| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Bindless material table + 2D texture array layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: min_entry,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: Some(count),
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 4,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 5,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            })
        });
        Some(layout)
    }

    /// Lazily build (or return cached) combined bindless material + texture-array
    /// `wgpu::BindGroup`, padding reserved slot `0` and every vacant slot with `fallback_view`.
    #[allow(clippy::too_many_arguments)]
    pub fn ensure_material_bind_group(
        &mut self,
        device: &wgpu::Device,
        material_buffer: &wgpu::Buffer,
        fallback_view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
        brdf_lut_view: &wgpu::TextureView,
        brdf_lut_sampler: &wgpu::Sampler,
        environment_sampler: &wgpu::Sampler,
    ) -> Option<&wgpu::BindGroup> {
        if !self.supported || !self.enabled || self.table.capacity == 0 {
            return None;
        }
        if self.material_bind_group.is_none() || self.material_dirty {
            let _ = self.ensure_material_bind_group_layout(device)?;
            let layout = self
                .material_bind_group_layout
                .as_ref()
                .expect("bindless material layout initialized");
            let views = self.table.padded_mapped(fallback_view, |entry| &entry.view);
            debug_assert_eq!(views.len(), self.table.capacity as usize);
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Bindless material table + 2D texture array"),
                layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: material_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureViewArray(&views),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(brdf_lut_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::Sampler(brdf_lut_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::Sampler(environment_sampler),
                    },
                ],
            });
            self.material_bind_group = Some(bind_group);
            self.material_dirty = false;
            self.material_bind_group_generation =
                self.material_bind_group_generation.wrapping_add(1);
            self.rebuilds = self.rebuilds.saturating_add(1);
        }
        self.material_bind_group.as_ref()
    }

    /// Cached combined bindless material + texture-array `wgpu::BindGroup` (if built and enabled).
    #[inline]
    pub fn material_bind_group(&self) -> Option<&wgpu::BindGroup> {
        if self.supported && self.enabled {
            self.material_bind_group.as_ref()
        } else {
            None
        }
    }

    /// Monotonic generation incremented whenever the combined bindless material bind group is
    /// rebuilt, cleared, or toggled (for `RenderBundle` invalidation).
    #[inline]
    pub fn material_bind_group_generation(&self) -> u64 {
        self.material_bind_group_generation
    }

    /// Record `count` opaque mesh draws executed through the native bindless material path.
    #[inline]
    pub fn record_material_draws(&mut self, count: u64) {
        self.bindless_material_draws = self.bindless_material_draws.saturating_add(count);
    }

    /// Snapshot of capability, occupancy, rebuild, overflow, and bindless draw counters.
    #[inline]
    pub fn stats(&self) -> BindlessTextureStats {
        BindlessTextureStats {
            supported: self.supported,
            enabled: self.enabled,
            capacity: self.table.capacity,
            active_slots: self.table.active_slots(),
            rebuilds: self.rebuilds,
            overflow_fallbacks: self.table.overflow_fallbacks,
            bindless_material_draws: self.bindless_material_draws,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bindless_support_detection_respects_features_and_min_max_limits() {
        let mut limits = wgpu::Limits::defaults();

        // Default WebGPU limits have 0 binding-array elements -> unsupported even with features.
        let none = detect_bindless_support(REQUIRED_BINDLESS_FEATURES, &limits);
        assert!(!none.supported);
        assert_eq!(none.capacity, 0);

        // Below MIN_BINDLESS_TEXTURES -> unsupported.
        limits.max_binding_array_elements_per_shader_stage = MIN_BINDLESS_TEXTURES - 1;
        let too_small = detect_bindless_support(REQUIRED_BINDLESS_FEATURES, &limits);
        assert!(!too_small.supported);
        assert_eq!(too_small.capacity, 0);

        // Missing non-uniform indexing feature -> unsupported.
        limits.max_binding_array_elements_per_shader_stage = 128;
        let missing_non_uniform =
            detect_bindless_support(wgpu::Features::TEXTURE_BINDING_ARRAY, &limits);
        assert!(!missing_non_uniform.supported);
        assert_eq!(missing_non_uniform.capacity, 0);

        // Missing texture binding array feature -> unsupported.
        let missing_array = detect_bindless_support(
            wgpu::Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING,
            &limits,
        );
        assert!(!missing_array.supported);
        assert_eq!(missing_array.capacity, 0);

        // Within [MIN_BINDLESS_TEXTURES, MAX_BINDLESS_TEXTURES] -> exact capacity on native.
        let mid = detect_bindless_support(REQUIRED_BINDLESS_FEATURES, &limits);
        #[cfg(not(target_arch = "wasm32"))]
        {
            assert!(mid.supported);
            assert_eq!(mid.capacity, 128);
            assert_eq!(mid.max_binding_array_elements, 128);
        }
        #[cfg(target_arch = "wasm32")]
        {
            assert!(!mid.supported);
            assert_eq!(mid.capacity, 0);
        }

        // Above MAX_BINDLESS_TEXTURES -> clamped to MAX_BINDLESS_TEXTURES.
        limits.max_binding_array_elements_per_shader_stage = 4096;
        let high = detect_bindless_support(REQUIRED_BINDLESS_FEATURES, &limits);
        #[cfg(not(target_arch = "wasm32"))]
        {
            assert!(high.supported);
            assert_eq!(high.capacity, MAX_BINDLESS_TEXTURES);
            assert_eq!(high.max_binding_array_elements, 4096);
        }
    }

    #[test]
    fn bindless_slot_allocator_reserves_slot_zero_and_reuses_lowest_free_slot() {
        let mut table = SlotTable::<&'static str>::new(8);
        assert_eq!(table.active_slots(), 0);
        assert_eq!(table.slot_or_fallback(None), FALLBACK_TEXTURE_SLOT);
        assert_eq!(table.slot_or_fallback(Some(99)), FALLBACK_TEXTURE_SLOT);

        // First allocations start at slot 1 (slot 0 is permanently reserved for fallback).
        assert_eq!(table.register(10, "tex_a"), Some(1));
        assert_eq!(table.register(20, "tex_b"), Some(2));
        assert_eq!(table.register(30, "tex_c"), Some(3));
        assert_eq!(table.register(40, "tex_d"), Some(4));
        assert_eq!(table.active_slots(), 4);
        assert_eq!(table.slot_for(10), Some(1));
        assert_eq!(table.slot_or_fallback(Some(30)), 3);

        // Unregister out of order (3, then 1, then 2): reuse MUST be lowest-free-slot (1, 2, 3).
        assert_eq!(table.unregister(30), Some(3));
        assert_eq!(table.unregister(10), Some(1));
        assert_eq!(table.unregister(20), Some(2));
        assert_eq!(table.unregister(10), None); // double unregister is a clean None
        assert_eq!(table.active_slots(), 1);
        assert_eq!(table.slot_for(10), None);
        assert_eq!(table.slot_or_fallback(Some(10)), FALLBACK_TEXTURE_SLOT);

        assert_eq!(table.register(50, "tex_e"), Some(1));
        assert_eq!(table.register(60, "tex_f"), Some(2));
        assert_eq!(table.register(70, "tex_g"), Some(3));
        assert_eq!(table.register(80, "tex_h"), Some(5));
        assert_eq!(table.active_slots(), 5);

        // Verify fallback padding for slot 0 and every vacant slot (6, 7).
        let fallback = "white_fallback";
        let padded = table.padded_entries(&fallback);
        assert_eq!(
            padded,
            vec![
                &"white_fallback", // slot 0 (reserved)
                &"tex_e",          // slot 1
                &"tex_f",          // slot 2
                &"tex_g",          // slot 3
                &"tex_d",          // slot 4
                &"tex_h",          // slot 5
                &"white_fallback", // slot 6 (vacant)
                &"white_fallback", // slot 7 (vacant)
            ]
        );
    }

    #[test]
    fn bindless_slot_allocator_updates_in_place_and_clears_cleanly() {
        let mut table = SlotTable::<&'static str>::new(6);
        let s1 = table.register(100, "v1").unwrap();
        let s2 = table.register(200, "other").unwrap();
        assert_eq!((s1, s2), (1, 2));
        table.dirty = false;

        // Updating an unregistered ID returns None without dirtying the table.
        assert_eq!(table.update(999, "missing"), None);
        assert!(!table.dirty);

        // Update in place keeps the same slot index and marks dirty.
        assert_eq!(table.update(100, "v2"), Some(1));
        assert!(table.dirty);
        assert_eq!(table.active_slots(), 2);

        // Re-registering an existing ID also updates in place without allocating a new slot.
        table.dirty = false;
        assert_eq!(table.register(100, "v3"), Some(1));
        assert!(table.dirty);
        assert_eq!(table.active_slots(), 2);
        let fallback = "fallback";
        let padded = table.padded_entries(&fallback);
        assert_eq!(padded[0], &"fallback");
        assert_eq!(padded[1], &"v3");
        assert_eq!(padded[2], &"other");

        // Clear drops all slots and restarts deterministic allocation at slot 1.
        table.clear();
        assert_eq!(table.active_slots(), 0);
        assert_eq!(table.slot_for(100), None);
        assert_eq!(table.register(300, "fresh"), Some(1));
    }

    #[test]
    fn bindless_slot_allocator_handles_overflow_with_graceful_fallback() {
        // Capacity 4 => slot 0 reserved + 3 usable slots (1, 2, 3).
        let mut table = SlotTable::<u32>::new(4);
        assert_eq!(table.register(1, 101), Some(1));
        assert_eq!(table.register(2, 102), Some(2));
        assert_eq!(table.register(3, 103), Some(3));
        assert_eq!(table.overflow_fallbacks, 0);

        // Fourth distinct texture overflows cleanly and falls back to slot 0.
        assert_eq!(table.register(4, 104), None);
        assert_eq!(table.overflow_fallbacks, 1);
        assert_eq!(table.slot_for(4), None);
        assert_eq!(table.slot_or_fallback(Some(4)), FALLBACK_TEXTURE_SLOT);

        // Updating an existing texture while full still succeeds in place without overflowing.
        assert_eq!(table.register(2, 202), Some(2));
        assert_eq!(table.update(2, 302), Some(2));
        assert_eq!(table.overflow_fallbacks, 1);

        // Freeing slot 2 lets texture 4 register deterministically into slot 2.
        assert_eq!(table.unregister(2), Some(2));
        assert_eq!(table.register(4, 104), Some(2));
        assert_eq!(table.slot_for(4), Some(2));
        assert_eq!(table.slot_or_fallback(Some(4)), 2);
        assert_eq!(table.active_slots(), 3);
    }

    #[test]
    fn bindless_disabled_table_is_safe_zero_allocation_noop() {
        let mut disabled = BindlessTextureTable::disabled();
        assert!(!disabled.is_supported());
        assert!(!disabled.is_enabled());
        assert_eq!(disabled.capacity(), 0);
        assert_eq!(disabled.active_slots(), 0);
        assert_eq!(disabled.slot_for(1), None);
        assert_eq!(disabled.slot_or_fallback(Some(1)), FALLBACK_TEXTURE_SLOT);

        // Attempting to enable when unsupported must stay disabled.
        disabled.set_enabled(true);
        assert!(!disabled.is_enabled());
        assert_eq!(
            disabled.stats(),
            BindlessTextureStats {
                supported: false,
                enabled: false,
                capacity: 0,
                active_slots: 0,
                rebuilds: 0,
                overflow_fallbacks: 0,
                bindless_material_draws: 0,
            }
        );
    }
}
