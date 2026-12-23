//! Shared pure-data CLI helpers: bounded request-argument reading, JSON literal
//! parsing, deterministic Levenshtein near-match suggestions, and input-frame schema.

use crate::{CliError, fs::read_bounded};
use serde_json::{Value, json};
use std::path::Path;

pub fn read_request_bytes(path: &Path, max_bytes: u64) -> Result<Vec<u8>, CliError> {
    if path == Path::new("-") {
        use std::io::Read;
        let mut bytes = Vec::new();
        std::io::stdin()
            .take(max_bytes.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| CliError::io(path, error))?;
        if bytes.len() as u64 > max_bytes {
            return Err(CliError::new(
                "size_limit",
                "Stdin request exceeds its maximum size",
                json!({ "path": "-", "maximum": max_bytes }),
            ));
        }
        return Ok(bytes);
    }
    if let Some(text) = path.to_str() {
        let trimmed = text.trim_start();
        if (trimmed.starts_with('{') || trimmed.starts_with('[')) && !path.exists() {
            let bytes = text.as_bytes();
            if bytes.len() as u64 > max_bytes {
                return Err(CliError::new(
                    "size_limit",
                    "Inline JSON request exceeds its maximum size",
                    json!({ "maximum": max_bytes }),
                ));
            }
            return Ok(bytes.to_vec());
        }
    }
    read_bounded(path, max_bytes)
}

pub fn parse_json_value(raw: &str) -> Result<Value, CliError> {
    serde_json::from_str::<Value>(raw).map_err(|err| {
        CliError::new(
            "invalid_set_value",
            format!("--value must be valid JSON: {err}"),
            json!({
                "raw": raw,
                "hint": "Pass valid JSON literals, e.g. 5.0, [1, 2, 3], true, or '\"hero\"' for strings."
            }),
        )
    })
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr = vec![0; b_chars.len() + 1];
    for (i, ca) in a.chars().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b_chars.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b_chars.len()]
}

fn core_token(name: &str) -> &str {
    let without_version = name.split('@').next().unwrap_or(name);
    if let Some((_, tail)) = without_version.rsplit_once('.') {
        return tail;
    }
    without_version
        .strip_prefix("kiln_")
        .or_else(|| without_version.strip_prefix("engine_"))
        .unwrap_or(without_version)
}

/// Deterministic near-match suggestions: prefix, substring, then bounded edit distance.
pub fn suggest_names<'a>(
    query: &str,
    candidates: impl IntoIterator<Item = &'a str>,
    limit: usize,
) -> Vec<String> {
    if limit == 0 || query.is_empty() {
        return Vec::new();
    }
    let q = query.to_lowercase();
    let q_core = core_token(&q);
    let max_dist = (q.chars().count() / 2).clamp(2, 6);
    let core_max_dist = (q_core.chars().count() / 2).clamp(1, 4);
    let mut scored: Vec<(u8, usize, usize, &'a str)> = Vec::new();
    for candidate in candidates {
        let cl = candidate.to_lowercase();
        let c_core = core_token(&cl);
        if cl.starts_with(&q) || c_core.starts_with(&q) {
            let dist = levenshtein(&q, &cl);
            scored.push((0, dist, candidate.len(), candidate));
        } else if cl.contains(&q)
            || (q_core.len() >= 3 && c_core.contains(q_core))
            || (q.len() >= 3 && q.contains(c_core) && c_core.len() >= 3)
        {
            let dist = levenshtein(q_core, c_core);
            scored.push((1, dist, candidate.len(), candidate));
        } else {
            let full_dist = levenshtein(&q, &cl);
            let core_dist = levenshtein(q_core, c_core);
            let seg_dist = c_core
                .split('_')
                .filter(|seg| seg.len() >= 3)
                .map(|seg| levenshtein(q_core, seg))
                .min();
            let seg_max = (q_core.chars().count() / 3).clamp(1, 2);
            if let Some(d) = seg_dist
                && q_core.len() >= 4
                && d <= seg_max
            {
                scored.push((2, d, candidate.len(), candidate));
            } else if full_dist <= max_dist {
                scored.push((3, full_dist, candidate.len(), candidate));
            } else if core_dist <= core_max_dist {
                scored.push((4, core_dist, candidate.len(), candidate));
            }
        }
    }
    scored.sort_by(|a, b| (a.0, a.1, a.2, a.3).cmp(&(b.0, b.1, b.2, b.3)));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, _, _, name)| name.to_owned())
        .collect()
}

pub fn input_frames_schema(max_frames: usize) -> Value {
    json!({
        "type": "array",
        "maxItems": max_frames,
        "description": "One explicit input frame per tick; no hold expansion. Missing frames are neutral. Messages are delivered only in their listed frame. Frames must not exceed the requested tick count; action names must be registered.",
        "items": {
            "type": "object",
            "additionalProperties": false,
            "required": ["actions"],
            "properties": {
                "messages": {
                    "type": "array",
                    "maxItems": 32,
                    "default": [],
                    "description": "At most 64 KiB of payload JSON per frame. UI edits use engine.ui.edit@1 with expected_revision and a tagged value; locale changes use engine.ui.locale@1 with expected_revision and selected.",
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["channel", "entity", "payload"],
                        "properties": {
                            "channel": {"type":"string","minLength":1,"maxLength":96},
                            "entity": {"type":"string","format":"uuid","description":"Canonical lowercase UUID"},
                            "payload": {}
                        }
                    }
                },
                "actions": {
                    "type": "object",
                    "maxProperties": 128,
                    "propertyNames": {
                        "minLength": 1,
                        "maxLength": 96
                    },
                    "additionalProperties": {
                        "type": "number",
                        "minimum": -1,
                        "maximum": 1
                    }
                }
            }
        }
    })
}

pub fn batch_worker_count(case_count: usize) -> usize {
    if case_count <= 1
        || std::env::var_os("ENGINE_CLI_SERIAL_BATCH").is_some_and(|v| !v.is_empty() && v != "0")
    {
        return 1;
    }
    std::thread::available_parallelism()
        .map_or(1, |n| n.get().min(8))
        .min(case_count)
}
