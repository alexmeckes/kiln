//! Project-owned execution settings shared by observation and Cargo children.
use super::{has_manifest, manifest};
use crate::CliError;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::BTreeMap, path::Path, process::Command};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct BuildSettings {
    pub jobs: u16,
    /// Retain 2D physics unless a 3D-only project explicitly opts out.
    pub physics2d: bool,
}

impl Default for BuildSettings {
    fn default() -> Self {
        Self {
            jobs: 2,
            physics2d: true,
        }
    }
}

impl BuildSettings {
    pub(super) fn validate(self) -> Result<(), CliError> {
        if !(1..=64).contains(&self.jobs) {
            return Err(CliError::new(
                "invalid_manifest",
                "engine.toml [build].jobs must be an integer from 1 to 64",
                json!({"path":"engine.toml","field":"build.jobs","actual":self.jobs,"minimum":1,"maximum":64}),
            ));
        }
        Ok(())
    }

    pub(super) fn for_project(root: &Path) -> Result<Self, CliError> {
        if has_manifest(root) {
            Ok(manifest(root)?.1.build)
        } else {
            Ok(Self::default())
        }
    }

    /// Override the inherited value as well as Cargo's config-file default.
    /// Keeping it in the fingerprint is essential: build scripts can read it.
    pub(super) fn apply(self, command: &mut Command) {
        command
            .env("CARGO_BUILD_JOBS", self.jobs.to_string())
            .arg("--config")
            .arg(format!("build.jobs={}", self.jobs));
        // Cargo's explicit [env] force declarations may still affect its
        // children. Those files remain fingerprinted. The CLI job override
        // pins the actual scheduler even if a config forces the child's env.
    }

    pub(super) fn normalize(self, environment: &mut BTreeMap<String, Option<String>>) {
        environment.insert("CARGO_BUILD_JOBS".into(), Some(self.jobs.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_bounded_and_override_the_child_environment() {
        assert_eq!(toml::from_str::<BuildSettings>("").unwrap().jobs, 2);
        assert!(toml::from_str::<BuildSettings>("").unwrap().physics2d);
        assert!(
            !toml::from_str::<BuildSettings>("physics2d = false")
                .unwrap()
                .physics2d
        );
        assert!(toml::from_str::<BuildSettings>("physics2d = 'false'").is_err());
        assert!(
            serde_json::from_str::<BuildSettings>(r#"{"jobs":2}"#)
                .unwrap()
                .physics2d
        );
        for jobs in [0, 65, u16::MAX] {
            assert_eq!(
                BuildSettings {
                    jobs,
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
            jobs: 3,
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
}
