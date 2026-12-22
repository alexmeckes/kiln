//! Project-owned execution settings shared by observation and Cargo children.
use super::{has_manifest, manifest};
use crate::CliError;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::BTreeMap, ffi::OsStr, path::Path, process::Command};

/// Per-command job count for engine-managed Cargo children. It changes how
/// many jobs Cargo runs, never the project setting that identities record.
pub(super) const JOBS_OVERRIDE: &str = "ENGINE_BUILD_JOBS";

/// Canonical `CARGO_BUILD_JOBS` identity value when `[build].jobs` is omitted
/// (automatic host parallelism), keeping build identities deterministic across
/// machines with different core counts.
pub(super) const DEFAULT_IDENTITY_JOBS: u16 = 2;

fn default_true() -> bool {
    true
}

/// Automatic host parallelism for engine-managed Cargo builds when `[build].jobs`
/// is omitted and `ENGINE_BUILD_JOBS` is unset.
pub(super) fn default_host_jobs() -> u16 {
    std::thread::available_parallelism()
        .map(|count| count.get().clamp(1, 64) as u16)
        .unwrap_or(DEFAULT_IDENTITY_JOBS)
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct BuildSettings {
    /// Optional explicit Cargo job limit (`1..=64`). When omitted (`None`),
    /// Cargo runs with host `available_parallelism()` clamped to `1..=64`
    /// while build identities pin `CARGO_BUILD_JOBS` to a canonical constant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jobs: Option<u16>,
    /// Retain 2D physics unless a 3D-only project explicitly opts out.
    #[serde(default = "default_true")]
    pub physics2d: bool,
    /// Retain 3D physics unless a 2D-only project explicitly opts out.
    #[serde(default = "default_true")]
    pub physics3d: bool,
}

impl Default for BuildSettings {
    fn default() -> Self {
        Self {
            jobs: None,
            physics2d: true,
            physics3d: true,
        }
    }
}

impl BuildSettings {
    /// Stable canonical job value recorded in `CARGO_BUILD_JOBS` and build
    /// identities: explicit `[build].jobs` if pinned, else `DEFAULT_IDENTITY_JOBS`.
    pub(super) fn identity_jobs(self) -> u16 {
        self.jobs.unwrap_or(DEFAULT_IDENTITY_JOBS)
    }

    pub(super) fn validate(self) -> Result<(), CliError> {
        if let Some(jobs) = self.jobs
            && !(1..=64).contains(&jobs)
        {
            return Err(CliError::new(
                "invalid_manifest",
                "engine.toml [build].jobs must be an integer from 1 to 64",
                json!({"path":"engine.toml","field":"build.jobs","actual":jobs,"minimum":1,"maximum":64}),
            ));
        }
        execution_jobs(self.jobs, std::env::var_os(JOBS_OVERRIDE).as_deref())?;
        Ok(())
    }

    pub(super) fn for_project(root: &Path) -> Result<Self, CliError> {
        if has_manifest(root) {
            Ok(manifest(root)?.1.build)
        } else {
            let settings = Self::default();
            settings.validate()?;
            Ok(settings)
        }
    }

    /// Override the inherited value as well as Cargo's config-file default.
    /// Keeping `CARGO_BUILD_JOBS` pinned to the canonical project identity value
    /// keeps build identities deterministic across machines with different core
    /// counts, while the scheduler's `build.jobs` follows `ENGINE_BUILD_JOBS`,
    /// explicit `[build].jobs`, or host `available_parallelism()`.
    pub(super) fn apply(self, command: &mut Command) {
        let jobs = execution_jobs(self.jobs, std::env::var_os(JOBS_OVERRIDE).as_deref())
            .expect("for_project validated the job override");
        self.apply_with(command, jobs);
    }

    fn apply_with(self, command: &mut Command, jobs: u16) {
        command
            .env("CARGO_BUILD_JOBS", self.identity_jobs().to_string())
            .arg("--config")
            .arg(format!("build.jobs={jobs}"));
        // Cargo's explicit [env] force declarations may still affect its
        // children. Those files remain fingerprinted. The CLI job override
        // pins the actual scheduler even if a config forces the child's env.
    }

    pub(super) fn normalize(self, environment: &mut BTreeMap<String, Option<String>>) {
        environment.insert(
            "CARGO_BUILD_JOBS".into(),
            Some(self.identity_jobs().to_string()),
        );
    }
}

/// The job count Cargo runs with: `ENGINE_BUILD_JOBS` if set, else explicit
/// `[build].jobs` if pinned in `engine.toml`, else host `available_parallelism()`
/// clamped to `1..=64`.
pub(super) fn execution_jobs(project: Option<u16>, value: Option<&OsStr>) -> Result<u16, CliError> {
    let Some(value) = value else {
        return Ok(project.unwrap_or_else(default_host_jobs));
    };
    let text = value.to_string_lossy();
    match text.parse::<u16>() {
        Ok(jobs) if text.bytes().all(|byte| byte.is_ascii_digit()) && (1..=64).contains(&jobs) => {
            Ok(jobs)
        }
        _ => Err(CliError::new(
            "invalid_build_jobs",
            "ENGINE_BUILD_JOBS must be an integer from 1 to 64",
            json!({"variable":JOBS_OVERRIDE,"actual":text,"minimum":1,"maximum":64}),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_bounded_and_override_the_child_environment() {
        let default = toml::from_str::<BuildSettings>("").unwrap();
        assert_eq!(default.jobs, None);
        assert_eq!(default.identity_jobs(), DEFAULT_IDENTITY_JOBS);
        assert!(default.physics2d);
        assert!(default.physics3d);
        assert_eq!(
            toml::from_str::<BuildSettings>("jobs = 2").unwrap().jobs,
            Some(2)
        );
        assert!(
            !toml::from_str::<BuildSettings>("physics2d = false")
                .unwrap()
                .physics2d
        );
        assert!(toml::from_str::<BuildSettings>("physics2d = 'false'").is_err());
        let from_json = serde_json::from_str::<BuildSettings>(r#"{"jobs":2}"#).unwrap();
        assert_eq!(from_json.jobs, Some(2));
        assert!(from_json.physics2d);
        // Omitting `jobs` serializes cleanly without pinning a fixed core count.
        let serialized_default = toml::to_string(&BuildSettings::default()).unwrap();
        assert!(!serialized_default.contains("jobs"));
        // Default normalization is core-count invariant across machines.
        let mut default_env = BTreeMap::from([("CARGO_BUILD_JOBS".into(), Some("99".into()))]);
        BuildSettings::default().normalize(&mut default_env);
        assert_eq!(default_env["CARGO_BUILD_JOBS"].as_deref(), Some("2"));

        for jobs in [0, 65, u16::MAX] {
            assert_eq!(
                BuildSettings {
                    jobs: Some(jobs),
                    ..Default::default()
                }
                .validate()
                .unwrap_err()
                .code,
                "invalid_manifest"
            );
        }
        assert!(toml::from_str::<BuildSettings>("jobs = -1").is_err());
        assert!(toml::from_str::<BuildSettings>("job = 4").is_err());
        let settings = BuildSettings {
            jobs: Some(3),
            ..Default::default()
        };
        settings.validate().unwrap();
        let mut command = Command::new("cargo");
        command.env("CARGO_BUILD_JOBS", "99");
        settings.apply(&mut command);
        assert_eq!(
            command
                .get_envs()
                .find(|(key, _)| *key == "CARGO_BUILD_JOBS")
                .unwrap()
                .1
                .unwrap(),
            "3"
        );
        let mut environment = BTreeMap::from([("CARGO_BUILD_JOBS".into(), Some("99".into()))]);
        settings.normalize(&mut environment);
        assert_eq!(environment["CARGO_BUILD_JOBS"].as_deref(), Some("3"));
    }

    #[test]
    fn the_job_override_bounds_execution_only() {
        let value = |text: &str| execution_jobs(Some(2), Some(OsStr::new(text)));
        assert_eq!(execution_jobs(None, None).unwrap(), default_host_jobs());
        assert!((1..=64).contains(&default_host_jobs()));
        assert_eq!(execution_jobs(Some(2), None).unwrap(), 2);
        assert_eq!(value("8").unwrap(), 8);
        assert_eq!(value("64").unwrap(), 64);
        for actual in ["0", "65", "abc", "", "+8", "-1", "4 "] {
            let error = value(actual).unwrap_err();
            assert_eq!(error.code, "invalid_build_jobs", "{actual:?}");
            assert_eq!(
                error.details,
                json!({"variable":"ENGINE_BUILD_JOBS","actual":actual,"minimum":1,"maximum":64})
            );
        }
        let settings = BuildSettings {
            jobs: Some(3),
            ..Default::default()
        };
        let mut command = Command::new("cargo");
        settings.apply_with(&mut command, 8);
        let environment = command
            .get_envs()
            .find(|(key, _)| *key == "CARGO_BUILD_JOBS")
            .unwrap()
            .1
            .unwrap();
        assert_eq!(environment, "3");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["--config", "build.jobs=8"]
        );
        let mut identity = BTreeMap::new();
        settings.normalize(&mut identity);
        assert_eq!(identity["CARGO_BUILD_JOBS"].as_deref(), Some("3"));

        // Auto-parallelism default pins CARGO_BUILD_JOBS to canonical "2" while scheduling on host cores.
        let mut auto_cmd = Command::new("cargo");
        BuildSettings::default().apply_with(&mut auto_cmd, 12);
        assert_eq!(
            auto_cmd
                .get_envs()
                .find(|(key, _)| *key == "CARGO_BUILD_JOBS")
                .unwrap()
                .1
                .unwrap(),
            "2"
        );
        assert_eq!(
            auto_cmd.get_args().collect::<Vec<_>>(),
            ["--config", "build.jobs=12"]
        );
    }
}
