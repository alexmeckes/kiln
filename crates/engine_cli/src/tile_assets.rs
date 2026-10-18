//! Validate external semantic cells against the owning tileset, without startup.
use crate::{CliError, project::Project};
use engine_features::{CHUNKED_LEVEL_MAP, ChunkedLevelMap, parse_tile_chunk_page};
use serde_json::json;
pub(crate) fn parse(bytes: &[u8]) -> Result<engine_features::TileChunkPage, CliError> {
    parse_tile_chunk_page(bytes).map_err(|e| CliError::new("tile_page", e, json!({})))
}
pub(crate) fn validate(
    scene: &engine_model::Scene,
    read: impl Fn(&str) -> Result<Vec<u8>, CliError>,
) -> Result<(), CliError> {
    for entity in scene.entities.values() {
        if let Some(value) = entity.components.get(CHUNKED_LEVEL_MAP) {
            let source: ChunkedLevelMap =
                serde_json::from_value(value.clone()).map_err(crate::serialization_error)?;
            for (coordinate, asset) in &source.chunk_assets {
                let page = parse(&read(asset)?)?;
                if page.size != source.chunk_size {
                    return Err(CliError::new(
                        "tile_page",
                        "Page dimensions differ from source",
                        json!({"asset":asset}),
                    ));
                }
                let mut candidate = source.clone();
                candidate.chunk_assets.clear();
                candidate.chunks =
                    std::collections::BTreeMap::from([(coordinate.clone(), page.cells)]);
                engine_features::validate_chunked_level_map(&candidate)
                    .map_err(|e| CliError::new("tile_page", e, json!({"asset":asset})))?;
            }
        }
    }
    Ok(())
}
pub(crate) fn preview_source(
    project: &Project,
    source: &ChunkedLevelMap,
    selected: &std::collections::BTreeSet<[i32; 2]>,
) -> Result<ChunkedLevelMap, CliError> {
    let pages = engine_features::chunk_page_assets(source, selected)
        .into_iter()
        .map(|id| {
            let bytes = project.asset_bytes(&id)?;
            let text = String::from_utf8(bytes)
                .map_err(|e| CliError::new("tile_page", e.to_string(), json!({})))?;
            Ok((id, text))
        })
        .collect::<Result<_, CliError>>()?;
    engine_features::resolve_chunk_pages(source, &pages, selected)
        .map_err(|e| CliError::new("tile_page", e, json!({})))
}
