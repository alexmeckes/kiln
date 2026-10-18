//! Three-scene engine fixture. Package preparation does not create a game crate.
use engine_runtime::session::{WorldBundle, WorldSession};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let output = std::env::args()
        .nth(1)
        .ok_or("Expected fresh resources directory")?;
    let root = Path::new(&output);
    let player = root.join("player");
    std::fs::create_dir_all(player.join("assets"))?;
    let source = include_str!("../../../scripts/fixtures/resource-loading.json");
    let world = WorldSession::new(WorldBundle::from_json(source)?, 1)?;
    let assets: BTreeMap<String, Value> = serde_json::from_str(include_str!(
        "../../../scripts/fixtures/resource-loading.assets.json"
    ))?;
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut index = Vec::new();
    let mut paths = vec![
        "world.json".to_string(),
        "scene.json".to_string(),
        "export-manifest.json".into(),
        "assets.index.json".into(),
    ];
    for (id, asset) in assets {
        let source = sdk.join(asset["source"].as_str().unwrap());
        let bytes = std::fs::read(&source)?;
        let hash = hash(&bytes);
        assert_eq!(hash, id, "Fixture immutable asset changed");
        let path = format!(
            "assets/{id}.{}",
            if asset["kind"] == "material_program" {
                "material"
            } else {
                source.extension().unwrap().to_str().unwrap()
            }
        );
        std::fs::write(player.join(&path), &bytes)?;
        index.push(json!({"asset_id":id,"kind":asset["kind"],"path":path,"bytes":bytes.len()}));
        paths.push(path);
    }
    std::fs::write(player.join("world.json"), source)?;
    let bundle = WorldBundle::from_json(source)?;
    std::fs::write(
        player.join("scene.json"),
        serde_json::to_vec_pretty(&bundle.scenes[&bundle.root_scene])?,
    )?;
    std::fs::write(
        player.join("assets.index.json"),
        serde_json::to_vec_pretty(&index)?,
    )?;
    std::fs::write(
        player.join("export-manifest.json"),
        serde_json::to_vec_pretty(
            &json!({"format_version":1,"package_kind":"native_content","entry_kind":"world","game_module_bindings":{"catalog":world.active().engine().catalog()}}),
        )?,
    )?;
    let payloads: Vec<_> = paths
        .iter()
        .map(|path| {
            let bytes = std::fs::read(player.join(path)).unwrap();
            json!({"path":path,"bytes":bytes.len(),"sha256":hash(&bytes)})
        })
        .collect();
    std::fs::write(
        root.join("desktop.json"),
        serde_json::to_vec_pretty(
            &json!({"format":"engine-desktop","version":1,"app_id":"com.engine.resource-fixture","app_name":"Resource ownership fixture","app_version":"1.0.0","backend":"native","width":640,"height":360,"payloads":payloads}),
        )?,
    )?;
    println!(
        "{}",
        json!({"prepared":true,"assets":index.len(),"scenes":3})
    );
    Ok(())
}
fn hash(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}
