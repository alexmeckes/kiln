//! Advisory verifier notices. Full reports still travel in the supervised batch envelope.
use serde_json::{Value, json};
use std::{
    io::{self, BufWriter, Write},
    path::Path,
};

fn notice(row: &Value) -> Value {
    let mut event = json!({"id":row["id"], "outcome":row["outcome"]});
    if row["outcome"] == "passed" {
        return event;
    }
    if let Some(error) = row["error"]["message"].as_str() {
        event["error"] = json!({"message": error.chars().take(2000).collect::<String>()});
        return event;
    }
    let full = &row["result"];
    if full["response"]["mode"] == "compact" || !full["assertions"].is_array() {
        event["details_truncated"] = json!(true);
        return event;
    }
    // Reuse the bounded projection with original assertion indices. Live UI
    // failures additionally need the observation's viewport to locate the error.
    if let Ok(mut compact) = crate::scenario::compact_result(full, &[]) {
        for path in ["/ui_observations", "/continuation/restored_ui_observations"] {
            if let (Some(rows), Some(original)) = (
                compact.pointer_mut(path).and_then(Value::as_array_mut),
                full.pointer(path).and_then(Value::as_array),
            ) {
                for (row, source) in rows.iter_mut().zip(original) {
                    row["layout"] = json!({"viewport":source["layout"]["viewport"]});
                }
            }
        }
        event["result"] = compact;
    } else {
        event["details_truncated"] = json!(true);
    }
    event
}

pub(super) fn publish(directory: &Path, index: usize, row: &Value) -> io::Result<()> {
    let temp = directory.join(format!(".case-{index}-{}.tmp", uuid::Uuid::new_v4()));
    let write_result = (|| -> io::Result<()> {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        let mut writer = BufWriter::new(file);
        serde_json::to_writer(&mut writer, &notice(row))?;
        writer.flush()?;
        let final_path = directory.join(format!("{index}.json"));
        match std::fs::hard_link(&temp, &final_path) {
            Ok(()) => {
                let _ = std::fs::remove_file(&temp);
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
            Err(_) => std::fs::rename(&temp, &final_path),
        }
    })();
    if write_result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    write_result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_preserve_failed_indices_without_copying_saved_state() {
        let row = json!({"id":"0", "outcome":"failed", "result":{
            "passed":false, "assertions":[{"passed":true},{"passed":false,"path":"/shots",
                "op":"eq","expected":2,"actual":1,"actual_exists":true}],
            "continuation":{"passed":true,"save":"x".repeat(300_000)},
            "ui_observations":[{"index":0,"at":3,"tick":3,"passed":false,
                "layout":{"viewport":[390,844],"elements":"x".repeat(300_000)},
                "assertions":[{"passed":false,"path":"/text","op":"eq","expected":"Ready",
                    "actual":"Wait","actual_exists":true}]}]}});
        let event = notice(&row);
        assert_eq!(event["result"]["assertions"][0]["index"], 1);
        assert_eq!(event["result"]["assertions"][0]["actual"], 1);
        assert_eq!(
            event["result"]["ui_observations"][0]["layout"],
            json!({"viewport":[390,844]})
        );
        assert!(event["result"]["continuation"].get("save").is_none());
        assert!(event.to_string().len() < 8192);
        let passed = notice(&json!({"id":"1","outcome":"passed","result":row["result"]}));
        assert_eq!(passed, json!({"id":"1","outcome":"passed"}));
    }
}
