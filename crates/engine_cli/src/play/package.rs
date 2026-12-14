//! Load the worker's admitted dev package without a temporary export. The
//! server publishes only after every dependency has become immutable bytes.
use super::{MAX_BYTES, MAX_FILES, Payloads};
use crate::{
    CliError,
    export::WebShell,
    project::{Project, package::PlayPackage, player_payloads},
    store::{digest, read_bounded},
};
use serde_json::json;
use std::{collections::BTreeSet, path::Path, sync::Arc};

#[derive(Default)]
struct Admission {
    files: Payloads,
    directories: BTreeSet<String>,
    bytes: usize,
}

impl Admission {
    fn insert(&mut self, name: String, bytes: Arc<[u8]>) -> Result<(), CliError> {
        self.bytes += bytes.len();
        if self.bytes > MAX_BYTES || bytes.len() > 128 * 1024 * 1024 {
            return Err(CliError::new(
                "play_payload_limit",
                "Player exceeds byte limit",
                json!({"path":name}),
            ));
        }
        for (end, _) in name.match_indices('/') {
            self.directories.insert(name[..end].to_owned());
        }
        if self.files.insert(name.clone(), bytes).is_some() {
            return Err(CliError::new(
                "play_payload_path",
                "Duplicate player payload",
                json!({"path":name}),
            ));
        }
        if self.files.len() + self.directories.len() > MAX_FILES {
            return Err(CliError::new(
                "play_payload_limit",
                "Player exceeds 4096 entries",
                json!({}),
            ));
        }
        Ok(())
    }
}

pub(crate) fn load(
    project: &Project,
    web: &Path,
    mut package: PlayPackage,
    wasm_hash: &str,
) -> Result<Payloads, CliError> {
    let mut admitted = Admission::default();
    for name in ["scene.json", "assets.index.json", "export-manifest.json"] {
        if !package.documents.contains_key(name) {
            return Err(CliError::new(
                "play_payload_path",
                "Worker omitted a required player document",
                json!({"path":name}),
            ));
        }
    }
    for (name, text) in package.documents {
        if !matches!(
            name.as_str(),
            "scene.json"
                | "world.json"
                | "assets.index.json"
                | "export-manifest.json"
                | "CREDITS.md"
        ) {
            return Err(CliError::new(
                "play_payload_path",
                "Unexpected player document",
                json!({"path":name}),
            ));
        }
        admitted.insert(name, text.into_bytes().into())?;
    }
    for (name, path) in player_payloads(web, WebShell::Dev)? {
        let maximum = (MAX_BYTES - admitted.bytes).min(128 * 1024 * 1024);
        let bytes = read_bounded(&path, maximum as u64)?;
        let actual = digest(&bytes);
        if package.web_hashes.remove(&name).as_ref() != Some(&actual)
            || (name == "pkg/engine_web_bg.wasm" && actual != wasm_hash)
        {
            return Err(CliError::new(
                "build_inputs_changed",
                "Player payload differs from the admitted publication; retry",
                json!({"path":name}),
            ));
        }
        admitted.insert(name, bytes.into())?;
    }
    if !package.web_hashes.is_empty() {
        return Err(CliError::new(
            "build_inputs_changed",
            "Player file inventory changed after admission; retry",
            json!({}),
        ));
    }
    for id in package.asset_ids {
        // asset_bytes_with_format verifies confinement, size, content ID and asset format once.
        let (raw, extension, _) = project.asset_bytes_with_format(&id)?;
        let bytes: Arc<[u8]> = raw.into();
        admitted.insert(format!("assets/{id}.{extension}"), bytes.clone())?;
        admitted.insert(format!("assets/{id}"), bytes)?;
    }
    Ok(admitted.files)
}
