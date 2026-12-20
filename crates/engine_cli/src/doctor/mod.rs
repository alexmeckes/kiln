//! Read-only aggregation of existing validators. Missing/stale custom builds
//! stop registry-dependent checks; startup, simulation and automatic repair are absent.
mod deadlines;
mod native;
pub mod performance;
mod platform;
mod prerequisites;
mod report;
#[cfg(test)]
mod tests;
use crate::{
    CliError,
    export::{DesktopBackend, ExportTarget, IosPlatform},
    project::Project,
    store::{SceneStore, bounded_file_digest},
};
use clap::Args;
use report::Report;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
};

const MAX_SCENES: usize = 64;
const MAX_BYTES: usize = 64 * 1024 * 1024;
#[derive(Clone, Debug, Default, Args, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DoctorRequest {
    #[arg(long, value_enum, default_value = "web")]
    pub target: ExportTarget,
    /// Defaults to webgl for web/desktop WebView, native for Android/iOS.
    #[arg(long, value_enum)]
    pub backend: Option<DesktopBackend>,
    #[arg(long, value_enum)]
    pub ios_platform: Option<IosPlatform>,
    /// Limit scene checks to specific project-relative scene paths (repeatable or comma-separated).
    #[arg(long = "scene", value_delimiter = ',')]
    #[serde(default)]
    pub scenes: Vec<String>,
    /// Deduplicate per-stage remediations and omit static not_checked prose when passed.
    #[arg(long)]
    #[serde(default)]
    pub compact: bool,
    /// Run only the instant zero-compile static performance readiness audit (skips toolchain/SDK/browser/scene probes).
    #[arg(long)]
    #[serde(default)]
    pub perf_only: bool,
    /// Apply guarded `Cargo.toml` performance profile fixes (`perf-fix`) before running doctor checks.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fix: bool,
    /// Preview `--fix` changes without modifying project files (requires `--fix`).
    #[arg(long)]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dry_run: bool,
}
impl DoctorRequest {
    fn backend(&self) -> DesktopBackend {
        self.backend
            .unwrap_or(if self.mobile() || self.target == ExportTarget::Linux {
                DesktopBackend::Native
            } else {
                DesktopBackend::Webgl
            })
    }
    fn mobile(&self) -> bool {
        matches!(self.target, ExportTarget::Android | ExportTarget::Ios)
    }
    fn native(&self) -> bool {
        self.backend() == DesktopBackend::Native
    }
    fn validate(&self) -> Result<(), CliError> {
        if (self.target != ExportTarget::Ios && self.ios_platform.is_some())
            || ((self.mobile() || self.target == ExportTarget::Linux) && !self.native())
            || (self.target == ExportTarget::Web && self.backend() != DesktopBackend::Webgl)
        {
            return Err(CliError::new(
                "invalid_doctor_options",
                "Linux and mobile targets require native; web uses the default webgl export option; ios_platform requires ios",
                json!({}),
            ));
        }
        if self.dry_run && !self.fix {
            return Err(CliError::new(
                "invalid_doctor_options",
                "--dry-run on `kiln doctor` requires --fix",
                json!({}),
            ));
        }
        if self.scenes.len() > MAX_SCENES {
            return Err(CliError::new(
                "doctor_scene_limit",
                "Doctor inspects at most 64 authored scenes",
                json!({"actual": self.scenes.len(), "expected": MAX_SCENES}),
            ));
        }
        Ok(())
    }
}
pub fn request_schema() -> Value {
    json!({"type":"object","additionalProperties":false,
    "description":"Read-only target-aware authored scene checks; never builds, runs startup, exports or repairs. Inspect passed and coverage, not transport ok.",
    "properties":{
        "target":{"enum":["web","macos","windows","linux","android","ios"],"default":"web"},
        "backend":{"enum":["auto","webgl","webgpu","native"]},
        "ios_platform":{"enum":["simulator","device"],"default":"simulator"},
        "scenes":{"type":"array","maxItems":MAX_SCENES,"items":{"type":"string"},"description":"Optional project-relative scene paths to check instead of scanning all authored scenes"},
        "compact":{"type":"boolean","default":false,"description":"Deduplicate per-stage remediations into remediations_by_stage and omit static not_checked prose when passed"},
        "perf_only":{"type":"boolean","default":false,"description":"Run only the instant zero-compile static performance readiness audit, skipping toolchain, SDK, browser, and scene probes"},
        "fix":{"type":"boolean","default":false,"description":"Apply guarded Cargo.toml perf-fix before running doctor checks"},
        "dry_run":{"type":"boolean","default":false,"description":"Preview --fix changes without writing disk (requires --fix)"}
    }})
}
impl Project {
    pub fn doctor(&self, mut request: DoctorRequest) -> Result<Value, CliError> {
        request.validate()?;
        if request.fix {
            let perf_fix_result = crate::perf_fix::apply_perf_fix(self.root(), request.dry_run)?;
            request.fix = false;
            request.dry_run = false;
            let mut report = self.doctor_inner(request)?;
            if let Some(obj) = report.as_object_mut() {
                obj.insert("perf_fix".into(), perf_fix_result);
            }
            return Ok(report);
        }
        self.doctor_inner(request)
    }
    fn doctor_inner(&self, request: DoctorRequest) -> Result<Value, CliError> {
        if request.perf_only {
            let readiness = performance::audit(self.root());
            return Ok(json!({
                "mode": "perf_only",
                "passed": true,
                "performance_readiness": readiness,
            }));
        }
        let mut report = Report::new(&request);
        prerequisites::check(self.root(), &request, &mut report);
        performance::check(self.root(), &mut report);
        // Dispatch before acquiring project/source locks. A failure is evidence,
        // not permission to compile or validate with the bundled game registry.
        if let Some(result) = crate::toolchain::dispatch_read_only(
            self.root(),
            "doctor",
            crate::wire_value(&request)?,
        ) {
            return match result {
                Ok(value) => Ok(value),
                Err(error) => {
                    report.error("build", None, error);
                    report.coverage.insert("scenes".into(), "not_checked");
                    report.coverage.insert("platform".into(), "not_checked");
                    report.finish(self.root())
                }
            };
        }
        let result = self.doctor_sources(&request, &mut report);
        if let Err(error) = result {
            report.error("scenes", None, error);
        }
        report.finish(self.root())
    }
    fn doctor_sources(&self, request: &DoctorRequest, report: &mut Report) -> Result<(), CliError> {
        let build = if crate::toolchain::has_manifest(self.root()) {
            let value = crate::toolchain::observe_current_build(self.root())?;
            report.observations.insert("build".into(), json!({"build_id":value["build_id"],"identities":value["identities"],"source_hash":value["source_hash"]}));
            Some(value)
        } else {
            None
        };
        report.passed_stage("build");
        let _guard = self.observation_guard()?;
        let files = self.doctor_scenes_for(request)?;
        if files.is_empty() {
            return Err(CliError::new(
                "doctor_no_scenes",
                "No authored scenes found",
                json!({}),
            ));
        }
        let cache = RefCell::new(BTreeMap::<String, Vec<u8>>::new());
        let cached_bytes = Cell::new(0usize);
        let asset_bytes = |id: &str| {
            if let Some(bytes) = cache.borrow().get(id) {
                return Ok(bytes.clone());
            }
            let bytes = self.asset_bytes(id)?;
            if cached_bytes.get() + bytes.len() > MAX_BYTES {
                return Err(CliError::new(
                    "doctor_asset_budget",
                    "Referenced encoded assets exceed doctor's 64 MiB budget",
                    json!({"maximum":MAX_BYTES}),
                ));
            }
            cached_bytes.set(cached_bytes.get() + bytes.len());
            cache.borrow_mut().insert(id.into(), bytes.clone());
            Ok(bytes)
        };
        let mut total = 0usize;
        let mut observed = BTreeMap::new();
        for relative in &files {
            let path = self.scene_path(relative)?;
            let (hash, byte_len) = bounded_file_digest(&path, crate::store::MAX_DOCUMENT_BYTES)?;
            total = total.saturating_add(byte_len as usize);
            if total > MAX_BYTES {
                return Err(CliError::new(
                    "doctor_scene_budget",
                    "Authored scenes exceed doctor's 64 MiB budget",
                    json!({"maximum":MAX_BYTES}),
                ));
            }
            observed.insert(relative.clone(), hash);
            let loaded =
                match SceneStore::open_for_observation(&path).and_then(|s| s.read_scene_model()) {
                    Ok(value) => value,
                    Err(error) => {
                        report.error("scene_validation", Some(relative), error);
                        continue;
                    }
                };
            report.passed_stage("scene_validation");
            if let Err(error) = self.validate_assets_with(&loaded.model, asset_bytes) {
                report.error("assets", Some(relative), error);
            } else {
                report.passed_stage("assets");
            }
            if request.native() {
                native::check(
                    &loaded.model,
                    relative,
                    request.mobile(),
                    asset_bytes,
                    report,
                )?;
            }
        }
        if !request.native() {
            report.coverage.insert("target".into(), "not_checked");
        }
        // Lock-respecting edits are excluded; recheck byte observations and inventory
        // for external writers. Reports are not publication guards or reusable plans.
        if request.scenes.is_empty() && self.doctor_scenes()? != files {
            return Err(changed());
        }
        for (relative, hash) in &observed {
            if bounded_file_digest(
                &self.scene_path(relative)?,
                crate::store::MAX_DOCUMENT_BYTES,
            )?
            .0 != *hash
            {
                return Err(changed());
            }
        }
        for id in cache.borrow().keys() {
            self.verify_asset_unchanged(id)?;
        }
        report
            .observations
            .insert("scenes".into(), crate::wire_value(&observed)?);
        report.observations.insert(
            "validation_catalog".into(),
            json!(crate::store::catalog_revision()),
        );
        if build.is_some() {
            match self.verification_suite() {
                Ok(suite) => {
                    report.observations.insert("suite".into(), suite);
                    report.passed_stage("declared_suite");
                }
                Err(error) => report.error("declared_suite", None, error),
            }
        }
        platform::check(self.root(), request, report);
        drop(_guard);
        if let Some(before) = build {
            let after = crate::toolchain::observe_current_build(self.root())?;
            if before["build_id"] != after["build_id"]
                || before["source_hash"] != after["source_hash"]
            {
                return Err(changed());
            }
        }
        report.passed_stage("scenes");
        Ok(())
    }
    fn doctor_scenes_for(&self, request: &DoctorRequest) -> Result<Vec<String>, CliError> {
        if request.scenes.is_empty() {
            return self.doctor_scenes();
        }
        let mut selected = std::collections::BTreeSet::new();
        for relative in &request.scenes {
            let path = self.scene_path(relative)?;
            if !path.is_file() {
                let suggestions = self
                    .doctor_scenes()
                    .ok()
                    .map(|scenes| {
                        crate::discovery::suggest_names(
                            relative,
                            scenes.iter().map(String::as_str),
                            5,
                        )
                    })
                    .unwrap_or_default();
                let mut details = json!({"scene": relative});
                if !suggestions.is_empty() {
                    details["suggestions"] = json!(suggestions);
                }
                return Err(CliError::new(
                    "doctor_scene_not_found",
                    "Requested scene does not exist",
                    details,
                ));
            }
            let canonical = crate::project::relative_string(self.root(), &path)?;
            selected.insert(canonical);
        }
        Ok(selected.into_iter().collect())
    }
    fn doctor_scenes(&self) -> Result<Vec<String>, CliError> {
        let mut files = vec![];
        crate::project::collect_files(self.root(), self.root(), &mut files, true)?;
        let scenes = files
            .iter()
            .filter(|p| crate::project::is_scene_path(p))
            .map(|p| crate::project::relative_string(self.root(), p))
            .collect::<Result<Vec<_>, _>>()?;
        if scenes.len() > MAX_SCENES {
            return Err(CliError::new(
                "doctor_scene_limit",
                "Doctor inspects at most 64 authored scenes",
                json!({"actual":scenes.len(),"expected":MAX_SCENES}),
            ));
        }
        Ok(scenes)
    }
}
fn changed() -> CliError {
    CliError::new(
        "doctor_source_changed",
        "Sources changed during inspection; reconsider the report and rerun",
        json!({}),
    )
}
