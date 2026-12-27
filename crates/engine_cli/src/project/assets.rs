use super::{Project, confined_path, ensure_parents};
use crate::CliError;
use crate::store::{atomic_write_new, digest, read_bounded};
use engine_cli_authoring::asset_format::{
    MAX_ASSET_BYTES, asset_format, asset_kind, asset_mime, is_asset_id,
};
use engine_cli_core::MAX_EXPORT_BYTES;
use engine_model::Scene;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

const ASSET_EXTENSIONS: [&str; 14] = [
    "glb",
    "png",
    "jpg",
    "wav",
    "flac",
    "mp3",
    "aac",
    "opus",
    "audio",
    "material",
    "tile",
    "terrain",
    "instances",
    "rig",
];

impl Project {
    /// Import the same confined, project-local source used by CLI and MCP.
    /// Content addressing makes repeated imports of identical bytes idempotent.
    pub fn import_asset_path(&self, relative: &str) -> Result<Value, CliError> {
        let path = confined_path(&self.root, relative, false)?;
        self.import_asset(&read_bounded(&path, MAX_ASSET_BYTES)?)
    }

    pub fn import_asset(&self, bytes: &[u8]) -> Result<Value, CliError> {
        let _guard = self.authored_guard()?;
        let (extension, mime) = asset_format(bytes)?;
        if extension == "material" {
            let program = crate::material::parse_program(bytes)?;
            crate::material::texture_dependencies(&program, |id| self.asset_bytes(id))?;
        }
        if extension == "audio" {
            crate::audio_assets::dependencies(bytes, |id| self.asset_bytes(id))?;
        }
        let asset_id = digest(bytes);
        let relative = format!("assets/{asset_id}.{extension}");
        let path = confined_path(&self.root, &relative, true)?;
        ensure_parents(&self.root, &path)?;
        match atomic_write_new(&path, bytes) {
            Ok(()) => (),
            Err(error) if error.code == "output_exists" => {
                let existing = read_bounded(
                    &confined_path(&self.root, &relative, false)?,
                    MAX_ASSET_BYTES,
                )?;
                if digest(&existing) != asset_id {
                    return Err(CliError::new(
                        "asset_corrupt",
                        "Existing asset bytes do not match their content ID",
                        json!({"asset_id":asset_id}),
                    ));
                }
            }
            Err(error) => return Err(error),
        }
        Ok(
            json!({"asset_id":asset_id,"path":relative,"url":format!("/assets/{asset_id}.{extension}"),"content_url":format!("/assets/{asset_id}"),"mime":mime,"kind":asset_kind(extension),"extension":extension,"bytes":bytes.len()}),
        )
    }

    pub fn assets(&self) -> Result<Vec<Value>, CliError> {
        let _guard = self.authored_guard()?;
        let path = self.root.join("assets");
        if !path.exists() {
            return Ok(Vec::new());
        }
        let path = confined_path(&self.root, "assets", false)?;
        let mut assets = Vec::new();
        for entry in fs::read_dir(&path).map_err(|e| CliError::io(&path, e))? {
            let entry = entry.map_err(|e| CliError::io(&path, e))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some((id, extension)) = name
                .rsplit_once('.')
                .filter(|(id, extension)| is_asset_id(id) && ASSET_EXTENSIONS.contains(extension))
            {
                let metadata = fs::symlink_metadata(entry.path())
                    .map_err(|e| CliError::io(&entry.path(), e))?;
                if !metadata.is_file() {
                    continue;
                }
                assets.push(json!({"asset_id":id,"path":format!("assets/{name}"),"url":format!("/assets/{name}"),"content_url":format!("/assets/{id}"),"extension":extension,"mime":asset_mime(extension),"kind":asset_kind(extension),"bytes":metadata.len()}));
                if assets.len() > 2048 {
                    return Err(CliError::new(
                        "asset_limit",
                        "Asset listing is limited to 2048 entries",
                        json!({}),
                    ));
                }
            }
        }
        assets.sort_by(|a, b| a["asset_id"].as_str().cmp(&b["asset_id"].as_str()));
        Ok(assets)
    }

    /// Count valid content-addressed assets without allocating per-asset JSON objects.
    pub(super) fn asset_count(&self) -> Result<usize, CliError> {
        let _guard = self.observation_guard()?;
        let path = self.root.join("assets");
        if !path.exists() {
            return Ok(0);
        }
        let path = confined_path(&self.root, "assets", false)?;
        let mut count = 0usize;
        for entry in fs::read_dir(&path).map_err(|e| CliError::io(&path, e))? {
            let entry = entry.map_err(|e| CliError::io(&path, e))?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name.rsplit_once('.').is_some_and(|(id, extension)| {
                is_asset_id(id) && ASSET_EXTENSIONS.contains(&extension)
            }) {
                let file_type = entry
                    .file_type()
                    .map_err(|e| CliError::io(&entry.path(), e))?;
                if !file_type.is_file() {
                    continue;
                }
                count += 1;
                if count > 2048 {
                    return Err(CliError::new(
                        "asset_limit",
                        "Asset listing is limited to 2048 entries",
                        json!({}),
                    ));
                }
            }
        }
        Ok(count)
    }

    pub fn asset_bytes(&self, id: &str) -> Result<Vec<u8>, CliError> {
        let _guard = self.authored_guard()?;
        Ok(self.read_verified_asset_locked(id)?.0)
    }

    /// Return verified asset bytes together with its validated extension and MIME
    /// type so HTTP/play adapters avoid running `asset_format` (including full
    /// GLB/JSON parsing) a second time on the same bytes.
    pub(crate) fn asset_bytes_with_format(
        &self,
        id: &str,
    ) -> Result<(Vec<u8>, &'static str, &'static str), CliError> {
        let _guard = self.authored_guard()?;
        self.read_verified_asset_locked(id)
    }

    fn find_asset_relative(&self, id: &str) -> Result<String, CliError> {
        let mut relative = String::with_capacity(7 + id.len() + 10);
        relative.push_str("assets/");
        relative.push_str(id);
        relative.push('.');
        let prefix_len = relative.len();
        let mut disk_path = self.root.join("assets");
        let mut file_name = String::with_capacity(id.len() + 10);
        file_name.push_str(id);
        file_name.push('.');
        let name_prefix_len = file_name.len();
        for extension in ASSET_EXTENSIONS {
            file_name.truncate(name_prefix_len);
            file_name.push_str(extension);
            disk_path.push(&file_name);
            let exists = disk_path.exists();
            disk_path.pop();
            if exists {
                relative.truncate(prefix_len);
                relative.push_str(extension);
                return Ok(relative);
            }
        }
        Err(CliError::new(
            "asset_not_found",
            "Referenced content asset is missing",
            json!({"asset_id":id}),
        ))
    }

    /// Verify via streaming SHA-256 that a previously validated content-addressed
    /// asset on disk still exists, is confined, fits within `MAX_ASSET_BYTES`, and
    /// matches its content ID without retaining a full file buffer or reparsing.
    pub(crate) fn verify_asset_unchanged(&self, id: &str) -> Result<(), CliError> {
        let _guard = self.observation_guard()?;
        if !is_asset_id(id) {
            return Err(CliError::new(
                "invalid_asset_id",
                "Asset ID must be 64 lowercase hexadecimal characters",
                json!({}),
            ));
        }
        let relative = self.find_asset_relative(id)?;
        let path = confined_path(&self.root, &relative, false)?;
        let (actual, _) = crate::store::bounded_file_digest(&path, MAX_ASSET_BYTES)?;
        if actual != id {
            return Err(CliError::new(
                "asset_corrupt",
                "Asset bytes differ from their content ID",
                json!({"asset_id":id}),
            ));
        }
        Ok(())
    }

    fn read_verified_asset_locked(
        &self,
        id: &str,
    ) -> Result<(Vec<u8>, &'static str, &'static str), CliError> {
        if !is_asset_id(id) {
            return Err(CliError::new(
                "invalid_asset_id",
                "Asset ID must be 64 lowercase hexadecimal characters",
                json!({}),
            ));
        }
        let relative = self.find_asset_relative(id)?;
        let bytes = read_bounded(
            &confined_path(&self.root, &relative, false)?,
            MAX_ASSET_BYTES,
        )?;
        if digest(&bytes) != id {
            return Err(CliError::new(
                "asset_corrupt",
                "Asset bytes differ from their content ID",
                json!({"asset_id":id}),
            ));
        }
        let (extension, mime) = asset_format(&bytes)?;
        Ok((bytes, extension, mime))
    }

    pub fn validate_assets(&self, scene: &Scene) -> Result<(), CliError> {
        let _guard = self.authored_guard()?;
        let mut cache = AssetValidationCache::new();
        self.validate_assets_cached(scene, &mut cache)
    }

    pub(super) fn validate_assets_builtin(&self, scene: &Scene) -> Result<(), CliError> {
        let registry = crate::asset_references::application_registry()?;
        let mut filtered = scene.clone();
        for entity in filtered.entities.values_mut() {
            entity.components.retain(|kind, _| registry.contains(kind));
        }
        let mut cache = AssetValidationCache::new();
        let _ = self.validate_assets_cached_with_registry(&registry, &filtered, &mut cache)?;
        Ok(())
    }

    /// Validate scene assets using an operation-local verified cache while the
    /// caller already holds a project guard, avoiding repeated disk reads,
    /// SHA-256 digests, and GLB/JSON asset parses for shared content IDs.
    pub(crate) fn validate_assets_cached(
        &self,
        scene: &Scene,
        cache: &mut AssetValidationCache,
    ) -> Result<(), CliError> {
        let registry = crate::asset_references::application_registry()?;
        let _ = self.validate_assets_cached_with_registry(&registry, scene, cache)?;
        Ok(())
    }

    pub(super) fn validate_assets_cached_with_registry(
        &self,
        registry: &engine_model::ComponentRegistry,
        scene: &Scene,
        cache: &mut AssetValidationCache,
    ) -> Result<BTreeSet<String>, CliError> {
        let references = crate::asset_references::scene_references(registry, scene)?;
        let cache = std::cell::RefCell::new(cache);
        let read_asset = |id: &str| cache.borrow_mut().read_bytes(self, id);
        let mut kinds = BTreeMap::new();
        for resolved in &references {
            let reference = &resolved.reference;
            if !kinds.contains_key(&reference.asset_id) {
                let (bytes, format) = cache
                    .borrow_mut()
                    .read_bytes_arc_and_format(self, &reference.asset_id)
                    .map_err(|mut error| {
                        error.details = json!({"cause":error.details,
                            "reference":crate::asset_references::reference_details(resolved)});
                        error
                    })?;
                if format == "material" {
                    let program = crate::material::parse_program(&bytes)?;
                    crate::material::texture_dependencies(&program, read_asset).map_err(
                        |mut error| {
                            error.details = json!({"cause":error.details,
                            "reference":crate::asset_references::reference_details(resolved)});
                            error
                        },
                    )?;
                }
                if format == "audio" {
                    crate::audio_assets::dependencies(&bytes, read_asset)?;
                }
                kinds.insert(reference.asset_id.clone(), asset_kind(format));
            }
            if kinds[&reference.asset_id] != reference.kind.as_str() {
                let mut details = crate::asset_references::reference_details(resolved);
                details["actual"] = json!(kinds[&reference.asset_id]);
                return Err(CliError::new(
                    "asset_kind_mismatch",
                    "Referenced content has the wrong kind for this declared field",
                    details,
                ));
            }
        }
        crate::audio_assets::validate_impulses(scene, read_asset)?;
        crate::character::validate_bindings_with(scene, read_asset)?;
        crate::material::validate_bindings_with(scene, read_asset)?;
        crate::tile_assets::validate(scene, read_asset)?;
        crate::terrain_assets::validate(scene, read_asset)?;
        crate::mesh_lod::validate(scene, &read_asset)?;
        crate::instance_assets::validate(scene, &read_asset)?;
        validate_rig_clips_bindings(scene, &read_asset)?;
        Ok(kinds.into_keys().collect())
    }

    /// Retain the content IDs actually read during validation, including indirect
    /// references (material textures, audio dependencies, and rig clips). The
    /// registry may run application code, so guard only content reads.
    pub(crate) fn observe_assets(&self, scene: &Scene) -> Result<BTreeSet<String>, CliError> {
        let observed = std::cell::RefCell::new(BTreeSet::new());
        self.validate_assets_with(scene, |id| {
            let _guard = self.observation_guard()?;
            let (bytes, _, _) = self.read_verified_asset_locked(id)?;
            observed.borrow_mut().insert(id.to_owned());
            Ok(bytes)
        })?;
        Ok(observed.into_inner())
    }

    /// Hydrate simulation inputs under the caller's read-only project guard.
    /// Causal replay also uses this before dispatch to a custom game whose
    /// component registry is only available inside the worker.
    pub(crate) fn observe_rigs_locked(
        &self,
        scene: &mut Scene,
        assets: &mut BTreeSet<String>,
    ) -> Result<(), CliError> {
        engine_features::rig::hydrate_scene_rig_clips(scene, |id| {
            assets.insert(id.to_owned());
            self.read_verified_asset_locked(id)
                .map(|v| v.0)
                .map_err(|e| e.message)
        })
        .map_err(|message| CliError::new("rig_clips", message, json!({})))?;
        Ok(())
    }

    pub(crate) fn validate_assets_with(
        &self,
        scene: &Scene,
        read_asset: impl Fn(&str) -> Result<Vec<u8>, CliError>,
    ) -> Result<(), CliError> {
        let registry = crate::asset_references::application_registry()?;
        let references = crate::asset_references::scene_references(&registry, scene)?;
        let mut kinds = BTreeMap::new();
        for resolved in &references {
            let reference = &resolved.reference;
            if !kinds.contains_key(&reference.asset_id) {
                let bytes = read_asset(&reference.asset_id).map_err(|mut error| {
                    error.details = json!({"cause":error.details,
                        "reference":crate::asset_references::reference_details(resolved)});
                    error
                })?;
                let (format, _) = asset_format(&bytes).map_err(|mut error| {
                    error.details = json!({"cause":error.details,
                        "reference":crate::asset_references::reference_details(resolved)});
                    error
                })?;
                if format == "material" {
                    let program = crate::material::parse_program(&bytes)?;
                    crate::material::texture_dependencies(&program, &read_asset).map_err(
                        |mut error| {
                            error.details = json!({"cause":error.details,
                            "reference":crate::asset_references::reference_details(resolved)});
                            error
                        },
                    )?;
                }
                if format == "audio" {
                    crate::audio_assets::dependencies(&bytes, &read_asset)?;
                }
                kinds.insert(reference.asset_id.clone(), asset_kind(format));
            }
            if kinds[&reference.asset_id] != reference.kind.as_str() {
                let mut details = crate::asset_references::reference_details(resolved);
                details["actual"] = json!(kinds[&reference.asset_id]);
                return Err(CliError::new(
                    "asset_kind_mismatch",
                    "Referenced content has the wrong kind for this declared field",
                    details,
                ));
            }
        }
        crate::audio_assets::validate_impulses(scene, &read_asset)?;
        crate::character::validate_bindings_with(scene, &read_asset)?;
        crate::material::validate_bindings_with(scene, &read_asset)?;
        crate::tile_assets::validate(scene, &read_asset)?;
        crate::terrain_assets::validate(scene, &read_asset)?;
        crate::mesh_lod::validate(scene, &read_asset)?;
        crate::instance_assets::validate(scene, &read_asset)?;
        validate_rig_clips_bindings(scene, &read_asset)?;
        Ok(())
    }

    pub(crate) fn hydrate_scene_rigs(&self, scene: &mut Scene) -> Result<(), CliError> {
        engine_features::rig::hydrate_scene_rig_clips(scene, |id| {
            self.asset_bytes(id).map_err(|e| e.message)
        })
        .map_err(|message| CliError::new("rig_clips", message, json!({})))?;
        Ok(())
    }

    pub(crate) fn hydrate_world_rigs(
        &self,
        bundle: &mut engine_runtime::session::WorldBundle,
    ) -> Result<(), CliError> {
        for scene in bundle.scenes.values_mut() {
            self.hydrate_scene_rigs(scene)?;
        }
        Ok(())
    }
}

fn validate_rig_clips_bindings(
    scene: &Scene,
    read_asset: &impl Fn(&str) -> Result<Vec<u8>, CliError>,
) -> Result<(), CliError> {
    let needs_hydration = scene.entities.values().any(|entity| {
        entity
            .components
            .get(engine_features::RIG)
            .and_then(Value::as_object)
            .is_some_and(|rig| {
                rig.get("clips").is_none_or(Value::is_null)
                    && rig.get("clips_asset").and_then(Value::as_str).is_some()
            })
    });
    if !needs_hydration {
        return Ok(());
    }
    let mut hydrated = scene.clone();
    engine_features::rig::hydrate_scene_rig_clips(&mut hydrated, |id| {
        read_asset(id).map_err(|e| e.message)
    })
    .map_err(|message| CliError::new("rig_clips", message, json!({})))?;
    let registry = crate::asset_references::application_registry()?;
    let diagnostics = hydrated.validate_with_registry(&registry);
    if !diagnostics.is_empty() {
        return Err(CliError::new(
            "rig_clips_validation",
            "Hydrated rig clips failed scene validation",
            json!({"diagnostics": diagnostics}),
        ));
    }
    Ok(())
}

/// Operation-local verified asset cache scoped strictly to a single locked
/// validation or export pass; never shared across operations.
pub(crate) struct AssetValidationCache {
    entries: BTreeMap<String, (std::sync::Arc<Vec<u8>>, &'static str, &'static str)>,
    cached_bytes: usize,
    max_bytes: usize,
}

impl AssetValidationCache {
    const DEFAULT_MAX_BYTES: usize = 64 * 1024 * 1024;

    pub(crate) fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            cached_bytes: 0,
            max_bytes: Self::DEFAULT_MAX_BYTES,
        }
    }

    pub(super) fn for_export() -> Self {
        Self {
            entries: BTreeMap::new(),
            cached_bytes: 0,
            max_bytes: MAX_EXPORT_BYTES,
        }
    }

    fn read_bytes_arc_and_format(
        &mut self,
        project: &Project,
        id: &str,
    ) -> Result<(std::sync::Arc<Vec<u8>>, &'static str), CliError> {
        if let Some((bytes, format, _)) = self.entries.get(id) {
            return Ok((std::sync::Arc::clone(bytes), *format));
        }
        let (bytes, format, mime) = project.read_verified_asset_locked(id)?;
        let len = bytes.len();
        let bytes = std::sync::Arc::new(bytes);
        if self.cached_bytes.saturating_add(len) <= self.max_bytes {
            self.cached_bytes += len;
            self.entries
                .insert(id.to_owned(), (std::sync::Arc::clone(&bytes), format, mime));
        }
        Ok((bytes, format))
    }

    pub(super) fn read_bytes(&mut self, project: &Project, id: &str) -> Result<Vec<u8>, CliError> {
        let (bytes, _) = self.read_bytes_arc_and_format(project, id)?;
        Ok(std::sync::Arc::try_unwrap(bytes).unwrap_or_else(|shared| (*shared).clone()))
    }

    pub(super) fn take_asset(
        &mut self,
        project: &Project,
        id: &str,
    ) -> Result<(Vec<u8>, &'static str, &'static str), CliError> {
        if let Some((bytes, format, mime)) = self.entries.remove(id) {
            self.cached_bytes = self.cached_bytes.saturating_sub(bytes.len());
            let owned =
                std::sync::Arc::try_unwrap(bytes).unwrap_or_else(|shared| (*shared).clone());
            return Ok((owned, format, mime));
        }
        project.read_verified_asset_locked(id)
    }
}
