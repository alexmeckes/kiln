//! Shared filesystem, restrictive `0600` secret-file, path resolution, and
//! local connection URL helpers for collaborative CLI workflows.

use crate::CliError;
use engine_cli_core::{confined_path, is_scene_path, relative_string};
use engine_cli_network::collab::{StatusResponse, collab_relay_join_url};
use serde_json::json;
use std::fs;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use uuid::Uuid;

const MAX_SCENE_DISCOVERY_DEPTH: usize = 8;

/// Atomically write a secret file with restrictive `0600` permissions on Unix,
/// refusing to overwrite symlinks or non-regular files.
pub(super) fn write_secret_file_0600(
    path: &Path,
    bytes: &[u8],
    error_code: &str,
) -> Result<(), CliError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            return Err(CliError::new(
                error_code,
                "Refusing to overwrite symlink or non-regular ticket file",
                json!({ "path": path }),
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(CliError::io(path, error)),
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let parent = path.parent().ok_or_else(|| {
            CliError::new(
                error_code,
                "Ticket path has no parent directory",
                json!({ "path": path }),
            )
        })?;
        let tmp_path = parent.join(format!(".tmp-ticket-{}", Uuid::new_v4().simple()));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp_path)
            .map_err(|error| CliError::io(&tmp_path, error))?;
        let write_result = (|| -> std::io::Result<()> {
            file.write_all(bytes)?;
            file.sync_all()?;
            Ok(())
        })();
        drop(file);
        if let Err(error) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(CliError::io(&tmp_path, error));
        }
        if let Err(error) = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600)) {
            let _ = fs::remove_file(&tmp_path);
            return Err(CliError::io(&tmp_path, error));
        }
        if let Err(error) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(CliError::io(path, error));
        }
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|error| CliError::io(path, error))?;
        Ok(())
    }

    #[cfg(not(unix))]
    {
        let _ = (Write::flush, Uuid::new_v4);
        engine_cli_core::atomic_write(path, bytes)
    }
}

pub(super) fn local_connect_socket_addr(addr: SocketAddr) -> SocketAddr {
    match addr {
        SocketAddr::V4(v4) if v4.ip().is_unspecified() => {
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), v4.port())
        }
        SocketAddr::V6(v6) if v6.ip().is_unspecified() => {
            SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), v6.port())
        }
        other => other,
    }
}

pub(super) fn local_connect_url(addr: SocketAddr) -> String {
    match local_connect_socket_addr(addr) {
        SocketAddr::V4(v4) => format!("http://{}:{}", v4.ip(), v4.port()),
        SocketAddr::V6(v6) => format!("http://[{}]:{}", v6.ip(), v6.port()),
    }
}

pub(super) fn resolve_hub_url(
    url: Option<&str>,
    relay: Option<&str>,
    room_code: Option<&str>,
) -> Result<String, CliError> {
    if let Some(url) = url {
        return Ok(url.to_owned());
    }
    if let (Some(relay), Some(room_code)) = (relay, room_code) {
        return collab_relay_join_url(relay, room_code);
    }
    Err(CliError::new(
        "invalid_arguments",
        "Pass either --url <HUB_URL> or both --relay <RELAY_URL> and --room-code <CODE>",
        json!({}),
    ))
}

pub(super) fn select_scenes_to_sync(
    filter_scene: Option<&str>,
    status: &StatusResponse,
) -> Vec<String> {
    if let Some(scene) = filter_scene {
        return vec![scene.to_owned()];
    }
    if !status.scenes.is_empty() {
        return status.scenes.iter().map(|s| s.path.clone()).collect();
    }
    status.entry_scene.iter().cloned().collect()
}

pub(super) fn canonical_existing_dir(dir: &Path) -> Result<PathBuf, CliError> {
    let meta = fs::symlink_metadata(dir).map_err(|error| CliError::io(dir, error))?;
    if !meta.is_dir() {
        return Err(CliError::new(
            "invalid_project_root",
            "Project root must be an existing directory",
            json!({ "path": dir }),
        ));
    }
    fs::canonicalize(dir).map_err(|error| CliError::io(dir, error))
}

pub(super) fn ensure_mirror_directory(dir: &Path) -> Result<PathBuf, CliError> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => Err(CliError::new(
            "invalid_mirror_directory",
            "Mirror project path must be an ordinary non-symlink directory",
            json!({ "path": dir }),
        )),
        Ok(_) => fs::canonicalize(dir).map_err(|error| CliError::io(dir, error)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(dir).map_err(|err| CliError::io(dir, err))?;
            fs::canonicalize(dir).map_err(|err| CliError::io(dir, err))
        }
        Err(error) => Err(CliError::io(dir, error)),
    }
}

pub(super) fn ensure_ordinary_dir(dir: &Path) -> Result<(), CliError> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => Err(CliError::new(
            "invalid_directory",
            "Refusing to use symlink or non-directory path",
            json!({ "path": dir }),
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(dir).map_err(|err| CliError::io(dir, err))
        }
        Err(error) => Err(CliError::io(dir, error)),
    }
}

pub(super) fn ensure_ordinary_dir_chain(dir: &Path) -> Result<(), CliError> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => Err(CliError::new(
            "invalid_directory",
            "Refusing to use symlink or non-directory path",
            json!({ "path": dir }),
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(dir).map_err(|err| CliError::io(dir, err))
        }
        Err(error) => Err(CliError::io(dir, error)),
    }
}

pub(super) fn absolutize_path(path: &Path) -> Result<PathBuf, CliError> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    let cwd = std::env::current_dir().map_err(|error| CliError::io(Path::new("."), error))?;
    Ok(cwd.join(path))
}

pub(super) fn resolve_existing_file_path(path: &Path) -> Result<PathBuf, CliError> {
    let abs = absolutize_path(path)?;
    let meta = fs::symlink_metadata(&abs).map_err(|error| CliError::io(&abs, error))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(CliError::new(
            "invalid_collab_ticket_file",
            "Collab ticket file must be a regular non-symlink file",
            json!({ "path": abs }),
        ));
    }
    fs::canonicalize(&abs).map_err(|error| CliError::io(&abs, error))
}

pub(super) fn resolve_asset_source_file(
    project: &Path,
    asset_path: &Path,
    confine_to_project: bool,
) -> Result<PathBuf, CliError> {
    if confine_to_project {
        let rel = asset_path.to_str().ok_or_else(|| {
            CliError::new(
                "invalid_asset_file",
                "Asset file path must be valid UTF-8",
                json!({}),
            )
        })?;
        return confined_path(project, rel, false);
    }
    if asset_path.exists() {
        return Ok(asset_path.to_path_buf());
    }
    if asset_path.is_relative() {
        let candidate = project.join(asset_path);
        if candidate.exists() {
            return Ok(candidate);
        }
    }
    Ok(asset_path.to_path_buf())
}

pub(super) fn discover_first_scene(project_root: &Path) -> Result<Option<String>, CliError> {
    let mut scenes = Vec::new();
    walk_scene_paths(project_root, project_root, 0, &mut scenes)?;
    scenes.sort();
    Ok(scenes.into_iter().next())
}

fn walk_scene_paths(
    root: &Path,
    dir: &Path,
    depth: usize,
    out: &mut Vec<String>,
) -> Result<(), CliError> {
    if depth > MAX_SCENE_DISCOVERY_DEPTH {
        return Ok(());
    }
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir).map_err(|error| CliError::io(dir, error))? {
        entries.push(entry.map_err(|error| CliError::io(dir, error))?.path());
    }
    entries.sort();
    for path in entries {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if matches!(name, "assets" | "target" | "node_modules" | "dist") {
                continue;
            }
            walk_scene_paths(root, &path, depth + 1, out)?;
        } else if meta.is_file()
            && is_scene_path(&path)
            && let Ok(rel) = relative_string(root, &path)
        {
            out.push(rel);
        }
    }
    Ok(())
}
