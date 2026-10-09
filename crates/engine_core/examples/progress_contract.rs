//! Exact native/Wasm evidence for cross-build domain migration and fresh startup.
#[path = "support/progress.rs"]
mod progress;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_progress_demo() -> String {
    let execute = || -> Result<serde_json::Value, String> {
        let builder = progress::builder()?;
        let save = progress::old_save();
        let prepared = builder.prepare_progress(&save).map_err(|e| e.to_string())?;
        let seeds = builder
            .guarded_progress(&save, &prepared.preparation_hash)
            .map_err(|e| e.to_string())?
            .resource_seeds;
        let engine =
            builder.build_with_resources(progress::scene(), u64::from(save.seed), seeds)?;
        let recaptured = engine
            .capture_progress("Migrated campaign")
            .map_err(|e| e.to_string())?;
        Ok(
            serde_json::json!({"save":save,"prepared":prepared,"snapshot":engine.snapshot()?,"recaptured":recaptured}),
        )
    };
    match execute() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}

fn main() {
    println!("{}", run_progress_demo());
}
