//! `Engine::checkpoint` for a writer: the same content read from the live world one entity at a
//! time, so a save or a digest never holds a second copy of the scene as JSON values.
use crate::scene_projection::{Projection, SCHEMA_VERSION, SceneCodecs, SceneCodecsScratch};
use crate::{CORE_VERSION, Engine, EngineWorld, canonical_hash};
use serde::{Serialize, Serializer, ser::Error as _, ser::SerializeMap};
use serde_json::Value;
use std::collections::BTreeMap;

/// The content of `Engine::checkpoint`, read from the live world one entity at a time. It
/// serializes to the text the checkpoint's JSON value prints: every map in sorted key order.
pub struct LiveCheckpoint<'a> {
    engine: &'a Engine,
    checksum: String,
}

impl Engine {
    /// Validate the world as completely as `checkpoint` does, without building the checkpoint.
    pub fn live_checkpoint(&self) -> Result<LiveCheckpoint<'_>, String> {
        if self.fault.is_some() {
            return Err("Cannot checkpoint a faulted world".into());
        }
        // `checkpoint` always runs the complete validation; a warm cache would check less.
        self.world.invalidate_validation_cache();
        self.world.validate()?;
        for validate in &self.restore_validators {
            validate(&self.world)?;
        }
        Ok(LiveCheckpoint {
            engine: self,
            checksum: canonical_hash::state::live_checkpoint_checksum(self)?,
        })
    }
}

impl LiveCheckpoint<'_> {
    /// `canonical_hash(&engine.checkpoint()?)`, streamed.
    pub fn canonical_hash(&self) -> Result<String, String> {
        canonical_hash::state::live_checkpoint_hash(self.engine, &self.checksum)
    }
    /// `canonical_hash(&(format, version, label, checkpoint))`, streamed.
    pub fn save_digest(&self, format: &str, version: u32, label: &str) -> Result<String, String> {
        canonical_hash::state::live_save_digest(self.engine, &self.checksum, format, version, label)
    }
}

impl Serialize for LiveCheckpoint<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let engine = self.engine;
        let events = serde_json::to_value(engine.world.events()).map_err(S::Error::custom)?;
        let mut map = serializer.serialize_map(Some(10))?;
        map.serialize_entry("catalog_hash", engine.catalog_hash())?;
        map.serialize_entry("checksum", &self.checksum)?;
        map.serialize_entry("engine", CORE_VERSION)?;
        map.serialize_entry("events", &events)?;
        map.serialize_entry("format", &1u32)?;
        map.serialize_entry("resources", &LiveResources(&engine.world))?;
        map.serialize_entry("scene", &LiveScene(&engine.world))?;
        map.serialize_entry("scene_revision", &engine.source_revision)?;
        map.serialize_entry("seed", &engine.seed())?;
        map.serialize_entry("tick", &engine.tick())?;
        map.end()
    }
}

struct LiveResources<'a>(&'a EngineWorld);
impl Serialize for LiveResources<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let rows = self.0.checked_resources();
        let mut map = serializer.serialize_map(Some(rows.len()))?;
        for row in rows {
            let (name, value) = row.map_err(S::Error::custom)?;
            map.serialize_entry(name, &value)?;
        }
        map.end()
    }
}

struct LiveScene<'a>(&'a EngineWorld);
impl Serialize for LiveScene<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(4))?;
        map.serialize_entry("entities", &LiveEntities(self.0))?;
        map.serialize_entry("id", &self.0.scene_id)?;
        map.serialize_entry("label", &self.0.scene_label)?;
        map.serialize_entry("schema_version", &SCHEMA_VERSION)?;
        map.end()
    }
}

#[derive(Serialize)]
struct LiveEntity<'a> {
    // Through `Value`, never the typed component: it widens f32 to f64 and sorts nested keys,
    // and the printed bytes depend on both.
    components: BTreeMap<&'a str, Value>,
    label: &'a str,
    parent: Option<&'a str>,
}
struct LiveEntities<'a>(&'a EngineWorld);
impl Serialize for LiveEntities<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let world = self.0;
        let mut scratch = SceneCodecsScratch::default();
        let mut codecs = SceneCodecs::with_scratch(world, Projection::Document, &mut scratch);
        let mut map = serializer.serialize_map(Some(world.entities.len()))?;
        for (id, meta) in &world.entities {
            let mut components = BTreeMap::new();
            for slot in codecs.for_entity(meta.entity) {
                if let Some(value) =
                    (slot.binding.encode_checked)(&world.ecs, meta.entity, slot.name)
                        .map_err(S::Error::custom)?
                {
                    components.insert(slot.name.as_str(), value);
                }
            }
            map.serialize_entry(
                id,
                &LiveEntity {
                    components,
                    label: &meta.label,
                    parent: meta.parent.as_deref(),
                },
            )?;
        }
        map.end()
    }
}
