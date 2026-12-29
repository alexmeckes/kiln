use super::{Project, collect_files, is_scene_path, relative_string};
use crate::store::{LoadedSceneModel, SceneStore, digest, json_digest};
use crate::{Cli, CliError, Command, execute};
use engine_model::Scene;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;

fn describe_scene(path: &str, loaded: LoadedSceneModel) -> Value {
    let world_root = loaded
        .model
        .entities
        .values()
        .any(|entity| entity.components.contains_key(engine_features::WORLD));
    json!({
        "path": path,
        "valid": true,
        "world_root": world_root,
        "document_id": loaded.document_id,
        "label": loaded.model.label,
        "document_revision": loaded.document_revision,
        "scene_revision": loaded.model.revision(),
    })
}

impl Project {
    pub fn inspect(&self, relative: &str) -> Result<Value, CliError> {
        self.inspect_with_runtime(relative, true)
    }

    pub fn inspect_filtered(
        &self,
        relative: &str,
        source_only: bool,
        summary: bool,
        entity_ids: &[String],
    ) -> Result<Value, CliError> {
        if source_only && summary {
            return self.inspect_source_summary(relative, entity_ids);
        }
        let report = if source_only {
            self.inspect_source(relative)?
        } else {
            self.inspect(relative)?
        };
        Ok(project_inspection(report, summary, entity_ids))
    }

    fn inspect_source_summary(
        &self,
        relative: &str,
        entity_ids: &[String],
    ) -> Result<Value, CliError> {
        if let Some(result) = crate::toolchain::dispatch_read_only(
            &self.root,
            "inspect_source",
            json!({"path":relative}),
        ) {
            match result {
                Err(error) if error.code == "build_not_fresh" => {
                    let loaded = {
                        let _guard = self.observation_guard()?;
                        SceneStore::open_for_observation(&self.scene_path(relative)?)?
                            .read_source_scene_model()?
                    };
                    let report = json!({
                        "path": relative,
                        "scope": "authored_source_without_startup",
                        "read_only": true,
                        "document_id": loaded.document_id,
                        "document_revision": loaded.document_revision,
                        "scene_revision": loaded.model.revision(),
                        "validation_catalog": null,
                        "registry_validation": {
                            "status": "not_performed",
                            "reason": "build_not_fresh"
                        },
                    });
                    return Ok(summarize_scene_model(report, &loaded.model, entity_ids));
                }
                result => return Ok(project_inspection(result?, true, entity_ids)),
            }
        }
        let observed = self.observe_authoring_scene(relative)?;
        let mut response = observed.response(relative, "authored_source_without_startup");
        response["registry_validation"] = json!({"status": "passed"});
        Ok(summarize_scene_model(response, &observed.model, entity_ids))
    }

    // Both modes recover pending authored work and validate the selected game's
    // components. Only full inspection needs startup and the live runtime catalog.
    #[doc(hidden)]
    pub fn inspect_with_runtime(
        &self,
        relative: &str,
        include_runtime: bool,
    ) -> Result<Value, CliError> {
        if let Some(result) = crate::toolchain::dispatch(
            &self.root,
            "inspect",
            json!({"path":relative, "include_runtime":include_runtime}),
        ) {
            return result;
        }
        let inspection = {
            let _guard = self.authored_guard()?;
            self.read_inspection(relative)?
        };
        Ok(inspection.finish(include_runtime))
    }

    /// Read once while the caller owns the project guard. Creation and inspection
    /// both return the revision they admitted, even if an edit lands during startup.
    pub(super) fn read_inspection(
        &self,
        relative: &str,
    ) -> Result<crate::SceneInspection, CliError> {
        let store = SceneStore::open(&self.scene_path(relative)?)?;
        crate::SceneInspection::read(&store, Path::new(relative))
    }

    /// Original authored observation without build, recovery or game startup.
    pub fn inspect_source(&self, relative: &str) -> Result<Value, CliError> {
        if let Some(result) = crate::toolchain::dispatch_read_only(
            &self.root,
            "inspect_source",
            json!({"path":relative}),
        ) {
            match result {
                // Source discovery must remain usable before an application's
                // first build and after code changes. Never validate custom
                // components using this host's unrelated bundled registry.
                Err(error) if error.code == "build_not_fresh" => {
                    let loaded = {
                        let _guard = self.observation_guard()?;
                        SceneStore::open_for_observation(&self.scene_path(relative)?)?
                            .read_source_scene()?
                    };
                    return Ok(json!({
                        "path": relative,
                        "scope": "authored_source_without_startup",
                        "read_only": true,
                        "document_id": loaded.document_id,
                        "document_revision": loaded.document_revision,
                        "scene_revision": loaded.model.revision(),
                        "scene": loaded.value,
                        "validation_catalog": null,
                        "registry_validation": {
                            "status": "not_performed",
                            "reason": "build_not_fresh"
                        },
                    }));
                }
                result => return result,
            }
        }
        let (observed, source) = self.observe_authoring_document(relative)?;
        let mut response = observed.response(relative, "authored_source_without_startup");
        response["scene"] = source;
        response["registry_validation"] = json!({"status": "passed"});
        Ok(response)
    }

    pub fn describe(&self) -> Result<Value, CliError> {
        if let Some(result) = crate::toolchain::dispatch(&self.root, "project", json!({})) {
            return result;
        }
        let _guard = self.authored_guard()?;
        let mut files = Vec::new();
        collect_files(&self.root, &self.root, &mut files, true)?;
        let mut scenes = Vec::new();
        for path in files.into_iter().filter(|path| is_scene_path(path)) {
            if scenes.len() >= 256 {
                return Err(CliError::new(
                    "scene_limit",
                    "Project discovery is limited to 256 scenes",
                    json!({}),
                ));
            }
            let name = relative_string(&self.root, &path)?;
            // Keep the same scene validation and recovery rules as source inspection.
            // Listing only needs the document summary; it never returns a per-scene catalog.
            let observed =
                SceneStore::open_for_observation(&path).and_then(|store| store.read_scene_model());
            match observed {
                Ok(loaded) => scenes.push(describe_scene(&name, loaded)),
                Err(error) => scenes.push(json!({"path":name,"valid":false,"error":error})),
            }
        }
        let revision = json_digest(&scenes).expect("scene list JSON");
        let application = if crate::toolchain::has_manifest(&self.root) {
            Some(crate::toolchain::manifest(&self.root)?.1)
        } else {
            None
        };
        Ok(json!({
            "manifest":application,"entry_scene":application.as_ref().map(|manifest| &manifest.entry_scene),
            "build":if application.is_some(){Some(crate::toolchain::status(&self.root)?)}else{None},
            "project_id":digest(self.root.as_os_str().as_encoded_bytes()),
            "name":self.root.file_name().unwrap_or_default().to_string_lossy(),"project_revision":revision,
            "scenes":scenes,"assets":self.assets()?,"capabilities":execute(Cli{command:Command::Capabilities})?,
            "revision_scope":"digest_of_discovered_scene_observations_under_project_lock",
            "project_identity_scope":"sha256_of_canonical_root_path_bytes"
        }))
    }

    /// Compact, strictly read-only project bootstrap summary: never compiles Cargo,
    /// never runs startup, omits the static 60+ KiB capabilities schema dump, and
    /// bundles build status, scenes (with entity counts), test suite, and counts.
    pub fn describe_summary(&self) -> Result<Value, CliError> {
        let _guard = self.observation_guard()?;
        let mut files = Vec::new();
        collect_files(&self.root, &self.root, &mut files, true)?;
        let mut scenes = Vec::new();
        let mut prefab_count = 0usize;
        for path in files {
            if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".prefab.json"))
            {
                prefab_count += 1;
                continue;
            }
            if !is_scene_path(&path) {
                continue;
            }
            if scenes.len() >= 256 {
                return Err(CliError::new(
                    "scene_limit",
                    "Project discovery is limited to 256 scenes",
                    json!({}),
                ));
            }
            let name = relative_string(&self.root, &path)?;
            let observed = SceneStore::open_for_observation(&path)
                .and_then(|store| store.read_source_scene_model());
            match observed {
                Ok(loaded) => {
                    let entity_count = loaded.model.entities.len();
                    let mut scene = describe_scene(&name, loaded);
                    scene["entity_count"] = json!(entity_count);
                    scenes.push(scene);
                }
                Err(error) => scenes.push(json!({"path": name, "valid": false, "error": error})),
            }
        }
        let revision = json_digest(&scenes).expect("scene list JSON");
        let has_manifest = crate::toolchain::has_manifest(&self.root);
        let application = if has_manifest {
            Some(crate::toolchain::manifest(&self.root)?.1)
        } else {
            None
        };
        let build = if has_manifest {
            Some(crate::toolchain::status(&self.root)?)
        } else {
            None
        };
        let test_suite = if has_manifest {
            Some(match self.verification_suite() {
                Ok(suite) => {
                    let cases: Vec<Value> = suite["cases"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|case| {
                            json!({
                                "name": case["name"],
                                "path": case["path"],
                            })
                        })
                        .collect();
                    json!({
                        "suite_id": suite["suite_id"],
                        "case_count": suite["case_count"],
                        "cases": cases,
                    })
                }
                Err(error) => json!({"error": error}),
            })
        } else {
            None
        };
        let asset_count = self.asset_count()?;
        Ok(json!({
            "summary": true,
            "read_only": true,
            "manifest": application,
            "entry_scene": application.as_ref().map(|manifest| &manifest.entry_scene),
            "build": build,
            "project_id": digest(self.root.as_os_str().as_encoded_bytes()),
            "name": self.root.file_name().unwrap_or_default().to_string_lossy(),
            "project_revision": revision,
            "scenes": scenes,
            "test_suite": test_suite,
            "asset_count": asset_count,
            "prefab_count": prefab_count,
        }))
    }
}

fn summarize_scene_model(mut report: Value, model: &Scene, entity_ids: &[String]) -> Value {
    let filter: Option<BTreeSet<&str>> =
        (!entity_ids.is_empty()).then(|| entity_ids.iter().map(String::as_str).collect());
    let total_entities = model.entities.len();
    let missing_entity_ids: Vec<String> = filter
        .as_ref()
        .map(|wanted| {
            wanted
                .iter()
                .filter(|id| !model.entities.contains_key(**id))
                .map(|id| (*id).to_owned())
                .collect()
        })
        .unwrap_or_default();
    let mut summaries = Vec::with_capacity(
        filter
            .as_ref()
            .map_or(total_entities, |wanted| wanted.len().min(total_entities)),
    );
    for (id, entity) in &model.entities {
        if let Some(wanted) = &filter
            && !wanted.contains(id.as_str())
        {
            continue;
        }
        let components: Vec<&str> = entity.components.keys().map(String::as_str).collect();
        summaries.push(json!({
            "id": id,
            "label": entity.label,
            "parent": entity.parent,
            "components": components,
        }));
    }
    if let Some(map) = report.as_object_mut() {
        map.remove("scene");
        map.insert("summary".into(), json!(true));
        map.insert("entity_count".into(), json!(total_entities));
        map.insert("matched_entity_count".into(), json!(summaries.len()));
        map.insert("entities".into(), Value::Array(summaries));
        if filter.is_some() {
            map.insert("missing_entity_ids".into(), json!(missing_entity_ids));
        }
    }
    report
}

pub(crate) fn project_inspection(mut report: Value, summary: bool, entity_ids: &[String]) -> Value {
    if !summary && entity_ids.is_empty() {
        return report;
    }
    let filter: Option<BTreeSet<&str>> =
        (!entity_ids.is_empty()).then(|| entity_ids.iter().map(String::as_str).collect());
    let total_entities = report["scene"]["entities"]
        .as_object()
        .map_or(0, serde_json::Map::len);
    let missing_entity_ids: Vec<String> = filter
        .as_ref()
        .map(|wanted| {
            let existing = report["scene"]["entities"].as_object();
            wanted
                .iter()
                .filter(|id| existing.is_none_or(|map| !map.contains_key(**id)))
                .map(|id| (*id).to_owned())
                .collect()
        })
        .unwrap_or_default();
    if summary {
        let mut summaries = Vec::new();
        if let Some(entities) = report["scene"]["entities"].as_object() {
            let mut ids: Vec<&String> = entities.keys().collect();
            ids.sort();
            for id in ids {
                if let Some(wanted) = &filter
                    && !wanted.contains(id.as_str())
                {
                    continue;
                }
                let entity = &entities[id];
                let mut components: Vec<&str> = entity["components"]
                    .as_object()
                    .map(|map| map.keys().map(String::as_str).collect())
                    .unwrap_or_default();
                components.sort_unstable();
                summaries.push(json!({
                    "id": id,
                    "label": entity["label"],
                    "parent": entity["parent"],
                    "components": components,
                }));
            }
        }
        if let Some(map) = report.as_object_mut() {
            map.remove("scene");
            // Keep startup diagnostics and all edit guards. The runtime catalog
            // and schedule can dwarf even a one-entity directory.
            let omitted: Vec<_> = ["runtime_catalog", "schedule_plan"]
                .into_iter()
                .filter(|key| map.remove(*key).is_some())
                .collect();
            if !omitted.is_empty() {
                map.insert("omitted_runtime".into(), json!(omitted));
            }
            map.insert("summary".into(), json!(true));
            map.insert("entity_count".into(), json!(total_entities));
            map.insert("matched_entity_count".into(), json!(summaries.len()));
            map.insert("entities".into(), Value::Array(summaries));
            if filter.is_some() {
                map.insert("missing_entity_ids".into(), json!(missing_entity_ids));
            }
        }
        return report;
    }
    if let Some(wanted) = &filter
        && let Some(entities) = report["scene"]["entities"].as_object_mut()
    {
        entities.retain(|id, _| wanted.contains(id.as_str()));
    }
    if let Some(map) = report.as_object_mut() {
        let matched = map["scene"]["entities"]
            .as_object()
            .map_or(0, serde_json::Map::len);
        map.insert("entity_count".into(), json!(total_entities));
        map.insert("matched_entity_count".into(), json!(matched));
        map.insert("missing_entity_ids".into(), json!(missing_entity_ids));
    }
    report
}
