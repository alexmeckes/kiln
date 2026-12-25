//! Build cache inspection, stale-artifact LRU pruning, and cleanup for Kiln projects and SDKs.
//!
//! Cargo never garbage-collects old hashed artifacts in `deps/` and `examples/`, and repeated
//! game builds/verifications accumulate historical `.engine/builds/` and `.engine/evidence/`
//! directories. This module provides safe, symlink-proof visibility and bounded retention across:
//! - Project caches: `.engine/target`, `.engine/desktop-target`, `.engine/builds`, `.engine/evidence`
//! - Shared SDK caches: `<sdk>/.engine-cache/{build,build-wasm,build-desktop,build-dylib,build-mobile}`
//! - OS shared build cache: `~/Library/Caches/kiln/build-cache` (or platform equivalent)
//! - Optional SDK `target/` (only when explicitly requested)

use super::{cargo, has_manifest, manifest};
use crate::CliError;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

/// Opt-out environment variable disabling automatic post-build historical build pruning.
pub const DISABLE_AUTO_PRUNE_ENV: &str = "ENGINE_DISABLE_AUTO_PRUNE";
/// Default maximum age in days for stale Cargo `deps/`/`examples/`/`incremental/` artifacts.
pub const DEFAULT_PRUNE_DAYS: u32 = 7;
/// Default number of newest non-active historical builds retained in `.engine/builds/`.
pub const DEFAULT_KEEP_BUILDS: usize = 2;
/// Default number of newest non-active historical builds retained by automatic post-build pruning.
pub const DEFAULT_AUTO_KEEP_BUILDS: usize = 3;
/// Default number of newest runs retained in `.engine/evidence/`.
pub const DEFAULT_KEEP_EVIDENCE: usize = 3;
const STALE_STAGING_AGE: Duration = Duration::from_secs(3600);
const MAX_REPORTED_ACTIONS: usize = 64;

#[derive(Clone, Debug)]
pub struct CacheStatusOptions {
    pub project: PathBuf,
    pub include_sdk_target: bool,
}

#[derive(Clone, Debug)]
pub struct CachePruneOptions {
    pub project: PathBuf,
    pub days: u32,
    pub keep_builds: usize,
    pub keep_evidence: usize,
    pub max_gb: Option<f64>,
    pub shared: bool,
    pub include_sdk_target: bool,
    pub dry_run: bool,
}

#[derive(Clone, Debug)]
pub struct CacheCleanOptions {
    pub project: PathBuf,
    pub project_caches: bool,
    pub shared: bool,
    pub evidence: bool,
    pub sdk_target: bool,
    pub dry_run: bool,
}

#[derive(Clone, Debug, Default)]
struct DiscoveredCaches {
    project_root: Option<PathBuf>,
    sdk_root: Option<PathBuf>,
    project_target: Option<PathBuf>,
    project_desktop_target: Option<PathBuf>,
    project_builds: Option<PathBuf>,
    project_evidence: Option<PathBuf>,
    protected_build_ids: BTreeSet<String>,
    shared_sdk_dirs: Vec<(&'static str, PathBuf)>,
    os_cache_root: Option<PathBuf>,
    sdk_target: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DirStats {
    bytes: u64,
    files: u64,
}

#[derive(Clone, Debug)]
struct TimedEntry {
    path: PathBuf,
    modified: SystemTime,
    is_dir: bool,
}

fn env_flag_enabled(value: Option<&std::ffi::OsStr>) -> bool {
    let Some(raw) = value.and_then(|v| v.to_str()) else {
        return false;
    };
    let trimmed = raw.trim();
    !trimmed.is_empty()
        && !trimmed.eq_ignore_ascii_case("0")
        && !trimmed.eq_ignore_ascii_case("false")
        && !trimmed.eq_ignore_ascii_case("no")
        && !trimmed.eq_ignore_ascii_case("off")
}

fn bytes_to_mb(bytes: u64) -> f64 {
    ((bytes as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

fn dir_stats(root: &Path) -> DirStats {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return DirStats::default();
    };
    if meta.file_type().is_symlink() {
        return DirStats::default();
    }
    if meta.is_file() {
        return DirStats {
            bytes: meta.len(),
            files: 1,
        };
    }
    if !meta.is_dir() {
        return DirStats::default();
    }
    let mut total = DirStats::default();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                total.bytes = total.bytes.saturating_add(meta.len());
                total.files = total.files.saturating_add(1);
            }
        }
    }
    total
}

fn collect_protected_build_ids(project_root: &Path) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for file in [
        ".engine/build-status.json",
        ".engine/build-status-dev.json",
        ".engine/build-status-release.json",
    ] {
        let path = project_root.join(file);
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        if let Some(id) = value.get("build_id").and_then(Value::as_str)
            && !id.is_empty()
        {
            ids.insert(id.to_owned());
        }
        if let Some(retained) = value.get("retained_profiles").and_then(Value::as_object) {
            for entry in retained.values() {
                if let Some(id) = entry.get("build_id").and_then(Value::as_str)
                    && !id.is_empty()
                {
                    ids.insert(id.to_owned());
                }
            }
        }
    }
    ids
}

fn looks_like_sdk_root(path: &Path) -> bool {
    path.join("crates/engine_cli/Cargo.toml").is_file()
        && path.join("crates/engine_render/Cargo.toml").is_file()
}

fn discover_caches_with_os(
    project: &Path,
    include_sdk_target: bool,
    os_cache_root: Option<PathBuf>,
) -> DiscoveredCaches {
    let mut out = DiscoveredCaches {
        os_cache_root,
        ..Default::default()
    };
    let resolved_project = fs::canonicalize(project).unwrap_or_else(|_| project.to_path_buf());

    if has_manifest(&resolved_project)
        && let Ok((root, parsed)) = manifest(&resolved_project)
    {
        out.project_root = Some(root.clone());
        out.protected_build_ids = collect_protected_build_ids(&root);
        out.project_target = Some(root.join(".engine/target"));
        out.project_desktop_target = Some(root.join(".engine/desktop-target"));
        out.project_builds = Some(root.join(".engine/builds"));
        out.project_evidence = Some(root.join(".engine/evidence"));
        if !parsed.engine_path.as_os_str().is_empty() {
            let candidate = if parsed.engine_path.is_absolute() {
                parsed.engine_path.clone()
            } else {
                root.join(&parsed.engine_path)
            };
            if let Ok(canon) = fs::canonicalize(&candidate) {
                out.sdk_root = Some(canon);
            } else if candidate.exists() {
                out.sdk_root = Some(candidate);
            }
        }
    }
    if out.project_root.is_none() && resolved_project.join(".engine").is_dir() {
        out.project_root = Some(resolved_project.clone());
        out.protected_build_ids = collect_protected_build_ids(&resolved_project);
        out.project_target = Some(resolved_project.join(".engine/target"));
        out.project_desktop_target = Some(resolved_project.join(".engine/desktop-target"));
        out.project_builds = Some(resolved_project.join(".engine/builds"));
        out.project_evidence = Some(resolved_project.join(".engine/evidence"));
    }

    if out.sdk_root.is_none() && looks_like_sdk_root(&resolved_project) {
        out.sdk_root = Some(resolved_project);
    }

    if let Some(sdk) = &out.sdk_root {
        for (label, rel) in [
            ("sdk_build", ".engine-cache/build"),
            ("sdk_build_wasm", ".engine-cache/build-wasm"),
            ("sdk_build_desktop", ".engine-cache/build-desktop"),
            ("sdk_build_dylib", ".engine-cache/build-dylib"),
            ("sdk_build_mobile", ".engine-cache/build-mobile"),
        ] {
            out.shared_sdk_dirs.push((label, sdk.join(rel)));
        }
        if include_sdk_target {
            out.sdk_target = Some(sdk.join("target"));
        }
    }
    out
}

fn dir_latest_mtime(dir: &Path, fallback: SystemTime) -> SystemTime {
    let mut latest: Option<SystemTime> = None;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file()
                && let Ok(m) = meta.modified()
            {
                latest = Some(latest.map_or(m, |prev| prev.max(m)));
            }
        }
    }
    latest.unwrap_or(fallback)
}

fn list_child_entries(dir: &Path) -> Vec<TimedEntry> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let own_modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let is_dir = meta.is_dir();
        let modified = if is_dir {
            dir_latest_mtime(&path, own_modified)
        } else {
            own_modified
        };
        items.push(TimedEntry {
            path,
            modified,
            is_dir,
        });
    }
    items
}

fn is_protected_cargo_meta(file_name: &str) -> bool {
    matches!(
        file_name,
        ".cargo-lock" | "CACHEDIR.TAG" | ".kiln-cache-dir"
    )
}

/// Find `deps`, `examples`, and `incremental` directories inside a Cargo target/build-dir tree.
fn find_cargo_artifact_dirs(root: &Path, max_depth: usize) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut artifact_dirs = Vec::new();
    let mut incremental_dirs = Vec::new();
    if !root.is_dir() || is_symlink(root) {
        return (artifact_dirs, incremental_dirs);
    }
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > max_depth {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_dir() {
                continue;
            }
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            match name_str.as_ref() {
                "deps" | "examples" => artifact_dirs.push(path),
                "incremental" => incremental_dirs.push(path),
                "build" | ".fingerprint" | "tmp" => {}
                _ if depth < max_depth => stack.push((path, depth + 1)),
                _ => {}
            }
        }
    }
    artifact_dirs.sort();
    incremental_dirs.sort();
    (artifact_dirs, incremental_dirs)
}

fn collect_prunable_cargo_files(cargo_roots: &[PathBuf]) -> Vec<TimedEntry> {
    let mut seen_dirs = BTreeSet::new();
    let mut files = Vec::new();
    for root in cargo_roots {
        let Ok(canon) = fs::canonicalize(root) else {
            continue;
        };
        if !seen_dirs.insert(canon.clone()) {
            continue;
        }
        let (artifact_dirs, _) = find_cargo_artifact_dirs(&canon, 4);
        for dir in artifact_dirs {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.file_type().is_symlink() || !meta.is_file() {
                    continue;
                }
                let name = entry.file_name();
                if is_protected_cargo_meta(&name.to_string_lossy()) {
                    continue;
                }
                files.push(TimedEntry {
                    path,
                    modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    is_dir: false,
                });
            }
        }
    }
    files
}

fn remove_entry(path: &Path, is_dir: bool, dry_run: bool) -> Result<(u64, u64, u64), CliError> {
    if is_symlink(path) || !path.exists() {
        return Ok((0, 0, 0));
    }
    let stats = dir_stats(path);
    if !dry_run {
        if is_dir {
            fs::remove_dir_all(path).map_err(|e| CliError::io(path, e))?;
        } else {
            fs::remove_file(path).map_err(|e| CliError::io(path, e))?;
        }
    }
    let removed_dirs = if is_dir { 1 } else { 0 };
    Ok((stats.bytes, stats.files, removed_dirs))
}

/// Report disk usage across project caches, shared SDK build caches, OS build cache,
/// historical `.engine/builds/`, and `.engine/evidence/`.
pub fn status(options: &CacheStatusOptions) -> Result<Value, CliError> {
    status_with_os(options, cargo::resolve_os_cache_root())
}

fn status_with_os(
    options: &CacheStatusOptions,
    os_cache_root: Option<PathBuf>,
) -> Result<Value, CliError> {
    let caches =
        discover_caches_with_os(&options.project, options.include_sdk_target, os_cache_root);
    let mut locations = Vec::new();
    let mut seen_canon = BTreeSet::new();
    let mut total_bytes = 0u64;
    let mut total_files = 0u64;

    let mut push_location = |kind: &str, scope: &str, path: &Path, extra: Option<Value>| {
        let exists = path.exists() && !is_symlink(path);
        if exists
            && let Ok(canon) = fs::canonicalize(path)
            && !seen_canon.insert(canon)
        {
            return;
        }
        let stats = if exists {
            dir_stats(path)
        } else {
            DirStats::default()
        };
        total_bytes = total_bytes.saturating_add(stats.bytes);
        total_files = total_files.saturating_add(stats.files);
        let mut obj = json!({
            "kind": kind,
            "scope": scope,
            "path": path,
            "exists": exists,
            "bytes": stats.bytes,
            "mb": bytes_to_mb(stats.bytes),
            "files": stats.files,
        });
        if let Some(Value::Object(map)) = extra
            && let Some(target) = obj.as_object_mut()
        {
            for (k, v) in map {
                target.insert(k, v);
            }
        }
        locations.push(obj);
    };

    if let Some(p) = &caches.project_target {
        push_location("project_target", "project", p, None);
    }
    if let Some(p) = &caches.project_desktop_target {
        push_location("project_desktop_target", "project", p, None);
    }
    if let Some(p) = &caches.project_builds {
        let entries = list_child_entries(p);
        let mut active_count = 0usize;
        let mut stale_count = 0usize;
        let mut staging_count = 0usize;
        for item in &entries {
            let name = item
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name.starts_with(".staging-") {
                staging_count += 1;
            } else if caches.protected_build_ids.contains(&name) {
                active_count += 1;
            } else {
                stale_count += 1;
            }
        }
        push_location(
            "project_builds",
            "project",
            p,
            Some(json!({
                "total_builds": active_count + stale_count,
                "active_builds": active_count,
                "stale_builds": stale_count,
                "staging_dirs": staging_count,
            })),
        );
    }
    if let Some(p) = &caches.project_evidence {
        let runs = list_child_entries(p).len();
        push_location(
            "project_evidence",
            "project",
            p,
            Some(json!({ "runs": runs })),
        );
    }
    for (kind, path) in &caches.shared_sdk_dirs {
        push_location(kind, "shared_sdk", path, None);
    }
    if let Some(os_dir) = &caches.os_cache_root {
        push_location("os_build_cache", "os_shared", os_dir, None);
    }
    if let Some(sdk_target) = &caches.sdk_target {
        push_location("sdk_target", "sdk", sdk_target, None);
    }

    let mut hints = Vec::new();
    if total_bytes >= 4 * 1024 * 1024 * 1024 {
        hints.push(
            "Run `kiln cache prune --shared --max-gb 6` to trim stale hashed Cargo artifacts while keeping active builds warm.",
        );
    }
    if !options.include_sdk_target
        && caches
            .sdk_root
            .as_ref()
            .is_some_and(|sdk| sdk.join("target").is_dir())
    {
        hints.push(
            "Pass `--include-sdk-target` to inspect the SDK checkout's own `target/` directory.",
        );
    }

    Ok(json!({
        "ok": true,
        "action": "status",
        "project_root": caches.project_root,
        "sdk_root": caches.sdk_root,
        "total_bytes": total_bytes,
        "total_mb": bytes_to_mb(total_bytes),
        "total_files": total_files,
        "locations": locations,
        "hints": hints,
    }))
}

/// Surgically prune stale builds, old verification evidence, and aged/over-budget Cargo artifacts.
pub fn prune(options: &CachePruneOptions) -> Result<Value, CliError> {
    prune_with_os(options, cargo::resolve_os_cache_root(), SystemTime::now())
}

fn prune_with_os(
    options: &CachePruneOptions,
    os_cache_root: Option<PathBuf>,
    now: SystemTime,
) -> Result<Value, CliError> {
    if let Some(max_gb) = options.max_gb
        && (!max_gb.is_finite() || max_gb < 0.0)
    {
        return Err(CliError::new(
            "invalid_max_gb",
            "--max-gb must be a finite non-negative number",
            json!({"max_gb": max_gb}),
        ));
    }

    let caches =
        discover_caches_with_os(&options.project, options.include_sdk_target, os_cache_root);
    let age_cutoff = now
        .checked_sub(Duration::from_secs(u64::from(options.days) * 86_400))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let staging_cutoff = now
        .checked_sub(STALE_STAGING_AGE)
        .unwrap_or(SystemTime::UNIX_EPOCH);

    let mut cargo_roots = Vec::new();
    if let Some(p) = &caches.project_target
        && p.is_dir()
    {
        cargo_roots.push(p.clone());
    }
    if let Some(p) = &caches.project_desktop_target
        && p.is_dir()
    {
        cargo_roots.push(p.clone());
    }
    if options.shared {
        for (_, p) in &caches.shared_sdk_dirs {
            if p.is_dir() {
                cargo_roots.push(p.clone());
            }
        }
        if let Some(p) = &caches.os_cache_root
            && p.is_dir()
        {
            cargo_roots.push(p.clone());
        }
    }
    if options.include_sdk_target
        && let Some(p) = &caches.sdk_target
        && p.is_dir()
    {
        cargo_roots.push(p.clone());
    }

    let mut scope_roots = cargo_roots.clone();
    if let Some(p) = &caches.project_builds
        && p.is_dir()
    {
        scope_roots.push(p.clone());
    }
    if let Some(p) = &caches.project_evidence
        && p.is_dir()
    {
        scope_roots.push(p.clone());
    }

    let before_bytes = total_unique_bytes(&scope_roots);
    struct PruneTracker {
        reclaimed_bytes: u64,
        removed_files: u64,
        removed_dirs: u64,
        actions: Vec<Value>,
        by_category: BTreeMap<&'static str, u64>,
    }
    impl PruneTracker {
        fn record(
            &mut self,
            category: &'static str,
            path: &Path,
            bytes: u64,
            files: u64,
            dirs: u64,
        ) {
            if bytes == 0 && files == 0 && dirs == 0 {
                return;
            }
            self.reclaimed_bytes = self.reclaimed_bytes.saturating_add(bytes);
            self.removed_files = self.removed_files.saturating_add(files);
            self.removed_dirs = self.removed_dirs.saturating_add(dirs);
            *self.by_category.entry(category).or_insert(0) += bytes;
            if self.actions.len() < MAX_REPORTED_ACTIONS {
                self.actions.push(json!({
                    "category": category,
                    "path": path,
                    "bytes": bytes,
                }));
            }
        }
    }
    let mut tracker = PruneTracker {
        reclaimed_bytes: 0,
        removed_files: 0,
        removed_dirs: 0,
        actions: Vec::new(),
        by_category: BTreeMap::new(),
    };

    // 1. Prune stale `.engine/builds/*` and abandoned `.staging-*` directories.
    if let Some(builds_dir) = &caches.project_builds
        && builds_dir.is_dir()
        && !is_symlink(builds_dir)
    {
        let mut non_active = Vec::new();
        for item in list_child_entries(builds_dir) {
            let name = item
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name.starts_with(".staging-") {
                if item.modified <= staging_cutoff {
                    let (b, f, d) = remove_entry(&item.path, item.is_dir, options.dry_run)?;
                    tracker.record("abandoned_staging", &item.path, b, f, d);
                }
            } else if !caches.protected_build_ids.contains(&name) {
                non_active.push(item);
            }
        }
        non_active.sort_by(|a, b| {
            b.modified
                .cmp(&a.modified)
                .then_with(|| a.path.cmp(&b.path))
        });
        for stale in non_active.into_iter().skip(options.keep_builds) {
            let (b, f, d) = remove_entry(&stale.path, stale.is_dir, options.dry_run)?;
            tracker.record("stale_build", &stale.path, b, f, d);
        }
    }

    // 2. Prune older `.engine/evidence/*` runs beyond `keep_evidence`.
    if let Some(evidence_dir) = &caches.project_evidence
        && evidence_dir.is_dir()
        && !is_symlink(evidence_dir)
    {
        let mut runs = list_child_entries(evidence_dir);
        runs.sort_by(|a, b| {
            b.modified
                .cmp(&a.modified)
                .then_with(|| a.path.cmp(&b.path))
        });
        for old_run in runs.into_iter().skip(options.keep_evidence) {
            let (b, f, d) = remove_entry(&old_run.path, old_run.is_dir, options.dry_run)?;
            tracker.record("old_evidence", &old_run.path, b, f, d);
        }
    }

    // 3. Age-based pruning of stale Cargo `incremental/` subdirs and `deps/`/`examples/` files.
    let mut seen_inc = BTreeSet::new();
    for root in &cargo_roots {
        let Ok(canon) = fs::canonicalize(root) else {
            continue;
        };
        if !seen_inc.insert(canon.clone()) {
            continue;
        }
        let (_, inc_dirs) = find_cargo_artifact_dirs(&canon, 4);
        for inc_dir in inc_dirs {
            for item in list_child_entries(&inc_dir) {
                if item.modified <= age_cutoff {
                    let (b, f, d) = remove_entry(&item.path, item.is_dir, options.dry_run)?;
                    tracker.record("stale_incremental", &item.path, b, f, d);
                }
            }
        }
    }

    let mut remaining_cargo_files = Vec::new();
    for file in collect_prunable_cargo_files(&cargo_roots) {
        if file.modified <= age_cutoff {
            let (b, f, d) = remove_entry(&file.path, false, options.dry_run)?;
            tracker.record("stale_cargo_artifact", &file.path, b, f, d);
        } else {
            remaining_cargo_files.push(file);
        }
    }

    // 4. Optional `--max-gb` LRU budget enforcement over remaining Cargo `deps/`/`examples/` files.
    let budget_bytes = options
        .max_gb
        .map(|gb| (gb * 1024.0 * 1024.0 * 1024.0).round() as u64);
    let mut projected_after = before_bytes.saturating_sub(tracker.reclaimed_bytes);
    if let Some(limit) = budget_bytes
        && projected_after > limit
    {
        // Oldest mtime first (LRU), deterministic path tie-breaker.
        remaining_cargo_files.sort_by(|a, b| {
            a.modified
                .cmp(&b.modified)
                .then_with(|| a.path.cmp(&b.path))
        });
        for file in remaining_cargo_files {
            if projected_after <= limit {
                break;
            }
            let (b, f, d) = remove_entry(&file.path, false, options.dry_run)?;
            projected_after = projected_after.saturating_sub(b);
            tracker.record("budget_lru_artifact", &file.path, b, f, d);
        }
    }

    let after_bytes = if options.dry_run {
        before_bytes.saturating_sub(tracker.reclaimed_bytes)
    } else {
        total_unique_bytes(&scope_roots)
    };
    let budget_satisfied = budget_bytes.map(|limit| after_bytes <= limit);

    Ok(json!({
        "ok": true,
        "action": "prune",
        "dry_run": options.dry_run,
        "days": options.days,
        "keep_builds": options.keep_builds,
        "keep_evidence": options.keep_evidence,
        "shared": options.shared,
        "include_sdk_target": options.include_sdk_target,
        "before_bytes": before_bytes,
        "after_bytes": after_bytes,
        "reclaimed_bytes": tracker.reclaimed_bytes,
        "reclaimed_mb": bytes_to_mb(tracker.reclaimed_bytes),
        "remaining_mb": bytes_to_mb(after_bytes),
        "removed_files": tracker.removed_files,
        "removed_dirs": tracker.removed_dirs,
        "budget_bytes": budget_bytes,
        "budget_satisfied": budget_satisfied,
        "by_category_bytes": tracker.by_category,
        "actions": tracker.actions,
    }))
}

/// Remove full selected cache directories safely (with `--dry-run` support).
pub fn clean(options: &CacheCleanOptions) -> Result<Value, CliError> {
    clean_with_os(options, cargo::resolve_os_cache_root())
}

fn clean_with_os(
    options: &CacheCleanOptions,
    os_cache_root: Option<PathBuf>,
) -> Result<Value, CliError> {
    let caches = discover_caches_with_os(&options.project, options.sdk_target, os_cache_root);
    let mut targets: Vec<(&'static str, PathBuf)> = Vec::new();
    if options.project_caches {
        if let Some(p) = &caches.project_target {
            targets.push(("project_target", p.clone()));
        }
        if let Some(p) = &caches.project_desktop_target {
            targets.push(("project_desktop_target", p.clone()));
        }
        if let Some(p) = &caches.project_builds {
            targets.push(("project_builds", p.clone()));
        }
    }
    if options.evidence
        && let Some(p) = &caches.project_evidence
    {
        targets.push(("project_evidence", p.clone()));
    }
    if options.shared {
        for (label, p) in &caches.shared_sdk_dirs {
            targets.push((*label, p.clone()));
        }
        if let Some(p) = &caches.os_cache_root {
            targets.push(("os_build_cache", p.clone()));
        }
    }
    if options.sdk_target
        && let Some(p) = &caches.sdk_target
    {
        targets.push(("sdk_target", p.clone()));
    }

    let mut seen_canon = BTreeSet::new();
    let mut reclaimed_bytes = 0u64;
    let mut removed_files = 0u64;
    let mut removed_dirs = 0u64;
    let mut cleaned = Vec::new();

    for (kind, path) in targets {
        if !path.exists() || is_symlink(&path) {
            continue;
        }
        if let Ok(canon) = fs::canonicalize(&path)
            && !seen_canon.insert(canon)
        {
            continue;
        }
        let (b, f, d) = remove_entry(&path, path.is_dir(), options.dry_run)?;
        reclaimed_bytes = reclaimed_bytes.saturating_add(b);
        removed_files = removed_files.saturating_add(f);
        removed_dirs = removed_dirs.saturating_add(d);
        cleaned.push(json!({
            "kind": kind,
            "path": path,
            "bytes": b,
            "mb": bytes_to_mb(b),
            "files": f,
        }));
    }

    Ok(json!({
        "ok": true,
        "action": "clean",
        "dry_run": options.dry_run,
        "reclaimed_bytes": reclaimed_bytes,
        "reclaimed_mb": bytes_to_mb(reclaimed_bytes),
        "removed_files": removed_files,
        "removed_dirs": removed_dirs,
        "cleaned": cleaned,
    }))
}

/// Best-effort automatic retention run immediately after a successful project build publication
/// (while holding `BuildSelectionGuard`). Preserves all active/selected builds plus the newest
/// `DEFAULT_AUTO_KEEP_BUILDS` non-active historical builds and clears abandoned `.staging-*` dirs.
/// Set `ENGINE_DISABLE_AUTO_PRUNE=1` to opt out.
pub fn auto_prune_project_builds(project_root: &Path) -> u64 {
    if env_flag_enabled(std::env::var_os(DISABLE_AUTO_PRUNE_ENV).as_deref()) {
        return 0;
    }
    auto_prune_project_builds_inner(project_root, DEFAULT_AUTO_KEEP_BUILDS, SystemTime::now())
}

fn auto_prune_project_builds_inner(
    project_root: &Path,
    keep_non_active: usize,
    now: SystemTime,
) -> u64 {
    let builds_dir = project_root.join(".engine/builds");
    if !builds_dir.is_dir() || is_symlink(&builds_dir) {
        return 0;
    }
    let protected = collect_protected_build_ids(project_root);
    let staging_cutoff = now
        .checked_sub(STALE_STAGING_AGE)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let mut reclaimed = 0u64;
    let mut non_active = Vec::new();
    for item in list_child_entries(&builds_dir) {
        let name = item
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name.starts_with(".staging-") {
            if item.modified <= staging_cutoff
                && let Ok((b, _, _)) = remove_entry(&item.path, item.is_dir, false)
            {
                reclaimed = reclaimed.saturating_add(b);
            }
        } else if !protected.contains(&name) {
            non_active.push(item);
        }
    }
    non_active.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.path.cmp(&b.path))
    });
    for stale in non_active.into_iter().skip(keep_non_active) {
        if let Ok((b, _, _)) = remove_entry(&stale.path, stale.is_dir, false) {
            reclaimed = reclaimed.saturating_add(b);
        }
    }
    reclaimed
}

fn total_unique_bytes(roots: &[PathBuf]) -> u64 {
    let mut seen = BTreeSet::new();
    let mut total = 0u64;
    for root in roots {
        if !root.exists() || is_symlink(root) {
            continue;
        }
        let key = fs::canonicalize(root).unwrap_or_else(|_| root.clone());
        if seen.insert(key) {
            total = total.saturating_add(dir_stats(root).bytes);
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;

    fn write_sized(path: &Path, bytes: usize) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, vec![0xABu8; bytes]).unwrap();
    }

    fn set_mtime_ago(path: &Path, ago: Duration) {
        let target = SystemTime::now().checked_sub(ago).unwrap();
        let file = File::options().write(true).open(path).unwrap();
        file.set_modified(target).unwrap();
    }

    fn fake_project_and_sdk(tmp: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let sdk = tmp.join("sdk");
        let project = tmp.join("my_game");
        let os_cache = tmp.join("os_cache");
        fs::create_dir_all(sdk.join("crates/engine_cli")).unwrap();
        fs::create_dir_all(sdk.join("crates/engine_render")).unwrap();
        fs::write(sdk.join("crates/engine_cli/Cargo.toml"), "[package]").unwrap();
        fs::write(sdk.join("crates/engine_render/Cargo.toml"), "[package]").unwrap();
        fs::create_dir_all(project.join(".engine")).unwrap();
        fs::create_dir_all(project.join("game")).unwrap();
        fs::write(project.join("main.scene.json"), "{}").unwrap();
        let engine_path = sdk.to_string_lossy().replace('\\', "/");
        fs::write(
            project.join("engine.toml"),
            format!(
                "format_version = 1\nname = \"Test\"\nentry_scene = \"main.scene.json\"\ngame_crate = \"game\"\nengine_path = \"{engine_path}\"\ntests = []\n"
            ),
        )
        .unwrap();
        (project, sdk, os_cache)
    }

    #[test]
    fn status_reports_project_shared_sdk_os_and_optional_sdk_target() {
        let tmp = tempfile::tempdir().unwrap();
        let (project, sdk, os_cache) = fake_project_and_sdk(tmp.path());

        write_sized(&project.join(".engine/target/debug/deps/a.rlib"), 1024);
        write_sized(&project.join(".engine/builds/active-dev/bin"), 2048);
        write_sized(&project.join(".engine/builds/old-1/bin"), 512);
        write_sized(&project.join(".engine/evidence/run-1/report.json"), 256);
        write_sized(&sdk.join(".engine-cache/build/debug/deps/b.rlib"), 4096);
        write_sized(&sdk.join("target/debug/kiln"), 8192);
        write_sized(&os_cache.join("abcd/debug/deps/c.rlib"), 128);
        fs::write(
            project.join(".engine/build-status.json"),
            r#"{"build_id":"active-dev"}"#,
        )
        .unwrap();

        let report = status_with_os(
            &CacheStatusOptions {
                project: project.clone(),
                include_sdk_target: false,
            },
            Some(os_cache.clone()),
        )
        .unwrap();
        assert_eq!(report["ok"], true);
        let locations = report["locations"].as_array().unwrap();
        assert!(!locations.iter().any(|l| l["kind"] == "sdk_target"));
        let builds = locations
            .iter()
            .find(|l| l["kind"] == "project_builds")
            .unwrap();
        assert_eq!(builds["active_builds"], 1);
        assert_eq!(builds["stale_builds"], 1);

        let with_sdk = status_with_os(
            &CacheStatusOptions {
                project,
                include_sdk_target: true,
            },
            Some(os_cache),
        )
        .unwrap();
        assert_eq!(
            with_sdk["total_bytes"].as_u64().unwrap(),
            report["total_bytes"].as_u64().unwrap() + 8192
        );
    }

    #[test]
    fn prune_preserves_active_builds_trims_old_runs_and_enforces_lru_budget() {
        let tmp = tempfile::tempdir().unwrap();
        let (project, sdk, os_cache) = fake_project_and_sdk(tmp.path());

        fs::write(
            project.join(".engine/build-status.json"),
            r#"{"build_id":"active-dev"}"#,
        )
        .unwrap();
        write_sized(&project.join(".engine/builds/active-dev/bin"), 1000);
        write_sized(&project.join(".engine/builds/hist-old/bin"), 1000);
        write_sized(&project.join(".engine/builds/hist-mid/bin"), 1000);
        write_sized(&project.join(".engine/builds/hist-new/bin"), 1000);
        set_mtime_ago(
            &project.join(".engine/builds/hist-old/bin"),
            Duration::from_secs(3000),
        );
        set_mtime_ago(
            &project.join(".engine/builds/hist-mid/bin"),
            Duration::from_secs(2000),
        );
        set_mtime_ago(
            &project.join(".engine/builds/hist-new/bin"),
            Duration::from_secs(1000),
        );

        // Evidence runs: keep newest 1, prune older 2.
        write_sized(&project.join(".engine/evidence/run-1/r.json"), 500);
        write_sized(&project.join(".engine/evidence/run-2/r.json"), 500);
        write_sized(&project.join(".engine/evidence/run-3/r.json"), 500);
        set_mtime_ago(
            &project.join(".engine/evidence/run-1/r.json"),
            Duration::from_secs(3000),
        );
        set_mtime_ago(
            &project.join(".engine/evidence/run-2/r.json"),
            Duration::from_secs(2000),
        );
        set_mtime_ago(
            &project.join(".engine/evidence/run-3/r.json"),
            Duration::from_secs(1000),
        );

        // Cargo deps: one stale (>10d), two fresh (oldest evicted by LRU budget).
        let stale_dep = sdk.join(".engine-cache/build/debug/deps/stale.rlib");
        let mid_dep = sdk.join(".engine-cache/build/debug/deps/mid.rlib");
        let fresh_dep = sdk.join(".engine-cache/build/debug/deps/fresh.rlib");
        let lock = sdk.join(".engine-cache/build/.cargo-lock");
        write_sized(&stale_dep, 4096);
        write_sized(&mid_dep, 4096);
        write_sized(&fresh_dep, 4096);
        write_sized(&lock, 16);
        set_mtime_ago(&stale_dep, Duration::from_secs(10 * 86_400));
        set_mtime_ago(&mid_dep, Duration::from_secs(600));
        set_mtime_ago(&fresh_dep, Duration::from_secs(60));

        // Dry run deletes nothing.
        let dry = prune_with_os(
            &CachePruneOptions {
                project: project.clone(),
                days: 7,
                keep_builds: 1,
                keep_evidence: 1,
                max_gb: Some(0.000_007), // ~7.5 KB -> fits fresh_dep + active + kept hist/evidence, evicts mid_dep
                shared: true,
                include_sdk_target: false,
                dry_run: true,
            },
            Some(os_cache.clone()),
            SystemTime::now(),
        )
        .unwrap();
        assert_eq!(dry["dry_run"], true);
        assert!(dry["reclaimed_bytes"].as_u64().unwrap() > 0);
        assert!(stale_dep.exists());
        assert!(project.join(".engine/builds/hist-old").exists());

        // Real prune removes stale builds, old evidence, stale dep, and LRU mid_dep,
        // while keeping active-dev, hist-new, run-3, fresh_dep, and .cargo-lock!
        let real = prune_with_os(
            &CachePruneOptions {
                project: project.clone(),
                days: 7,
                keep_builds: 1,
                keep_evidence: 1,
                max_gb: Some(0.000_007),
                shared: true,
                include_sdk_target: false,
                dry_run: false,
            },
            Some(os_cache),
            SystemTime::now(),
        )
        .unwrap();
        assert_eq!(real["ok"], true);
        assert_eq!(real["budget_satisfied"], true);
        assert!(project.join(".engine/builds/active-dev").exists());
        assert!(project.join(".engine/builds/hist-new").exists());
        assert!(!project.join(".engine/builds/hist-old").exists());
        assert!(!project.join(".engine/builds/hist-mid").exists());
        assert!(project.join(".engine/evidence/run-3").exists());
        assert!(!project.join(".engine/evidence/run-1").exists());
        assert!(!project.join(".engine/evidence/run-2").exists());
        assert!(!stale_dep.exists());
        assert!(!mid_dep.exists());
        assert!(fresh_dep.exists());
        assert!(lock.exists());
    }

    #[test]
    fn clean_removes_only_selected_scopes_and_auto_prune_keeps_active_plus_recent() {
        let tmp = tempfile::tempdir().unwrap();
        let (project, sdk, os_cache) = fake_project_and_sdk(tmp.path());

        fs::write(
            project.join(".engine/build-status.json"),
            r#"{"build_id":"active-1"}"#,
        )
        .unwrap();
        write_sized(&project.join(".engine/builds/active-1/bin"), 100);
        for (i, name) in ["h1", "h2", "h3", "h4"].iter().enumerate() {
            let p = project.join(".engine/builds").join(name);
            let bin = p.join("bin");
            write_sized(&bin, 100);
            set_mtime_ago(&bin, Duration::from_secs(((5 - i) as u64) * 100));
        }
        let reclaimed = auto_prune_project_builds_inner(&project, 2, SystemTime::now());
        assert_eq!(reclaimed, 200);
        assert!(project.join(".engine/builds/active-1").exists());
        assert!(project.join(".engine/builds/h3").exists());
        assert!(project.join(".engine/builds/h4").exists());
        assert!(!project.join(".engine/builds/h1").exists());
        assert!(!project.join(".engine/builds/h2").exists());

        write_sized(&project.join(".engine/target/debug/bin"), 512);
        write_sized(&sdk.join(".engine-cache/build/debug/a.rlib"), 1024);
        write_sized(&sdk.join("target/debug/kiln"), 2048);

        let cleaned = clean_with_os(
            &CacheCleanOptions {
                project: project.clone(),
                project_caches: true,
                shared: true,
                evidence: false,
                sdk_target: false,
                dry_run: false,
            },
            Some(os_cache),
        )
        .unwrap();
        assert_eq!(cleaned["ok"], true);
        assert!(!project.join(".engine/target").exists());
        assert!(!sdk.join(".engine-cache/build").exists());
        // SDK target untouched when `sdk_target == false`.
        assert!(sdk.join("target/debug/kiln").exists());
    }
}
