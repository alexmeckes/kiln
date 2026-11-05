//! Read-only aggregation of existing validators. Missing/stale custom builds
//! stop registry-dependent checks; startup, simulation and automatic repair are absent.
mod prerequisites;
mod report;
#[cfg(test)]
mod tests;
use crate::{
    CliError,
    export::{DesktopBackend, ExportTarget, IosPlatform},
    project::Project,
    store::{SceneStore, digest, read_bounded},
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
}
impl DoctorRequest {
    fn backend(&self) -> DesktopBackend {
        self.backend.unwrap_or(if self.mobile() {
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
            || (self.mobile() && !self.native())
            || (self.target == ExportTarget::Web && self.backend() != DesktopBackend::Webgl)
        {
            return Err(CliError::new(
                "invalid_doctor_options",
                "Mobile targets require native; web uses the default webgl export option; ios_platform requires ios",
                json!({}),
            ));
        }
        Ok(())
    }
}
pub fn request_schema() -> Value {
    json!({"type":"object","additionalProperties":false,
        "description":"Read-only target-aware authored scene checks; never builds, runs startup, exports or repairs. Inspect passed and coverage, not transport ok.",
        "properties":{"target":{"enum":["web","macos","windows","android","ios"],"default":"web"},"backend":{"enum":["auto","webgl","webgpu","native"]},"ios_platform":{"enum":["simulator","device"],"default":"simulator"}}})
}
impl Project {
    pub fn doctor(&self, request: DoctorRequest) -> Result<Value, CliError> {
        request.validate()?;
        let mut report = Report::new(&request);
        prerequisites::check(self.root(), &request, &mut report);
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
                    if request.target == ExportTarget::Web {
                        platform_bindings(self.root(), None, &mut report);
                    }
                    report.error("build", None, error);
                    report.coverage.insert("scenes".into(), "not_checked");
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
        if request.target == ExportTarget::Web {
            let catalog = engine_runtime::application_catalog().map_err(crate::runtime_error)?;
            platform_bindings(self.root(), Some(&catalog), report);
        }
        let files = self.doctor_scenes()?;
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
        let mut total = 0;
        let mut observed = BTreeMap::new();
        for relative in &files {
            let path = self.scene_path(relative)?;
            let bytes = read_bounded(&path, crate::store::MAX_DOCUMENT_BYTES)?;
            total += bytes.len();
            if total > MAX_BYTES {
                return Err(CliError::new(
                    "doctor_scene_budget",
                    "Authored scenes exceed doctor's 64 MiB budget",
                    json!({"maximum":MAX_BYTES}),
                ));
            }
            observed.insert(relative.clone(), digest(&bytes));
            let loaded = match SceneStore::open_for_observation(&path).and_then(|s| s.read_scene())
            {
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
                let source = crate::wire_value(&loaded.model)?;
                for d in engine_desktop::capabilities::scene_diagnostics_for_target(
                    &loaded.model,
                    request.mobile(),
                ) {
                    report.finding(
                        "target",
                        Some(relative),
                        &d.code,
                        &d.path,
                        &d.message,
                        json!({"expected":"native-supported authored content","actual":source.pointer(&d.path)}),
                    );
                }
                let registry = crate::asset_references::application_registry()?;
                let mut audio = BTreeMap::new();
                for resolved in crate::asset_references::scene_references(&registry, &loaded.model)?
                {
                    if resolved.reference.kind.as_str() != "audio" {
                        continue;
                    }
                    let id = &resolved.reference.asset_id;
                    let Ok(bytes) = asset_bytes(id) else {
                        continue;
                    };
                    let supported =
                        engine_desktop::capabilities::audio_metadata(&bytes, request.mobile());
                    if let Err(message) = supported {
                        let details = crate::asset_references::reference_details(&resolved);
                        report.finding(
                            "target",
                            Some(relative),
                            "native_audio_stream",
                            details["path"].as_str().unwrap_or(""),
                            &message,
                            details.clone(),
                        );
                    } else if !audio.contains_key(id) {
                        let metadata = supported;
                        match metadata {
                            Ok(info) => {
                                if info.codec == "stream" {
                                    report.observations.insert("native_audio_stream_capacity".into(), json!({
                                        "admission":"dynamic per live logical, callback and candidate windows",
                                        "max_pcm_bytes":engine_desktop::capabilities::MAX_NATIVE_AUDIO_BYTES,
                                        "static_residency_guarantee":false
                                    }));
                                }
                                audio.insert(id.clone(), info);
                            }
                            Err(error) => {
                                let details = crate::asset_references::reference_details(&resolved);
                                report.finding(
                                    "target",
                                    Some(relative),
                                    "native_audio_metadata",
                                    details["path"].as_str().unwrap_or(""),
                                    &error,
                                    details.clone(),
                                );
                            }
                        }
                    }
                }
                for diagnostic in
                    engine_desktop::capabilities::audio_scene_diagnostics(&loaded.model, &audio)
                {
                    let actual = if diagnostic.code == "native_audio_residency" {
                        json!({"assets":audio.len(),"reserved_bytes":audio.values().map(|info| info.decoded_bytes).sum::<u64>()})
                    } else {
                        source
                            .pointer(&diagnostic.path)
                            .cloned()
                            .unwrap_or(Value::Null)
                    };
                    report.finding("target", Some(relative), &diagnostic.code, &diagnostic.path, &diagnostic.message,
                        json!({"expected":"native audio duration and residency bounds","actual":actual}));
                }
                report.passed_stage("target");
            }
            if request.mobile()
                && loaded
                    .model
                    .entities
                    .values()
                    .any(|entity| entity.components.contains_key(engine_features::WORLD))
            {
                report.finding(
                    "target",
                    Some(relative),
                    "mobile_world_unsupported",
                    "",
                    "Initial mobile hosts support single scenes, not world sessions",
                    json!({"expected":"single scene","actual":"world"}),
                );
            }
        }
        if !request.native() {
            report.coverage.insert("target".into(), "not_checked");
        }
        // Lock-respecting edits are excluded; recheck byte observations and inventory
        // for external writers. Reports are not publication guards or reusable plans.
        if self.doctor_scenes()? != files {
            return Err(changed());
        }
        for (relative, hash) in &observed {
            if digest(&read_bounded(
                &self.scene_path(relative)?,
                crate::store::MAX_DOCUMENT_BYTES,
            )?) != *hash
            {
                return Err(changed());
            }
        }
        for (id, bytes) in cache.borrow().iter() {
            if self.asset_bytes(id)? != *bytes {
                return Err(changed());
            }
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

fn platform_bindings(root: &std::path::Path, catalog: Option<&Value>, report: &mut Report) {
    match crate::export::web_platform::validated(root, catalog, None) {
        Ok(Some(_)) => {
            report.coverage.insert(
                "platform_bindings".into(),
                if catalog.is_some() {
                    "passed"
                } else {
                    "source_only"
                },
            );
        }
        Ok(None) => {
            report
                .coverage
                .insert("platform_bindings".into(), "not_configured");
        }
        Err(error) => {
            if let Some(issues) = error.details["issues"].as_array() {
                for issue in issues {
                    let pointer = issue["path"]
                        .as_str()
                        .unwrap_or("")
                        .split('.')
                        .map(|s| format!("/{}", s.replace('~', "~0").replace('/', "~1")))
                        .collect::<String>();
                    report.finding(
                        "platform_bindings",
                        Some("platform.toml"),
                        &error.code,
                        &pointer,
                        issue["message"].as_str().unwrap_or(&error.message),
                        issue.clone(),
                    );
                }
            } else {
                report.error("platform_bindings", Some("platform.toml"), error);
            }
        }
    }
}
