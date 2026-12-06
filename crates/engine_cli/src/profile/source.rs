//! Profile a scenario written inline or read once from the authored project.
use super::ProfileRequest;
use crate::{
    CliError, MAX_DOCUMENT_BYTES,
    project::{Project, confined_path},
    scenario::ScenarioRequest,
    store::{digest, read_bounded},
};
use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::json;
use std::fmt;

#[derive(Clone, Debug, Serialize)]
#[serde(untagged)]
pub enum ScenarioSource {
    Inline(Box<ScenarioRequest>),
    File(String),
}

// Dispatch by JSON shape so an inline action tape streams through its existing
// deserializer with the original field errors and without an intermediate DOM.
impl<'de> Deserialize<'de> for ScenarioSource {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SourceVisitor;
        impl<'de> de::Visitor<'de> for SourceVisitor {
            type Value = ScenarioSource;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an inline scenario or a project-relative .scenario.json filename")
            }
            fn visit_str<E: de::Error>(self, path: &str) -> Result<Self::Value, E> {
                Ok(ScenarioSource::File(path.to_owned()))
            }
            fn visit_map<M: de::MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
                ScenarioRequest::deserialize(de::value::MapAccessDeserializer::new(map))
                    .map(Box::new)
                    .map(ScenarioSource::Inline)
            }
        }
        deserializer.deserialize_any(SourceVisitor)
    }
}

#[derive(Serialize)]
pub(super) struct FilePin {
    path: String,
    revision: String,
}
impl FilePin {
    fn read(project: &Project, path: &str) -> Result<Vec<u8>, CliError> {
        if !path.ends_with(".scenario.json") {
            return Err(CliError::new(
                "invalid_profile_source",
                "Use a project-relative .scenario.json file",
                json!({"path":path}),
            ));
        }
        let _guard = project.observation_guard()?;
        let full = confined_path(project.root(), path, false)?;
        if !std::fs::metadata(&full)
            .map_err(|e| CliError::io(&full, e))?
            .is_file()
        {
            return Err(CliError::new(
                "invalid_profile_source",
                "Scenario source must be a regular file",
                json!({"path":path}),
            ));
        }
        read_bounded(&full, MAX_DOCUMENT_BYTES)
    }

    pub(super) fn is_current(&self, project: &Project) -> Result<bool, CliError> {
        Ok(digest(&Self::read(project, &self.path)?) == self.revision)
    }
}

impl Project {
    /// Resolve file requests in the selected application and profile the pinned inputs.
    pub fn profile_input(
        &self,
        request: ProfileRequest<ScenarioSource>,
    ) -> Result<serde_json::Value, CliError> {
        if matches!(&request.scenario, ScenarioSource::File(_))
            && let Some(result) = crate::toolchain::dispatch_read_only(
                self.root(),
                "profile",
                serde_json::to_value(&request).map_err(crate::serialization_error)?,
            )
        {
            return result;
        }
        let (scenario, pin) = match request.scenario {
            ScenarioSource::Inline(scenario) => (*scenario, None),
            ScenarioSource::File(path) => {
                let bytes = FilePin::read(self, &path)?;
                let scenario = serde_json::from_slice(&bytes).map_err(|e| {
                    CliError::new(
                        "invalid_profile_source",
                        "Cannot parse scenario source",
                        json!({"path":path,"cause":e.to_string()}),
                    )
                })?;
                (
                    scenario,
                    Some(FilePin {
                        path,
                        revision: digest(&bytes),
                    }),
                )
            }
        };
        let resolved = ProfileRequest {
            scenario,
            runs: request.runs,
            warmup_runs: request.warmup_runs,
            max_samples: request.max_samples,
            restore_validators: request.restore_validators,
            world_validation_stages: request.world_validation_stages,
            validation: request.validation,
            presentation: request.presentation,
        };
        match pin {
            Some(pin) => super::run_pinned(self, resolved, Some(pin)),
            None => self.profile(resolved),
        }
    }
}
