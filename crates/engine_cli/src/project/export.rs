use super::{AssetValidationCache, Project, confined_path, is_asset_id, package::Destination};
use crate::asset_cook::{
    BundleCookOutput, CookProfile, ExportTextureCookOptions, cook_export_directory_with_options,
    cook_export_textures_only,
};
use crate::export::{ExportOptions, WebShell};
use crate::store::{SceneStore, atomic_write, catalog_revision, digest, json_digest, read_bounded};
use crate::{CliError, wire_value};
use engine_cli_authoring::asset_format::{MAX_ASSET_BYTES, asset_kind, asset_mime};
use engine_cli_core::MAX_EXPORT_BYTES;
use engine_model::Scene;
use engine_runtime::Simulation;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

impl Project {
    /// Compatibility entrypoint for the original standalone web package.
    pub fn export(&self, relative: &str, web: &Path, output: &Path) -> Result<Value, CliError> {
        self.export_with_options(relative, web, output, ExportOptions::default())
    }

    /// Export a scene/world and cook the exported bundle non-destructively using
    /// `cook_profile` (`web`, `mobile`, or `desktop`), leaving source project
    /// files untouched and keeping `export-manifest.json` + `assets.index.json`
    /// SHA-256 hashes consistent.
    pub fn export_with_cook(
        &self,
        relative: &str,
        web: &Path,
        output: &Path,
        options: ExportOptions,
        cook_profile: CookProfile,
    ) -> Result<Value, CliError> {
        let compress_textures = matches!(cook_profile, CookProfile::Web | CookProfile::Mobile);
        self.export_with_cook_options(
            relative,
            web,
            output,
            options,
            cook_profile,
            ExportTextureCookOptions {
                compress_textures,
                ..ExportTextureCookOptions::default()
            },
        )
    }

    /// Export a scene/world and cook the exported bundle non-destructively with
    /// explicit texture compression overrides.
    pub fn export_with_cook_options(
        &self,
        relative: &str,
        web: &Path,
        output: &Path,
        options: ExportOptions,
        cook_profile: CookProfile,
        texture_options: ExportTextureCookOptions,
    ) -> Result<Value, CliError> {
        let mut exported = self.export_with_options(relative, web, output, options)?;
        let bundle_dir = resolve_cooked_bundle_dir(output, &exported["manifest"]);
        let cook_out =
            cook_export_directory_with_options(&bundle_dir, cook_profile, texture_options)?;
        let updated_manifest = sync_cooked_export_manifest(&bundle_dir, &cook_out, true)?;
        let canonical_output = fs::canonicalize(output).unwrap_or_else(|_| output.to_path_buf());
        let canonical_bundle = fs::canonicalize(&bundle_dir).unwrap_or_else(|_| bundle_dir.clone());
        if canonical_bundle == canonical_output {
            exported["manifest"] = updated_manifest;
        }
        exported["cook_report"] = cook_out.report;
        Ok(exported)
    }

    /// Export a scene/world and compress PNG/JPEG + embedded `.glb` textures inside
    /// the exported bundle (`dist/`) without mutating source files in `assets/`.
    pub fn export_with_compressed_textures(
        &self,
        relative: &str,
        web: &Path,
        output: &Path,
        options: ExportOptions,
        texture_options: ExportTextureCookOptions,
    ) -> Result<Value, CliError> {
        let mut exported = self.export_with_options(relative, web, output, options)?;
        let bundle_dir = resolve_cooked_bundle_dir(output, &exported["manifest"]);
        let cook_out = cook_export_textures_only(&bundle_dir, texture_options)?;
        let updated_manifest = sync_cooked_export_manifest(&bundle_dir, &cook_out, false)?;
        let canonical_output = fs::canonicalize(output).unwrap_or_else(|_| output.to_path_buf());
        let canonical_bundle = fs::canonicalize(&bundle_dir).unwrap_or_else(|_| bundle_dir.clone());
        if canonical_bundle == canonical_output {
            exported["manifest"] = updated_manifest;
        }
        exported["texture_compression"] = cook_out.report["texture_compression"].clone();
        exported["glb_texture_compression"] = cook_out.report["glb_texture_compression"].clone();
        Ok(exported)
    }

    /// Prepare the existing web payload. Desktop packaging uses this same path,
    /// preserving scene admission, complete worlds and every dormant asset.
    pub(crate) fn export_web_payload(
        &self,
        relative: &str,
        web: &Path,
        output: &Path,
    ) -> Result<Value, CliError> {
        self.export_web_shell(relative, web, output, WebShell::Dev)
    }

    /// The same payload for a chosen web player shell. Only `--target web` selects
    /// `Ship`; packaged targets embed the dev player.
    pub(crate) fn export_web_shell(
        &self,
        relative: &str,
        web: &Path,
        output: &Path,
        shell: WebShell,
    ) -> Result<Value, CliError> {
        let is_scripted = crate::scripted_runtime::is_scripted_project(&self.root);
        let application_build = if crate::toolchain::has_manifest(&self.root) && !is_scripted {
            Some(crate::toolchain::production_build(&self.root)?)
        } else {
            None
        };
        let resolved_web = if is_scripted {
            Some(effective_scripted_web_dir(&self.root, web))
        } else {
            None
        };
        let web = application_build
            .as_ref()
            .and_then(|b| b["web"].as_str())
            .map(Path::new)
            .or(resolved_web.as_deref())
            .unwrap_or(web);
        self.stage_web_build(
            relative,
            web,
            Destination::Directory(output),
            shell,
            application_build.as_ref(),
        )
    }

    pub(crate) fn stage_web_build(
        &self,
        relative: &str,
        web: &Path,
        output: Destination<'_>,
        shell: WebShell,
        application_build: Option<&Value>,
    ) -> Result<Value, CliError> {
        let metadata = application_build.map(export_build_metadata);
        self.stage_export(
            relative,
            output,
            application_build,
            metadata,
            ExportRuntime::Web { web, shell },
        )
    }

    /// Native play's content: the admission and bounds of `export_web_shell`
    /// against `application_build`, without the browser runtime. The running
    /// worker is that build's own artifact; nothing is selected or published.
    pub(crate) fn export_native_content(
        &self,
        relative: &str,
        output: &Path,
        application_build: &Value,
    ) -> Result<Value, CliError> {
        self.stage_export(
            relative,
            Destination::Directory(output),
            Some(application_build),
            Some(application_build.clone()),
            ExportRuntime::Native,
        )
    }

    /// Native content of the application: the same admission and bounds as its
    /// web payload, without reading a web directory.
    pub(crate) fn export_bundled_native_content(
        &self,
        relative: &str,
        output: &Path,
    ) -> Result<Value, CliError> {
        let is_scripted = crate::scripted_runtime::is_scripted_project(&self.root);
        let application_build = if crate::toolchain::has_manifest(&self.root) && !is_scripted {
            Some(crate::toolchain::production_build(&self.root)?)
        } else {
            None
        };
        let metadata = application_build.as_ref().map(export_build_metadata);
        self.stage_export(
            relative,
            Destination::Directory(output),
            application_build.as_ref(),
            metadata,
            ExportRuntime::Native,
        )
    }

    /// Shared admission and staging. `build` is the application the running
    /// worker must match; `metadata` is what the manifest records about it.
    fn stage_export(
        &self,
        relative: &str,
        output: Destination<'_>,
        application_build: Option<&Value>,
        build_metadata: Option<Value>,
        runtime: ExportRuntime<'_>,
    ) -> Result<Value, CliError> {
        // Callers compile and dispatch; that must never run under the authored lock.
        let _guard = self.authored_guard()?;
        let store = SceneStore::open(&self.scene_path(relative)?)?;
        let initial = store.read_scene_bytes()?;
        drop(store);
        let world = if crate::world::has_world(&initial.model) {
            Some(self.resolve_world(relative)?)
        } else {
            None
        };
        let loaded = world.as_ref().map_or(&initial, |world| &world.root);
        let scenes: Vec<&Scene> = match &world {
            Some(world) => world.bundle.scenes.values().collect(),
            None => vec![&loaded.model],
        };
        let runtime_catalog = if let Some(world) = &world {
            let mut hydrated = world.bundle.clone();
            self.hydrate_world_rigs(&mut hydrated)?;
            engine_runtime::session::WorldSession::new(hydrated, 1)
                .map_err(|error| CliError::new(&error.code, error.message, error.details))?
                .active()
                .catalog()
        } else {
            let mut hydrated = loaded.model.clone();
            self.hydrate_scene_rigs(&mut hydrated)?;
            Simulation::new(hydrated, 1)
                .map_err(crate::runtime_error)?
                .catalog()
        };
        let authoring_catalog =
            engine_runtime::application_authoring_catalog_shared().map_err(crate::runtime_error)?;
        validate_export_runtime(application_build, &runtime_catalog, &authoring_catalog)?;
        let mut files = match runtime {
            ExportRuntime::Web { web, shell } => {
                let web = fs::canonicalize(web).map_err(|e| CliError::io(web, e))?;
                // Export a positive allowlist. Studio source and service adapters never
                // enter the production package, even if the supplied web root grows.
                player_payloads(&web, shell)?
            }
            ExportRuntime::Native => Vec::new(),
        };
        // A single explicit attribution file is part of the runtime allowlist.
        // Do not recursively copy authoring folders or arbitrary project documents.
        if self
            .root
            .join("CREDITS.md")
            .try_exists()
            .map_err(|e| CliError::io(&self.root, e))?
        {
            let credits = confined_path(&self.root, "CREDITS.md", false)?;
            files.push(("CREDITS.md".into(), credits));
        }
        if let Destination::Directory(output) = output
            && fs::symlink_metadata(output).is_ok()
        {
            return Err(CliError::new(
                "output_exists",
                "Export directory already exists",
                json!({"path":output}),
            ));
        }
        let mut asset_cache = AssetValidationCache::for_export();
        let registry = crate::asset_references::application_registry()?;
        let mut ids = BTreeSet::new();
        for scene in &scenes {
            let direct =
                self.validate_assets_cached_with_registry(&registry, scene, &mut asset_cache)?;
            let cache_cell = std::cell::RefCell::new(&mut asset_cache);
            ids.extend(crate::material::dependency_closure(direct, |id| {
                cache_cell.borrow_mut().read_bytes(self, id)
            })?);
        }
        let world_bytes = world
            .as_ref()
            .map(|world| serde_json::to_vec(&world.bundle))
            .transpose()
            .map_err(crate::serialization_error)?;
        // Only the shipping browser shell consumes platform settings; the dev
        // player and native play read none.
        let platform = match runtime {
            ExportRuntime::Web {
                shell: WebShell::Ship,
                ..
            } => crate::export::web_platform::payload(
                &self.root,
                &runtime_catalog,
                application_build,
            )?,
            ExportRuntime::Web {
                shell: WebShell::Dev,
                ..
            }
            | ExportRuntime::Native => None,
        };
        let mut assets = Vec::with_capacity(ids.len());
        for id in &ids {
            let (bytes, extension, mime) = asset_cache.take_asset(self, id)?;
            assets.push((id.clone(), bytes, extension, mime));
        }
        drop(asset_cache);
        let (assets, rig_remaps) = if matches!(output, Destination::Directory(_))
            && assets.iter().any(|(_, _, ext, _)| *ext == "rig")
        {
            engine_cli_export::rig_pack::repack_export_assets_to_krig2(assets)?
        } else {
            (assets, std::collections::BTreeMap::new())
        };
        if !rig_remaps.is_empty() {
            ids = assets.iter().map(|(id, ..)| id.clone()).collect();
        }
        let exported_scene_override = if !rig_remaps.is_empty() {
            let mut scene_clone = loaded.model.clone();
            let rewritten = engine_cli_export::rig_pack::rewrite_scene_rig_clips_assets(
                &mut scene_clone.entities,
                |entity| entity.components.get_mut("engine.rig@1"),
                &rig_remaps,
            );
            if rewritten > 0 {
                let bytes = serde_json::to_vec(&scene_clone).map_err(crate::serialization_error)?;
                let rev = scene_clone.revision();
                Some((bytes, rev))
            } else {
                None
            }
        } else {
            None
        };
        let exported_scene_bytes: &[u8] = exported_scene_override
            .as_ref()
            .map_or(loaded.bytes.as_slice(), |(bytes, _)| bytes.as_slice());
        let exported_scene_revision = exported_scene_override
            .as_ref()
            .map_or_else(|| loaded.model.revision(), |(_, rev)| rev.clone());
        let (exported_world_bytes, exported_world_revision, exported_world_observations) =
            if let Some(world) = &world {
                if !rig_remaps.is_empty() {
                    let mut bundle_clone = world.bundle.clone();
                    let mut any_rewritten = false;
                    for scene in bundle_clone.scenes.values_mut() {
                        if engine_cli_export::rig_pack::rewrite_scene_rig_clips_assets(
                            &mut scene.entities,
                            |entity| entity.components.get_mut("engine.rig@1"),
                            &rig_remaps,
                        ) > 0
                        {
                            any_rewritten = true;
                        }
                    }
                    if any_rewritten {
                        let bytes = serde_json::to_vec(&bundle_clone)
                            .map_err(crate::serialization_error)?;
                        let rev = bundle_clone.revision().map_err(crate::runtime_error)?;
                        let obs: Vec<crate::world::WorldSceneObservation> = world
                            .observations
                            .iter()
                            .map(|o| crate::world::WorldSceneObservation {
                                scene_id: o.scene_id.clone(),
                                path: o.path.clone(),
                                document_revision: o.document_revision.clone(),
                                scene_revision: bundle_clone
                                    .scenes
                                    .get(&o.scene_id)
                                    .map_or_else(|| o.scene_revision.clone(), Scene::revision),
                                bytes: o.bytes,
                            })
                            .collect();
                        (Some(bytes), Some(rev), Some(wire_value(&obs)?))
                    } else {
                        (
                            world_bytes,
                            Some(world.world_revision.clone()),
                            Some(wire_value(&world.observations)?),
                        )
                    }
                } else {
                    (
                        world_bytes,
                        Some(world.world_revision.clone()),
                        Some(wire_value(&world.observations)?),
                    )
                }
            } else {
                (None, None, None)
            };
        let max_export_bytes = if crate::toolchain::has_manifest(self.root()) {
            crate::toolchain::manifest(self.root())
                .map(|(_, m)| m.limits.resolve().max_export_bytes())
                .unwrap_or(MAX_EXPORT_BYTES)
        } else {
            MAX_EXPORT_BYTES
        };
        let mut export_bytes = exported_scene_bytes.len();
        let mut scene_bytes = exported_scene_bytes.len();
        if let Some(bytes) = &exported_world_bytes {
            account_export_bytes(&mut export_bytes, bytes.len(), max_export_bytes)?;
            scene_bytes = scene_bytes.saturating_add(bytes.len());
        }
        let mut asset_bytes = 0usize;
        for (_, bytes, _, _) in &assets {
            asset_bytes = asset_bytes.saturating_add(bytes.len());
            account_export_bytes(
                &mut export_bytes,
                bytes.len().saturating_mul(2),
                max_export_bytes,
            )?;
        }
        let mut writer = output.begin()?;
        let mut payloads = Vec::new();
        let mut wasm_raw_bytes: Option<usize> = None;
        let mut web_payload_bytes = 0usize;
        let mut platform_bytes = 0usize;
        if let Some(bytes) = platform {
            platform_bytes = bytes.len();
            account_export_bytes(&mut export_bytes, bytes.len(), max_export_bytes)?;
            writer.document("platform.json", &bytes)?;
            payloads
                .push(json!({"path":"platform.json","sha256":digest(&bytes),"bytes":bytes.len()}));
        }
        for (name, file) in &files {
            let bytes = read_bounded(
                file,
                if name == "CREDITS.md" {
                    64 * 1024
                } else {
                    128 * 1024 * 1024
                },
            )?;
            if name == "CREDITS.md" {
                std::str::from_utf8(&bytes).map_err(|e| {
                    CliError::new("invalid_credits", e.to_string(), json!({"path":name}))
                })?;
            }
            account_export_bytes(&mut export_bytes, bytes.len(), max_export_bytes)?;
            web_payload_bytes = web_payload_bytes.saturating_add(bytes.len());
            if name == "pkg/engine_web_bg.wasm" {
                wasm_raw_bytes = Some(bytes.len());
            }
            let hash = digest(&bytes);
            if name == "CREDITS.md" {
                writer.document(name, &bytes)?;
            } else {
                writer.web_file(name, &bytes, &hash)?;
            }
            payloads.push(json!({"path":name,"sha256":hash,"bytes":bytes.len()}));
        }
        writer.document("scene.json", exported_scene_bytes)?;
        if let Some(bytes) = &exported_world_bytes {
            writer.document("world.json", bytes)?;
            payloads.push(json!({
                "path": "world.json",
                "sha256": digest(bytes),
                "bytes": bytes.len()
            }));
        }
        let mut asset_index = Vec::with_capacity(assets.len());
        for (id, bytes, extension, mime) in &assets {
            writer.asset(id, extension, bytes)?;
            asset_index.push(json!({
                "asset_id": id,
                "extension": extension,
                "mime": mime,
                "kind": asset_kind(extension),
                "path": format!("assets/{id}.{extension}"),
                "url": format!("./assets/{id}.{extension}"),
                "content_url": format!("./assets/{id}"),
                "bytes": bytes.len()
            }));
        }
        writer.document(
            "assets.index.json",
            &serde_json::to_vec_pretty(&asset_index).unwrap(),
        )?;
        let component_types: BTreeSet<_> = scenes
            .iter()
            .flat_map(|scene| scene.entities.values())
            .flat_map(|e| e.components.keys().cloned())
            .collect();
        let payload_count = payloads.len();
        let asset_count = assets.len();
        let mut manifest = json!({
            "format_version": 1,
            "engine_version": env!("CARGO_PKG_VERSION"),
            "entry_scene": "scene.json",
            "source_scene": relative,
            "entry_kind": if world.is_some() { "world" } else { "scene" },
            "entrypoint": "index.html",
            "package_kind": "standalone_player",
            "studio_included": false,
            "service_routes": [],
            "document_revision": loaded.document_revision,
            "scene_revision": exported_scene_revision,
            "validation_catalog": catalog_revision(),
            "game_module_bindings": {
                "runtime": "engine_runtime",
                "component_types": component_types,
                "catalog": runtime_catalog,
                "catalog_revision": json_digest(&runtime_catalog).expect("catalog JSON")
            },
            "payloads": payloads,
            "assets": ids,
            "development_service_required": false,
            "application_build": build_metadata
        });
        if let Some(wasm_bytes) = wasm_raw_bytes {
            let logical_bytes = scene_bytes
                .saturating_add(web_payload_bytes)
                .saturating_add(asset_bytes)
                .saturating_add(platform_bytes);
            let wasm_share_percent = if logical_bytes > 0 {
                ((wasm_bytes as f64 / logical_bytes as f64) * 1000.0).round() / 10.0
            } else {
                0.0
            };
            manifest["size_summary"] = json!({
                "total_bytes": export_bytes,
                "logical_bytes": logical_bytes,
                "wasm_raw_bytes": wasm_bytes,
                "wasm_share_percent": wasm_share_percent,
                "web_payload_bytes": web_payload_bytes,
                "asset_bytes": asset_bytes,
                "scene_bytes": scene_bytes,
                "payload_count": payload_count,
                "asset_count": asset_count,
            });
        }
        match runtime {
            ExportRuntime::Web {
                shell: WebShell::Ship,
                ..
            } => manifest["shell"] = json!("ship"),
            ExportRuntime::Web { .. } => {}
            ExportRuntime::Native => {
                // Content only: the player is the native executable.
                manifest["package_kind"] = json!("native_content");
                manifest
                    .as_object_mut()
                    .expect("manifest object")
                    .remove("entrypoint");
            }
        }
        if let Some(world) = &world {
            manifest["entry_world"] = json!("world.json");
            manifest["world_id"] = json!(world.bundle.root_scene);
            manifest["world_revision"] =
                json!(exported_world_revision.unwrap_or_else(|| world.world_revision.clone()));
            manifest["world_scenes"] = exported_world_observations.unwrap_or_else(|| json!([]));
        }
        writer.document(
            "export-manifest.json",
            &serde_json::to_vec_pretty(&manifest).map_err(crate::serialization_error)?,
        )?;
        writer.finish(manifest)
    }
}

#[derive(Clone, Copy)]
enum ExportRuntime<'a> {
    /// The browser player (`web` is the supplied or selected runtime directory).
    Web { web: &'a Path, shell: WebShell },
    /// Native play: content only, the executable carries the runtime.
    Native,
}

/// A source edit may publish a new release between worker dispatch and export.
/// An older worker must never pair its registry/catalog with that newer Wasm.
pub(super) fn validate_export_runtime(
    build: Option<&Value>,
    catalog: &Value,
    authoring_catalog: &Value,
) -> Result<(), CliError> {
    if let Some(build) = build {
        let expected = build
            .pointer("/identities/simulation")
            .unwrap_or(&build["source_hash"])
            .as_str();
        let actual = catalog["application_identity"].as_str();
        if expected.is_none() || actual != expected {
            return Err(CliError::new(
                "build_inputs_changed",
                "Export worker differs from the packaged build; retry export",
                json!({"expected_application_identity": expected, "actual_application_identity": actual, "build_id": build["build_id"]}),
            ));
        }
        // Authoring-only edits can replace the native exporter while leaving
        // simulation and Wasm unchanged. Its validation provenance must still
        // match the selected publication before any payload is published.
        if let Some(expected) = build.pointer("/identities/authoring") {
            let actual = authoring_catalog["authoring_identity"].as_str();
            if expected.as_str().is_none() || actual != expected.as_str() {
                return Err(CliError::new(
                    "build_inputs_changed",
                    "Export worker authoring identity differs from the packaged build; retry export",
                    json!({"expected_authoring_identity":expected,"actual_authoring_identity":actual,"build_id":build["build_id"]}),
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn export_build_metadata(build: &Value) -> Value {
    let mut metadata = json!({
        "build_id": build["build_id"],
        "source_hash": build["source_hash"],
        "provenance": build["provenance"],
    });
    if let Some(identities) = build.get("identities") {
        metadata["identities"] = identities.clone();
    }
    metadata
}

fn account_export_bytes(
    total: &mut usize,
    bytes: usize,
    max_export_bytes: usize,
) -> Result<(), CliError> {
    *total = total.saturating_add(bytes);
    if *total > max_export_bytes {
        return Err(CliError::new(
            "size_limit",
            format!(
                "Export content ({:.1} MiB) exceeds {} MiB limit; raise [limits] max_export_mb or preset = \"desktop\" / \"high\" in engine.toml",
                *total as f64 / (1024.0 * 1024.0),
                max_export_bytes / (1024 * 1024)
            ),
            json!({"actual": *total, "maximum": max_export_bytes}),
        ));
    }
    Ok(())
}

/// Development panels the ship shell never exports. Their absence is the contract:
/// a shipped build has no playtest or progress UI to find, only the recorder that
/// every tick passes through.
pub(super) const DEV_ONLY_PAYLOADS: [&str; 5] = [
    "playtest-panel.js",
    "playtest.css",
    "progress-panel.js",
    "progress-cloud.js",
    "progress-cloud-panel.js",
];

/// Resolve the web player directory for a `runtime = "scripted"` project.
/// Preserves an existing explicit `web` directory and otherwise falls back to
/// the SDK checkout's bundled `web/` directory.
pub(crate) fn effective_scripted_web_dir(project_root: &Path, web: &Path) -> PathBuf {
    if !crate::scripted_runtime::is_scripted_project(project_root) || web.is_dir() {
        return web.to_path_buf();
    }
    if let Ok((_, manifest)) = crate::toolchain::manifest(project_root)
        && !manifest.engine_path.as_os_str().is_empty()
    {
        let candidate = manifest.engine_path.join("web");
        if candidate.is_dir() {
            return candidate;
        }
    }
    let fallback = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web");
    if fallback.is_dir() {
        return fallback;
    }
    web.to_path_buf()
}

pub(crate) fn player_payloads(
    web: &Path,
    shell: WebShell,
) -> Result<Vec<(String, PathBuf)>, CliError> {
    let entry = match shell {
        WebShell::Dev => "player.html",
        WebShell::Ship => "ship/index.html",
    };
    let ship_chrome = match shell {
        WebShell::Dev => Vec::new(),
        WebShell::Ship => vec![
            ("ship/ship.js", "ship/ship.js"),
            ("ship/ship.css", "ship/ship.css"),
            ("ship/persistence.js", "ship/persistence.js"),
            ("ship/platform-slice.js", "ship/platform-slice.js"),
            ("ship/analytics-uploader.js", "ship/analytics-uploader.js"),
        ],
    };
    [
        ("index.html", entry),
        ("player.js", "player.js"),
        ("player.css", "player.css"),
        ("player-runtime.js", "player-runtime.js"),
        ("renderer-recovery.js", "renderer-recovery.js"),
        ("playtest-recorder.js", "playtest-recorder.js"),
        ("playtest-panel.js", "playtest-panel.js"),
        ("playtest.css", "playtest.css"),
        ("game-host.js", "game-host.js"),
        ("controller-device.js", "controller-device.js"),
        ("game-host-audio.js", "game-host-audio.js"),
        ("audio-reverb.js", "audio-reverb.js"),
        ("audio-stretch.js", "audio-stretch.js"),
        ("game-host-ui.js", "game-host-ui.js"),
        ("game-host-ui-masks.js", "game-host-ui-masks.js"),
        ("game-host-ui-stylized.js", "game-host-ui-stylized.js"),
        ("game-host-ui-images.js", "game-host-ui-images.js"),
        ("game-host-widgets.js", "game-host-widgets.js"),
        ("desktop-storage.js", "desktop-storage.js"),
        ("progress-storage.js", "progress-storage.js"),
        ("progress-panel.js", "progress-panel.js"),
        ("progress-cloud.js", "progress-cloud.js"),
        ("progress-cloud-panel.js", "progress-cloud-panel.js"),
        ("package.json", "package.json"),
        ("pkg/engine_web.js", "pkg/engine_web.js"),
        ("pkg/engine_web_bg.wasm", "pkg/engine_web_bg.wasm"),
    ]
    .into_iter()
    .filter(|(destination, _)| shell == WebShell::Dev || !DEV_ONLY_PAYLOADS.contains(destination))
    .chain(ship_chrome)
    .chain(
        web.join("network-host.js")
            .exists()
            .then_some([
                ("network-host.js", "network-host.js"),
                ("network-view-runtime.js", "network-view-runtime.js"),
            ])
            .into_iter()
            .flatten(),
    )
    .map(|(destination, source)| {
        let file = confined_path(web, source, false).map_err(|error| {
            let mut details = json!({"file":source,"cause":error});
            if source.starts_with("pkg/") {
                details["hint"] = json!(
                    "Run scripts/build-web.sh inside the Kiln SDK checkout to build web/pkg, or pass --web <dir> pointing at a prebuilt web player directory."
                );
            }
            CliError::new(
                "web_build_missing",
                "Export requires the standalone player sources and compiled Wasm bindings",
                details,
            )
        })?;
        if !file.is_file() {
            return Err(CliError::new(
                "web_build_missing",
                "Player payload is not a regular file",
                json!({"file":source}),
            ));
        }
        Ok((destination.into(), file))
    })
    .collect()
}

fn resolve_cooked_bundle_dir(output: &Path, manifest: &Value) -> PathBuf {
    if output.join("assets.index.json").is_file() || output.join("scene.json").is_file() {
        return output.to_path_buf();
    }
    if let Some(content_manifest) = manifest.get("content_manifest").and_then(Value::as_str)
        && let Some(parent) = Path::new(content_manifest).parent()
    {
        let candidate = output.join(parent);
        if candidate.is_dir() {
            return candidate;
        }
    }
    output.to_path_buf()
}

fn sync_cooked_export_manifest(
    bundle_dir: &Path,
    cook_out: &BundleCookOutput,
    full_cook_report: bool,
) -> Result<Value, CliError> {
    let manifest_path = bundle_dir.join("export-manifest.json");
    let mut manifest: Value =
        serde_json::from_slice(&read_bounded(&manifest_path, 16 * 1024 * 1024)?)
            .map_err(crate::serialization_error)?;

    // Synchronize extensionless content-URL aliases (`assets/<id>`) and rebuild `assets.index.json`.
    let assets_dir = bundle_dir.join("assets");
    let mut index_rows: Vec<(String, Value, usize)> = Vec::new();
    let mut live_ids: BTreeSet<String> = BTreeSet::new();

    if assets_dir.is_dir() {
        for old_id in cook_out.id_remaps.keys() {
            let alias = assets_dir.join(old_id);
            if alias.is_file() {
                let _ = fs::remove_file(&alias);
            }
        }

        let mut entries: Vec<_> = fs::read_dir(&assets_dir)
            .map_err(|e| CliError::io(&assets_dir, e))?
            .filter_map(Result::ok)
            .collect();
        entries.sort_by_key(|e| e.file_name());

        for entry in &entries {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                continue;
            }
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            let Some((id, ext)) = name_str.rsplit_once('.') else {
                continue;
            };
            if !is_asset_id(id) || ext.is_empty() {
                continue;
            }
            let bytes = read_bounded(&path, MAX_ASSET_BYTES)?;
            let actual_hash = digest(&bytes);
            if actual_hash != id {
                return Err(CliError::new(
                    "asset_corrupt",
                    "Cooked export asset bytes do not match its SHA-256 ID",
                    json!({ "asset_id": id, "actual": actual_hash, "path": format!("assets/{name_str}") }),
                ));
            }
            // Keep content-URL alias `assets/<id>` in exact byte parity with `assets/<id>.<ext>`.
            let alias_path = assets_dir.join(id);
            let needs_alias_write = match fs::metadata(&alias_path) {
                Ok(alias_meta) => alias_meta.len() != bytes.len() as u64,
                Err(_) => true,
            };
            if needs_alias_write {
                atomic_write(&alias_path, &bytes)?;
            }

            let ext_lower = ext.to_ascii_lowercase();
            let (kind, mime) = if ext_lower == "ktx2" {
                ("texture", "image/ktx2")
            } else if ext_lower == "rig"
                && bytes.starts_with(engine_features::rig::RIG_CLIPS_BINARY_MAGIC)
            {
                ("rig_clips", "application/octet-stream")
            } else {
                (asset_kind(&ext_lower), asset_mime(&ext_lower))
            };

            live_ids.insert(id.to_owned());
            index_rows.push((
                id.to_owned(),
                json!({
                    "asset_id": id,
                    "extension": ext_lower,
                    "mime": mime,
                    "kind": kind,
                    "path": format!("assets/{id}.{ext_lower}"),
                    "url": format!("./assets/{id}.{ext_lower}"),
                    "content_url": format!("./assets/{id}"),
                    "bytes": bytes.len(),
                }),
                bytes.len(),
            ));
        }

        // Remove any stale extensionless alias whose corresponding `<id>.<ext>` was removed.
        for entry in &entries {
            let path = entry.path();
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !name_str.contains('.') && is_asset_id(name_str) && !live_ids.contains(name_str) {
                let _ = fs::remove_file(&path);
            }
        }
    }

    index_rows.sort_by(|a, b| a.0.cmp(&b.0));
    let asset_bytes: usize = index_rows.iter().map(|(_, _, len)| *len).sum();
    let asset_count = index_rows.len();
    let sorted_ids: Vec<String> = index_rows.iter().map(|(id, _, _)| id.clone()).collect();
    let index_json: Vec<Value> = index_rows.into_iter().map(|(_, row, _)| row).collect();

    atomic_write(
        &bundle_dir.join("assets.index.json"),
        &serde_json::to_vec_pretty(&index_json).map_err(crate::serialization_error)?,
    )?;

    manifest["assets"] = json!(sorted_ids);

    // Refresh `scene_revision` if `scene.json` was rewritten during cooking.
    let scene_path = bundle_dir.join("scene.json");
    let scene_file_bytes = if scene_path.is_file() {
        let bytes = read_bounded(&scene_path, 32 * 1024 * 1024)?;
        if cook_out.scenes_updated.contains("scene.json")
            && let Ok(parsed_scene) = serde_json::from_slice::<Scene>(&bytes)
        {
            manifest["scene_revision"] = json!(parsed_scene.revision());
        }
        bytes.len()
    } else {
        0
    };

    // Refresh `world.json` payload hash/bytes and `world_revision` if present.
    let world_path = bundle_dir.join("world.json");
    let world_file_bytes = if world_path.is_file() {
        let bytes = read_bounded(&world_path, 64 * 1024 * 1024)?;
        if cook_out.scenes_updated.contains("world.json") {
            let sha = digest(&bytes);
            if let Some(payloads) = manifest.get_mut("payloads").and_then(Value::as_array_mut) {
                for row in payloads.iter_mut() {
                    if row.get("path").and_then(Value::as_str) == Some("world.json") {
                        row["sha256"] = json!(sha);
                        row["bytes"] = json!(bytes.len());
                    }
                }
            }
            if let Ok(bundle) =
                serde_json::from_slice::<engine_runtime::session::WorldBundle>(&bytes)
                && let Ok(rev) = bundle.revision()
            {
                manifest["world_revision"] = json!(rev);
            }
        }
        bytes.len()
    } else {
        0
    };

    // Refresh `size_summary` if present so byte totals remain exact after cooking.
    if let Some(summary) = manifest
        .get_mut("size_summary")
        .and_then(Value::as_object_mut)
    {
        let scene_bytes = scene_file_bytes.saturating_add(world_file_bytes);
        let web_payload_bytes = summary
            .get("web_payload_bytes")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        let wasm_bytes = summary
            .get("wasm_raw_bytes")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        let platform_bytes = bundle_dir
            .join("platform.json")
            .metadata()
            .map(|m| m.len() as usize)
            .unwrap_or(0);
        let logical_bytes = scene_bytes
            .saturating_add(web_payload_bytes)
            .saturating_add(asset_bytes)
            .saturating_add(platform_bytes);
        let total_bytes = scene_bytes
            .saturating_add(web_payload_bytes)
            .saturating_add(platform_bytes)
            .saturating_add(asset_bytes.saturating_mul(2));
        let wasm_share_percent = if logical_bytes > 0 {
            ((wasm_bytes as f64 / logical_bytes as f64) * 1000.0).round() / 10.0
        } else {
            0.0
        };
        summary.insert("total_bytes".into(), json!(total_bytes));
        summary.insert("logical_bytes".into(), json!(logical_bytes));
        summary.insert("asset_bytes".into(), json!(asset_bytes));
        summary.insert("scene_bytes".into(), json!(scene_bytes));
        summary.insert("asset_count".into(), json!(asset_count));
        summary.insert("wasm_share_percent".into(), json!(wasm_share_percent));
    }

    if full_cook_report {
        manifest["cook_report"] = cook_out.report.clone();
    } else {
        manifest["texture_compression"] = cook_out.report["texture_compression"].clone();
        manifest["glb_texture_compression"] = cook_out.report["glb_texture_compression"].clone();
    }

    atomic_write(
        &manifest_path,
        &serde_json::to_vec_pretty(&manifest).map_err(crate::serialization_error)?,
    )?;

    Ok(manifest)
}
