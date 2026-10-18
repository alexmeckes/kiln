#[path = "support/native_player.rs"]
#[allow(dead_code)]
mod fixture;
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn replay_native_player(scene: &str, trace: &str) -> String {
    serde_json::to_string(&fixture::replay(scene, trace).unwrap()).unwrap()
}
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn replay_native_player_from_save(scene: &str, trace: &str, save: &str) -> String {
    serde_json::to_string(
        &fixture::replay_with_save(scene, trace, Some(serde_json::from_str(save).unwrap()))
            .unwrap(),
    )
    .unwrap()
}
#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    let args: Vec<_> = std::env::args().collect();
    if args.get(1).is_some_and(|v| v == "--prepare") {
        prepare(std::path::Path::new(&args[2]));
        return;
    }
    let scene = std::fs::read_to_string(&args[1]).unwrap();
    let trace = std::fs::read_to_string(&args[2]).unwrap();
    println!("{}", replay_native_player(&scene, &trace));
}

#[cfg(not(target_arch = "wasm32"))]
fn prepare(root: &std::path::Path) {
    use serde_json::json;
    use sha2::{Digest, Sha256};
    let player = root.join("player");
    std::fs::create_dir_all(player.join("assets")).unwrap();
    let mut pcm = Vec::new();
    for i in 0..48000 {
        let sample = ((i as f64 * 440. * std::f64::consts::TAU / 48000.).sin() * 8000.) as i16;
        pcm.extend(sample.to_le_bytes());
    }
    let mut wav = b"RIFF".to_vec();
    wav.extend(((pcm.len() + 36) as u32).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(48000u32.to_le_bytes());
    wav.extend(96000u32.to_le_bytes());
    wav.extend(2u16.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend((pcm.len() as u32).to_le_bytes());
    wav.extend(pcm);
    let id = format!("{:x}", Sha256::digest(&wav));
    let path = format!("assets/{id}.wav");
    std::fs::write(player.join(&path), &wav).unwrap();
    let scene = fixture::scene(&id);
    let e = fixture::application()
        .unwrap()
        .build(scene.clone(), 1)
        .unwrap();
    let write = |name: &str, v: serde_json::Value| {
        std::fs::write(player.join(name), serde_json::to_vec_pretty(&v).unwrap()).unwrap()
    };
    write("scene.json", json!(scene));
    write(
        "assets.index.json",
        json!([{"asset_id":id,"kind":"audio","path":path,"bytes":wav.len()}]),
    );
    write(
        "export-manifest.json",
        json!({"format_version":1,"package_kind":"native_content","entry_kind":"scene","game_module_bindings":{"catalog":e.catalog()}}),
    );
    let mut payloads = vec![];
    for name in [
        "scene.json",
        "assets.index.json",
        "export-manifest.json",
        &path,
    ] {
        let bytes = std::fs::read(player.join(name)).unwrap();
        payloads.push(json!({"path":name,"bytes":bytes.len(),"sha256":format!("{:x}",Sha256::digest(&bytes))}));
    }
    std::fs::write(root.join("desktop.json"),serde_json::to_vec_pretty(&json!({"format":"engine-desktop","version":1,"app_id":"com.engine.native-fixture","app_name":"Native Player Fixture","app_version":"1.0.0","backend":"native","width":640,"height":360,"payloads":payloads})).unwrap()).unwrap();
    println!("{}", json!({"prepared":true,"resources":root}));
}
