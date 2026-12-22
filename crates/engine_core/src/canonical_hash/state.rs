//! Exact snapshot digest without building a temporary scene. Scene fields,
//! entity UUIDs, entity component maps, resources, and events have known counts
//! and canonical order, streaming straight into SHA-256 without buffering maps.
use super::{CanonicalEncoder, CanonicalError, CanonicalSerializer};
use crate::{
    Body, CORE_VERSION, Component, Engine, EngineWorld, Presentation, Projection, Scene,
    SceneCodecs, Shape, Sprite, Transform, scene_projection,
};
use engine_model::{SpriteAlpha, SpriteBlend, SpriteDepth, SpriteOrientation};
use serde::ser::{Serialize, SerializeTuple, Serializer};
use serde_json::Value;
use std::any::Any;
use std::collections::BTreeMap;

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

pub(crate) fn hash(engine: &Engine) -> Result<String, String> {
    let mut encoder = CanonicalEncoder::new();
    write_state(&mut encoder, engine).map_err(|error| error.0)?;
    encoder.finish()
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
        let resource = boxed.as_ref();
        if let Some(fast) = &binding.hash
            && (fast.eligible)(resource)
        {
            (fast.writer.0)(tuple.encoder, name, resource)?;
        } else {
            let value = binding
                .encode_checked(name, resource)
                .map_err(CanonicalError)?;
            tuple.encoder.field(name, &value)?;
        }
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
