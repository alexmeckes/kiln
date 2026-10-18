//! Shared authored traversal fixture, not a game plugin.
#[allow(dead_code)]
#[path = "../../../engine_physics/examples/support/terrain_stream.rs"]
mod terrain;
#[allow(dead_code)]
#[path = "../../../engine_features/examples/support/paged_tiles.rs"]
mod tiles;
use serde_json::json;
use std::{collections::BTreeMap, path::Path};
pub use terrain::OWNER as TERRAIN;
pub use tiles::OWNER as TILES;
pub fn scene_and_assets() -> (engine_model::Scene, BTreeMap<String, (String, Vec<u8>)>) {
    let (mut scene, pages) = terrain::fixture();
    let mut assets: BTreeMap<_, _> = pages
        .into_iter()
        .map(|(id, text)| (id, ("terrain_page".into(), text.into_bytes())))
        .collect();
    let (mut source, pages) = tiles::fixture();
    let atlas = include_bytes!("../../../../test-assets/particles/atlas.png");
    let id = hash(atlas);
    source.tileset.texture = id.clone();
    source.tileset.atlas_columns = 1;
    source.tileset.tiles.get_mut("ground").unwrap().terrain = None;
    source.tileset.tiles.get_mut("ground").unwrap().solid = true;
    source.origin = [0., -3.];
    scene.entities.extend(tiles::scene(source).entities);
    assets.extend(
        pages
            .into_iter()
            .map(|(id, text)| (id, ("tile_chunk".into(), text.into_bytes()))),
    );
    assets.insert(id, ("texture".into(), atlas.to_vec()));
    (scene, assets)
}
pub fn hash(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}
pub fn write_package(root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir(root)?;
    let player = root.join("player");
    std::fs::create_dir_all(player.join("assets"))?;
    let (scene, assets) = scene_and_assets();
    let simulation =
        engine_runtime::Simulation::from_json(&serde_json::to_string(&scene)?, 1, false)?;
    let mut files = BTreeMap::new();
    let mut index = Vec::new();
    for (id, (kind, bytes)) in assets {
        let path = format!("assets/{id}");
        index.push(json!({"asset_id":id,"kind":kind,"path":path,"bytes":bytes.len()}));
        files.insert(path, bytes);
    }
    files.insert("scene.json".into(), serde_json::to_vec_pretty(&scene)?);
    files.insert(
        "assets.index.json".into(),
        serde_json::to_vec_pretty(&index)?,
    );
    files.insert("export-manifest.json".into(),serde_json::to_vec_pretty(&json!({"format_version":1,"package_kind":"native_content","entry_kind":"scene","game_module_bindings":{"catalog":simulation.engine().catalog()}}))?);
    let payloads: Vec<_> = files
        .iter()
        .map(|(path, bytes)| json!({"path":path,"bytes":bytes.len(),"sha256":hash(bytes)}))
        .collect();
    for (path, bytes) in files {
        std::fs::write(player.join(path), bytes)?;
    }
    std::fs::write(
        root.join("desktop.json"),
        serde_json::to_vec_pretty(
            &json!({"format":"engine-desktop","version":1,"app_id":"com.engine.native-pages","app_name":"Native page traversal fixture","app_version":"1.0.0","backend":"native","width":640,"height":360,"payloads":payloads}),
        )?,
    )?;
    Ok(())
}
