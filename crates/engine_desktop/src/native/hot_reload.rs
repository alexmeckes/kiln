//! Opt-in dev live scene hot-reload for the native desktop player.
//!
//! Polls a watched authored scene JSON file under strict byte bounds (<= 8 MiB)
//! and supports manual `F6` reloads. Candidate scenes are parsed, validated, and
//! built before replacing the active `PlayerRuntime::Scene` so broken edits never
//! crash or corrupt the running session.
use super::PlayerRuntime;
use crate::Result;
use engine_model::Scene;
use engine_runtime::presentation::PresentationHistory;
use serde::Serialize;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

pub const DEFAULT_HOT_RELOAD_POLL_MS: u64 = 250;
pub const MIN_HOT_RELOAD_POLL_MS: u64 = 1;
pub const MAX_HOT_RELOAD_POLL_MS: u64 = 60_000;
pub const MAX_HOT_RELOAD_SCENE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_HOT_RELOAD_ERROR_CHARS: usize = 160;

/// Validated configuration for opt-in live desktop scene hot-reload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotReloadConfig {
    pub scene_path: PathBuf,
    pub poll_interval_ms: u64,
    pub hot_reload_assets: Option<PathBuf>,
}

impl HotReloadConfig {
    pub fn new(scene_path: PathBuf) -> Result<Self> {
        Self::with_poll_interval_ms(scene_path, DEFAULT_HOT_RELOAD_POLL_MS)
    }

    pub fn with_poll_interval_ms(scene_path: PathBuf, poll_interval_ms: u64) -> Result<Self> {
        Self::with_options(scene_path, poll_interval_ms, None)
    }

    pub fn with_options(
        scene_path: PathBuf,
        poll_interval_ms: u64,
        hot_reload_assets: Option<PathBuf>,
    ) -> Result<Self> {
        let config = Self {
            scene_path,
            poll_interval_ms,
            hot_reload_assets,
        };
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        if self.scene_path.as_os_str().is_empty() {
            return Err("Hot-reload scene path cannot be empty".into());
        }
        if !(MIN_HOT_RELOAD_POLL_MS..=MAX_HOT_RELOAD_POLL_MS).contains(&self.poll_interval_ms) {
            return Err(format!(
                "Hot-reload poll interval must be within {MIN_HOT_RELOAD_POLL_MS}..={MAX_HOT_RELOAD_POLL_MS} ms"
            ));
        }
        let meta = fs::metadata(&self.scene_path).map_err(|error| {
            format!(
                "Hot-reload scene path '{}' is not accessible: {error}",
                self.scene_path.display()
            )
        })?;
        if !meta.is_file() {
            return Err(format!(
                "Hot-reload scene path '{}' must be an ordinary file",
                self.scene_path.display()
            ));
        }
        if meta.len() > MAX_HOT_RELOAD_SCENE_BYTES as u64 {
            return Err(format!(
                "Hot-reload scene exceeds {MAX_HOT_RELOAD_SCENE_BYTES} byte limit"
            ));
        }
        if let Some(assets_dir) = &self.hot_reload_assets {
            crate::package::validate_hot_reload_assets_dir(assets_dir)?;
        }
        Ok(())
    }
}

/// Host-only diagnostics for opt-in live scene hot-reload.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct HotReloadStats {
    pub watched_path: String,
    pub reloads_succeeded: u64,
    pub reloads_failed: u64,
    pub last_status: Option<String>,
    pub last_error: Option<String>,
}

/// Write compact hot-reload telemetry for the host F3 diagnostics HUD into `out`
/// without allocating once `out` has sufficient capacity.
pub fn write_hot_reload_hud_line(out: &mut String, stats: &HotReloadStats) {
    use std::fmt::Write as _;
    out.clear();
    let _ = write!(
        out,
        "HOTRELOAD OK:{} ERR:{}",
        stats.reloads_succeeded, stats.reloads_failed
    );
}

/// Format compact hot-reload telemetry for the host F3 diagnostics HUD.
pub fn format_hot_reload_hud_line(stats: &HotReloadStats) -> String {
    let mut out = String::with_capacity(32);
    write_hot_reload_hud_line(&mut out, stats);
    out
}

/// Tracks `(modified_time, byte_len, content_hash)` of a watched authored scene
/// file and yields parsed candidate `Scene` values when the file changes or on
/// explicit `F6` manual reload.
#[derive(Debug)]
pub struct SceneHotReloader {
    config: HotReloadConfig,
    last_poll: Option<Instant>,
    last_modified: Option<SystemTime>,
    last_byte_len: Option<u64>,
    last_content_hash: Option<String>,
    stats: HotReloadStats,
}

impl SceneHotReloader {
    pub fn new(config: HotReloadConfig) -> Result<Self> {
        config.validate()?;
        let (modified, byte_len, bytes) = read_bounded_scene_file(&config.scene_path)?;
        let hash = crate::digest(&bytes);
        let stats = HotReloadStats {
            watched_path: config.scene_path.display().to_string(),
            reloads_succeeded: 0,
            reloads_failed: 0,
            last_status: Some("watching".into()),
            last_error: None,
        };
        Ok(Self {
            config,
            last_poll: None,
            last_modified: modified,
            last_byte_len: Some(byte_len),
            last_content_hash: Some(hash),
            stats,
        })
    }

    pub fn config(&self) -> &HotReloadConfig {
        &self.config
    }

    pub fn stats(&self) -> &HotReloadStats {
        &self.stats
    }

    /// Poll the watched scene file if `poll_interval_ms` has elapsed since the
    /// previous poll. Returns `None` when no interval has elapsed or when the
    /// file's `(modified_time, byte_len, content_hash)` is unchanged.
    pub fn poll_if_changed(&mut self, now: Instant) -> Option<Result<Scene>> {
        let interval = Duration::from_millis(self.config.poll_interval_ms);
        if self
            .last_poll
            .is_some_and(|previous| now.saturating_duration_since(previous) < interval)
        {
            return None;
        }
        self.last_poll = Some(now);

        let meta = match fs::metadata(&self.config.scene_path) {
            Ok(meta) => meta,
            Err(error) => {
                let marker = format!("io:{error}");
                if self.last_content_hash.as_deref() == Some(marker.as_str()) {
                    return None;
                }
                self.last_modified = None;
                self.last_byte_len = None;
                self.last_content_hash = Some(marker);
                return Some(Err(format!(
                    "Failed to stat hot-reload scene '{}': {error}",
                    self.config.scene_path.display()
                )));
            }
        };

        let modified = meta.modified().ok();
        let byte_len = meta.len();
        if modified == self.last_modified && Some(byte_len) == self.last_byte_len {
            return None;
        }

        let (fresh_modified, fresh_len, bytes) =
            match read_bounded_scene_file(&self.config.scene_path) {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    let marker = format!("read:{error}");
                    self.last_modified = modified;
                    self.last_byte_len = Some(byte_len);
                    if self.last_content_hash.as_deref() == Some(marker.as_str()) {
                        return None;
                    }
                    self.last_content_hash = Some(marker);
                    return Some(Err(error));
                }
            };

        let hash = crate::digest(&bytes);
        self.last_modified = fresh_modified;
        self.last_byte_len = Some(fresh_len);
        if self.last_content_hash.as_deref() == Some(hash.as_str()) {
            return None;
        }
        self.last_content_hash = Some(hash);
        Some(parse_scene_bytes(&bytes))
    }

    /// Force an immediate bounded read and parse of the watched scene file
    /// (used for manual `F6` hot-reload).
    pub fn force_read(&mut self) -> Result<Scene> {
        let (modified, byte_len, bytes) = read_bounded_scene_file(&self.config.scene_path)?;
        self.last_modified = modified;
        self.last_byte_len = Some(byte_len);
        self.last_content_hash = Some(crate::digest(&bytes));
        parse_scene_bytes(&bytes)
    }

    pub fn record_success(&mut self, status: impl Into<String>) {
        self.stats.reloads_succeeded = self.stats.reloads_succeeded.saturating_add(1);
        self.stats.last_status = Some(sanitize_bounded(&status.into(), 64));
        self.stats.last_error = None;
    }

    pub fn record_failure(&mut self, error: &str) -> String {
        self.stats.reloads_failed = self.stats.reloads_failed.saturating_add(1);
        let bounded = sanitize_bounded(error, MAX_HOT_RELOAD_ERROR_CHARS);
        self.stats.last_status = Some("rollback".into());
        self.stats.last_error = Some(bounded.clone());
        bounded
    }
}

/// Atomically validate and swap a candidate scene into `runtime` and snap
/// `presentation` only when every parse and validation check succeeds.
/// On failure, `runtime` and `presentation` remain completely untouched.
pub fn apply_hot_reload_scene(
    reloader: &mut SceneHotReloader,
    runtime: &mut PlayerRuntime,
    presentation: &mut PresentationHistory,
    scene_result: Result<Scene>,
) -> Result<()> {
    match scene_result.and_then(|scene| runtime.hot_reload_candidate(scene)) {
        Ok(candidate) => {
            *runtime = candidate;
            presentation.snap(runtime.engine());
            reloader.record_success(format!("tick {}", runtime.engine().tick()));
            Ok(())
        }
        Err(error) => Err(reloader.record_failure(&error)),
    }
}

fn read_bounded_scene_file(path: &Path) -> Result<(Option<SystemTime>, u64, Vec<u8>)> {
    let meta = fs::metadata(path).map_err(|error| {
        format!(
            "Failed to inspect hot-reload scene '{}': {error}",
            path.display()
        )
    })?;
    if !meta.is_file() {
        return Err(format!(
            "Hot-reload scene '{}' must be an ordinary file",
            path.display()
        ));
    }
    if meta.len() > MAX_HOT_RELOAD_SCENE_BYTES as u64 {
        return Err(format!(
            "Hot-reload scene exceeds {MAX_HOT_RELOAD_SCENE_BYTES} byte limit"
        ));
    }
    let file = fs::File::open(path).map_err(|error| {
        format!(
            "Failed to open hot-reload scene '{}': {error}",
            path.display()
        )
    })?;
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(MAX_HOT_RELOAD_SCENE_BYTES));
    file.take((MAX_HOT_RELOAD_SCENE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            format!(
                "Failed to read hot-reload scene '{}': {error}",
                path.display()
            )
        })?;
    if bytes.len() > MAX_HOT_RELOAD_SCENE_BYTES {
        return Err(format!(
            "Hot-reload scene exceeds {MAX_HOT_RELOAD_SCENE_BYTES} byte limit"
        ));
    }
    let byte_len = bytes.len() as u64;
    Ok((meta.modified().ok(), byte_len, bytes))
}

fn parse_scene_bytes(bytes: &[u8]) -> Result<Scene> {
    if bytes.len() > MAX_HOT_RELOAD_SCENE_BYTES {
        return Err(format!(
            "Hot-reload scene exceeds {MAX_HOT_RELOAD_SCENE_BYTES} byte limit"
        ));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| "Hot-reload scene file must be valid UTF-8".to_owned())?;
    engine_runtime::parse_scene(text).map_err(|diagnostics| {
        if let Some(first) = diagnostics.first() {
            format!(
                "Invalid scene ({} at {}): {}",
                first.code, first.path, first.message
            )
        } else {
            "Invalid scene document".into()
        }
    })
}

fn sanitize_bounded(text: &str, max_chars: usize) -> String {
    let cleaned: String = text
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_owned()
    } else {
        let mut out: String = trimmed.chars().take(max_chars.saturating_sub(3)).collect();
        out.push_str("...");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{InputState, ValidationPolicy};
    use engine_runtime::Simulation;
    use serde_json::json;

    fn sample_scene_json(label: &str, entity_count: usize) -> String {
        let mut entities = serde_json::Map::new();
        for idx in 0..entity_count {
            let id = format!("00000000-0000-4000-8000-{:012}", idx + 1);
            entities.insert(
                id,
                json!({
                    "label": format!("Entity {idx}"),
                    "components": {}
                }),
            );
        }
        json!({
            "schema_version": 1,
            "id": "00000000-0000-4000-8000-000000000000",
            "label": label,
            "entities": entities,
        })
        .to_string()
    }

    #[test]
    fn hot_reload_config_validates_bounds_and_paths() {
        let temp = tempfile::tempdir().unwrap();
        let scene_path = temp.path().join("scene.json");
        fs::write(&scene_path, sample_scene_json("Valid", 1)).unwrap();

        let cfg = HotReloadConfig::new(scene_path.clone()).unwrap();
        assert_eq!(cfg.scene_path, scene_path);
        assert_eq!(cfg.poll_interval_ms, DEFAULT_HOT_RELOAD_POLL_MS);

        // Empty path, missing path, directory path rejected
        assert!(HotReloadConfig::new(PathBuf::new()).is_err());
        assert!(HotReloadConfig::new(temp.path().join("missing.json")).is_err());
        assert!(HotReloadConfig::new(temp.path().to_path_buf()).is_err());

        // Poll interval bounds rejected
        assert!(HotReloadConfig::with_poll_interval_ms(scene_path.clone(), 0).is_err());
        assert!(
            HotReloadConfig::with_poll_interval_ms(scene_path, MAX_HOT_RELOAD_POLL_MS + 1).is_err()
        );

        // Oversized (> 8 MiB) file rejected
        let big_path = temp.path().join("big.json");
        fs::write(&big_path, vec![b' '; MAX_HOT_RELOAD_SCENE_BYTES + 1]).unwrap();
        assert!(HotReloadConfig::new(big_path).is_err());

        // Optional hot-reload assets directory validated as existing ordinary non-symlink dir
        let assets_dir = temp.path().join("assets");
        fs::create_dir(&assets_dir).unwrap();
        let with_assets = HotReloadConfig::with_options(
            temp.path().join("scene.json"),
            100,
            Some(assets_dir.clone()),
        )
        .unwrap();
        assert_eq!(with_assets.poll_interval_ms, 100);
        assert_eq!(
            with_assets.hot_reload_assets.as_deref(),
            Some(assets_dir.as_path())
        );

        assert!(
            HotReloadConfig::with_options(
                temp.path().join("scene.json"),
                100,
                Some(PathBuf::new()),
            )
            .is_err()
        );
        assert!(
            HotReloadConfig::with_options(
                temp.path().join("scene.json"),
                100,
                Some(temp.path().join("missing-assets")),
            )
            .is_err()
        );
        assert!(
            HotReloadConfig::with_options(
                temp.path().join("scene.json"),
                100,
                Some(temp.path().join("scene.json")),
            )
            .is_err()
        );
        #[cfg(unix)]
        {
            let linked = temp.path().join("linked-assets");
            std::os::unix::fs::symlink(&assets_dir, &linked).unwrap();
            assert!(
                HotReloadConfig::with_options(temp.path().join("scene.json"), 100, Some(linked),)
                    .is_err()
            );
        }
    }

    #[test]
    fn hot_reload_valid_edit_atomically_swaps_and_preserves_seed_and_policy() {
        let temp = tempfile::tempdir().unwrap();
        let scene_path = temp.path().join("scene.json");
        let initial_json = sample_scene_json("Initial", 1);
        fs::write(&scene_path, &initial_json).unwrap();

        let mut runtime = PlayerRuntime::Scene(Box::new(
            Simulation::from_json(&initial_json, 77, false).unwrap(),
        ));
        let periodic = ValidationPolicy::Periodic { every: 120 };
        runtime.set_validation_policy(periodic).unwrap();
        runtime.step(InputState::default()).unwrap();
        runtime.step(InputState::default()).unwrap();
        assert_eq!(runtime.engine().tick(), 2);

        let mut presentation = PresentationHistory::default();
        presentation.set_enabled(true, runtime.engine());
        let snaps_before = presentation.status().snaps;

        let mut reloader = SceneHotReloader::new(
            HotReloadConfig::with_poll_interval_ms(scene_path.clone(), 50).unwrap(),
        )
        .unwrap();
        let t0 = Instant::now();
        assert!(reloader.poll_if_changed(t0).is_none());

        // Write updated valid scene with 3 entities
        let updated_json = sample_scene_json("Reloaded Scene With Three Entities", 3);
        fs::write(&scene_path, &updated_json).unwrap();

        // Still inside poll interval -> None
        assert!(
            reloader
                .poll_if_changed(t0 + Duration::from_millis(10))
                .is_none()
        );

        // After poll interval -> yields updated Scene
        let scene_result = reloader
            .poll_if_changed(t0 + Duration::from_millis(60))
            .expect("changed scene should trigger poll");
        apply_hot_reload_scene(&mut reloader, &mut runtime, &mut presentation, scene_result)
            .unwrap();

        assert_eq!(runtime.engine().seed(), 77);
        assert_eq!(runtime.engine().validation_policy(), periodic);
        assert_eq!(runtime.engine().tick(), 0);
        assert_eq!(runtime.engine().presentation_ref().len(), 3);
        assert!(presentation.status().snaps > snaps_before);
        assert_eq!(reloader.stats().reloads_succeeded, 1);
        assert_eq!(reloader.stats().reloads_failed, 0);
        assert_eq!(reloader.stats().last_error, None);
        assert_eq!(
            format_hot_reload_hud_line(reloader.stats()),
            "HOTRELOAD OK:1 ERR:0"
        );
    }

    #[test]
    fn hot_reload_invalid_edits_rollback_and_next_valid_save_recovers() {
        let temp = tempfile::tempdir().unwrap();
        let scene_path = temp.path().join("scene.json");
        let initial_json = sample_scene_json("Stable", 1);
        fs::write(&scene_path, &initial_json).unwrap();

        let mut runtime = PlayerRuntime::Scene(Box::new(
            Simulation::from_json(&initial_json, 19, false).unwrap(),
        ));
        runtime.step(InputState::default()).unwrap();
        let stable_hash = runtime.engine().state_hash().unwrap();
        let stable_tick = runtime.engine().tick();

        let mut presentation = PresentationHistory::default();
        presentation.set_enabled(true, runtime.engine());

        let mut reloader = SceneHotReloader::new(
            HotReloadConfig::with_poll_interval_ms(scene_path.clone(), 50).unwrap(),
        )
        .unwrap();
        let t0 = Instant::now();
        assert!(reloader.poll_if_changed(t0).is_none());

        // 1) Broken JSON syntax -> rolls back and leaves active simulation untouched
        fs::write(&scene_path, "{ not valid json !!!").unwrap();
        let bad_json = reloader
            .poll_if_changed(t0 + Duration::from_millis(60))
            .expect("broken JSON edit detected");
        assert!(
            apply_hot_reload_scene(&mut reloader, &mut runtime, &mut presentation, bad_json)
                .is_err()
        );
        assert_eq!(runtime.engine().state_hash().unwrap(), stable_hash);
        assert_eq!(runtime.engine().tick(), stable_tick);
        assert_eq!(reloader.stats().reloads_succeeded, 0);
        assert_eq!(reloader.stats().reloads_failed, 1);
        assert!(reloader.stats().last_error.is_some());

        // Unchanged broken file does not spam duplicate failures
        assert!(
            reloader
                .poll_if_changed(t0 + Duration::from_millis(120))
                .is_none()
        );

        // 2) Schema-invalid scene (bad schema_version) -> rolls back cleanly
        fs::write(
            &scene_path,
            json!({
                "schema_version": 999,
                "id": "00000000-0000-4000-8000-000000000001",
                "label": "Wrong Schema Version",
                "entities": {}
            })
            .to_string(),
        )
        .unwrap();
        let bad_schema = reloader
            .poll_if_changed(t0 + Duration::from_millis(180))
            .expect("schema-invalid edit detected");
        assert!(
            apply_hot_reload_scene(&mut reloader, &mut runtime, &mut presentation, bad_schema)
                .is_err()
        );
        assert_eq!(runtime.engine().state_hash().unwrap(), stable_hash);
        assert_eq!(runtime.engine().tick(), stable_tick);
        assert_eq!(reloader.stats().reloads_failed, 2);
        assert_eq!(
            format_hot_reload_hud_line(reloader.stats()),
            "HOTRELOAD OK:0 ERR:2"
        );

        // 3) Next valid save recovers automatically and clears last_error
        let recovered_json = sample_scene_json("Recovered Scene", 2);
        fs::write(&scene_path, &recovered_json).unwrap();
        let recovered = reloader
            .poll_if_changed(t0 + Duration::from_millis(240))
            .expect("recovered valid edit detected");
        apply_hot_reload_scene(&mut reloader, &mut runtime, &mut presentation, recovered).unwrap();

        assert_eq!(runtime.engine().presentation_ref().len(), 2);
        assert_eq!(reloader.stats().reloads_succeeded, 1);
        assert_eq!(reloader.stats().reloads_failed, 2);
        assert_eq!(reloader.stats().last_error, None);
        assert_eq!(
            format_hot_reload_hud_line(reloader.stats()),
            "HOTRELOAD OK:1 ERR:2"
        );
    }

    #[test]
    fn hot_reload_force_read_supports_f6_manual_reload_immediately() {
        let temp = tempfile::tempdir().unwrap();
        let scene_path = temp.path().join("scene.json");
        let initial_json = sample_scene_json("Initial", 1);
        fs::write(&scene_path, &initial_json).unwrap();

        let mut runtime = PlayerRuntime::Scene(Box::new(
            Simulation::from_json(&initial_json, 5, false).unwrap(),
        ));
        runtime.step(InputState::default()).unwrap();
        assert_eq!(runtime.engine().tick(), 1);

        let mut presentation = PresentationHistory::default();
        presentation.set_enabled(true, runtime.engine());

        let mut reloader =
            SceneHotReloader::new(HotReloadConfig::new(scene_path.clone()).unwrap()).unwrap();
        let t0 = Instant::now();
        assert!(reloader.poll_if_changed(t0).is_none());

        // Even without modifying the file or waiting 250ms, F6 force_read reloads cleanly
        let forced = reloader.force_read();
        apply_hot_reload_scene(&mut reloader, &mut runtime, &mut presentation, forced).unwrap();
        assert_eq!(runtime.engine().tick(), 0);
        assert_eq!(reloader.stats().reloads_succeeded, 1);
        assert_eq!(reloader.stats().reloads_failed, 0);

        // Editing the file and hitting F6 immediately inside the poll window picks up the edit
        fs::write(&scene_path, sample_scene_json("Manual F6 Reload", 4)).unwrap();
        let forced_edit = reloader.force_read();
        apply_hot_reload_scene(&mut reloader, &mut runtime, &mut presentation, forced_edit)
            .unwrap();
        assert_eq!(runtime.engine().presentation_ref().len(), 4);
        assert_eq!(reloader.stats().reloads_succeeded, 2);
    }
}
