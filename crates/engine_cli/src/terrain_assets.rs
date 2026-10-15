//! Content admission resolves every immutable terrain source page without startup.
use crate::CliError;
use engine_features::terrain::stream::{TERRAIN_STREAM, TerrainStream, parse_terrain_page};
use serde_json::json;
pub(crate) fn validate(
    scene: &engine_model::Scene,
    read: impl Fn(&str) -> Result<Vec<u8>, CliError>,
) -> Result<(), CliError> {
    for entity in scene.entities.values() {
        if let Some(v) = entity.components.get(TERRAIN_STREAM) {
            let source: TerrainStream =
                serde_json::from_value(v.clone()).map_err(crate::serialization_error)?;
            for asset in source.pages.values() {
                parse_terrain_page(&read(asset)?)
                    .and_then(|p| p.resolve(&source))
                    .map_err(|e| CliError::new("terrain_page", e, json!({"asset":asset})))?;
            }
        }
    }
    Ok(())
}
