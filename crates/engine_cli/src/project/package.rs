//! Durable exports and one-shot dev play consume the same admitted package.
use crate::{CliError, store::atomic_write_new};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path};

/// Generated or authored text is pinned in the worker. The launcher can read
/// the larger payloads directly by content hash, before publishing a ready URL.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct PlayPackage {
    pub documents: BTreeMap<String, String>,
    pub web_hashes: BTreeMap<String, String>,
    pub asset_ids: Vec<String>,
}

#[derive(Clone, Copy)]
pub(crate) enum Destination<'a> {
    Directory(&'a Path),
    DevPlay,
}

pub(super) enum Writer<'a> {
    Directory {
        output: &'a Path,
        staging: tempfile::TempDir,
    },
    DevPlay(PlayPackage),
}

impl<'a> Destination<'a> {
    pub(super) fn begin(self) -> Result<Writer<'a>, CliError> {
        match self {
            Self::Directory(output) => {
                let parent = output
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
                fs::create_dir_all(parent).map_err(|e| CliError::io(parent, e))?;
                let staging = tempfile::Builder::new()
                    .prefix(".engine-export-")
                    .tempdir_in(parent)
                    .map_err(|e| CliError::io(parent, e))?;
                Ok(Writer::Directory { output, staging })
            }
            Self::DevPlay => Ok(Writer::DevPlay(PlayPackage::default())),
        }
    }
}

fn write_staged(staging: &Path, name: &str, bytes: &[u8]) -> Result<(), CliError> {
    let path = staging.join(name);
    let parent = path.parent().expect("staged file has a parent");
    fs::create_dir_all(parent).map_err(|e| CliError::io(parent, e))?;
    atomic_write_new(&path, bytes)
}

impl Writer<'_> {
    pub(super) fn document(&mut self, name: &str, bytes: &[u8]) -> Result<(), CliError> {
        match self {
            Self::Directory { staging, .. } => write_staged(staging.path(), name, bytes),
            Self::DevPlay(package) => {
                let text = std::str::from_utf8(bytes).map_err(|e| {
                    CliError::new("invalid_play_document", e.to_string(), json!({"path":name}))
                })?;
                package.documents.insert(name.into(), text.into());
                Ok(())
            }
        }
    }

    pub(super) fn web_file(
        &mut self,
        name: &str,
        bytes: &[u8],
        hash: &str,
    ) -> Result<(), CliError> {
        match self {
            Self::Directory { staging, .. } => write_staged(staging.path(), name, bytes),
            Self::DevPlay(package) => {
                package.web_hashes.insert(name.into(), hash.into());
                Ok(())
            }
        }
    }

    pub(super) fn asset(
        &mut self,
        id: &str,
        extension: &str,
        bytes: &[u8],
    ) -> Result<(), CliError> {
        match self {
            Self::Directory { staging, .. } => {
                write_staged(staging.path(), &format!("assets/{id}.{extension}"), bytes)?;
                write_staged(staging.path(), &format!("assets/{id}"), bytes)
            }
            Self::DevPlay(package) => {
                package.asset_ids.push(id.into());
                Ok(())
            }
        }
    }

    pub(super) fn finish(self, manifest: Value) -> Result<Value, CliError> {
        match self {
            Self::DevPlay(package) => {
                serde_json::to_value(package).map_err(crate::serialization_error)
            }
            Self::Directory { output, staging } => {
                // Reserve the destination before moving files so concurrent exports cannot overwrite it.
                fs::create_dir(output).map_err(|e| CliError::io(output, e))?;
                for entry in
                    fs::read_dir(staging.path()).map_err(|e| CliError::io(staging.path(), e))?
                {
                    let entry = entry.map_err(|e| CliError::io(staging.path(), e))?;
                    fs::rename(entry.path(), output.join(entry.file_name()))
                        .map_err(|e| CliError::io(output, e))?;
                }
                staging.close().map_err(|e| CliError::io(output, e))?;
                Ok(
                    json!({"output":fs::canonicalize(output).map_err(|e| CliError::io(output,e))?, "manifest":manifest}),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        export::WebShell,
        play::package::load,
        project::{Project, player_payloads},
        store::digest,
    };
    use std::fs;

    #[test]
    fn worker_documents_are_pinned_and_changed_web_bytes_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let project = Project::open(temp.path()).unwrap();
        let web = project.root().join("web");
        fs::create_dir_all(web.join("pkg")).unwrap();
        // Use the export allowlist to materialize a small fixture; the Wasm
        // file is opaque to this handoff, so it can contain a few bytes.
        let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web");
        for file in fs::read_dir(sdk).unwrap() {
            let file = file.unwrap();
            if file.path().is_file() {
                fs::write(web.join(file.file_name()), b"shell").unwrap();
            }
        }
        fs::write(web.join("pkg/engine_web.js"), b"binding").unwrap();
        fs::write(web.join("pkg/engine_web_bg.wasm"), b"wasm").unwrap();
        let mut writer = Destination::DevPlay.begin().unwrap();
        for (name, path) in player_payloads(&web, WebShell::Dev).unwrap() {
            let bytes = fs::read(path).unwrap();
            writer.web_file(&name, &bytes, &digest(&bytes)).unwrap();
        }
        for name in [
            "scene.json",
            "world.json",
            "assets.index.json",
            "export-manifest.json",
            "CREDITS.md",
        ] {
            writer.document(name, b"original").unwrap();
        }
        let value = writer.finish(json!({})).unwrap();
        let load_package = || {
            load(
                &project,
                &web,
                serde_json::from_value(value.clone()).unwrap(),
                &digest(b"wasm"),
            )
        };
        let ready = load_package().unwrap();
        fs::write(web.join("player.js"), b"changed").unwrap();
        assert_eq!(&*ready["player.js"], b"shell");
        assert_eq!(&*ready["world.json"], b"original");
        assert_eq!(load_package().unwrap_err().code, "build_inputs_changed");
    }
}
