//! Scripted acceptance operation schema, trace projection, and bounded report writing.
use super::*;

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Operation {
    Key {
        code: String,
        down: bool,
        #[serde(default)]
        repeat: bool,
    },
    Pointer {
        x: f32,
        y: f32,
    },
    Button {
        down: bool,
    },
    /// Scripted Tao wheel observations: positive Y is away/up, as on the OS path.
    Wheel {
        delta: [f32; 2],
        #[serde(default)]
        lines: bool,
    },
    /// Scripted relative device observations; ignored without captured ownership.
    RelativeMotion {
        delta: [f32; 2],
    },
    /// Lifecycle observation injected by the native acceptance harness.
    Focus {
        focused: bool,
    },
    GamepadClaim {
        slot: u8,
        player: Option<u8>,
    },
    Rebind {
        preferences: engine_features::InputPreferences,
    },
    Gamepad {
        slot: u8,
        connected: bool,
        #[serde(default)]
        buttons: Vec<f32>,
        #[serde(default)]
        axes: Vec<f32>,
    },
    Step {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trace: Option<TraceMode>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        paths: Vec<String>,
    },
    DeviceLoss,
    Text {
        text: String,
    },
    Travel {
        transition: String,
        #[serde(default)]
        cancel: bool,
    },
    Pause {
        paused: bool,
    },
    Save,
    Load,
    PageCenters {
        tiles: std::collections::BTreeMap<String, [i32; 2]>,
        terrain: std::collections::BTreeMap<String, [i32; 2]>,
        #[serde(default)]
        cancel: bool,
    },
    TerrainEdit {
        entity: String,
        brushes: Vec<engine_model::TerrainBrush>,
    },
    Resize {
        width: u32,
        height: u32,
        /// Pins the render surface to exactly these physical pixels for the rest of
        /// the script, whatever size the OS gives the window. A proof uses it when a
        /// fit-table surface is taller than the display's visible frame; the report's
        /// `window` block records the window's own size next to the surface.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        surface: Option<[u32; 2]>,
    },
}

pub(super) fn write_report(path: &Path, value: &Value) -> Result<()> {
    let parent = path.parent().ok_or("Report requires parent directory")?;
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    use std::io::Write;
    file.write_all(&serde_json::to_vec_pretty(value).map_err(|error| error.to_string())?)
        .map_err(|error| error.to_string())?;
    file.persist(path).map_err(|error| error.to_string())?;
    Ok(())
}

/// Count serialized bytes with a bounded writer instead of allocating a second
/// checkpoint-sized JSON string merely to enforce the diagnostic tape budget.
pub(super) fn measured_json_size(value: &Value, limit: usize) -> Result<usize> {
    struct Counter {
        bytes: usize,
        limit: usize,
    }
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.len() > self.limit.saturating_sub(self.bytes) {
                return Err(std::io::Error::other("Native trace byte budget exceeded"));
            }
            self.bytes += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter { bytes: 0, limit };
    serde_json::to_writer(&mut counter, value).map_err(|error| error.to_string())?;
    Ok(counter.bytes)
}

pub(super) struct ParsedScript {
    pub(super) operations: Vec<Operation>,
    pub(super) trace: TraceMode,
    pub(super) paths: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScriptEnvelope {
    #[serde(default)]
    trace: TraceMode,
    #[serde(default)]
    paths: Vec<String>,
    operations: Vec<Operation>,
}

pub(super) fn validate_trace_paths(paths: &[String]) -> Result<()> {
    if paths.len() > 64 {
        return Err("Native script trace paths exceed 64 entries".into());
    }
    for path in paths {
        if path.is_empty() || !path.starts_with('/') || path.len() > 256 {
            return Err(format!(
                "Native script trace path must be a non-empty JSON pointer (<= 256 bytes): {path}"
            ));
        }
    }
    Ok(())
}

pub(super) fn project_trace_paths(observation: &Value, paths: &[String]) -> Value {
    let mut map = serde_json::Map::new();
    for path in paths {
        let value = observation.pointer(path).cloned().unwrap_or(Value::Null);
        map.insert(path.clone(), value);
    }
    Value::Object(map)
}

pub(super) struct TraceEntryInput<'a> {
    pub(super) operation: Value,
    pub(super) ui_focus: Option<&'a str>,
    pub(super) ui_modal: Option<&'a str>,
    pub(super) ui_stats: Value,
    pub(super) resources: Value,
    pub(super) audio: Value,
    pub(super) tick: u64,
    pub(super) observation: Value,
    pub(super) mode: TraceMode,
    pub(super) paths: &'a [String],
}

pub(super) fn build_trace_entry(input: TraceEntryInput<'_>) -> Result<Value> {
    let TraceEntryInput {
        operation,
        ui_focus,
        ui_modal,
        ui_stats,
        resources,
        audio,
        tick,
        observation,
        mode,
        paths,
    } = input;
    let mut entry = json!({
        "operation": operation,
        "ui_focus": ui_focus,
        "ui_modal": ui_modal,
        "ui_stats": ui_stats,
        "resources": resources,
        "audio": audio,
    });
    match mode {
        TraceMode::Full => {
            entry["state"] = if paths.is_empty() {
                observation
            } else {
                entry["paths"] = project_trace_paths(&observation, paths);
                observation
            };
        }
        TraceMode::Digest => {
            entry["tick"] = json!(tick);
            entry["state_sha256"] = json!(engine_core::canonical_hash(&observation)?);
            if !paths.is_empty() {
                entry["paths"] = project_trace_paths(&observation, paths);
            }
        }
        TraceMode::None => {}
    }
    Ok(entry)
}

pub(super) fn parse_script_bytes(bytes: &[u8]) -> Result<ParsedScript> {
    if bytes.len() > 1024 * 1024 {
        return Err("Native script exceeds 1 MiB".into());
    }
    let raw: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let parsed = match raw {
        Value::Array(_) => {
            let operations: Vec<Operation> =
                serde_json::from_value(raw).map_err(|error| error.to_string())?;
            ParsedScript {
                operations,
                trace: TraceMode::Full,
                paths: Vec::new(),
            }
        }
        Value::Object(_) => {
            let envelope: ScriptEnvelope =
                serde_json::from_value(raw).map_err(|error| error.to_string())?;
            ParsedScript {
                operations: envelope.operations,
                trace: envelope.trace,
                paths: envelope.paths,
            }
        }
        _ => {
            return Err(
                "Native script must be a JSON array of operations or an object with operations"
                    .into(),
            );
        }
    };
    if parsed.operations.is_empty() || parsed.operations.len() > 4096 {
        return Err("Native script requires 1..4096 operations".into());
    }
    validate_trace_paths(&parsed.paths)?;
    for operation in &parsed.operations {
        if let Operation::Step { paths, .. } = operation {
            validate_trace_paths(paths)?;
        }
    }
    Ok(parsed)
}

pub(super) fn read_script(path: Option<&Path>) -> Result<Option<ParsedScript>> {
    path.map(|path| {
        let bytes = fs::read(path).map_err(|error| error.to_string())?;
        parse_script_bytes(&bytes)
    })
    .transpose()
}
