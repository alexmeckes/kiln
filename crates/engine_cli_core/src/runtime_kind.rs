//! Project runtime mode (`runtime = "rust"` vs `runtime = "scripted"` in `engine.toml`).

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ManifestRuntime {
    #[default]
    Rust,
    Scripted,
}

impl ManifestRuntime {
    pub fn is_rust(&self) -> bool {
        *self == Self::Rust
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Scripted => "scripted",
        }
    }
}

#[cfg(feature = "toml")]
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;

/// Returns `true` if `root/engine.toml` exists and declares `runtime = "scripted"`.
/// Never panics or triggers compilation.
#[cfg(feature = "toml")]
pub fn is_scripted_project(root: &std::path::Path) -> bool {
    let manifest_path = root.join("engine.toml");
    let Ok(bytes) = crate::fs::read_bounded(&manifest_path, MAX_MANIFEST_BYTES) else {
        return false;
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return false;
    };
    let Ok(doc) = toml::from_str::<toml::Value>(text) else {
        return false;
    };
    doc.get("runtime")
        .and_then(toml::Value::as_str)
        .is_some_and(|rt| rt == "scripted")
}

/// Inspect `runtime` field from a parsed `engine.toml` TOML document (defaults to `Rust`).
#[cfg(feature = "toml")]
pub fn manifest_runtime_from_toml(doc: &toml::Value) -> ManifestRuntime {
    match doc.get("runtime").and_then(toml::Value::as_str) {
        Some("scripted") => ManifestRuntime::Scripted,
        _ => ManifestRuntime::Rust,
    }
}
