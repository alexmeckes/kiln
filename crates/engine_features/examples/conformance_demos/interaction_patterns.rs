#[path = "../support/interaction.rs"]
mod fixture;
use serde_json::json;

pub fn run() -> String {
    match fixture::acceptance() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
