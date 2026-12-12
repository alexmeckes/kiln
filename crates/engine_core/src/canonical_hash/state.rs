//! Exact snapshot digest without building a temporary scene. Scene fields and
//! entity UUIDs have known counts and canonical order. Component maps still use
//! the ordinary writer, so absence, dynamic fields and wire checks are preserved.
use super::{CanonicalEncoder, CanonicalError, CanonicalSerializer, MapEncoder};
use crate::{Component, Engine, EngineWorld, Projection, SceneCodecs, scene_projection};
use serde::ser::{Serialize, SerializeMap, SerializeTuple, Serializer};
use serde_json::Value;
use std::any::Any;

#[derive(Clone, Copy)]
pub(crate) struct ComponentWriter(
    fn(&mut MapEncoder<'_>, &str, &dyn Any) -> Result<(), CanonicalError>,
);

impl ComponentWriter {
    pub(crate) fn for_type<T: Component + Serialize>() -> Option<Self> {
        // A downstream crate can unify serde_json's arbitrary_precision feature,
        // which transports f32 values through decimal text instead of exact f64.
        // Fall back to hashing the wire value in that configuration.
        if Value::from(0.1_f32).as_f64() != Some(f64::from(0.1_f32)) {
            return None;
        }
        Some(Self(|map, name, borrowed| {
            let value = borrowed
                .downcast_ref::<T>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            map.serialize_entry(name, value)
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
    let resources = engine.world().checked_resources();
    tuple.encoder.write_object_header(resources.len());
    for resource in resources {
        let (name, value) = resource.map_err(CanonicalError)?;
        tuple.encoder.field(name, &value)?;
    }
    tuple.serialize_element(engine.world().events())?;
    tuple.end()
}

fn write_scene(encoder: &mut CanonicalEncoder, world: &EngineWorld) -> Result<(), CanonicalError> {
    // Match Scene and EntityDef in EngineWorld::scene_projection_inner.
    // Write the fixed fields in lexical order and stream the sorted entity
    // map so a single actor never requires buffering the rest of the scene.
    let mut codecs = SceneCodecs::new(world, Projection::Digest);
    encoder.write_object_header(4);
    encoder.write_key("entities");
    encoder.write_object_header(world.entities.len());
    for (id, meta) in &world.entities {
        encoder.write_key(id);
        encoder.write_object_header(3);
        encoder.write_key("components");
        let mut components = MapEncoder::new(encoder);
        for slot in codecs.for_entity(meta.entity) {
            let name = slot.name;
            if let Some((adapter, borrowed)) = slot.live {
                let writer = adapter
                    .hash
                    .expect("Digest projection requires an exact writer");
                (writer.0)(&mut components, name, borrowed)?;
            } else if let Some(value) = (slot.binding.encode_checked)(&world.ecs, meta.entity, name)
                .map_err(CanonicalError)?
            {
                components.serialize_entry(name, &value)?;
            }
        }
        components.finish_map()?;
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
