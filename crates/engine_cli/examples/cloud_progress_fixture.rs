use engine_core::progress::{ProgressProvenance, ProgressSave};
fn main() {
    let saves: Vec<_> = (1..=4)
        .map(|level| {
            let mut save = ProgressSave {
                format: "engine-progress-save".into(),
                version: 1,
                game_id: "fixture.progress".into(),
                schema_version: 1,
                label: format!("Level {level}"),
                data: serde_json::json!({"level":level}),
                engine: Default::default(),
                summary: None,
                provenance: ProgressProvenance {
                    application_identity: None,
                    catalog_hash: "0".repeat(64),
                },
                seed: 1,
                checksum: String::new(),
            };
            save.checksum = save.digest().unwrap();
            serde_json::to_string(&save).unwrap()
        })
        .collect();
    println!("{}", serde_json::to_string(&saves).unwrap());
}
