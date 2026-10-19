#[path = "support/combined_effects.rs"]
mod fixture;
fn main() {
    let args: Vec<_> = std::env::args().collect();
    let output = std::path::Path::new(&args[3]);
    std::fs::create_dir_all(output).unwrap();
    let scene = fixture::scene(&args[1], &args[2], 128);
    std::fs::write(
        output.join("scene.json"),
        serde_json::to_vec_pretty(&scene).unwrap(),
    )
    .unwrap();
    let report = fixture::run(scene).unwrap();
    std::fs::write(
        output.join("native.json"),
        serde_json::to_vec(&report).unwrap(),
    )
    .unwrap();
    println!(
        "{}",
        serde_json::json!({"passed":true,"frames":report["frames"].as_array().unwrap().len()})
    );
}
