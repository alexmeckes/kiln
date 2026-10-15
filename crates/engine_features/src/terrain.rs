//! Trusted gameplay terrain edits. Call before physics.step; the physical plugin
//! rebuilds fixed heightfields from this same validated source. No game policy.
pub mod stream;
use engine_core::{EngineWorld, Terrain};
use engine_model::TerrainBrush;
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct TerrainEditReceipt {
    pub entity: String,
    pub before: String,
    pub after: String,
}
pub fn deform(
    world: &mut EngineWorld,
    entity: &str,
    expected_hash: &str,
    brushes: &[TerrainBrush],
) -> Result<TerrainEditReceipt, String> {
    let source = &world
        .get::<Terrain>(entity)
        .ok_or("Terrain owner missing")?
        .0;
    let candidate = source.brushed(expected_hash, brushes)?;
    let after = candidate.source_hash()?;
    stream::record_edit(world, entity, &candidate)?;
    world.insert(entity, Terrain(candidate))?;
    Ok(TerrainEditReceipt {
        entity: entity.into(),
        before: expected_hash.into(),
        after,
    })
}
