//! Bounded projections. Large state is an explicit evidence artifact, never a default reply.
use super::{error, types::*};
use crate::CliError;
use serde_json::{Value, json};

pub fn validate_paths(paths: &[String]) -> Result<(), CliError> {
    if paths.len() > 32
        || paths.iter().any(|p| {
            p.len() > 1024 || !p.starts_with('/') || {
                let mut chars = p.chars();
                let mut invalid = false;
                while let Some(c) = chars.next() {
                    if c == '~' && !matches!(chars.next(), Some('0' | '1')) {
                        invalid = true;
                    }
                }
                invalid
            }
        })
    {
        return Err(error(
            "invalid_projection",
            "Select at most 32 valid JSON pointers of at most 1024 bytes",
        ));
    }
    Ok(())
}
pub fn select_paths(snapshot: &Value, paths: &[String]) -> Vec<Value> {
    paths.iter().map(|path| json!({"path":path,"exists":snapshot.pointer(path).is_some(),"value":snapshot.pointer(path)})).collect()
}
pub fn bounded(value: Value) -> Result<Value, CliError> {
    let bytes = crate::scenario::response::encoded_bytes(&value)?;
    if bytes > MAX_REPLY_BYTES {
        return Err(CliError::new(
            "projection_too_large",
            "Reply exceeds 64 KiB; select fewer fields or records, or request a bundle artifact",
            json!({"bytes":bytes,"maximum":MAX_REPLY_BYTES}),
        ));
    }
    Ok(value)
}
/// Return whole trace records in order, preserving the last returned cursor when
/// the reply byte ceiling binds before the requested row count.
pub fn trace_page(
    session: &Session,
    after_tick: Option<u64>,
    limit: usize,
) -> Result<Value, CliError> {
    trace_records(
        session.identity(),
        &session.trace,
        session.trace_dropped,
        after_tick,
        limit,
    )
}
fn trace_records(
    identity: Value,
    trace: &[Value],
    dropped_ticks: u64,
    after_tick: Option<u64>,
    limit: usize,
) -> Result<Value, CliError> {
    let eligible: Vec<_> = trace
        .iter()
        .filter(|record| after_tick.is_none_or(|tick| record["tick"].as_u64().unwrap_or(0) > tick))
        .collect();
    let mut page = json!({
        "identity":identity,"records":[],"next_after_tick":null,"dropped_ticks":dropped_ticks,
        "page_limited":false,"has_more":!eligible.is_empty(),
        "coverage":"Scheduled callback events and explicitly selected before/after state observations. Declared access is advisory; boundary differences do not prove every write or causality."
    });
    for record in eligible.iter().take(limit) {
        let previous_cursor = page["next_after_tick"].clone();
        page["records"]
            .as_array_mut()
            .expect("trace records")
            .push((*record).clone());
        page["next_after_tick"] = record["tick"].clone();
        let retained = page["records"].as_array().unwrap().len();
        page["has_more"] = json!(retained < eligible.len());
        // Reserve the longer false spelling of the byte-limit marker too.
        if crate::scenario::response::encoded_bytes(&page)? > MAX_REPLY_BYTES {
            page["records"].as_array_mut().unwrap().pop();
            page["next_after_tick"] = previous_cursor;
            page["has_more"] = json!(true);
            page["page_limited"] = json!(true);
            if page["records"].as_array().unwrap().is_empty() {
                return Err(CliError::new(
                    "projection_too_large",
                    "One complete trace record and its reply envelope exceed 64 KiB; request the bundle artifact",
                    json!({"record_tick":record["tick"],"maximum":MAX_REPLY_BYTES,"remedy":"bundle"}),
                ));
            }
            break;
        }
    }
    bounded(page)
}

pub fn query(
    session: &Session,
    generation: u64,
    tick: u64,
    after: &Option<String>,
    limit: usize,
    components: &[String],
    paths: &[String],
) -> Result<Value, CliError> {
    if generation != session.generation || tick != session.tick() {
        return Err(CliError::new(
            "stale_observation",
            "Query is pinned to a different generation or tick",
            session.identity(),
        ));
    }
    if !(1..=100).contains(&limit)
        || components.len() > 16
        || components.iter().any(|c| c.len() > 128)
    {
        return Err(error(
            "invalid_projection",
            "Query permits 1–100 entities and at most 16 component types",
        ));
    }
    validate_paths(paths)?;
    if let Some(after) = after {
        super::valid_uuid(after)?;
    }
    let entities = session.active_snapshot()["scene"]["entities"]
        .as_object()
        .ok_or_else(|| error("debug_corrupt", "Snapshot has no entity map"))?;
    let mut selected = Vec::new();
    let mut more = false;
    for (id, entity) in entities {
        if after.as_ref().is_some_and(|a| id <= a) {
            continue;
        }
        if selected.len() == limit {
            more = true;
            break;
        }
        let mut row = json!({
            "id": id,
            "label": entity["label"],
            "parent": entity["parent"],
            "component_types": entity["components"].as_object().map(|m|m.keys().collect::<Vec<_>>())
        });
        if !components.is_empty() {
            row["components"] = Value::Object(
                components
                    .iter()
                    .filter_map(|c| entity["components"].get(c).map(|v| (c.clone(), v.clone())))
                    .collect(),
            );
        }
        selected.push(row);
    }
    let next = if more {
        selected.last().map(|v| v["id"].clone())
    } else {
        None
    };
    bounded(json!({
        "identity": session.identity(),
        "entities": selected,
        "fields": select_paths(&session.snapshot,paths),
        "next_after": next,
        "total_entities": entities.len(),
        "truncated": false
    }))
}

/// Targeted pointer read returning `state_hash` and only the requested paths,
/// avoiding entity-listing overhead.
pub fn read(
    session: &Session,
    generation: u64,
    tick: u64,
    paths: &[String],
) -> Result<Value, CliError> {
    if generation != session.generation || tick != session.tick() {
        return Err(CliError::new(
            "stale_observation",
            "Read is pinned to a different generation or tick",
            session.identity(),
        ));
    }
    if paths.is_empty() {
        return Err(error(
            "invalid_projection",
            "Read requires between 1 and 32 valid JSON pointers",
        ));
    }
    validate_paths(paths)?;
    bounded(json!({
        "identity": session.identity(),
        "state_hash": session.snapshot["state_hash"],
        "fields": select_paths(&session.snapshot, paths),
    }))
}

#[cfg(test)]
mod trace_page_tests {
    use super::*;
    #[test]
    fn byte_limited_trace_pages_preserve_every_record_and_cursor() {
        let records: Vec<_> = (1..=9)
            .map(|tick| json!({"tick":tick,"systems":[{"message":"x".repeat(12_000)}]}))
            .collect();
        let mut cursor = None;
        let mut returned = Vec::new();
        let mut byte_limited = false;
        loop {
            let page = trace_records(json!({"generation":4}), &records, 2, cursor, 9).unwrap();
            assert_eq!(page["identity"]["generation"], 4);
            assert_eq!(page["dropped_ticks"], 2);
            assert!(serde_json::to_vec(&page).unwrap().len() <= MAX_REPLY_BYTES);
            byte_limited |= page["page_limited"] == true;
            returned.extend(
                page["records"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|row| row["tick"].as_u64().unwrap()),
            );
            cursor = page["next_after_tick"].as_u64();
            if page["has_more"] == false {
                break;
            }
            assert_eq!(cursor, returned.last().copied());
        }
        assert!(byte_limited);
        assert_eq!(returned, (1..=9).collect::<Vec<_>>());
        let oversized = vec![json!({"tick":1,"message":"x".repeat(MAX_REPLY_BYTES)})];
        let error = trace_records(json!({}), &oversized, 0, None, 9).unwrap_err();
        assert_eq!(error.code, "projection_too_large");
        assert_eq!(error.details["record_tick"], 1);
        assert_eq!(error.details["remedy"], "bundle");
    }

    #[test]
    fn targeted_read_omits_entities_and_enforces_guards() {
        let entity_id = uuid::Uuid::new_v4().to_string();
        let scene_json = json!({
            "schema_version": 1,
            "id": uuid::Uuid::new_v4().to_string(),
            "label": "Debug Read",
            "entities": {
                &entity_id: {"label": "Hero", "parent": null, "components": {}}
            }
        });
        let scene = engine_model::Scene::from_json(&scene_json.to_string()).unwrap();
        let sim = engine_runtime::Simulation::new(scene, 1).unwrap();
        let checkpoint = sim.try_checkpoint().unwrap();
        let snapshot = crate::wire_value(&sim.engine().snapshot().unwrap()).unwrap();
        let session = Session {
            id: uuid::Uuid::new_v4().to_string(),
            mode: DebugMode::Scene,
            world: None,
            session_save: None,
            scene_revisions: Value::Null,
            start_digest: "d".repeat(64),
            token: uuid::Uuid::new_v4().to_string(),
            generation: 2,
            status: "paused".into(),
            path: "main.scene.json".into(),
            seed: 1,
            document_revision: "a".repeat(64),
            scene: scene_json,
            executable: std::path::PathBuf::from("engine"),
            executable_hash: "b".repeat(64),
            build_id: "c".repeat(64),
            application_identity: None,
            web_root: None,
            checkpoint,
            snapshot: snapshot.clone(),
            actions: vec![],
            hashes: vec![],
            trace: vec![],
            trace_dropped: 0,
            system_watch_catalog: None,
            points: std::collections::BTreeMap::new(),
            receipts: std::collections::BTreeMap::new(),
            last_failure: None,
            last_attempt: None,
            start_result: Value::Null,
        };
        let reply = read(
            &session,
            2,
            0,
            &[
                "/tick".into(),
                format!("/scene/entities/{entity_id}/label"),
                "/missing".into(),
            ],
        )
        .unwrap();
        assert!(reply.get("entities").is_none());
        assert_eq!(reply["state_hash"], snapshot["state_hash"]);
        assert_eq!(reply["fields"][0]["value"], 0);
        assert_eq!(reply["fields"][1]["value"], "Hero");
        assert_eq!(reply["fields"][2]["exists"], false);

        // Rejects empty paths and stale tick/generation.
        assert_eq!(
            read(&session, 2, 0, &[]).unwrap_err().code,
            "invalid_projection"
        );
        assert_eq!(
            read(&session, 2, 1, &["/tick".into()]).unwrap_err().code,
            "stale_observation"
        );
        assert_eq!(
            read(&session, 1, 0, &["/tick".into()]).unwrap_err().code,
            "stale_observation"
        );
    }
}
