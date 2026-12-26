use crate::{Result, digest};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path},
    sync::Arc,
};

const MAX_PACKAGE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_PAYLOAD_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_HOT_RELOAD_ASSET_BYTES: u64 = 32 * 1024 * 1024;

const HOT_RELOAD_ASSET_EXTENSIONS: [&str; 19] = [
    "glb",
    "moldpack",
    "png",
    "jpg",
    "jpeg",
    "ktx2",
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
    "krig",
    "vat",
];

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RendererBackend {
    Auto,
    #[default]
    Webgl,
    Webgpu,
    Native,
}
impl RendererBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Webgl => "webgl",
            Self::Webgpu => "webgpu",
            Self::Native => "native",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopPayload {
    pub path: String,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopConfig {
    pub format: String,
    pub version: u32,
    pub app_id: String,
    pub app_name: String,
    pub app_version: String,
    #[serde(default)]
    pub backend: RendererBackend,
    pub width: u32,
    pub height: u32,
    /// How the mobile hosts rasterize UI (presentation only; never simulation state).
    #[serde(default, skip_serializing_if = "UiRaster::is_default")]
    pub ui_raster: UiRaster,
    /// The mobile restore policy (restore matrix step 1); the desktop window ignores it.
    #[serde(default, skip_serializing_if = "RestorePolicy::is_default")]
    pub restore: RestorePolicy,
    /// Optional resolved project resource budgets from `engine.toml` `[limits]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<engine_model::ResourceLimits>,
    pub payloads: Vec<DesktopPayload>,
}

/// Whether a mobile launch may continue the exact checkpoint (`exact`, the default) or always
/// restores durable progress (`progress_only`), set by `engine export --restore`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RestorePolicy {
    #[default]
    Exact,
    ProgressOnly,
}

impl RestorePolicy {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UiRasterMode {
    /// One raster pixel per device pixel.
    #[default]
    Device,
    /// A fixed divisor of the device pixel (`divisor`), clamped to the pixel mode's `k`.
    Divisor,
    /// The pixel mode's `k` as the divisor; device when pixel mode is off.
    World,
    /// Half of `k` (at least 1); device when pixel mode is off.
    WorldHalf,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UiRasterFilter {
    #[default]
    Nearest,
    Linear,
}

/// The mobile UI raster setting: `{"mode":"device"}` (default), `{"mode":"divisor","divisor":3,
/// "filter":"nearest"}`, `{"mode":"world"}` or `{"mode":"world_half"}`, plus the text families
/// painted aliased and the UI textures sampled nearest.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct UiRaster {
    pub mode: UiRasterMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub divisor: Option<u32>,
    #[serde(skip_serializing_if = "is_default_filter")]
    pub filter: UiRasterFilter,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub aliased_fonts: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub nearest_images: Vec<String>,
}

fn is_default_filter(filter: &UiRasterFilter) -> bool {
    *filter == UiRasterFilter::Nearest
}

impl UiRaster {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn validate(&self) -> Result<()> {
        let divisor_mode = self.mode == UiRasterMode::Divisor;
        if divisor_mode != self.divisor.is_some()
            || self.divisor.is_some_and(|d| !(1..=8).contains(&d))
            || (!divisor_mode && !is_default_filter(&self.filter))
        {
            return Err(
                "UI raster requires a divisor 1..8 (and a filter) only in divisor mode".into(),
            );
        }
        if self.aliased_fonts.len() > 16
            || self
                .aliased_fonts
                .iter()
                .any(|f| f.is_empty() || f.len() > 64)
            || self.nearest_images.len() > 256
            || self
                .nearest_images
                .iter()
                .any(|t| t.is_empty() || t.len() > 256)
        {
            return Err(
                "UI raster allows 16 aliased fonts (64 bytes) and 256 nearest images (256 bytes)"
                    .into(),
            );
        }
        Ok(())
    }
}

impl DesktopConfig {
    pub fn validate(&self) -> Result<()> {
        self.validate_metadata()?;
        self.validate_payloads()
    }

    pub fn validate_metadata(&self) -> Result<()> {
        self.ui_raster.validate()?;
        if self.format != "engine-desktop" || self.version != 1 {
            return Err("Unsupported desktop package format/version".into());
        }
        validate_app_id(&self.app_id)?;
        if self.app_name.is_empty()
            || self.app_name.len() > 80
            || !self
                .app_name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b" ._-".contains(&b))
            || self.app_name.ends_with([' ', '.'])
            || self.app_name.starts_with('.')
            || windows_reserved(&self.app_name)
        {
            return Err(
                "Application name must be a portable name of 1..80 ASCII characters".into(),
            );
        }
        let version: Vec<_> = self.app_version.split('.').collect();
        if self.app_version.len() > 32
            || version.len() != 3
            || version.iter().any(|part| {
                part.is_empty()
                    || !part.bytes().all(|b| b.is_ascii_digit())
                    || part.parse::<u32>().is_err()
            })
        {
            return Err("Application version requires three unsigned numeric components".into());
        }
        if !(320..=8192).contains(&self.width) || !(240..=8192).contains(&self.height) {
            return Err("Window width must be 320..8192 and height 240..8192".into());
        }
        if self.backend == RendererBackend::Native
            && (self.width > 2896
                || self.height > 2896
                || u64::from(self.width) * u64::from(self.height) * 4 > 32 * 1024 * 1024)
        {
            return Err("Native window exceeds 2896 logical pixels per axis or 32 MiB RGBA".into());
        }
        Ok(())
    }

    fn validate_payloads(&self) -> Result<()> {
        if self.payloads.is_empty() || self.payloads.len() > 4096 {
            return Err("Desktop package requires 1..4096 payload files".into());
        }
        let mut paths = BTreeMap::new();
        let mut total = 0u64;
        for payload in &self.payloads {
            if !allowed_payload(&payload.path)
                || !is_hash(&payload.sha256)
                || payload.bytes > MAX_PAYLOAD_BYTES
                || paths.insert(&payload.path, ()).is_some()
            {
                return Err(format!(
                    "Invalid or duplicate desktop payload: {}",
                    payload.path
                ));
            }
            total = total
                .checked_add(payload.bytes)
                .ok_or("Package byte count overflow")?;
        }
        if total > MAX_PACKAGE_BYTES {
            return Err("Desktop player exceeds 256 MiB".into());
        }
        let required: &[&str] = if self.backend == RendererBackend::Native {
            &["export-manifest.json", "scene.json", "assets.index.json"]
        } else {
            &[
                "index.html",
                "player.js",
                "player.css",
                "player-runtime.js",
                "renderer-recovery.js",
                "game-host.js",
                "controller-device.js",
                "game-host-audio.js",
                "game-host-ui.js",
                "game-host-ui-masks.js",
                "game-host-ui-stylized.js",
                "game-host-ui-images.js",
                "desktop-storage.js",
                "progress-storage.js",
                "progress-panel.js",
                "pkg/engine_web.js",
                "pkg/engine_web_bg.wasm",
                "export-manifest.json",
                "scene.json",
                "assets.index.json",
            ]
        };
        for required in required {
            if !paths.contains_key(&required.to_string()) {
                return Err(format!("Missing desktop payload: {required}"));
            }
        }
        Ok(())
    }
}

pub(crate) fn validate_app_id(id: &str) -> Result<()> {
    let segments: Vec<_> = id.split('.').collect();
    if id.len() > 200
        || segments.len() < 2
        || segments.iter().any(|segment| {
            segment.is_empty()
                || !segment.as_bytes()[0].is_ascii_lowercase()
                || segment.ends_with('-')
                || !segment
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
    {
        return Err("Application ID requires a stable lowercase reverse-DNS identifier".into());
    }
    Ok(())
}

fn windows_reserved(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| {
            base.strip_prefix(prefix).is_some_and(|suffix| {
                matches!(suffix, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9")
            })
        })
}

fn is_hash(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn allowed_payload(path: &str) -> bool {
    if matches!(
        path,
        "index.html"
            | "player.js"
            | "player.css"
            | "player-runtime.js"
            | "renderer-recovery.js"
            | "playtest-recorder.js"
            | "playtest-panel.js"
            | "playtest.css"
            | "game-host.js"
            | "controller-device.js"
            | "game-host-audio.js"
            | "audio-reverb.js"
            | "audio-stretch.js"
            | "game-host-ui.js"
            | "game-host-ui-masks.js"
            | "game-host-ui-stylized.js"
            | "game-host-ui-images.js"
            | "game-host-widgets.js"
            | "desktop-storage.js"
            | "progress-storage.js"
            | "progress-panel.js"
            | "progress-cloud.js"
            | "progress-cloud-panel.js"
            | "network-host.js"
            | "network-view-runtime.js"
            | "package.json"
            | "pkg/engine_web.js"
            | "pkg/engine_web_bg.wasm"
            | "export-manifest.json"
            | "scene.json"
            | "world.json"
            | "assets.index.json"
            | "CREDITS.md"
            | "platform.json"
    ) {
        return true;
    }
    let Some(asset) = path.strip_prefix("assets/") else {
        return false;
    };
    let (hash, extension) = asset.split_once('.').unwrap_or((asset, ""));
    is_hash(hash)
        && matches!(
            extension,
            "" | "wav"
                | "flac"
                | "mp3"
                | "aac"
                | "opus"
                | "audio"
                | "glb"
                | "moldpack"
                | "png"
                | "jpg"
                | "jpeg"
                | "ktx2"
                | "material"
                | "tile"
                | "terrain"
                | "instances"
                | "rig"
                | "krig"
                | "vat"
        )
}

/// Refuse links at every component, including the caller's parent directories.
/// The resulting bytes are retained, so later file changes cannot alter a live package.
pub(crate) fn reject_symlinks(path: &Path) -> Result<()> {
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir()
            .map_err(|e| e.to_string())?
            .join(path)
    };
    let mut current = std::path::PathBuf::new();
    for part in absolute.components() {
        if matches!(part, Component::ParentDir) {
            return Err("Parent directory components are forbidden".into());
        }
        current.push(part);
        // A Windows drive/verbatim prefix alone is not an absolute directory.
        // Inspect it only after the following root separator has been appended.
        if matches!(part, Component::Prefix(_)) {
            continue;
        }
        let metadata =
            fs::symlink_metadata(&current).map_err(|e| format!("{}: {e}", current.display()))?;
        if metadata.file_type().is_symlink() {
            return Err(format!("Symlink is forbidden: {}", current.display()));
        }
    }
    Ok(())
}

pub(crate) fn read_regular(path: &Path, maximum: u64) -> Result<Vec<u8>> {
    use std::io::Read;
    reject_symlinks(path)?;
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() > maximum {
        return Err(format!("Invalid or oversized file: {}", path.display()));
    }
    let mut bytes = Vec::new();
    file.take(maximum + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > maximum {
        return Err("File grew past byte limit".into());
    }
    Ok(bytes)
}

pub(crate) fn validate_hot_reload_assets_dir(dir: &Path) -> Result<()> {
    if dir.as_os_str().is_empty() {
        return Err("Hot-reload assets directory path cannot be empty".into());
    }
    let metadata = fs::symlink_metadata(dir).map_err(|error| {
        format!(
            "Hot-reload assets directory '{}' is not accessible: {error}",
            dir.display()
        )
    })?;
    if metadata.file_type().is_symlink() {
        return Err(format!(
            "Hot-reload assets directory '{}' must not be a symlink",
            dir.display()
        ));
    }
    if !metadata.is_dir() {
        return Err(format!(
            "Hot-reload assets directory '{}' must be an ordinary directory",
            dir.display()
        ));
    }
    Ok(())
}

fn read_hot_reload_regular_file(path: &Path, maximum: u64) -> Result<Vec<u8>> {
    use std::io::Read;
    let sym_meta = fs::symlink_metadata(path).map_err(|error| {
        format!(
            "Hot-reload asset '{}' is not accessible: {error}",
            path.display()
        )
    })?;
    if sym_meta.file_type().is_symlink() {
        return Err(format!(
            "Hot-reload asset symlink is forbidden: {}",
            path.display()
        ));
    }
    if !sym_meta.is_file() {
        return Err(format!(
            "Hot-reload asset '{}' must be an ordinary file",
            path.display()
        ));
    }
    if sym_meta.len() > maximum {
        return Err(format!(
            "Hot-reload asset '{}' exceeds {maximum} byte limit",
            path.display()
        ));
    }
    let file = fs::File::open(path).map_err(|error| {
        format!(
            "Failed to open hot-reload asset '{}': {error}",
            path.display()
        )
    })?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() > maximum {
        return Err(format!(
            "Invalid or oversized hot-reload asset: {}",
            path.display()
        ));
    }
    let mut bytes = Vec::with_capacity((metadata.len() as usize).min(maximum as usize));
    file.take(maximum + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > maximum {
        return Err("Hot-reload asset grew past byte limit".into());
    }
    Ok(bytes)
}

#[derive(Clone)]
pub struct VerifiedPackage {
    pub config: DesktopConfig,
    pub(crate) files: BTreeMap<String, Arc<[u8]>>,
    asset_root: Option<std::path::PathBuf>,
    hot_reload_assets: Option<std::path::PathBuf>,
}

pub fn verify_package(config_path: &Path, player_root: &Path) -> Result<VerifiedPackage> {
    verify_package_storage(config_path, player_root, false)
}
/// Verify every packaged byte, retaining only documents. Asset workers recheck
/// the original payload size/hash on every read; changed files cannot enter play.
#[cfg(feature = "player")]
pub fn verify_native_package(config_path: &Path, player_root: &Path) -> Result<VerifiedPackage> {
    verify_package_storage(config_path, player_root, true)
}
impl VerifiedPackage {
    /// Configure an opt-in dev fallback directory for newly created content-addressed
    /// assets (`<sha256>` or `<sha256>.<ext>`) during live hot-reload.
    pub fn set_hot_reload_assets(&mut self, dir: std::path::PathBuf) -> Result<()> {
        validate_hot_reload_assets_dir(&dir)?;
        let canonical = fs::canonicalize(&dir).map_err(|error| {
            format!(
                "Hot-reload assets directory '{}' could not be resolved: {error}",
                dir.display()
            )
        })?;
        validate_hot_reload_assets_dir(&canonical)?;
        self.hot_reload_assets = Some(canonical);
        Ok(())
    }

    pub fn hot_reload_assets(&self) -> Option<&Path> {
        self.hot_reload_assets.as_deref()
    }

    /// Read up to `max_bytes` from the start of a payload (for lightweight header/dimension
    /// inspection without hashing or buffering the entire asset). Returns `Ok(None)` if
    /// unavailable.
    pub fn read_payload_prefix(&self, path: &str, max_bytes: usize) -> Result<Option<Vec<u8>>> {
        if let Some(bytes) = self.files.get(path) {
            let take = bytes.len().min(max_bytes);
            return Ok(Some(bytes[..take].to_vec()));
        }
        if let Some(root) = self.asset_root.as_ref()
            && self.config.payloads.iter().any(|p| p.path == path)
        {
            use std::io::Read;
            let full = root.join(path);
            reject_symlinks(&full)?;
            let mut file = fs::File::open(&full).map_err(|e| e.to_string())?;
            let mut buf = vec![0u8; max_bytes];
            let mut read = 0usize;
            while read < max_bytes {
                let n = file.read(&mut buf[read..]).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                read += n;
            }
            buf.truncate(read);
            return Ok(Some(buf));
        }
        Ok(None)
    }

    /// Resolve a content-addressed SHA-256 asset from the configured hot-reload
    /// assets directory, checking `<dir>/<id>` and `<dir>/<id>.<ext>` while
    /// strictly rejecting symlinks, path traversal, oversized files, and digest
    /// mismatches. Returns `(bytes, "assets/<filename>", extension)`.
    pub fn read_hot_reload_asset(&self, id: &str) -> Result<(Arc<[u8]>, String, String)> {
        if !is_hash(id) {
            return Err(format!(
                "Invalid hot-reload asset ID '{id}': expected 64 lowercase hexadecimal characters"
            ));
        }
        let dir = self
            .hot_reload_assets
            .as_deref()
            .ok_or("Hot-reload assets directory is not configured")?;
        validate_hot_reload_assets_dir(dir)?;
        let mut filename = String::with_capacity(id.len() + 12);
        for ext in std::iter::once("").chain(HOT_RELOAD_ASSET_EXTENSIONS) {
            filename.clear();
            filename.push_str(id);
            if !ext.is_empty() {
                filename.push('.');
                filename.push_str(ext);
            }
            let candidate = dir.join(&filename);
            match fs::symlink_metadata(&candidate) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    return Err(format!(
                        "Hot-reload asset '{}' is not accessible: {error}",
                        candidate.display()
                    ));
                }
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(format!(
                            "Hot-reload asset symlink is forbidden: {}",
                            candidate.display()
                        ));
                    }
                    if !meta.is_file() {
                        return Err(format!(
                            "Hot-reload asset '{}' must be an ordinary file",
                            candidate.display()
                        ));
                    }
                    let bytes =
                        read_hot_reload_regular_file(&candidate, MAX_HOT_RELOAD_ASSET_BYTES)?;
                    let actual = digest(&bytes);
                    if actual != id {
                        return Err(format!(
                            "Hot-reload asset digest mismatch for {id}: found {actual}"
                        ));
                    }
                    return Ok((
                        Arc::from(bytes),
                        format!("assets/{filename}"),
                        ext.to_owned(),
                    ));
                }
            }
        }
        Err(format!(
            "Resource missing from package and hot-reload assets: {id}"
        ))
    }

    pub fn read_payload(&self, path: &str) -> Result<Arc<[u8]>> {
        if let Some(bytes) = self.files.get(path) {
            return Ok(bytes.clone());
        }
        if let Some(payload) = self.config.payloads.iter().find(|p| p.path == path) {
            let root = self
                .asset_root
                .as_ref()
                .ok_or("Missing package asset source")?;
            let bytes = read_regular(&root.join(path), payload.bytes)?;
            if bytes.len() as u64 != payload.bytes || digest(&bytes) != payload.sha256 {
                return Err(format!("Packaged asset changed: {path}"));
            }
            return Ok(Arc::from(bytes));
        }
        if let Some(dir) = self.hot_reload_assets.as_deref()
            && let Some(asset) = path.strip_prefix("assets/")
        {
            if !allowed_payload(path) {
                return Err(format!("Invalid hot-reload asset path: {path}"));
            }
            validate_hot_reload_assets_dir(dir)?;
            let (id, ext) = asset.split_once('.').unwrap_or((asset, ""));
            let candidate = dir.join(asset);
            let bytes = match fs::symlink_metadata(&candidate) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound && !ext.is_empty() => {
                    let bare = dir.join(id);
                    read_hot_reload_regular_file(&bare, MAX_HOT_RELOAD_ASSET_BYTES)?
                }
                _ => read_hot_reload_regular_file(&candidate, MAX_HOT_RELOAD_ASSET_BYTES)?,
            };
            if digest(&bytes) != id {
                return Err(format!("Hot-reload asset digest mismatch: {path}"));
            }
            return Ok(Arc::from(bytes));
        }
        Err("Unknown package payload".into())
    }
}
fn verify_package_storage(
    config_path: &Path,
    player_root: &Path,
    lazy_assets: bool,
) -> Result<VerifiedPackage> {
    let config: DesktopConfig = serde_json::from_slice(&read_regular(config_path, 1024 * 1024)?)
        .map_err(|e| format!("Invalid desktop config: {e}"))?;
    config.validate()?;
    reject_symlinks(player_root)?;
    let mut files = BTreeMap::new();
    for payload in &config.payloads {
        let bytes = read_regular(&player_root.join(&payload.path), payload.bytes)?;
        if bytes.len() as u64 != payload.bytes || digest(&bytes) != payload.sha256 {
            return Err(format!(
                "Desktop payload integrity failure: {}",
                payload.path
            ));
        }
        if !lazy_assets || !payload.path.starts_with("assets/") {
            files.insert(payload.path.clone(), Arc::from(bytes));
        }
    }
    Ok(VerifiedPackage {
        config,
        files,
        asset_root: if lazy_assets {
            Some(fs::canonicalize(player_root).map_err(|e| e.to_string())?)
        } else {
            None
        },
        hot_reload_assets: None,
    })
}

#[cfg(test)]
pub(crate) fn test_package() -> (tempfile::TempDir, std::path::PathBuf, VerifiedPackage) {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let player = root.join("player");
    fs::create_dir_all(player.join("pkg")).unwrap();
    let names = [
        "index.html",
        "player.js",
        "player.css",
        "player-runtime.js",
        "renderer-recovery.js",
        "game-host.js",
        "controller-device.js",
        "game-host-audio.js",
        "game-host-ui.js",
        "game-host-ui-masks.js",
        "game-host-ui-stylized.js",
        "game-host-ui-images.js",
        "game-host-widgets.js",
        "desktop-storage.js",
        "progress-storage.js",
        "progress-panel.js",
        "pkg/engine_web.js",
        "pkg/engine_web_bg.wasm",
        "export-manifest.json",
        "scene.json",
        "assets.index.json",
    ];
    let payloads = names
        .into_iter()
        .map(|path| {
            let bytes = format!("fixture {path}").into_bytes();
            fs::write(player.join(path), &bytes).unwrap();
            DesktopPayload {
                path: path.into(),
                sha256: digest(&bytes),
                bytes: bytes.len() as u64,
            }
        })
        .collect();
    let config = DesktopConfig {
        format: "engine-desktop".into(),
        version: 1,
        app_id: "com.example.game".into(),
        app_name: "Test Game".into(),
        app_version: "1.0.0".into(),
        backend: RendererBackend::Webgl,
        width: 960,
        height: 640,
        ui_raster: UiRaster::default(),
        restore: RestorePolicy::default(),
        limits: None,
        payloads,
    };
    fs::write(
        root.join("desktop.json"),
        serde_json::to_vec(&config).unwrap(),
    )
    .unwrap();
    let verified = verify_package(&root.join("desktop.json"), &player).unwrap();
    (temp, root, verified)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_raster_defaults_keep_the_config_bytes_and_bounds_hold() {
        let raster = |value: serde_json::Value| serde_json::from_value::<UiRaster>(value).unwrap();
        assert!(raster(serde_json::json!({"mode":"device"})).is_default());
        let divisor = raster(
            serde_json::json!({"mode":"divisor","divisor":3,"filter":"linear",
            "aliased_fonts":["Pixel"],"nearest_images":["a"]}),
        );
        divisor.validate().unwrap();
        assert_eq!(divisor.filter, UiRasterFilter::Linear);
        for bad in [
            serde_json::json!({"mode":"divisor"}),
            serde_json::json!({"mode":"divisor","divisor":9}),
            serde_json::json!({"mode":"world","divisor":2}),
            serde_json::json!({"mode":"world","filter":"linear"}),
            serde_json::json!({"aliased_fonts":vec!["f"; 17]}),
            serde_json::json!({"nearest_images":["x".repeat(257)]}),
        ] {
            assert!(raster(bad).validate().is_err());
        }
        assert!(
            serde_json::from_value::<UiRaster>(serde_json::json!({"mode":"world","k":1})).is_err()
        );
    }

    #[test]
    fn browser_runtime_modules_are_admitted_and_required() {
        let (_temp, _root, package) = test_package();
        for module in [
            "renderer-recovery.js",
            "game-host-ui-stylized.js",
            "game-host-ui-masks.js",
        ] {
            assert!(allowed_payload(module));
            let mut config = package.config.clone();
            config.payloads.retain(|payload| payload.path != module);
            assert!(config.validate().unwrap_err().contains(module));
        }
    }

    #[test]
    fn lazy_assets_recheck_original_bytes_without_retaining_payloads() {
        let (_temp, root, package) = test_package();
        let player = root.join("player");
        fs::create_dir(player.join("assets")).unwrap();
        let original = b"immutable encoded asset";
        let path = format!("assets/{}.png", digest(original));
        fs::write(player.join(&path), original).unwrap();
        let mut config = package.config;
        config.payloads.push(DesktopPayload {
            path: path.clone(),
            sha256: digest(original),
            bytes: original.len() as u64,
        });
        fs::write(
            root.join("desktop.json"),
            serde_json::to_vec(&config).unwrap(),
        )
        .unwrap();
        let lazy = verify_package_storage(&root.join("desktop.json"), &player, true).unwrap();
        assert!(!lazy.files.contains_key(&path));
        assert_eq!(&*lazy.read_payload(&path).unwrap(), original);
        assert!(lazy.read_payload("../outside").is_err());
        fs::write(player.join(&path), b"changed after admission").unwrap();
        assert!(lazy.read_payload(&path).unwrap_err().contains("changed"));
        assert!(verify_package_storage(&root.join("desktop.json"), &player, true).is_err());
    }

    #[test]
    fn version_one_packages_may_omit_widget_module_when_unused() {
        let (_temp, _root, package) = test_package();
        let mut config = package.config;
        // Older version-one hosts did not import widgets. New exporters include
        // the module, but the native transport also accepts those frozen hosts.
        config
            .payloads
            .retain(|payload| payload.path != "game-host-widgets.js");
        config.validate().unwrap();
    }

    #[test]
    fn native_payload_requires_content_without_a_browser_runtime() {
        let (_temp, _root, package) = test_package();
        let mut config = package.config;
        config.backend = RendererBackend::Native;
        config.payloads.retain(|payload| {
            matches!(
                payload.path.as_str(),
                "scene.json" | "assets.index.json" | "export-manifest.json"
            )
        });
        config.validate().unwrap();
        config.backend = RendererBackend::Webgl;
        assert!(config.validate().is_err());
        config.backend = RendererBackend::Native;
        config.width = 4096;
        config.height = 4096;
        assert!(config.validate_metadata().is_err());
        config.width = 640;
        config.height = 360;
        config
            .payloads
            .retain(|payload| payload.path != "scene.json");
        assert!(config.validate().is_err());
    }

    #[test]
    fn immutable_verified_bytes_survive_source_changes_but_reverification_fails() {
        let (_temp, root, package) = test_package();
        let original = package.files["player.js"].clone();
        fs::write(root.join("player/player.js"), "changed").unwrap();
        assert_eq!(package.files["player.js"], original);
        assert!(verify_package(&root.join("desktop.json"), &root.join("player")).is_err());
    }

    #[test]
    fn metadata_and_payload_bounds_are_explicit() {
        let (_temp, _root, package) = test_package();
        for id in [
            "game",
            "com.Example.game",
            "com..game",
            "com.example.",
            "com.example/game",
            "com.-bad",
            "com.bad-",
        ] {
            let mut config = package.config.clone();
            config.app_id = id.into();
            assert!(config.validate().is_err(), "{id}");
        }
        for name in ["../Game", "CON", "aux.exe", "Game.", "Game/Other"] {
            let mut config = package.config.clone();
            config.app_name = name.into();
            assert!(config.validate().is_err(), "{name}");
        }
        let mut config = package.config.clone();
        config.payloads.push(config.payloads[0].clone());
        assert!(config.validate().is_err());
        let mut config = package.config.clone();
        config.payloads[0].bytes = MAX_PAYLOAD_BYTES + 1;
        assert!(config.validate().is_err());
        let mut config = package.config.clone();
        config.payloads[0].path = "../outside".into();
        assert!(config.validate().is_err());
        let mut config = package.config.clone();
        config.payloads.clear();
        assert!(config.validate_metadata().is_ok());
        assert!(config.validate().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn payload_and_ancestor_symlinks_are_rejected() {
        use std::os::unix::fs::symlink;
        let (_temp, root, _package) = test_package();
        let player = root.join("player");
        fs::rename(player.join("player.js"), root.join("real.js")).unwrap();
        symlink(root.join("real.js"), player.join("player.js")).unwrap();
        assert!(verify_package(&root.join("desktop.json"), &player).is_err());
        symlink(&player, root.join("linked-player")).unwrap();
        assert!(verify_package(&root.join("desktop.json"), &root.join("linked-player")).is_err());
    }

    #[test]
    fn hot_reload_assets_loads_new_digest_verified_files_and_rejects_corrupt_or_traversal() {
        let (_temp, root, mut package) = test_package();
        let live_assets = root.join("live-assets");
        fs::create_dir(&live_assets).unwrap();

        // Missing or non-directory paths rejected by set_hot_reload_assets.
        assert!(package.set_hot_reload_assets(root.join("absent")).is_err());
        let not_a_dir = root.join("file.txt");
        fs::write(&not_a_dir, b"nope").unwrap();
        assert!(package.set_hot_reload_assets(not_a_dir).is_err());

        // Configure valid hot-reload assets directory after startup.
        package.set_hot_reload_assets(live_assets.clone()).unwrap();
        assert_eq!(package.hot_reload_assets(), Some(live_assets.as_path()));

        // Brand-new asset with extension written AFTER startup is loaded and digest-verified.
        let png_bytes = b"\x89PNG\r\n\x1a\nfreshly-generated-sprite";
        let png_id = digest(png_bytes);
        fs::write(live_assets.join(format!("{png_id}.png")), png_bytes).unwrap();
        let (loaded, rel_path, ext) = package.read_hot_reload_asset(&png_id).unwrap();
        assert_eq!(&*loaded, png_bytes);
        assert_eq!(rel_path, format!("assets/{png_id}.png"));
        assert_eq!(ext, "png");
        assert_eq!(&*package.read_payload(&rel_path).unwrap(), png_bytes);

        // Brand-new extensionless `<sha256>` asset written AFTER startup also resolves.
        let bare_bytes = b"glTFfreshly-generated-bare-mesh";
        let bare_id = digest(bare_bytes);
        fs::write(live_assets.join(&bare_id), bare_bytes).unwrap();
        let (loaded_bare, bare_rel, bare_ext) = package.read_hot_reload_asset(&bare_id).unwrap();
        assert_eq!(&*loaded_bare, bare_bytes);
        assert_eq!(bare_rel, format!("assets/{bare_id}"));
        assert_eq!(bare_ext, "");
        assert_eq!(&*package.read_payload(&bare_rel).unwrap(), bare_bytes);

        // Corrupt-digest file is strictly rejected.
        let corrupt_id = "c".repeat(64);
        fs::write(
            live_assets.join(format!("{corrupt_id}.png")),
            b"tampered bytes",
        )
        .unwrap();
        assert!(
            package
                .read_hot_reload_asset(&corrupt_id)
                .unwrap_err()
                .contains("digest mismatch")
        );
        assert!(
            package
                .read_payload(&format!("assets/{corrupt_id}.png"))
                .unwrap_err()
                .contains("digest mismatch")
        );

        // Path-traversal and malformed IDs are strictly rejected.
        fs::write(root.join("secret"), b"top-secret").unwrap();
        for bad_id in [
            "../secret",
            "../../etc/passwd",
            &"A".repeat(64),
            "short",
            &format!("{}g", "a".repeat(63)),
        ] {
            assert!(package.read_hot_reload_asset(bad_id).is_err(), "{bad_id}");
            assert!(
                package.read_payload(&format!("assets/{bad_id}")).is_err(),
                "{bad_id}"
            );
        }
        assert!(package.read_payload("../secret").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn hot_reload_assets_rejects_symlink_directory_and_symlink_files() {
        use std::os::unix::fs::symlink;
        let (_temp, root, mut package) = test_package();
        let real_assets = root.join("real-assets");
        fs::create_dir(&real_assets).unwrap();
        let linked_dir = root.join("linked-assets");
        symlink(&real_assets, &linked_dir).unwrap();

        // Symlink directory rejected at configuration time.
        assert!(
            package
                .set_hot_reload_assets(linked_dir)
                .unwrap_err()
                .contains("symlink")
        );

        package.set_hot_reload_assets(real_assets.clone()).unwrap();

        // Symlink asset file inside hot-reload directory is strictly rejected even with valid SHA-256.
        let target_bytes = b"outside-asset-bytes";
        let target_id = digest(target_bytes);
        let outside = root.join("outside.png");
        fs::write(&outside, target_bytes).unwrap();
        symlink(&outside, real_assets.join(format!("{target_id}.png"))).unwrap();
        assert!(
            package
                .read_hot_reload_asset(&target_id)
                .unwrap_err()
                .contains("symlink")
        );
        assert!(
            package
                .read_payload(&format!("assets/{target_id}.png"))
                .unwrap_err()
                .contains("symlink")
        );
    }
}
#[test]
fn payload_allowlist_covers_exported_asset_formats_without_arbitrary_paths() {
    let id = "a".repeat(64);
    for extension in [
        "wav",
        "flac",
        "mp3",
        "aac",
        "opus",
        "audio",
        "glb",
        "png",
        "jpg",
        "jpeg",
        "material",
        "tile",
        "terrain",
        "instances",
        "rig",
    ] {
        assert!(allowed_payload(&format!("assets/{id}.{extension}")));
    }
    assert!(allowed_payload("platform.json"));
    for path in [
        format!("assets/{id}.js"),
        format!("assets/{id}.png/other"),
        format!("assets/{id}.png.exe"),
        format!("assets/../{id}.wav"),
    ] {
        assert!(!allowed_payload(&path), "{path}");
    }
}
