//! Minimal project surface for slim `engine-feedback-worker` builds (`not(feature = "full-cli")`).
use crate::{
    CliError,
    store::{digest, read_bounded},
};
use engine_model::Scene;
use serde_json::json;
use std::{
    fs,
    path::{Component, Path, PathBuf},
};

pub const MAX_ASSET_BYTES: u64 = 32 * 1024 * 1024;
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

#[derive(Clone)]
pub struct Project {
    root: PathBuf,
}

impl Project {
    pub fn open(path: &Path) -> Result<Self, CliError> {
        let root = fs::canonicalize(path).map_err(|e| CliError::io(path, e))?;
        if !root.is_dir() {
            return Err(CliError::new(
                "invalid_project",
                "Project root must be a directory",
                json!({"path": path}),
            ));
        }
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn scene_path(&self, relative: &str) -> Result<PathBuf, CliError> {
        if !is_scene_path(Path::new(relative)) {
            return Err(CliError::new(
                "invalid_scene_path",
                "Scene paths must end in .scene.json or be named scene.json",
                json!({"path": relative}),
            ));
        }
        confined_path(&self.root, relative, false)
    }

    pub fn asset_bytes(&self, id: &str) -> Result<Vec<u8>, CliError> {
        let _guard = self.observation_guard()?;
        if id.len() != 64 || !id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(CliError::new(
                "invalid_asset_id",
                "Asset ID must be 64 lowercase hexadecimal characters",
                json!({}),
            ));
        }
        for extension in ASSET_EXTENSIONS {
            let relative = format!("assets/{id}.{extension}");
            let disk_path = self.root.join(&relative);
            if disk_path.exists() {
                let bytes = read_bounded(
                    &confined_path(&self.root, &relative, false)?,
                    MAX_ASSET_BYTES,
                )?;
                if digest(&bytes) != id {
                    return Err(CliError::new(
                        "asset_corrupt",
                        "Asset bytes differ from their content ID",
                        json!({"asset_id": id}),
                    ));
                }
                return Ok(bytes);
            }
        }
        Err(CliError::new(
            "asset_not_found",
            "Referenced content asset is missing",
            json!({"asset_id": id}),
        ))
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

pub fn confined_path(
    root: &Path,
    relative: &str,
    allow_missing: bool,
) -> Result<PathBuf, CliError> {
    let path = Path::new(relative);
    if relative.is_empty()
        || relative.contains('\\')
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(CliError::new(
            "path_outside_project",
            "Use a relative path without dot, parent, or absolute components",
            json!({"path": relative}),
        ));
    }
    let mut full = root.to_path_buf();
    for part in path.components() {
        let Component::Normal(name) = part else {
            unreachable!()
        };
        if name.to_string_lossy().starts_with('.') {
            return Err(CliError::new(
                "reserved_path",
                "Hidden project paths are not exposed",
                json!({"path": relative}),
            ));
        }
        full.push(name);
        match fs::symlink_metadata(&full) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(CliError::new(
                    "path_outside_project",
                    "Symlink paths are not exposed by project services",
                    json!({"path": relative}),
                ));
            }
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && allow_missing => (),
            Err(e) => return Err(CliError::io(&full, e)),
        }
    }
    if !allow_missing {
        let canonical = fs::canonicalize(&full).map_err(|e| CliError::io(&full, e))?;
        if !canonical.starts_with(root) {
            return Err(CliError::new(
                "path_outside_project",
                "Resolved path escapes its root",
                json!({"path": relative}),
            ));
        }
        return Ok(canonical);
    }
    Ok(full)
}

pub(crate) fn is_scene_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == "scene.json" || n.ends_with(".scene.json"))
}
