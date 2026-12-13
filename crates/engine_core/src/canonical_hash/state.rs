//! Exact snapshot digest without building a temporary scene. Scene fields,
//! entity UUIDs, entity component maps, resources, and events have known counts
//! and canonical order, streaming straight into SHA-256 without buffering maps.
use super::{CanonicalEncoder, CanonicalError, CanonicalSerializer};
use crate::{Component, Engine, EngineWorld, Projection, SceneCodecs, scene_projection};
use serde::ser::{Serialize, SerializeTuple, Serializer};
use serde_json::Value;
use std::any::Any;

#[derive(Clone, Copy)]
pub(crate) struct ComponentWriter(
    fn(&mut CanonicalEncoder, &str, &dyn Any) -> Result<(), CanonicalError>,
);

impl ComponentWriter {
    pub(crate) fn for_type<T: Component + Serialize>() -> Option<Self> {
        // A downstream crate can unify serde_json's arbitrary_precision feature,
        // which transports f32 values through decimal text instead of exact f64.
        // Fall back to hashing the wire value in that configuration.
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
    for (name, binding) in resources {
        let resource = engine.world().resources[name].as_ref();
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
    let mut codecs = SceneCodecs::new(world, Projection::Digest);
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
        encoder.field("label", &meta.label)?;
        encoder.field("parent", &meta.parent)?;
    }
    encoder.field("id", &world.scene_id)?;
    encoder.field("label", &world.scene_label)?;
    encoder.field("schema_version", &scene_projection::SCHEMA_VERSION)
}

impl CanonicalEncoder {
    fn field(&mut self, name: &str, value: &impl Serialize) -> Result<(), CanonicalError> {
        self.write_key(name);
        value.serialize(CanonicalSerializer { encoder: self })
    }
}
