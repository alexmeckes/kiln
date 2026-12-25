//! Checksum-validated persistent disk storage for `wgpu::PipelineCache` blobs.
//!
//! Stores binary driver pipeline cache payloads under the OS cache directory
//! (`~/Library/Caches/kiln/pipeline-cache/`, `$XDG_CACHE_HOME/kiln/pipeline-cache/`,
//! `%LOCALAPPDATA%/kiln/pipeline-cache/`), keyed by a deterministic SHA-256 digest of
//! `(backend, vendor_id, device_id, driver_info, engine_shader_fingerprint)`.
//!
//! Every persisted blob is wrapped in a `KPLC1` binary envelope:
//! - `0..5`: magic bytes `b"KPLC1"`
//! - `5..9`: little-endian `u32` format version (`1`)
//! - `9..41`: 32-byte `Sha256` digest of the raw payload
//! - `41..49`: little-endian `u64` payload length (bounded by [`MAX_PIPELINE_CACHE_BYTES`])
//! - `49..`: raw payload bytes
//!
//! Truncated, wrong-magic, wrong-version, oversized, symlinked, or checksum-mismatched files
//! are strictly rejected before any bytes are ever passed to a GPU driver.

use crate::Result;
use crate::package::{read_regular, reject_symlinks};
use sha2::{Digest, Sha256};
#[cfg(any(target_os = "linux", test))]
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Magic header prefix for Kiln persistent pipeline cache files.
pub const PIPELINE_CACHE_MAGIC: &[u8; 5] = b"KPLC1";

/// Current binary envelope version for `KPLC1` files.
pub const PIPELINE_CACHE_FORMAT_VERSION: u32 = 1;

/// Hard upper bound on raw pipeline cache payload bytes (32 MiB).
pub const MAX_PIPELINE_CACHE_BYTES: usize = 32 * 1024 * 1024;

/// Exact byte length of the `KPLC1` envelope header:
/// 5 (magic) + 4 (version) + 32 (sha256) + 8 (payload_len) = 49 bytes.
pub const PIPELINE_CACHE_HEADER_BYTES: usize = 5 + 4 + 32 + 8;

/// Maximum total on-disk envelope byte length.
pub const MAX_PIPELINE_CACHE_ENVELOPE_BYTES: u64 =
    PIPELINE_CACHE_HEADER_BYTES as u64 + MAX_PIPELINE_CACHE_BYTES as u64;

/// Adapter + shader identity key isolating pipeline cache blobs per GPU/driver/engine build.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct PipelineCacheKey {
    pub backend: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub driver_info: String,
    pub engine_shader_fingerprint: String,
}

impl PipelineCacheKey {
    /// Construct a pipeline cache key from explicit adapter and shader fingerprint fields.
    pub fn new(
        backend: impl Into<String>,
        vendor_id: u32,
        device_id: u32,
        driver_info: impl Into<String>,
        engine_shader_fingerprint: impl Into<String>,
    ) -> Self {
        Self {
            backend: backend.into(),
            vendor_id,
            device_id,
            driver_info: driver_info.into(),
            engine_shader_fingerprint: engine_shader_fingerprint.into(),
        }
    }

    /// Construct a pipeline cache key from a live `wgpu::AdapterInfo` and the engine's
    /// shader fingerprint.
    pub fn from_adapter_info(
        info: &wgpu::AdapterInfo,
        engine_shader_fingerprint: impl Into<String>,
    ) -> Self {
        Self {
            backend: wgpu_backend_name(info.backend).to_owned(),
            vendor_id: info.vendor,
            device_id: info.device,
            driver_info: info.driver_info.clone(),
            engine_shader_fingerprint: engine_shader_fingerprint.into(),
        }
    }

    /// Deterministic lowercase 64-character hex SHA-256 hash of all key fields using
    /// length-prefixed domain separation.
    pub fn cache_key_hash(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"kiln-pipeline-cache-key-v1\0");
        hash_len_prefixed(&mut hasher, self.backend.as_bytes());
        hasher.update(self.vendor_id.to_le_bytes());
        hasher.update(self.device_id.to_le_bytes());
        hash_len_prefixed(&mut hasher, self.driver_info.as_bytes());
        hash_len_prefixed(&mut hasher, self.engine_shader_fingerprint.as_bytes());
        format!("{:x}", hasher.finalize())
    }
}

fn hash_len_prefixed(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

/// Stable lowercase string name for a `wgpu::Backend`.
pub fn wgpu_backend_name(backend: wgpu::Backend) -> &'static str {
    match backend {
        wgpu::Backend::Noop => "noop",
        wgpu::Backend::Vulkan => "vulkan",
        wgpu::Backend::Metal => "metal",
        wgpu::Backend::Dx12 => "dx12",
        wgpu::Backend::Gl => "gl",
        wgpu::Backend::BrowserWebGpu => "webgpu",
    }
}

/// Returns `true` on backends whose OS/runtime manages shader & pipeline caches natively
/// (Metal and WebGPU), where application-managed `wgpu::PipelineCache` disk blobs are skipped.
pub fn is_os_managed_backend(backend: wgpu::Backend) -> bool {
    matches!(backend, wgpu::Backend::Metal | wgpu::Backend::BrowserWebGpu)
}

#[cfg(any(target_os = "linux", test))]
fn linux_cache_root(xdg_cache_home: Option<OsString>, home: Option<OsString>) -> Result<PathBuf> {
    if let Some(xdg) = xdg_cache_home.filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(xdg));
    }
    Ok(PathBuf::from(home.ok_or("Missing HOME")?).join(".cache"))
}

/// Resolve the OS-appropriate default directory for Kiln pipeline caches:
/// - macOS: `~/Library/Caches/kiln/pipeline-cache/`
/// - Linux: `$XDG_CACHE_HOME/kiln/pipeline-cache/` (or `~/.cache/kiln/pipeline-cache/`)
/// - Windows: `%LOCALAPPDATA%/kiln/pipeline-cache/`
pub fn default_pipeline_cache_dir() -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    let root = PathBuf::from(std::env::var_os("HOME").ok_or("Missing HOME")?)
        .join("Library/Caches/kiln/pipeline-cache");
    #[cfg(target_os = "windows")]
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("Missing LOCALAPPDATA")?)
        .join("kiln")
        .join("pipeline-cache");
    #[cfg(target_os = "linux")]
    let root = linux_cache_root(std::env::var_os("XDG_CACHE_HOME"), std::env::var_os("HOME"))?
        .join("kiln")
        .join("pipeline-cache");
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    let root: PathBuf =
        return Err("Desktop disk pipeline cache requires macOS, Windows, or Linux".into());
    Ok(root)
}

/// Encode `payload` into a verified `KPLC1` binary envelope.
pub fn encode_pipeline_cache_envelope(payload: &[u8]) -> Result<Vec<u8>> {
    if payload.len() > MAX_PIPELINE_CACHE_BYTES {
        return Err(format!(
            "Pipeline cache payload exceeds {} byte limit ({} bytes)",
            MAX_PIPELINE_CACHE_BYTES,
            payload.len()
        ));
    }
    let digest = Sha256::digest(payload);
    let mut out = Vec::with_capacity(PIPELINE_CACHE_HEADER_BYTES + payload.len());
    out.extend_from_slice(PIPELINE_CACHE_MAGIC);
    out.extend_from_slice(&PIPELINE_CACHE_FORMAT_VERSION.to_le_bytes());
    out.extend_from_slice(digest.as_slice());
    out.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

/// Validate and decode a `KPLC1` binary envelope, returning the raw payload bytes only after
/// verifying magic, format version, bounded length, exact EOF match, and SHA-256 digest.
pub fn decode_pipeline_cache_envelope(bytes: &[u8]) -> Result<Vec<u8>> {
    if bytes.len() < PIPELINE_CACHE_HEADER_BYTES {
        return Err(format!(
            "Pipeline cache envelope truncated: expected at least {PIPELINE_CACHE_HEADER_BYTES} bytes, got {}",
            bytes.len()
        ));
    }
    if &bytes[0..5] != PIPELINE_CACHE_MAGIC {
        return Err("Pipeline cache envelope has invalid magic (expected KPLC1)".into());
    }
    let version = u32::from_le_bytes([bytes[5], bytes[6], bytes[7], bytes[8]]);
    if version != PIPELINE_CACHE_FORMAT_VERSION {
        return Err(format!(
            "Unsupported pipeline cache envelope version {version} (expected {PIPELINE_CACHE_FORMAT_VERSION})"
        ));
    }
    let expected_digest = &bytes[9..41];
    let payload_len = u64::from_le_bytes([
        bytes[41], bytes[42], bytes[43], bytes[44], bytes[45], bytes[46], bytes[47], bytes[48],
    ]);
    if payload_len > MAX_PIPELINE_CACHE_BYTES as u64 {
        return Err(format!(
            "Pipeline cache payload length {payload_len} exceeds {} byte limit",
            MAX_PIPELINE_CACHE_BYTES
        ));
    }
    let payload = &bytes[PIPELINE_CACHE_HEADER_BYTES..];
    if payload.len() as u64 != payload_len {
        return Err(format!(
            "Pipeline cache payload length mismatch: header declares {payload_len} bytes, file contains {} bytes",
            payload.len()
        ));
    }
    let actual_digest = Sha256::digest(payload);
    if actual_digest.as_slice() != expected_digest {
        return Err("Pipeline cache SHA-256 checksum mismatch".into());
    }
    Ok(payload.to_vec())
}

/// Telemetry snapshot for [`PipelineCacheStore`].
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct PipelineCacheDiskStats {
    pub cache_key: String,
    pub cache_path: PathBuf,
    pub hits: u64,
    pub misses: u64,
    pub rejected_corrupt: u64,
    pub saves: u64,
    pub last_loaded_bytes: u64,
    pub last_saved_bytes: u64,
    pub os_managed: bool,
}

/// Checksum-validated, symlink-safe, atomic disk store for a single adapter-keyed
/// `wgpu::PipelineCache` blob.
#[derive(Debug)]
pub struct PipelineCacheStore {
    cache_dir: PathBuf,
    cache_path: PathBuf,
    key: PipelineCacheKey,
    stats: Mutex<PipelineCacheDiskStats>,
}

impl PipelineCacheStore {
    /// Open or create a pipeline cache store under `cache_dir` for `key`.
    ///
    /// Rejects symlinks on the nearest existing ancestor and on `cache_dir` itself.
    pub fn open(cache_dir: impl AsRef<Path>, key: PipelineCacheKey) -> Result<Self> {
        let cache_dir = cache_dir.as_ref().to_path_buf();
        if cache_dir.as_os_str().is_empty() {
            return Err("Pipeline cache directory path cannot be empty".into());
        }
        let mut ancestor: &Path = &cache_dir;
        while !ancestor.exists() {
            ancestor = ancestor
                .parent()
                .ok_or("Pipeline cache directory has no existing parent")?;
        }
        reject_symlinks(ancestor)?;
        fs::create_dir_all(&cache_dir).map_err(|e| e.to_string())?;
        reject_symlinks(&cache_dir)?;
        let meta = fs::symlink_metadata(&cache_dir).map_err(|e| e.to_string())?;
        if !meta.is_dir() {
            return Err(format!(
                "Pipeline cache path is not a directory: {}",
                cache_dir.display()
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&cache_dir, fs::Permissions::from_mode(0o700))
                .map_err(|e| e.to_string())?;
        }

        let cache_key = key.cache_key_hash();
        let cache_path = cache_dir.join(format!("{cache_key}.kplc"));
        let stats = PipelineCacheDiskStats {
            cache_key,
            cache_path: cache_path.clone(),
            ..Default::default()
        };

        Ok(Self {
            cache_dir,
            cache_path,
            key,
            stats: Mutex::new(stats),
        })
    }

    /// Open or create a pipeline cache store under [`default_pipeline_cache_dir`].
    pub fn open_default(key: PipelineCacheKey) -> Result<Self> {
        let dir = default_pipeline_cache_dir()?;
        Self::open(dir, key)
    }

    /// Return the adapter/shader identity key bound to this store.
    pub fn key(&self) -> &PipelineCacheKey {
        &self.key
    }

    /// Return the resolved directory holding cache files.
    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// Return the full path of this key's `.kplc` envelope file.
    pub fn cache_path(&self) -> &Path {
        &self.cache_path
    }

    /// Load and verify the persisted pipeline cache payload from disk.
    ///
    /// Returns:
    /// - `Ok(None)` if no cache file exists yet (cache miss).
    /// - `Ok(Some(bytes))` only if the file is symlink-free, bounded, valid `KPLC1`, and its
    ///   SHA-256 digest matches.
    /// - `Err(msg)` if the file is a symlink, oversized, truncated, wrong-magic/version, or
    ///   fails SHA-256 verification.
    pub fn load_verified(&self) -> Result<Option<Vec<u8>>> {
        reject_symlinks(&self.cache_dir)?;
        match fs::symlink_metadata(&self.cache_path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let mut stats = self.lock_stats();
                stats.misses = stats.misses.saturating_add(1);
                return Ok(None);
            }
            Err(error) => return Err(error.to_string()),
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    self.record_corrupt();
                    return Err(format!(
                        "Pipeline cache symlink is forbidden: {}",
                        self.cache_path.display()
                    ));
                }
                if !meta.is_file() {
                    self.record_corrupt();
                    return Err(format!(
                        "Pipeline cache path must be a regular file: {}",
                        self.cache_path.display()
                    ));
                }
                if meta.len() > MAX_PIPELINE_CACHE_ENVELOPE_BYTES {
                    self.record_corrupt();
                    return Err(format!(
                        "Pipeline cache file exceeds {} byte limit ({} bytes)",
                        MAX_PIPELINE_CACHE_ENVELOPE_BYTES,
                        meta.len()
                    ));
                }
            }
        }

        let raw = match read_regular(&self.cache_path, MAX_PIPELINE_CACHE_ENVELOPE_BYTES) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.record_corrupt();
                return Err(error);
            }
        };

        match decode_pipeline_cache_envelope(&raw) {
            Ok(payload) => {
                let mut stats = self.lock_stats();
                stats.hits = stats.hits.saturating_add(1);
                stats.last_loaded_bytes = payload.len() as u64;
                Ok(Some(payload))
            }
            Err(error) => {
                self.record_corrupt();
                Err(error)
            }
        }
    }

    /// Atomically encode and persist `payload` as a checksummed `KPLC1` file via a sibling
    /// temp file, `sync_all`, and atomic rename.
    ///
    /// Returns the total encoded envelope byte length written on disk.
    pub fn save_atomic(&self, payload: &[u8]) -> Result<usize> {
        let encoded = encode_pipeline_cache_envelope(payload)?;
        reject_symlinks(&self.cache_dir)?;
        let dir_meta = fs::symlink_metadata(&self.cache_dir).map_err(|e| e.to_string())?;
        if !dir_meta.is_dir() {
            return Err(format!(
                "Pipeline cache directory is not a directory: {}",
                self.cache_dir.display()
            ));
        }

        if let Ok(meta) = fs::symlink_metadata(&self.cache_path) {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "Pipeline cache symlink is forbidden: {}",
                    self.cache_path.display()
                ));
            }
            if !meta.is_file() {
                return Err(format!(
                    "Pipeline cache target is not a regular file: {}",
                    self.cache_path.display()
                ));
            }
        }

        let mut temporary =
            tempfile::NamedTempFile::new_in(&self.cache_dir).map_err(|e| e.to_string())?;
        temporary.write_all(&encoded).map_err(|e| e.to_string())?;
        temporary.as_file().sync_all().map_err(|e| e.to_string())?;
        temporary
            .persist(&self.cache_path)
            .map_err(|e| e.error.to_string())?;
        sync_directory(&self.cache_dir)?;

        let mut stats = self.lock_stats();
        stats.saves = stats.saves.saturating_add(1);
        stats.last_saved_bytes = payload.len() as u64;
        Ok(encoded.len())
    }

    /// Delete the cached `.kplc` file if present, refusing symlinks.
    ///
    /// Returns `Ok(true)` if a file was removed, or `Ok(false)` if none existed.
    pub fn clear(&self) -> Result<bool> {
        reject_symlinks(&self.cache_dir)?;
        match fs::symlink_metadata(&self.cache_path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.to_string()),
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(format!(
                        "Pipeline cache symlink is forbidden: {}",
                        self.cache_path.display()
                    ));
                }
                if !meta.is_file() {
                    return Err(format!(
                        "Pipeline cache target is not a regular file: {}",
                        self.cache_path.display()
                    ));
                }
                fs::remove_file(&self.cache_path).map_err(|e| e.to_string())?;
                sync_directory(&self.cache_dir)?;
                Ok(true)
            }
        }
    }

    /// Return a snapshot of current disk cache telemetry.
    pub fn stats(&self) -> PipelineCacheDiskStats {
        self.lock_stats().clone()
    }

    fn set_os_managed(&self, os_managed: bool) {
        self.lock_stats().os_managed = os_managed;
    }

    fn record_corrupt(&self) {
        let mut stats = self.lock_stats();
        stats.rejected_corrupt = stats.rejected_corrupt.saturating_add(1);
    }

    fn lock_stats(&self) -> std::sync::MutexGuard<'_, PipelineCacheDiskStats> {
        self.stats
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn sync_directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    fs::File::open(path)
        .and_then(|file| file.sync_all())
        .map_err(|e| e.to_string())?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Outcome of opening a `wgpu::PipelineCache` backed by [`PipelineCacheStore`].
#[derive(Debug)]
pub struct OpenedWgpuPipelineCache {
    /// Live `wgpu::PipelineCache` handle when supported and not OS-managed.
    pub cache: Option<wgpu::PipelineCache>,
    /// `true` on Metal and WebGPU where the OS/runtime manages shader compilation caches.
    pub os_managed: bool,
    /// `true` if verified disk bytes were supplied to initialize the GPU pipeline cache.
    pub loaded_from_disk: bool,
    /// Verified payload bytes loaded from disk (`0` on miss, corruption, or OS-managed).
    pub loaded_bytes: usize,
    /// Non-fatal diagnostic if an on-disk blob failed verification and was ignored.
    pub warning: Option<String>,
}

impl OpenedWgpuPipelineCache {
    /// Persist the current `wgpu::PipelineCache` blob atomically to `store` if active.
    pub fn persist(&self, store: &PipelineCacheStore) -> Result<Option<usize>> {
        if self.os_managed {
            return Ok(None);
        }
        let Some(cache) = &self.cache else {
            return Ok(None);
        };
        let Some(bytes) = cache.get_data() else {
            return Ok(None);
        };
        if bytes.is_empty() {
            return Ok(None);
        }
        let written = store.save_atomic(&bytes)?;
        Ok(Some(written))
    }
}

/// Open a `wgpu::PipelineCache` backed by `store`.
///
/// - On Metal and WebGPU (`is_os_managed_backend`), reports `os_managed: true` and returns
///   `cache: None` without touching disk blobs.
/// - When `wgpu::Features::PIPELINE_CACHE` is not enabled on `device`, returns `cache: None`
///   with `os_managed: false`.
/// - Otherwise loads only checksum-verified `KPLC1` bytes from `store` (falling back to a
///   fresh empty cache if missing or corrupt) and opens `wgpu::PipelineCache` with
///   `fallback: true`.
pub fn open_wgpu_pipeline_cache(
    device: &wgpu::Device,
    adapter_info: &wgpu::AdapterInfo,
    store: &PipelineCacheStore,
) -> OpenedWgpuPipelineCache {
    if is_os_managed_backend(adapter_info.backend) {
        store.set_os_managed(true);
        return OpenedWgpuPipelineCache {
            cache: None,
            os_managed: true,
            loaded_from_disk: false,
            loaded_bytes: 0,
            warning: None,
        };
    }

    if !device.features().contains(wgpu::Features::PIPELINE_CACHE) {
        return OpenedWgpuPipelineCache {
            cache: None,
            os_managed: false,
            loaded_from_disk: false,
            loaded_bytes: 0,
            warning: None,
        };
    }

    let (verified_bytes, warning) = match store.load_verified() {
        Ok(Some(bytes)) => (Some(bytes), None),
        Ok(None) => (None, None),
        Err(error) => (None, Some(error)),
    };
    let loaded_bytes = verified_bytes.as_ref().map_or(0, Vec::len);
    let loaded_from_disk = verified_bytes.is_some();

    let descriptor = wgpu::PipelineCacheDescriptor {
        label: Some("kiln-disk-pipeline-cache"),
        data: verified_bytes.as_deref(),
        fallback: true,
    };

    // SAFETY: `wgpu::Device::create_pipeline_cache` requires `descriptor.data` (when `Some`)
    // to originate from a prior `PipelineCache::get_data()` call for a matching adapter.
    // `PipelineCacheStore::load_verified` has verified before reaching this call that:
    // 1. The cache directory and file path contain no symlinks and match the deterministic
    //    `(backend, vendor_id, device_id, driver_info, engine_shader_fingerprint)` key,
    // 2. The file size is bounded by `MAX_PIPELINE_CACHE_ENVELOPE_BYTES` (32 MiB payload),
    // 3. The `KPLC1` header magic, format version (`1`), exact payload length, and SHA-256
    //    digest all match; any corrupt or tampered file is rejected and `data: None` is used.
    // `fallback: true` further instructs `wgpu` to initialize an empty cache if the driver or
    // `wgpu` version rejects the cached blob.
    let cache = unsafe { device.create_pipeline_cache(&descriptor) };

    OpenedWgpuPipelineCache {
        cache: Some(cache),
        os_managed: false,
        loaded_from_disk,
        loaded_bytes,
        warning,
    }
}

/// Host lifecycle controller wiring [`PipelineCacheStore`] into [`engine_render::SceneRenderer`]
/// creation, device-loss recovery, telemetry reporting, and clean-shutdown persistence.
#[derive(Debug, Default)]
pub struct DesktopPipelineCache {
    custom_dir: Option<PathBuf>,
    store: Option<PipelineCacheStore>,
    os_managed: bool,
    loaded_from_disk: bool,
    loaded_bytes: usize,
    saved_bytes: Option<usize>,
    last_warning: Option<String>,
}

impl DesktopPipelineCache {
    /// Create a controller targeting the OS default pipeline cache directory
    /// ([`default_pipeline_cache_dir`]).
    pub fn new_default() -> Self {
        Self::default()
    }

    /// Create a controller targeting an explicit directory (useful for isolated tests).
    pub fn with_dir(dir: PathBuf) -> Self {
        Self {
            custom_dir: Some(dir),
            ..Default::default()
        }
    }

    /// Callback hook passed to `SceneRenderer::create_native_with_pipeline_cache` /
    /// `SceneRenderer::create_native_offscreen_with_pipeline_cache`.
    ///
    /// Loads any checksum-verified `KPLC1` blob for `(adapter_info, engine_shader_fingerprint())`
    /// and constructs `wgpu::PipelineCache` inside `engine_desktop` while keeping
    /// `engine_render` 100% `#![forbid(unsafe_code)]`.
    pub fn attach_for_renderer(
        &mut self,
        device: &wgpu::Device,
        adapter_info: &wgpu::AdapterInfo,
    ) -> engine_render::PipelineCacheAttachment {
        self.store = None;
        self.loaded_from_disk = false;
        self.loaded_bytes = 0;
        self.saved_bytes = None;
        self.last_warning = None;

        if is_os_managed_backend(adapter_info.backend) {
            self.os_managed = true;
            return engine_render::PipelineCacheAttachment {
                cache: None,
                os_managed: true,
                loaded_bytes: 0,
            };
        }

        self.os_managed = false;
        let key = PipelineCacheKey::from_adapter_info(
            adapter_info,
            engine_render::engine_shader_fingerprint(),
        );
        let store_result = match &self.custom_dir {
            Some(dir) => PipelineCacheStore::open(dir, key),
            None => PipelineCacheStore::open_default(key),
        };
        let store = match store_result {
            Ok(store) => store,
            Err(error) => {
                self.last_warning = Some(error.clone());
                eprintln!("Native disk pipeline cache unavailable: {error}");
                return engine_render::PipelineCacheAttachment {
                    cache: None,
                    os_managed: false,
                    loaded_bytes: 0,
                };
            }
        };

        let opened = open_wgpu_pipeline_cache(device, adapter_info, &store);
        if let Some(warning) = &opened.warning {
            eprintln!("Native disk pipeline cache rejected corrupt blob: {warning}");
        }
        self.os_managed = opened.os_managed;
        self.loaded_from_disk = opened.loaded_from_disk;
        self.loaded_bytes = opened.loaded_bytes;
        self.last_warning = opened.warning;
        self.store = Some(store);

        engine_render::PipelineCacheAttachment {
            cache: opened.cache,
            os_managed: opened.os_managed,
            loaded_bytes: opened.loaded_bytes,
        }
    }

    /// Persist the active renderer's `wgpu::PipelineCache` blob atomically on clean shutdown.
    ///
    /// Returns `Ok(None)` when OS-managed, unsupported, or when the driver returns no bytes.
    pub fn persist_from_renderer(
        &mut self,
        renderer: &engine_render::SceneRenderer,
    ) -> Result<Option<usize>> {
        if self.os_managed {
            return Ok(None);
        }
        let Some(store) = &self.store else {
            return Ok(None);
        };
        let Some(cache) = renderer.pipeline_cache() else {
            return Ok(None);
        };
        let Some(bytes) = cache.get_data() else {
            return Ok(None);
        };
        if bytes.is_empty() {
            return Ok(None);
        }
        let written = store.save_atomic(&bytes)?;
        self.saved_bytes = Some(bytes.len());
        Ok(Some(written))
    }

    /// Structured telemetry JSON reported under `desktop_perf["pipeline_cache"]`.
    pub fn telemetry(&self, renderer: Option<&engine_render::SceneRenderer>) -> serde_json::Value {
        let status = renderer
            .map(engine_render::SceneRenderer::pipeline_cache_status)
            .unwrap_or(engine_render::PipelineCacheStatus {
                supported: false,
                active: false,
                os_managed: self.os_managed,
                loaded_bytes: self.loaded_bytes,
            });
        serde_json::json!({
            "supported": status.supported,
            "active": status.active,
            "os_managed": status.os_managed,
            "loaded_bytes": status.loaded_bytes,
            "loaded_from_disk": self.loaded_from_disk,
            "saved_bytes": self.saved_bytes,
            "cache_key": self.store.as_ref().map(|s| s.key().cache_key_hash()),
            "warning": self.last_warning,
        })
    }

    /// Borrow the active disk store, if opened.
    pub fn store(&self) -> Option<&PipelineCacheStore> {
        self.store.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_key() -> PipelineCacheKey {
        PipelineCacheKey::new(
            "vulkan",
            0x10DE,
            0x2684,
            "560.35.03",
            "kiln-shaders-sha256-0123456789abcdef",
        )
    }

    fn canonical_tempdir() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().expect("create tempdir");
        let root = fs::canonicalize(temp.path())
            .expect("canonicalize tempdir")
            .join("pipeline-cache");
        (temp, root)
    }

    #[test]
    fn kplc1_save_load_roundtrip_and_clear() {
        let (_temp, root) = canonical_tempdir();
        let store = PipelineCacheStore::open(&root, sample_key()).expect("open cache store");

        assert!(
            store.load_verified().expect("initial miss").is_none(),
            "fresh cache store must report miss"
        );
        let stats0 = store.stats();
        assert_eq!(stats0.misses, 1);
        assert_eq!(stats0.hits, 0);
        assert_eq!(stats0.saves, 0);
        assert_eq!(stats0.rejected_corrupt, 0);
        assert!(!stats0.os_managed);

        let payload: Vec<u8> = (0..4096u32)
            .map(|i| (i.wrapping_mul(31) & 0xFF) as u8)
            .collect();
        let written = store.save_atomic(&payload).expect("save_atomic");
        assert_eq!(written, PIPELINE_CACHE_HEADER_BYTES + payload.len());

        let raw = fs::read(store.cache_path()).expect("read raw file");
        assert_eq!(&raw[0..5], PIPELINE_CACHE_MAGIC);
        assert_eq!(
            u32::from_le_bytes([raw[5], raw[6], raw[7], raw[8]]),
            PIPELINE_CACHE_FORMAT_VERSION
        );

        let loaded = store
            .load_verified()
            .expect("verified load")
            .expect("cache hit");
        assert_eq!(loaded, payload);

        let stats1 = store.stats();
        assert_eq!(stats1.hits, 1);
        assert_eq!(stats1.misses, 1);
        assert_eq!(stats1.saves, 1);
        assert_eq!(stats1.rejected_corrupt, 0);
        assert_eq!(stats1.last_saved_bytes, payload.len() as u64);
        assert_eq!(stats1.last_loaded_bytes, payload.len() as u64);

        assert!(store.clear().expect("clear removes existing cache"));
        assert!(!store.clear().expect("second clear reports absent"));
        assert!(store.load_verified().expect("miss after clear").is_none());
    }

    #[test]
    fn bit_flip_corruption_in_every_region_is_rejected() {
        let (_temp, root) = canonical_tempdir();
        let store = PipelineCacheStore::open(&root, sample_key()).expect("open store");
        let payload = b"driver-compiled-spirv-pipeline-cache-blob-v1".to_vec();
        store.save_atomic(&payload).expect("save valid blob");
        let valid_bytes = fs::read(store.cache_path()).expect("read valid envelope");

        let flip_offsets = [
            0usize,                      // magic
            5,                           // version
            9,                           // sha256 first byte
            40,                          // sha256 last byte
            41,                          // payload_len
            PIPELINE_CACHE_HEADER_BYTES, // payload first byte
            valid_bytes.len() - 1,       // payload last byte
        ];

        for (idx, &offset) in flip_offsets.iter().enumerate() {
            let mut mutated = valid_bytes.clone();
            mutated[offset] ^= 0x01;
            fs::write(store.cache_path(), &mutated).expect("write mutated file");

            let err = store
                .load_verified()
                .expect_err("bit-flipped envelope must be rejected");
            assert!(
                !err.is_empty(),
                "expected diagnostic error for bit flip at offset {offset}"
            );
            assert_eq!(store.stats().rejected_corrupt, (idx + 1) as u64);
        }
        assert_eq!(store.stats().hits, 0);
    }

    #[test]
    fn wrong_magic_wrong_version_truncated_and_trailing_bytes_rejected() {
        let (_temp, root) = canonical_tempdir();
        let store = PipelineCacheStore::open(&root, sample_key()).expect("open store");
        let valid = encode_pipeline_cache_envelope(b"abcdef123456").expect("encode");

        // Wrong magic
        let mut bad_magic = valid.clone();
        bad_magic[4] = b'2';
        fs::write(store.cache_path(), &bad_magic).unwrap();
        assert!(
            store
                .load_verified()
                .expect_err("wrong magic rejected")
                .contains("magic")
        );

        // Wrong version
        let mut bad_ver = valid.clone();
        bad_ver[5..9].copy_from_slice(&2u32.to_le_bytes());
        fs::write(store.cache_path(), &bad_ver).unwrap();
        assert!(
            store
                .load_verified()
                .expect_err("wrong version rejected")
                .contains("version")
        );

        // Truncated header
        fs::write(store.cache_path(), &valid[..16]).unwrap();
        assert!(
            store
                .load_verified()
                .expect_err("truncated header rejected")
                .contains("truncated")
        );

        // Truncated payload
        fs::write(store.cache_path(), &valid[..valid.len() - 3]).unwrap();
        assert!(
            store
                .load_verified()
                .expect_err("truncated payload rejected")
                .contains("length mismatch")
        );

        // Trailing garbage bytes
        let mut trailing = valid;
        trailing.push(0xAA);
        fs::write(store.cache_path(), &trailing).unwrap();
        assert!(
            store
                .load_verified()
                .expect_err("trailing garbage rejected")
                .contains("length mismatch")
        );

        assert_eq!(store.stats().rejected_corrupt, 5);
    }

    #[test]
    fn oversized_payload_rejected_on_save_decode_and_disk_load() {
        let (_temp, root) = canonical_tempdir();
        let store = PipelineCacheStore::open(&root, sample_key()).expect("open store");

        // 1. Oversized payload on save_atomic (> 32 MiB)
        let oversized = vec![0u8; MAX_PIPELINE_CACHE_BYTES + 1];
        let err = store
            .save_atomic(&oversized)
            .expect_err("oversized save must fail");
        assert!(err.contains("exceeds"));
        assert!(!store.cache_path().exists());

        // 2. Header declaring oversized payload length in decode_pipeline_cache_envelope
        let mut crafted = vec![0u8; PIPELINE_CACHE_HEADER_BYTES];
        crafted[0..5].copy_from_slice(PIPELINE_CACHE_MAGIC);
        crafted[5..9].copy_from_slice(&PIPELINE_CACHE_FORMAT_VERSION.to_le_bytes());
        crafted[41..49].copy_from_slice(&(MAX_PIPELINE_CACHE_BYTES as u64 + 1).to_le_bytes());
        assert!(
            decode_pipeline_cache_envelope(&crafted)
                .expect_err("oversized declared length rejected")
                .contains("exceeds")
        );

        // 3. Oversized file on disk rejected before reading into memory
        let file = fs::File::create(store.cache_path()).expect("create sparse file");
        file.set_len(MAX_PIPELINE_CACHE_ENVELOPE_BYTES + 1)
            .expect("extend file length");
        drop(file);
        assert!(
            store
                .load_verified()
                .expect_err("oversized on-disk file rejected")
                .contains("exceeds")
        );
        assert_eq!(store.stats().rejected_corrupt, 1);
    }

    #[test]
    fn deterministic_adapter_key_hashing_and_domain_separation() {
        let k1 = sample_key();
        let k2 = sample_key();
        let h1 = k1.cache_key_hash();
        assert_eq!(h1, k2.cache_key_hash());
        assert_eq!(h1.len(), 64);
        assert!(
            h1.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );

        // Changing any individual field changes the hash.
        let mut diff_backend = k1.clone();
        diff_backend.backend = "dx12".into();
        assert_ne!(h1, diff_backend.cache_key_hash());

        let mut diff_vendor = k1.clone();
        diff_vendor.vendor_id += 1;
        assert_ne!(h1, diff_vendor.cache_key_hash());

        let mut diff_device = k1.clone();
        diff_device.device_id += 1;
        assert_ne!(h1, diff_device.cache_key_hash());

        let mut diff_driver = k1.clone();
        diff_driver.driver_info.push_str(".1");
        assert_ne!(h1, diff_driver.cache_key_hash());

        let mut diff_shader = k1.clone();
        diff_shader.engine_shader_fingerprint = "kiln-shaders-v2".into();
        assert_ne!(h1, diff_shader.cache_key_hash());

        // Length-prefixed encoding prevents boundary concatenation collisions.
        let split_a = PipelineCacheKey::new("vulkan", 1, 2, "ab", "c");
        let split_b = PipelineCacheKey::new("vulkan", 1, 2, "a", "bc");
        assert_ne!(split_a.cache_key_hash(), split_b.cache_key_hash());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_cache_dir_and_cache_file_are_rejected() {
        use std::os::unix::fs::symlink;

        let (_temp, root) = canonical_tempdir();
        let real_dir = root.join("real");
        fs::create_dir_all(&real_dir).unwrap();

        // 1. Symlink as cache_dir is rejected by open()
        let link_dir = root.join("link-dir");
        symlink(&real_dir, &link_dir).unwrap();
        let dir_err = PipelineCacheStore::open(&link_dir, sample_key())
            .expect_err("symlink cache dir must be rejected");
        assert!(dir_err.to_ascii_lowercase().contains("symlink"));

        // 2. Symlink at cache_path is rejected by load_verified, save_atomic, and clear
        let store = PipelineCacheStore::open(&real_dir, sample_key()).expect("open real store");
        let outside_file = root.join("outside.kplc");
        let valid_envelope = encode_pipeline_cache_envelope(b"sneaky-payload").unwrap();
        fs::write(&outside_file, &valid_envelope).unwrap();
        symlink(&outside_file, store.cache_path()).unwrap();

        assert!(
            store
                .load_verified()
                .expect_err("symlink cache file rejected on load")
                .to_ascii_lowercase()
                .contains("symlink")
        );
        assert!(
            store
                .save_atomic(b"new-payload")
                .expect_err("symlink cache file rejected on save")
                .to_ascii_lowercase()
                .contains("symlink")
        );
        assert!(
            store
                .clear()
                .expect_err("symlink cache file rejected on clear")
                .to_ascii_lowercase()
                .contains("symlink")
        );
        // Outside target must remain untouched.
        assert_eq!(fs::read(&outside_file).unwrap(), valid_envelope);
    }

    #[test]
    fn linux_cache_root_and_os_managed_backend_helpers() {
        assert_eq!(
            linux_cache_root(
                Some(OsString::from("/tmp/xdg")),
                Some(OsString::from("/home/a"))
            )
            .unwrap(),
            PathBuf::from("/tmp/xdg")
        );
        assert_eq!(
            linux_cache_root(Some(OsString::new()), Some(OsString::from("/home/a"))).unwrap(),
            PathBuf::from("/home/a/.cache")
        );
        assert_eq!(
            linux_cache_root(None, Some(OsString::from("/home/a"))).unwrap(),
            PathBuf::from("/home/a/.cache")
        );
        assert!(linux_cache_root(None, None).is_err());

        assert!(is_os_managed_backend(wgpu::Backend::Metal));
        assert!(is_os_managed_backend(wgpu::Backend::BrowserWebGpu));
        assert!(!is_os_managed_backend(wgpu::Backend::Vulkan));
        assert!(!is_os_managed_backend(wgpu::Backend::Dx12));
        assert!(!is_os_managed_backend(wgpu::Backend::Gl));
        assert_eq!(wgpu_backend_name(wgpu::Backend::Vulkan), "vulkan");
        assert_eq!(wgpu_backend_name(wgpu::Backend::Metal), "metal");
        assert_eq!(wgpu_backend_name(wgpu::Backend::Dx12), "dx12");
        assert_eq!(wgpu_backend_name(wgpu::Backend::BrowserWebGpu), "webgpu");
    }

    #[test]
    fn desktop_pipeline_cache_attaches_to_scene_renderer_and_handles_os_managed_metal() {
        let (_temp, root) = canonical_tempdir();
        let mut controller = DesktopPipelineCache::with_dir(root.clone());

        let renderer = pollster::block_on(
            engine_render::SceneRenderer::create_native_offscreen_with_pipeline_cache(
                [64, 64],
                false,
                |device, info| controller.attach_for_renderer(device, info),
            ),
        )
        .expect("offscreen renderer with DesktopPipelineCache hook");

        let info = renderer.adapter_info();
        let derived_key =
            PipelineCacheKey::from_adapter_info(info, engine_render::engine_shader_fingerprint());
        assert_eq!(derived_key.backend, wgpu_backend_name(info.backend));
        assert_eq!(derived_key.vendor_id, info.vendor);
        assert_eq!(derived_key.device_id, info.device);
        assert_eq!(
            derived_key.engine_shader_fingerprint,
            engine_render::engine_shader_fingerprint()
        );

        let caps: serde_json::Value =
            serde_json::from_str(&renderer.capabilities_json()).expect("capabilities JSON");
        let telemetry = controller.telemetry(Some(&renderer));

        assert_eq!(caps["pipeline_cache"]["supported"], telemetry["supported"]);
        assert_eq!(caps["pipeline_cache"]["active"], telemetry["active"]);
        assert_eq!(
            caps["pipeline_cache"]["os_managed"],
            telemetry["os_managed"]
        );
        assert_eq!(
            caps["pipeline_cache"]["loaded_bytes"],
            telemetry["loaded_bytes"]
        );

        if is_os_managed_backend(info.backend) {
            assert_eq!(telemetry["os_managed"], true);
            assert_eq!(telemetry["active"], false);
            assert_eq!(telemetry["loaded_bytes"], 0);
            assert_eq!(telemetry["loaded_from_disk"], false);
            assert!(controller.store().is_none());
            assert_eq!(
                controller
                    .persist_from_renderer(&renderer)
                    .expect("os-managed persist is a safe no-op"),
                None
            );
            assert!(
                !root.exists(),
                "OS-managed backend (Metal) must not create disk cache files"
            );
        } else {
            assert_eq!(telemetry["os_managed"], false);
            let store = controller
                .store()
                .expect("non-OS-managed backend opens disk PipelineCacheStore");
            assert_eq!(store.key().cache_key_hash(), derived_key.cache_key_hash());
            assert_eq!(telemetry["cache_key"], derived_key.cache_key_hash());
            let _ = controller
                .persist_from_renderer(&renderer)
                .expect("persist_from_renderer succeeds cleanly");
        }
    }
}
