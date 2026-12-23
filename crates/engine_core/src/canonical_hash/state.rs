//! Exact snapshot digest without building a temporary scene. Scene fields,
//! entity UUIDs, entity component maps, resources, and events have known counts
//! and canonical order, streaming straight into SHA-256 without buffering maps.
use super::{CanonicalEncoder, CanonicalError, CanonicalSerializer, WIRE_ERROR};
use crate::{
    Body, CORE_VERSION, Component, Engine, EngineWorld, EntityMeta, Presentation, Projection,
    ResourceBinding, Scene, SceneCodecs, Shape, Sprite, Transform, scene_projection,
};
use bevy_ecs::{change_detection::Tick, component::ComponentId, world::WorldId};
use engine_model::{SpriteAlpha, SpriteBlend, SpriteDepth, SpriteOrientation};
use serde::ser::{Serialize, SerializeTuple, Serializer};
use serde_json::Value;
use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(crate) struct ComponentWriter(
    fn(&mut CanonicalEncoder, &str, &dyn Any) -> Result<(), CanonicalError>,
);

impl ComponentWriter {
    fn f32_exact_json() -> bool {
        // A downstream crate can unify serde_json's arbitrary_precision feature,
        // which transports f32 values through decimal text instead of exact f64.
        // Fall back to hashing the wire value in that configuration.
        Value::from(0.1_f32).as_f64() == Some(f64::from(0.1_f32))
    }

    pub(crate) fn for_type<T: Component + Serialize>() -> Option<Self> {
        if !Self::f32_exact_json() {
            return None;
        }
        Some(Self(|encoder, name, borrowed| {
            let value = borrowed
                .downcast_ref::<T>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            encoder.field(name, value)
        }))
    }

    /// Direct zero-`MapEncoder` lexical writer for built-in `Transform`:
    /// streams `rotation`, `scale`, `translation` directly into the buffered digest.
    pub(crate) fn for_transform() -> Option<Self> {
        if !Self::f32_exact_json() {
            return None;
        }
        Some(Self(|encoder, name, borrowed| {
            let value = borrowed
                .downcast_ref::<Transform>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            encoder.write_key(name);
            encoder.write_object_header(3);
            encoder.write_f32_array_field("rotation", &value.rotation);
            encoder.write_f32_array_field("scale", &value.scale);
            encoder.write_f32_array_field("translation", &value.translation);
            Ok(())
        }))
    }

    /// Direct zero-`MapEncoder` lexical writer for built-in `Sprite`, honoring
    /// every `#[serde(skip_serializing_if = ...)]` attribute identically to serde.
    pub(crate) fn for_sprite() -> Option<Self> {
        if !Self::f32_exact_json() {
            return None;
        }
        Some(Self(|encoder, name, borrowed| {
            let s = borrowed
                .downcast_ref::<Sprite>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            let has_alpha = !s.alpha.is_default();
            let has_blend = !s.blend.is_default();
            let has_depth = !s.depth.is_default();
            let has_orientation = !s.orientation.is_default();
            let has_outline_ids = !s.outline_ids;
            let has_pixel_scale = s.pixel_scale;
            let field_count = 9
                + usize::from(has_alpha)
                + usize::from(has_blend)
                + usize::from(has_depth)
                + usize::from(has_orientation)
                + usize::from(has_outline_ids)
                + usize::from(has_pixel_scale);
            encoder.write_key(name);
            encoder.write_object_header(field_count);
            if has_alpha {
                let alpha = match s.alpha {
                    SpriteAlpha::Blend => "blend",
                    SpriteAlpha::Cutout => "cutout",
                };
                encoder.write_str_field("alpha", alpha);
            }
            encoder.write_f32_array_field("anchor", &s.anchor);
            if has_blend {
                let blend = match s.blend {
                    SpriteBlend::Alpha => "alpha",
                    SpriteBlend::Additive => "additive",
                };
                encoder.write_str_field("blend", blend);
            }
            if has_depth {
                let depth = match s.depth {
                    SpriteDepth::Quad => "quad",
                    SpriteDepth::Pivot => "pivot",
                };
                encoder.write_str_field("depth", depth);
            }
            encoder.write_str_field("filter", &s.filter);
            encoder.write_bool_field("flip_x", s.flip_x);
            encoder.write_bool_field("flip_y", s.flip_y);
            encoder.write_i32_field("layer", s.layer);
            if has_orientation {
                let orientation = match s.orientation {
                    SpriteOrientation::Xy => "xy",
                    SpriteOrientation::CameraPlane => "camera_plane",
                };
                encoder.write_str_field("orientation", orientation);
            }
            if has_outline_ids {
                encoder.write_bool_field("outline_ids", s.outline_ids);
            }
            if has_pixel_scale {
                encoder.write_bool_field("pixel_scale", s.pixel_scale);
            }
            encoder.write_f32_array_field("size", &s.size);
            encoder.write_str_field("texture", &s.texture);
            encoder.write_f32_array_field("tint", &s.tint);
            encoder.write_f32_array_field("uv_rect", &s.uv_rect);
            Ok(())
        }))
    }

    pub(crate) fn for_presentation() -> Option<Self> {
        if !Self::f32_exact_json() {
            return None;
        }
        Some(Self(|encoder, name, borrowed| {
            let p = borrowed
                .downcast_ref::<Presentation>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            encoder.write_key(name);
            encoder.write_object_header(2);
            encoder.write_bool_field("active", p.active);
            encoder.write_str_field("role", &p.role);
            Ok(())
        }))
    }

    pub(crate) fn for_shape() -> Option<Self> {
        if !Self::f32_exact_json() {
            return None;
        }
        Some(Self(|encoder, name, borrowed| {
            let s = borrowed
                .downcast_ref::<Shape>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            encoder.write_key(name);
            encoder.write_object_header(2);
            encoder.write_f32_array_field("color", &s.color);
            encoder.write_str_field("kind", &s.kind);
            Ok(())
        }))
    }

    pub(crate) fn for_body() -> Option<Self> {
        if !Self::f32_exact_json() {
            return None;
        }
        Some(Self(|encoder, name, borrowed| {
            let b = borrowed
                .downcast_ref::<Body>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            encoder.write_key(name);
            encoder.write_object_header(2);
            encoder.write_str_field("kind", &b.kind);
            encoder.write_bool_field("solid", b.solid);
            Ok(())
        }))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ResourceWriter(
    fn(&mut CanonicalEncoder, &str, &dyn Any) -> Result<(), CanonicalError>,
);

impl ResourceWriter {
    pub(crate) fn for_type<T: Serialize + 'static>() -> Option<Self> {
        if Value::from(0.1_f32).as_f64() != Some(f64::from(0.1_f32)) {
            return None;
        }
        Some(Self(|encoder, name, borrowed| {
            let value = borrowed
                .downcast_ref::<T>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            encoder.field(name, value)
        }))
    }
}

const HASH_CHUNK_ENTITIES: usize = 64;
const MAX_SAFE_CHANGE_TICK_DELTA: u32 = 1_000_000;

#[derive(Default)]
struct EntityHashChunk {
    bytes: Vec<u8>,
    spans: Vec<(u32, u32)>,
}

#[derive(Default)]
struct CachedResourceEntry {
    version: u64,
    bytes: Vec<u8>,
}

/// Per-world incremental canonical byte cache for `Engine::state_hash()`.
/// Never serialized and never participates in checkpoints or snapshots.
#[derive(Default)]
pub(crate) struct StateHashCache {
    initialized: bool,
    ecs_id: Option<WorldId>,
    topology_token: Option<Arc<crate::fast_snapshot::TopologyToken>>,
    world_swap_epoch: u64,
    archetype_count: usize,
    component_count: usize,
    entity_count: usize,
    last_closed_tick: Tick,
    last_hash_step_seq: u64,
    handle_to_pos: Vec<u32>,
    arch_comp_ids: Vec<Vec<ComponentId>>,
    chunks: Vec<EntityHashChunk>,
    resources: Vec<CachedResourceEntry>,
    dirty_positions: Vec<u32>,
    dirty_resource_slots: Vec<usize>,
    memo_valid: bool,
    memo_tick: u64,
    memo_seed: u64,
    memo_source_revision: String,
    memo_events_emitted: u64,
    memo_events_len: usize,
    memo_digest: String,
}

impl StateHashCache {
    pub(crate) fn invalidate(&mut self) {
        self.initialized = false;
        self.memo_valid = false;
    }

    fn patch_entity(&mut self, pos: usize, encoded: &[u8]) {
        let chunk = &mut self.chunks[pos / HASH_CHUNK_ENTITIES];
        let local = pos % HASH_CHUNK_ENTITIES;
        let (start, end) = chunk.spans[local];
        let start_usize = start as usize;
        let end_usize = end as usize;
        let old_len = end_usize - start_usize;
        let new_len = encoded.len();
        if new_len == old_len {
            chunk.bytes[start_usize..end_usize].copy_from_slice(encoded);
        } else {
            chunk
                .bytes
                .splice(start_usize..end_usize, encoded.iter().copied());
            let new_end = u32::try_from(start_usize + new_len)
                .expect("canonical entity chunk byte length exceeds u32::MAX");
            chunk.spans[local].1 = new_end;
            let delta = new_len as isize - old_len as isize;
            for span in &mut chunk.spans[local + 1..] {
                span.0 = (span.0 as isize + delta) as u32;
                span.1 = (span.1 as isize + delta) as u32;
            }
        }
    }
}

pub(crate) fn hash(engine: &Engine) -> Result<String, String> {
    let world = engine.world();
    let Ok(mut cache) = world.state_hash_cache.try_lock() else {
        return hash_uncached(engine);
    };
    hash_with_cache(engine, &mut cache)
}

pub(crate) fn hash_uncached(engine: &Engine) -> Result<String, String> {
    let mut encoder = CanonicalEncoder::new();
    write_state(&mut encoder, engine).map_err(|error| error.0)?;
    encoder.finish()
}

fn hash_with_cache(engine: &Engine, cache: &mut StateHashCache) -> Result<String, String> {
    let world = engine.world();
    let this_run = world.ecs.read_change_tick();
    let closed_tick = Tick::new(this_run.get().wrapping_sub(1));
    let world_swap_epoch = world.tick_dirty.world_swap_epoch();
    let arch_count = world.ecs.archetypes().len();
    let comp_count = world.ecs.components().len();
    let entity_count = world.entities.len();
    let resource_count = world.resources.len();
    let step_seq = world.tick_dirty.hash_step_seq();
    let curr_dirty_log = world.tick_dirty.curr_hash_dirty_handles();
    let curr_needs_scan = world.tick_dirty.curr_hash_needs_ecs_scan();

    let needs_full_rebuild = !cache.initialized
        || cache.ecs_id != Some(world.ecs.id())
        || cache
            .topology_token
            .as_ref()
            .is_none_or(|tok| !Arc::ptr_eq(tok, &world.topology_token))
        || cache.world_swap_epoch != world_swap_epoch
        || cache.archetype_count != arch_count
        || cache.component_count != comp_count
        || cache.entity_count != entity_count
        || cache.resources.len() != resource_count
        || this_run.get().wrapping_sub(cache.last_closed_tick.get()) >= MAX_SAFE_CHANGE_TICK_DELTA;

    if needs_full_rebuild {
        if let Err(error) = rebuild_state_hash_cache(world, cache) {
            cache.invalidate();
            return Err(error);
        }
        cache.initialized = true;
        cache.ecs_id = Some(world.ecs.id());
        cache.topology_token = Some(Arc::clone(&world.topology_token));
        cache.world_swap_epoch = world_swap_epoch;
        cache.archetype_count = arch_count;
        cache.component_count = comp_count;
        cache.entity_count = entity_count;
        cache.last_closed_tick = closed_tick;
        cache.last_hash_step_seq = step_seq;
        cache.memo_valid = false;
    } else {
        cache.dirty_positions.clear();
        let use_fast_log = if step_seq == cache.last_hash_step_seq {
            !curr_needs_scan
        } else if step_seq == cache.last_hash_step_seq.wrapping_add(1) {
            !world.tick_dirty.prev_hash_needs_ecs_scan() && !curr_needs_scan
        } else {
            false
        };

        if use_fast_log {
            if step_seq == cache.last_hash_step_seq.wrapping_add(1) {
                for &raw in world.tick_dirty.prev_hash_dirty_handles() {
                    if let Some(&pos) = cache.handle_to_pos.get(raw as usize)
                        && pos != u32::MAX
                    {
                        cache.dirty_positions.push(pos);
                    }
                }
            }
            for &raw in curr_dirty_log {
                if let Some(&pos) = cache.handle_to_pos.get(raw as usize)
                    && pos != u32::MAX
                {
                    cache.dirty_positions.push(pos);
                }
            }
            if cache.dirty_positions.len() > 1 {
                cache.dirty_positions.sort_unstable();
                cache.dirty_positions.dedup();
            }
        } else {
            let since = cache.last_closed_tick;
            for (pos, &ent) in world.entities.ordered_ecs().iter().enumerate() {
                let entity_ref = world.ecs.entity(ent);
                let arch_idx = entity_ref.archetype().id().index();
                if cache.arch_comp_ids[arch_idx].iter().any(|&comp_id| {
                    entity_ref
                        .get_change_ticks_by_id(comp_id)
                        .is_some_and(|ticks| ticks.is_changed(since, this_run))
                }) {
                    cache.dirty_positions.push(pos as u32);
                }
            }
        }

        cache.dirty_resource_slots.clear();
        for slot in 0..resource_count {
            if cache.resources[slot].version != world.tick_dirty.resource_version(slot) {
                cache.dirty_resource_slots.push(slot);
            }
        }

        if cache.memo_valid
            && cache.dirty_positions.is_empty()
            && cache.dirty_resource_slots.is_empty()
            && curr_dirty_log.is_empty()
            && !curr_needs_scan
            && cache.memo_tick == engine.tick()
            && cache.memo_seed == engine.seed()
            && cache.memo_events_emitted == world.events_emitted
            && cache.memo_events_len == world.events.len()
            && cache.memo_source_revision == engine.source_revision
        {
            cache.last_closed_tick = closed_tick;
            cache.last_hash_step_seq = step_seq;
            return Ok(cache.memo_digest.clone());
        }

        if !cache.dirty_positions.is_empty() || !cache.dirty_resource_slots.is_empty() {
            if let Err(error) = patch_state_hash_cache(world, cache) {
                cache.invalidate();
                return Err(error);
            }
            cache.memo_valid = false;
        }
        cache.last_closed_tick = closed_tick;
        cache.last_hash_step_seq = step_seq;
    }

    let mut encoder = CanonicalEncoder::new();
    stream_cached_state(&mut encoder, engine, cache).map_err(|error| error.0)?;
    let digest = encoder.finish()?;

    if curr_dirty_log.is_empty() && !curr_needs_scan {
        cache.memo_valid = true;
        cache.memo_tick = engine.tick();
        cache.memo_seed = engine.seed();
        cache.memo_source_revision.clear();
        cache.memo_source_revision.push_str(&engine.source_revision);
        cache.memo_events_emitted = world.events_emitted;
        cache.memo_events_len = world.events.len();
        cache.memo_digest.clear();
        cache.memo_digest.push_str(&digest);
    } else {
        cache.memo_valid = false;
    }

    Ok(digest)
}

fn rebuild_state_hash_cache(world: &EngineWorld, cache: &mut StateHashCache) -> Result<(), String> {
    let slot_cap = world.entities.slot_capacity();
    cache.handle_to_pos.clear();
    cache.handle_to_pos.resize(slot_cap, u32::MAX);
    for (pos, &handle) in world.entities.ordered_handles().iter().enumerate() {
        cache.handle_to_pos[handle.index()] = pos as u32;
    }

    let registered_comp_ids: Vec<ComponentId> = world
        .registry
        .components
        .values()
        .filter_map(|binding| world.ecs.components().get_id(binding.ty))
        .collect();
    let arch_count = world.ecs.archetypes().len();
    if cache.arch_comp_ids.len() < arch_count {
        cache.arch_comp_ids.resize_with(arch_count, Vec::new);
    }
    for archetype in world.ecs.archetypes().iter() {
        let arch_idx = archetype.id().index();
        let ids = &mut cache.arch_comp_ids[arch_idx];
        ids.clear();
        if !archetype.is_empty() {
            for &comp_id in &registered_comp_ids {
                if archetype.contains(comp_id) {
                    ids.push(comp_id);
                }
            }
        }
    }

    let entity_count = world.entities.len();
    let chunk_count = entity_count.div_ceil(HASH_CHUNK_ENTITIES);
    if cache.chunks.len() < chunk_count {
        cache
            .chunks
            .resize_with(chunk_count, EntityHashChunk::default);
    } else {
        cache.chunks.truncate(chunk_count);
    }

    let mut scratch_guard = world.scene_codecs_scratch.try_lock().ok();
    let mut fallback_scratch = crate::scene_projection::SceneCodecsScratch::default();
    let codecs_scratch = match scratch_guard.as_deref_mut() {
        Some(scratch) => scratch,
        None => &mut fallback_scratch,
    };
    let mut codecs = SceneCodecs::with_scratch(world, Projection::Digest, codecs_scratch);
    let mut buf_encoder = CanonicalEncoder::new_buffered();
    let mut any_wire_error = false;

    let handles = world.entities.ordered_handles();
    for (chunk_idx, chunk) in cache.chunks.iter_mut().enumerate() {
        chunk.bytes.clear();
        chunk.spans.clear();
        let start_pos = chunk_idx * HASH_CHUNK_ENTITIES;
        let end_pos = (start_pos + HASH_CHUNK_ENTITIES).min(entity_count);
        for &handle in &handles[start_pos..end_pos] {
            let (id, meta) = world
                .entities
                .get_by_handle(handle)
                .expect("ordered handle is live");
            buf_encoder.reset_buffered();
            write_entity_entry(&mut buf_encoder, world, &mut codecs, id, meta)
                .map_err(|error| error.0)?;
            if buf_encoder.has_wire_error() {
                any_wire_error = true;
                continue;
            }
            if !any_wire_error {
                let encoded = buf_encoder.buffered_bytes();
                let span_start = u32::try_from(chunk.bytes.len())
                    .expect("canonical entity chunk byte length exceeds u32::MAX");
                chunk.bytes.extend_from_slice(encoded);
                let span_end = u32::try_from(chunk.bytes.len())
                    .expect("canonical entity chunk byte length exceeds u32::MAX");
                chunk.spans.push((span_start, span_end));
            }
        }
    }

    let resource_count = world.resources.len();
    if cache.resources.len() < resource_count {
        cache
            .resources
            .resize_with(resource_count, CachedResourceEntry::default);
    } else {
        cache.resources.truncate(resource_count);
    }
    for (slot, ((name, binding), boxed)) in world
        .registry
        .resources
        .iter()
        .zip(&world.resources)
        .enumerate()
    {
        buf_encoder.reset_buffered();
        write_resource_entry(&mut buf_encoder, name, binding, boxed.as_ref())
            .map_err(|error| error.0)?;
        if buf_encoder.has_wire_error() {
            any_wire_error = true;
            continue;
        }
        if !any_wire_error {
            let entry = &mut cache.resources[slot];
            entry.bytes.clear();
            entry.bytes.extend_from_slice(buf_encoder.buffered_bytes());
            entry.version = world.tick_dirty.resource_version(slot);
        }
    }
    if any_wire_error {
        return Err(WIRE_ERROR.into());
    }
    Ok(())
}

fn patch_state_hash_cache(world: &EngineWorld, cache: &mut StateHashCache) -> Result<(), String> {
    let mut buf_encoder = CanonicalEncoder::new_buffered();
    let mut any_wire_error = false;

    if !cache.dirty_positions.is_empty() {
        let mut scratch_guard = world.scene_codecs_scratch.try_lock().ok();
        let mut fallback_scratch = crate::scene_projection::SceneCodecsScratch::default();
        let codecs_scratch = match scratch_guard.as_deref_mut() {
            Some(scratch) => scratch,
            None => &mut fallback_scratch,
        };
        let mut codecs = SceneCodecs::with_scratch(world, Projection::Digest, codecs_scratch);
        let handles = world.entities.ordered_handles();
        for i in 0..cache.dirty_positions.len() {
            let pos = cache.dirty_positions[i] as usize;
            let handle = handles[pos];
            let (id, meta) = world
                .entities
                .get_by_handle(handle)
                .expect("ordered handle is live");
            buf_encoder.reset_buffered();
            write_entity_entry(&mut buf_encoder, world, &mut codecs, id, meta)
                .map_err(|error| error.0)?;
            if buf_encoder.has_wire_error() {
                any_wire_error = true;
                continue;
            }
            if !any_wire_error {
                cache.patch_entity(pos, buf_encoder.buffered_bytes());
            }
        }
    }

    if !cache.dirty_resource_slots.is_empty() {
        let mut slot_iter = cache.dirty_resource_slots.iter().copied().peekable();
        for (slot, ((name, binding), boxed)) in world
            .registry
            .resources
            .iter()
            .zip(&world.resources)
            .enumerate()
        {
            if slot_iter.peek() != Some(&slot) {
                continue;
            }
            slot_iter.next();
            buf_encoder.reset_buffered();
            write_resource_entry(&mut buf_encoder, name, binding, boxed.as_ref())
                .map_err(|error| error.0)?;
            if buf_encoder.has_wire_error() {
                any_wire_error = true;
                continue;
            }
            if !any_wire_error {
                let entry = &mut cache.resources[slot];
                entry.bytes.clear();
                entry.bytes.extend_from_slice(buf_encoder.buffered_bytes());
                entry.version = world.tick_dirty.resource_version(slot);
            }
        }
    }
    if any_wire_error {
        return Err(WIRE_ERROR.into());
    }
    Ok(())
}

fn stream_cached_state(
    encoder: &mut CanonicalEncoder,
    engine: &Engine,
    cache: &StateHashCache,
) -> Result<(), CanonicalError> {
    let world = engine.world();
    let mut tuple = CanonicalSerializer { encoder }.serialize_tuple(6)?;
    tuple.serialize_element(&engine.source_revision)?;
    tuple.serialize_element(&engine.tick())?;
    tuple.serialize_element(&engine.seed())?;
    tuple.encoder.write_object_header(4);
    tuple.encoder.write_key("entities");
    tuple.encoder.write_object_header(world.entities.len());
    for chunk in &cache.chunks {
        tuple.encoder.write_direct(&chunk.bytes);
    }
    tuple.encoder.write_str_field("id", &world.scene_id);
    tuple.encoder.write_str_field("label", &world.scene_label);
    tuple
        .encoder
        .write_u32_field("schema_version", scene_projection::SCHEMA_VERSION);
    tuple.encoder.write_object_header(cache.resources.len());
    for res in &cache.resources {
        tuple.encoder.write_direct(&res.bytes);
    }
    let events = world.events();
    tuple.encoder.write_bytes(b"a");
    tuple.encoder.write_len(events.len());
    for event in events {
        event.serialize(CanonicalSerializer {
            encoder: tuple.encoder,
        })?;
    }
    tuple.end()
}

#[inline]
fn write_entity_entry(
    encoder: &mut CanonicalEncoder,
    world: &EngineWorld,
    codecs: &mut SceneCodecs<'_, '_>,
    id: &str,
    meta: &EntityMeta,
) -> Result<(), CanonicalError> {
    encoder.write_key(id);
    encoder.write_object_header(3);
    encoder.write_key("components");
    let slots = codecs.for_entity(meta.entity);
    encoder.write_object_header(slots.len());
    for slot in slots {
        let name = slot.name;
        if let Some((adapter, borrowed)) = slot.live {
            let writer = adapter
                .hash
                .expect("Digest projection requires an exact writer");
            (writer.0)(encoder, name, borrowed)?;
        } else {
            let value = (slot.binding.encode_checked)(&world.ecs, meta.entity, name)
                .map_err(CanonicalError)?
                .expect("Archetype member component present");
            encoder.field(name, &value)?;
        }
    }
    encoder.write_str_field("label", &meta.label);
    encoder.write_optional_str_field("parent", meta.parent.as_deref());
    Ok(())
}

#[inline]
fn write_resource_entry(
    encoder: &mut CanonicalEncoder,
    name: &str,
    binding: &ResourceBinding,
    resource: &dyn Any,
) -> Result<(), CanonicalError> {
    if let Some(fast) = &binding.hash
        && (fast.eligible)(resource)
    {
        (fast.writer.0)(encoder, name, resource)
    } else {
        let value = binding
            .encode_checked(name, resource)
            .map_err(CanonicalError)?;
        encoder.field(name, &value)
    }
}

/// Exact `Checkpoint::digest()` streamed directly from live ECS for eligible
/// built-in components/resources, falling back to already-encoded `scene`/
/// `resources` values so nothing is encoded twice.
pub(crate) fn checkpoint_hash(
    engine: &Engine,
    scene: &Scene,
    resources: &BTreeMap<String, Value>,
) -> Result<String, String> {
    let mut encoder = CanonicalEncoder::new();
    write_checkpoint(&mut encoder, engine, scene, resources).map_err(|error| error.0)?;
    encoder.finish()
}

fn write_checkpoint(
    encoder: &mut CanonicalEncoder,
    engine: &Engine,
    scene: &Scene,
    encoded_resources: &BTreeMap<String, Value>,
) -> Result<(), CanonicalError> {
    let mut tuple = CanonicalSerializer { encoder }.serialize_tuple(9)?;
    tuple.serialize_element(&1u32)?;
    tuple.serialize_element(CORE_VERSION)?;
    tuple.serialize_element(&engine.fingerprint)?;
    tuple.serialize_element(&engine.source_revision)?;
    tuple.serialize_element(&engine.tick())?;
    tuple.serialize_element(&engine.seed())?;
    write_scene_with_fallback(tuple.encoder, engine.world(), scene)?;
    let resources = &engine.world().registry.resources;
    tuple.encoder.write_object_header(resources.len());
    for ((name, binding), boxed) in resources.iter().zip(&engine.world().resources) {
        let resource = boxed.as_ref();
        if let Some(fast) = &binding.hash
            && (fast.eligible)(resource)
        {
            (fast.writer.0)(tuple.encoder, name, resource)?;
        } else {
            tuple.encoder.field(name, &encoded_resources[name])?;
        }
    }
    let events = engine.world().events();
    tuple.encoder.write_bytes(b"a");
    tuple.encoder.write_len(events.len());
    for event in events {
        event.serialize(CanonicalSerializer {
            encoder: tuple.encoder,
        })?;
    }
    tuple.end()
}

fn write_scene_with_fallback(
    encoder: &mut CanonicalEncoder,
    world: &EngineWorld,
    scene: &Scene,
) -> Result<(), CanonicalError> {
    let mut scratch_guard = world.scene_codecs_scratch.try_lock().ok();
    let mut fallback_scratch = crate::scene_projection::SceneCodecsScratch::default();
    let codecs_scratch = match scratch_guard.as_deref_mut() {
        Some(scratch) => scratch,
        None => &mut fallback_scratch,
    };
    let mut codecs = SceneCodecs::with_scratch(world, Projection::Digest, codecs_scratch);
    encoder.write_object_header(4);
    encoder.write_key("entities");
    encoder.write_object_header(world.entities.len());
    for (id, meta) in &world.entities {
        encoder.write_key(id);
        encoder.write_object_header(3);
        encoder.write_key("components");
        let slots = codecs.for_entity(meta.entity);
        let fallback_components = &scene.entities[id].components;
        encoder.write_object_header(slots.len());
        for slot in slots {
            let name = slot.name;
            if let Some((adapter, borrowed)) = slot.live {
                let writer = adapter
                    .hash
                    .expect("Digest projection requires an exact writer");
                (writer.0)(encoder, name, borrowed)?;
            } else {
                encoder.field(name, &fallback_components[name])?;
            }
        }
        encoder.write_str_field("label", &meta.label);
        encoder.write_optional_str_field("parent", meta.parent.as_deref());
    }
    encoder.write_str_field("id", &world.scene_id);
    encoder.write_str_field("label", &world.scene_label);
    encoder.write_u32_field("schema_version", scene_projection::SCHEMA_VERSION);
    Ok(())
}

// Exactly Engine::hash_snapshot_state's six-tuple. Keep snapshot independent
// as a full-document oracle. All component codecs run before resource codecs.
fn write_state(encoder: &mut CanonicalEncoder, engine: &Engine) -> Result<(), CanonicalError> {
    let mut tuple = CanonicalSerializer { encoder }.serialize_tuple(6)?;
    tuple.serialize_element(&engine.source_revision)?;
    tuple.serialize_element(&engine.tick())?;
    tuple.serialize_element(&engine.seed())?;
    write_scene(tuple.encoder, engine.world())?;
    let resources = &engine.world().registry.resources;
    tuple.encoder.write_object_header(resources.len());
    for ((name, binding), boxed) in resources.iter().zip(&engine.world().resources) {
        write_resource_entry(tuple.encoder, name, binding, boxed.as_ref())?;
    }
    // Stream the events slice directly with its exact known length, avoiding
    // buffering up to 256 events through `SeqEncoder`.
    let events = engine.world().events();
    tuple.encoder.write_bytes(b"a");
    tuple.encoder.write_len(events.len());
    for event in events {
        event.serialize(CanonicalSerializer {
            encoder: tuple.encoder,
        })?;
    }
    tuple.end()
}

fn write_scene(encoder: &mut CanonicalEncoder, world: &EngineWorld) -> Result<(), CanonicalError> {
    // Match Scene and EntityDef in EngineWorld::scene_projection_inner.
    // Write fixed fields in lexical order and stream sorted entity & component
    // maps directly into the digest with zero map-reordering buffers.
    let mut scratch_guard = world.scene_codecs_scratch.try_lock().ok();
    let mut fallback_scratch = crate::scene_projection::SceneCodecsScratch::default();
    let codecs_scratch = match scratch_guard.as_deref_mut() {
        Some(scratch) => scratch,
        None => &mut fallback_scratch,
    };
    let mut codecs = SceneCodecs::with_scratch(world, Projection::Digest, codecs_scratch);
    encoder.write_object_header(4);
    encoder.write_key("entities");
    encoder.write_object_header(world.entities.len());
    for (id, meta) in &world.entities {
        write_entity_entry(encoder, world, &mut codecs, id, meta)?;
    }
    encoder.write_str_field("id", &world.scene_id);
    encoder.write_str_field("label", &world.scene_label);
    encoder.write_u32_field("schema_version", scene_projection::SCHEMA_VERSION);
    Ok(())
}

impl CanonicalEncoder {
    fn field(&mut self, name: &str, value: &impl Serialize) -> Result<(), CanonicalError> {
        self.write_key(name);
        value.serialize(CanonicalSerializer { encoder: self })
    }
}
