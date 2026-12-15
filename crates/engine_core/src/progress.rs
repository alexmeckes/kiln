//! Explicit game-owned durable progress, separate from exact engine checkpoints.
//!
//! Migration callbacks are trusted, deterministic, side-effect-free Rust. They
//! transform bounded domain JSON; they never receive an ECS or physical world.
use crate::{
    Engine, EngineBuilder, EngineWorld, Registry, ResourceBinding, canonical_hash, catalog, ordered,
};
use engine_numeric::BigNum;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    any::TypeId,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub const MAX_PROGRESS_BYTES: usize = 1024 * 1024;
/// Engine-owned sections in a version 2 envelope.
pub const MAX_DURABLE_SECTIONS: usize = 4;
/// The serialized size limit of each section's data, and of all sections together.
pub const MAX_SECTION_BYTES: usize = 256 * 1024;
const MAX_SUMMARY_CAPTION_BYTES: usize = 64;
const MAX_VERSIONS: u32 = 32;
const MAX_CHANGES: usize = 128;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ProgressError {
    pub code: String,
    pub message: String,
    pub details: Value,
}
impl ProgressError {
    pub fn new(code: &str, message: impl Into<String>, details: Value) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details,
        }
    }
}
impl std::fmt::Display for ProgressError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}",
            serde_json::to_string(self).map_err(|_| std::fmt::Error)?
        )
    }
}
impl std::error::Error for ProgressError {}
pub type ProgressResult<T> = Result<T, ProgressError>;
fn failure(code: &str, message: impl Into<String>) -> ProgressError {
    ProgressError::new(code, message, json!({}))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProgressProvenance {
    pub application_identity: Option<String>,
    pub catalog_hash: String,
}

/// One engine-owned durable section of a version 2 envelope. The section's own
/// `version` selects its validator and migrations, independent of the game's.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SectionEnvelope {
    pub version: u32,
    pub data: Value,
}

/// A host-facing description of a save, from the game's optional summary hook.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProgressSummary {
    pub progress_key: BigNum,
    /// At most 64 bytes.
    pub caption: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProgressSave {
    pub format: String,
    /// 1, or 2 when a durable section is registered or the contract has a summary hook.
    pub version: u32,
    pub game_id: String,
    pub schema_version: u32,
    pub label: String,
    pub data: Value,
    /// Version 2 only; empty (and omitted from the JSON) in version 1.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub engine: BTreeMap<String, SectionEnvelope>,
    /// Version 2 only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<ProgressSummary>,
    pub provenance: ProgressProvenance,
    pub seed: u32,
    pub checksum: String,
}
impl ProgressSave {
    pub fn from_json(source: &str) -> ProgressResult<Self> {
        let value = engine_model::parse_unique_json(source, MAX_PROGRESS_BYTES)
            .map_err(|error| failure("progress_json", error))?;
        let save: Self = serde_json::from_value(value)
            .map_err(|error| failure("progress_format", error.to_string()))?;
        save.validate()?;
        Ok(save)
    }
    /// The version 2 digest extends the version 1 tuple with `engine` and `summary`.
    pub fn digest(&self) -> ProgressResult<String> {
        if self.version == 2 {
            canonical_hash(&(
                &self.format,
                self.version,
                &self.game_id,
                self.schema_version,
                &self.label,
                &self.data,
                &self.provenance,
                self.seed,
                &self.engine,
                &self.summary,
            ))
        } else {
            canonical_hash(&(
                &self.format,
                self.version,
                &self.game_id,
                self.schema_version,
                &self.label,
                &self.data,
                &self.provenance,
                self.seed,
            ))
        }
        .map_err(|error| failure("progress_numeric", error))
    }
    pub fn validate(&self) -> ProgressResult<()> {
        if self.format != "engine-progress-save"
            || !matches!(self.version, 1 | 2)
            || !valid_game_id(&self.game_id)
            || self.schema_version == 0
            || self.label.len() > 128
            || self.label.chars().any(char::is_control)
            || !is_hash(&self.checksum)
            || !is_hash(&self.provenance.catalog_hash)
            || self
                .provenance
                .application_identity
                .as_deref()
                .is_some_and(|id| !is_hash(id))
        {
            return Err(failure(
                "progress_format",
                "Invalid progress format, identity, label or provenance",
            ));
        }
        self.validate_members()?;
        bounded_value(&self.data)?;
        if crate::canonical_hash::json_byte_len(self).map_err(|e| failure("progress_json", e))?
            > MAX_PROGRESS_BYTES
        {
            return Err(failure("progress_size", "Progress envelope exceeds 1 MiB"));
        }
        if self.digest()? != self.checksum {
            return Err(failure("progress_checksum", "Progress checksum mismatch"));
        }
        Ok(())
    }
}

impl ProgressSave {
    /// Version 1 carries neither engine members; version 2 bounds them.
    fn validate_members(&self) -> ProgressResult<()> {
        if self.version == 1 {
            if self.engine.is_empty() && self.summary.is_none() {
                return Ok(());
            }
            return Err(failure(
                "progress_format",
                "Progress version 1 carries no engine sections or summary",
            ));
        }
        if self.engine.len() > MAX_DURABLE_SECTIONS
            || self.engine.iter().any(|(name, section)| {
                !valid_section_name(name) || !(1..=MAX_VERSIONS).contains(&section.version)
            })
            || self
                .summary
                .as_ref()
                .is_some_and(|summary| summary.caption.len() > MAX_SUMMARY_CAPTION_BYTES)
        {
            return Err(failure(
                "progress_format",
                "Invalid engine section count, name or version, or summary caption",
            ));
        }
        let mut total = 0;
        for (name, section) in &self.engine {
            let bytes = bounded_value_bytes(&section.data)?;
            total += bytes;
            if bytes > MAX_SECTION_BYTES || total > MAX_SECTION_BYTES {
                return Err(ProgressError::new(
                    "progress_section_oversize",
                    "Engine sections exceed 256 KiB each or together",
                    json!({"section":name}),
                ));
            }
        }
        Ok(())
    }
}

/// Typed pre-startup resource seeds. Names are verified against the destination
/// registration and Rust type, then decoded and validated before any startup runs.
#[derive(Default)]
pub struct ProgressResources {
    values: BTreeMap<String, (TypeId, Value)>,
}
impl ProgressResources {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn insert<T: Serialize + Send + Sync + 'static>(
        &mut self,
        name: &str,
        value: T,
    ) -> Result<&mut Self, String> {
        if self.values.len() >= 64
            || name.is_empty()
            || name.len() > 128
            || self.values.contains_key(name)
        {
            return Err("Progress resources require unique bounded names; maximum 64".into());
        }
        self.values.insert(
            name.into(),
            (
                TypeId::of::<T>(),
                serde_json::to_value(value).map_err(|e| e.to_string())?,
            ),
        );
        Ok(self)
    }
}

type Validate = Arc<dyn Fn(&Value) -> Result<(), String> + Send + Sync>;
type Capture = Arc<dyn Fn(&EngineWorld) -> Result<Value, String> + Send + Sync>;
type Resume = Arc<dyn Fn(&Value) -> Result<ProgressResources, String> + Send + Sync>;
type SummaryHook = fn(&EngineWorld) -> Result<ProgressSummary, String>;
/// One pure adjacent migration. Returning an error leaves the source untouched.
pub type ProgressMigration = fn(Value) -> Result<Value, String>;
#[derive(Clone)]
struct Version {
    schema: Value,
    validate: Validate,
}
#[derive(Clone)]
/// A game's explicit portable domain contract. Schema objects describe the API;
/// the typed validator enforces its actual rules. Schema versions must be bumped
/// when the serialized domain changes, even when the Rust type name stays stable.
pub struct ProgressContract {
    game_id: String,
    current_version: u32,
    versions: BTreeMap<u32, Version>,
    migrations: BTreeMap<u32, ProgressMigration>,
    capture: Capture,
    resume: Resume,
    summary: Option<SummaryHook>,
}
impl ProgressContract {
    pub fn new<T: Serialize + DeserializeOwned + Send + Sync + 'static>(
        game_id: &str,
        current_version: u32,
        schema: Value,
        validate: fn(&T) -> Result<(), String>,
        capture: fn(&EngineWorld) -> Result<T, String>,
        resume: fn(&T) -> Result<ProgressResources, String>,
    ) -> Result<Self, String> {
        if !valid_game_id(game_id) || !(1..=MAX_VERSIONS).contains(&current_version) {
            return Err("Progress requires a bounded lowercase reverse-DNS game ID and schema version 1..32".into());
        }
        bounded_schema(&schema)?;
        Ok(Self {
            game_id: game_id.into(),
            current_version,
            versions: BTreeMap::from([(
                current_version,
                Version {
                    schema,
                    validate: Arc::new(move |value| {
                        validate(&T::deserialize(value).map_err(|e| e.to_string())?)
                    }),
                },
            )]),
            migrations: BTreeMap::new(),
            capture: Arc::new(move |world| {
                serde_json::to_value(capture(world)?).map_err(|e| e.to_string())
            }),
            resume: Arc::new(move |value| {
                resume(&T::deserialize(value).map_err(|e| e.to_string())?)
            }),
            summary: None,
        })
    }
    /// Describe each captured save to the host. A contract with a summary hook
    /// writes version 2 envelopes even when it registers no durable section.
    pub fn with_summary(mut self, summary: SummaryHook) -> Self {
        self.summary = Some(summary);
        self
    }
    /// Register exactly one adjacent migration. Missing historical versions are
    /// allowed declarations, but saves requiring those gaps are rejected.
    pub fn add_migration(
        &mut self,
        from_version: u32,
        schema: Value,
        validate: fn(&Value) -> Result<(), String>,
        migrate: ProgressMigration,
    ) -> Result<&mut Self, String> {
        if from_version == 0
            || from_version >= self.current_version
            || self.versions.contains_key(&from_version)
        {
            return Err("Migration source must be a unique older positive schema version".into());
        }
        bounded_schema(&schema)?;
        self.versions.insert(
            from_version,
            Version {
                schema,
                validate: Arc::new(validate),
            },
        );
        self.migrations.insert(from_version, migrate);
        Ok(self)
    }
    pub fn descriptor(&self) -> Value {
        json!({"game_id":self.game_id,"schema_version":self.current_version,
            "schema":self.versions[&self.current_version].schema,
            "versions":self.versions.iter().map(|(version,entry)|json!({"version":version,"schema":entry.schema})).collect::<Vec<_>>(),
            "migrations":self.migrations.keys().map(|version|json!({"from_version":version,"to_version":version+1})).collect::<Vec<_>>(),
            "resume":"fresh_entry","max_save_bytes":MAX_PROGRESS_BYTES})
    }
    fn validate_version(&self, version: u32, data: &Value) -> ProgressResult<()> {
        bounded_value(data)?;
        let entry = self.versions.get(&version).ok_or_else(|| {
            ProgressError::new(
                "progress_migration_missing",
                "Progress version has no declared validator",
                json!({"version":version}),
            )
        })?;
        (entry.validate)(data).map_err(|message| {
            ProgressError::new("progress_data_invalid", message, json!({"version":version}))
        })
    }
}

/// An engine-owned durable section: bounded JSON captured from the same world as
/// the game's progress data and seeded back into one engine resource. Callbacks
/// are trusted, deterministic, side-effect-free Rust. The data holds no tick or
/// boundary values: reconstruction restarts the simulation clock, so `seed`
/// rebuilds every transient field as of tick 0 of the new runtime.
#[derive(Clone)]
pub struct DurableSection {
    /// Matches the host-channel pattern `engine.<name>@<major>`, at most 64 bytes.
    pub name: String,
    /// The registered `engine.*` resource this section seeds, and no other.
    pub resource: String,
    /// Current section version, 1..=32.
    pub version: u32,
    /// Largest serialized capture. Each and all sections together are at most
    /// [`MAX_SECTION_BYTES`].
    pub max_bytes: usize,
    pub capture: fn(&EngineWorld) -> Result<Value, String>,
    pub validate: fn(u32, &Value) -> Result<(), String>,
    /// Adjacent steps keyed by their from-version, ending at `version - 1`.
    pub migrations: BTreeMap<u32, ProgressMigration>,
    /// The full initial resource JSON for validated data of the current version.
    pub seed: fn(&Value) -> Result<Value, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ProgressMigrationStep {
    pub from_version: u32,
    pub to_version: u32,
    pub before_hash: String,
    pub after_hash: String,
    /// The engine section this step migrates; absent for the game's own steps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ProgressChange {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<Value>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ProgressPreparation {
    pub game_id: String,
    pub source_schema_version: u32,
    pub target_schema_version: u32,
    pub source_checksum: String,
    pub target_catalog_hash: String,
    pub application_identity: Option<String>,
    pub data: Value,
    pub resource_seeds: BTreeMap<String, Value>,
    pub steps: Vec<ProgressMigrationStep>,
    pub changes: Vec<ProgressChange>,
    pub changes_truncated: bool,
    pub diagnostics: Vec<Value>,
    pub preparation_hash: String,
}

impl EngineBuilder {
    pub fn register_progress(&mut self, contract: ProgressContract) -> Result<&mut Self, String> {
        if self.registry.progress.is_some() {
            return Err("A game may register only one progress contract".into());
        }
        self.registry.progress = Some(contract);
        Ok(self)
    }
    /// Whether a [`ProgressContract`] is registered; without one,
    /// `capture_progress` fails `progress_unsupported`.
    pub fn has_progress_contract(&self) -> bool {
        self.registry.progress.is_some()
    }
    /// Register one engine durable section (at most four) after the `engine.*`
    /// resource it seeds. Registration is part of catalog identity.
    pub fn register_durable_section(
        &mut self,
        section: DurableSection,
    ) -> Result<&mut Self, String> {
        let sections = &self.registry.durable_sections;
        let name = &section.name;
        if sections.len() >= MAX_DURABLE_SECTIONS {
            return Err(format!(
                "At most {MAX_DURABLE_SECTIONS} engine durable sections can be registered"
            ));
        }
        if !valid_section_name(name) {
            return Err(format!(
                "Durable section {name} must match engine.<name>@<major> in at most 64 bytes"
            ));
        }
        if sections
            .iter()
            .any(|other| other.name == *name || other.resource == section.resource)
        {
            return Err(format!(
                "Durable section {name} or its resource {} is already registered",
                section.resource
            ));
        }
        if !(1..=MAX_VERSIONS).contains(&section.version) {
            return Err(format!("Durable section {name} version must be 1..=32"));
        }
        if !(1..=MAX_SECTION_BYTES).contains(&section.max_bytes)
            || sections.iter().map(|other| other.max_bytes).sum::<usize>() + section.max_bytes
                > MAX_SECTION_BYTES
        {
            return Err(format!(
                "Durable section {name} max_bytes must leave all sections within 256 KiB"
            ));
        }
        if !section.resource.starts_with("engine.")
            || !self.registry.resources.contains_key(&section.resource)
        {
            return Err(format!(
                "Durable section {name} must seed an already registered engine.* resource"
            ));
        }
        let mut next = section.version;
        for &from in section.migrations.keys().rev() {
            if from == 0 || from + 1 != next {
                return Err(format!(
                    "Durable section {name} migrations must be adjacent steps ending at version {}",
                    section.version - 1
                ));
            }
            next = from;
        }
        self.registry.durable_sections.push(section);
        Ok(self)
    }
    fn progress_target_hash(&self) -> ProgressResult<String> {
        let systems = ordered(self.systems.clone()).map_err(|e| failure("progress_catalog", e))?;
        let startup = ordered(self.startup.clone()).map_err(|e| failure("progress_catalog", e))?;
        canonical_hash(&catalog(
            &self.registry,
            &systems,
            &startup,
            &ordered(self.reconcile.clone()).map_err(|e| failure("progress_catalog", e))?,
        ))
        .map_err(|e| failure("progress_catalog", e))
    }
    pub fn progress_catalog(&self) -> ProgressResult<Option<Value>> {
        self.registry
            .progress
            .as_ref()
            .map(|contract| {
                let mut value = contract.descriptor();
                value["target_catalog_hash"] = json!(self.progress_target_hash()?);
                value["application_identity"] = json!(self.registry.application_identity);
                Ok(value)
            })
            .transpose()
    }
    fn validated_progress_resources(
        &self,
        seeds: ProgressResources,
    ) -> ProgressResult<BTreeMap<String, Value>> {
        let mut result = BTreeMap::new();
        for (name, (ty, value)) in seeds.values {
            // Engine-owned transports/backends are never durable game progress.
            // In particular session context/transition must remain runtime-owned.
            if name.starts_with("engine.") {
                return Err(ProgressError::new(
                    "progress_resource_reserved",
                    "Engine resources cannot be seeded by durable progress",
                    json!({"resource":name}),
                ));
            }
            let binding = self.registry.resources.get(&name).ok_or_else(|| {
                ProgressError::new(
                    "progress_resource_unknown",
                    "Progress refers to an unregistered resource",
                    json!({"resource":name}),
                )
            })?;
            if binding.ty != ty {
                return Err(ProgressError::new(
                    "progress_resource_type",
                    "Progress resource Rust type differs from its registration",
                    json!({"resource":name}),
                ));
            }
            check_resource_seed(binding, &value)?;
            result.insert(name, value);
        }
        let mut pending: Vec<(&Value, usize)> = result.values().map(|v| (v, 1usize)).collect();
        let mut nodes = 1usize;
        check_value_tree(&mut pending, &mut nodes)?;
        if crate::canonical_hash::json_byte_len(&result).map_err(|e| failure("progress_json", e))?
            > MAX_PROGRESS_BYTES
        {
            return Err(failure("progress_size", "Progress JSON exceeds 1 MiB"));
        }
        Ok(result)
    }
    /// Validate and migrate domain state without constructing an ECS world.
    /// Resume seeds are fully decoded and validated here; startup and asset
    /// admission remain separate and can still reject a current scene target.
    pub fn prepare_progress(&self, save: &ProgressSave) -> ProgressResult<ProgressPreparation> {
        save.validate()?;
        let contract = self.registry.progress.as_ref().ok_or_else(|| {
            failure(
                "progress_unsupported",
                "This game has not registered durable progress",
            )
        })?;
        if save.game_id != contract.game_id {
            return Err(failure(
                "progress_game_mismatch",
                "Progress belongs to a different game",
            ));
        }
        if save.schema_version > contract.current_version {
            return Err(failure(
                "progress_future_version",
                "Progress was authored by a newer unsupported schema",
            ));
        }
        let mut data = save.data.clone();
        let mut steps = Vec::new();
        contract.validate_version(save.schema_version, &data)?;
        for version in save.schema_version..contract.current_version {
            let migrate = contract.migrations.get(&version).ok_or_else(|| {
                ProgressError::new(
                    "progress_migration_missing",
                    "No adjacent migration is registered",
                    json!({"from_version":version,"to_version":version+1}),
                )
            })?;
            let next =
                migrate(data.clone()).map_err(|e| failure("progress_migration_failed", e))?;
            contract.validate_version(version + 1, &next)?;
            let repeat =
                migrate(data.clone()).map_err(|e| failure("progress_migration_failed", e))?;
            bounded_value(&repeat)?;
            let before_hash = canonical_hash(&data).map_err(|e| failure("progress_numeric", e))?;
            let after_hash = canonical_hash(&next).map_err(|e| failure("progress_numeric", e))?;
            if canonical_hash(&repeat).map_err(|e| failure("progress_numeric", e))? != after_hash {
                return Err(failure(
                    "progress_migration_nondeterministic",
                    "Repeated migration returned a different result",
                ));
            }
            steps.push(ProgressMigrationStep {
                from_version: version,
                to_version: version + 1,
                before_hash,
                after_hash,
                section: None,
            });
            data = next;
        }
        let mut resource_seeds = self.validated_progress_resources(
            (contract.resume)(&data).map_err(|e| failure("progress_resume", e))?,
        )?;
        let repeat = self.validated_progress_resources(
            (contract.resume)(&data).map_err(|e| failure("progress_resume", e))?,
        )?;
        if canonical_hash(&resource_seeds).map_err(|e| failure("progress_numeric", e))?
            != canonical_hash(&repeat).map_err(|e| failure("progress_numeric", e))?
        {
            return Err(failure(
                "progress_resume_nondeterministic",
                "Repeated resume returned different resource seeds",
            ));
        }
        self.prepare_sections(save, &mut steps, &mut resource_seeds)?;
        let mut changes = Vec::new();
        let mut truncated = false;
        diff(
            "",
            Some(&save.data),
            Some(&data),
            &mut changes,
            &mut truncated,
        );
        let mut prepared = ProgressPreparation {
            game_id: contract.game_id.clone(),
            source_schema_version: save.schema_version,
            target_schema_version: contract.current_version,
            source_checksum: save.checksum.clone(),
            target_catalog_hash: self.progress_target_hash()?,
            application_identity: self.registry.application_identity.clone(),
            data,
            resource_seeds,
            steps,
            changes,
            changes_truncated: truncated,
            diagnostics: Vec::new(),
            preparation_hash: String::new(),
        };
        prepared.preparation_hash =
            canonical_hash(&prepared).map_err(|e| failure("progress_numeric", e))?;
        Ok(prepared)
    }
    /// Validate, migrate (twice) and seed each engine section in the save. The
    /// seed enters only the section's own registered resource, which is why the
    /// `engine.*` refusal for game progress does not apply here.
    fn prepare_sections(
        &self,
        save: &ProgressSave,
        steps: &mut Vec<ProgressMigrationStep>,
        resource_seeds: &mut BTreeMap<String, Value>,
    ) -> ProgressResult<()> {
        for (name, saved) in &save.engine {
            let section = self
                .registry
                .durable_sections
                .iter()
                .find(|section| section.name == *name)
                .ok_or_else(|| {
                    ProgressError::new(
                        "progress_section_unsupported",
                        "This build does not register that engine durable section",
                        json!({"section":name}),
                    )
                })?;
            if saved.version > section.version {
                return Err(ProgressError::new(
                    "progress_section_future_version",
                    "Engine section was written by a newer unsupported version",
                    json!({"section":name,"version":saved.version,"supported":section.version}),
                ));
            }
            let check = |version: u32, data: &Value| {
                let bytes = bounded_value_bytes(data)?;
                if bytes > section.max_bytes {
                    return Err(ProgressError::new(
                        "progress_section_oversize",
                        "Engine section exceeds its registered size bound",
                        json!({"section":name,"bytes":bytes,"max_bytes":section.max_bytes}),
                    ));
                }
                (section.validate)(version, data).map_err(|message| {
                    ProgressError::new(
                        "progress_data_invalid",
                        message,
                        json!({"section":name,"version":version}),
                    )
                })
            };
            let failed = |message: String| {
                ProgressError::new(
                    "progress_migration_failed",
                    message,
                    json!({"section":name}),
                )
            };
            let mut data = saved.data.clone();
            check(saved.version, &data)?;
            for version in saved.version..section.version {
                let migrate = section.migrations.get(&version).ok_or_else(|| {
                    ProgressError::new(
                        "progress_migration_missing",
                        "No adjacent section migration is registered",
                        json!({"section":name,"from_version":version,"to_version":version+1}),
                    )
                })?;
                let next = migrate(data.clone()).map_err(failed)?;
                check(version + 1, &next)?;
                let repeat = migrate(data.clone()).map_err(failed)?;
                bounded_value(&repeat)?;
                let before_hash =
                    canonical_hash(&data).map_err(|e| failure("progress_numeric", e))?;
                let after_hash =
                    canonical_hash(&next).map_err(|e| failure("progress_numeric", e))?;
                if canonical_hash(&repeat).map_err(|e| failure("progress_numeric", e))?
                    != after_hash
                {
                    return Err(ProgressError::new(
                        "progress_migration_nondeterministic",
                        "Repeated section migration returned a different result",
                        json!({"section":name}),
                    ));
                }
                steps.push(ProgressMigrationStep {
                    from_version: version,
                    to_version: version + 1,
                    before_hash,
                    after_hash,
                    section: Some(name.clone()),
                });
                data = next;
            }
            let seed = (section.seed)(&data).map_err(|message| {
                ProgressError::new("progress_resume", message, json!({"section":name}))
            })?;
            let binding = self
                .registry
                .resources
                .get(&section.resource)
                .expect("A section's resource is registered before the section");
            check_resource_seed(binding, &seed)?;
            // Like game resume callbacks, section reconstruction must reproduce the
            // same typed resource before a prepared load can be published.
            let repeat = (section.seed)(&data).map_err(|message| {
                ProgressError::new("progress_resume", message, json!({"section":name}))
            })?;
            check_resource_seed(binding, &repeat)?;
            if canonical_hash(&seed).map_err(|e| failure("progress_numeric", e))?
                != canonical_hash(&repeat).map_err(|e| failure("progress_numeric", e))?
            {
                return Err(ProgressError::new(
                    "progress_resume_nondeterministic",
                    "Repeated section seed returned different resource state",
                    json!({"section":name}),
                ));
            }
            resource_seeds.insert(section.resource.clone(), seed);
        }
        Ok(())
    }
    pub fn guarded_progress(
        &self,
        save: &ProgressSave,
        expected: &str,
    ) -> ProgressResult<ProgressPreparation> {
        let prepared = self.prepare_progress(save)?;
        if expected != prepared.preparation_hash {
            return Err(ProgressError::new(
                "progress_preparation_conflict",
                "Progress preparation no longer matches this source and game contract",
                json!({"expected":expected,"actual":prepared.preparation_hash}),
            ));
        }
        Ok(prepared)
    }
}

impl Engine {
    pub fn progress_catalog(&self) -> Option<Value> {
        self.registry.progress.as_ref().map(|contract| {
            let mut value = contract.descriptor();
            value["target_catalog_hash"] = json!(self.catalog_hash());
            value["application_identity"] = json!(self.application_identity());
            value
        })
    }
    pub fn capture_progress(&self, label: &str) -> ProgressResult<ProgressSave> {
        if label.len() > 128 || label.chars().any(char::is_control) {
            return Err(failure(
                "progress_format",
                "Progress label exceeds its format bounds",
            ));
        }
        if self.fault.is_some() {
            return Err(failure(
                "progress_runtime_faulted",
                "Cannot capture progress from a faulted runtime",
            ));
        }
        self.world
            .validate()
            .map_err(|e| failure("progress_world_invalid", e))?;
        for validator in &self.restore_validators {
            validator(&self.world).map_err(|e| failure("progress_world_invalid", e))?;
        }
        let contract = self.registry.progress.as_ref().ok_or_else(|| {
            failure(
                "progress_unsupported",
                "This game has not registered durable progress",
            )
        })?;
        let data = (contract.capture)(&self.world).map_err(|e| failure("progress_capture", e))?;
        contract.validate_version(contract.current_version, &data)?;
        // Sections and the summary are read from the same world in the same call.
        let mut engine = BTreeMap::new();
        for section in &self.registry.durable_sections {
            let name = &section.name;
            let data = (section.capture)(&self.world).map_err(|message| {
                ProgressError::new("progress_capture", message, json!({"section":name}))
            })?;
            let bytes = crate::canonical_hash::json_byte_len(&data)
                .map_err(|e| failure("progress_json", e))?;
            if bytes > section.max_bytes {
                return Err(ProgressError::new(
                    "progress_section_oversize",
                    "Engine section exceeds its registered size bound",
                    json!({"section":name,"bytes":bytes,"max_bytes":section.max_bytes}),
                ));
            }
            bounded_value_tree_only(&data)?;
            (section.validate)(section.version, &data).map_err(|message| {
                ProgressError::new(
                    "progress_data_invalid",
                    message,
                    json!({"section":name,"version":section.version}),
                )
            })?;
            engine.insert(
                name.clone(),
                SectionEnvelope {
                    version: section.version,
                    data,
                },
            );
        }
        let summary = contract
            .summary
            .map(|summarize| {
                summarize(&self.world).map_err(|message| {
                    ProgressError::new("progress_capture", message, json!({"summary":true}))
                })
            })
            .transpose()?;
        let mut save = ProgressSave {
            format: "engine-progress-save".into(),
            version: if engine.is_empty() && summary.is_none() {
                1
            } else {
                2
            },
            game_id: contract.game_id.clone(),
            schema_version: contract.current_version,
            label: label.into(),
            data,
            engine,
            summary,
            provenance: ProgressProvenance {
                application_identity: self.application_identity().map(str::to_owned),
                catalog_hash: self.catalog_hash().into(),
            },
            seed: self.seed() as u32,
            checksum: String::new(),
        };
        save.checksum = save.digest()?;
        save.validate()?;
        Ok(save)
    }
}

impl EngineWorld {
    /// Whether the game registered a [`ProgressContract`].
    pub fn has_progress_contract(&self) -> bool {
        self.registry.progress.is_some()
    }
}

/// Add registered durable sections to the catalog. A build with none keeps its
/// historical catalog hash.
pub(crate) fn include_sections_catalog(registry: &Registry, catalog: &mut Value) {
    if !registry.durable_sections.is_empty() {
        catalog["durable_sections"] = registry
            .durable_sections
            .iter()
            .map(|section| {
                (
                    section.name.clone(),
                    json!({"resource":section.resource,"version":section.version,
                        "max_bytes":section.max_bytes,
                        "migrations":section.migrations.keys().collect::<Vec<_>>()}),
                )
            })
            .collect::<serde_json::Map<_, _>>()
            .into();
    }
}

/// `^engine\.[a-z][a-z0-9_.]*@[1-9][0-9]{0,3}$`, at most 64 bytes.
fn valid_section_name(name: &str) -> bool {
    let Some((body, major)) = name
        .strip_prefix("engine.")
        .and_then(|rest| rest.split_once('@'))
    else {
        return false;
    };
    name.len() <= 64
        && body.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && body
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.')
        && (1..=4).contains(&major.len())
        && major.bytes().all(|b| b.is_ascii_digit())
        && !major.starts_with('0')
}
/// A seed must be bounded, decode as its resource's registered type and pass its validator.
fn check_resource_seed(binding: &ResourceBinding, value: &Value) -> ProgressResult<()> {
    bounded_value(value)?;
    let decoded = (binding.decode)(value).map_err(|e| failure("progress_resource_invalid", e))?;
    (binding.validate)(decoded.as_ref()).map_err(|e| failure("progress_resource_invalid", e))
}

fn valid_game_id(id: &str) -> bool {
    id.len() <= 200
        && id.contains('.')
        && id.split('.').all(|segment| {
            !segment.is_empty()
                && segment.as_bytes()[0].is_ascii_lowercase()
                && !segment.ends_with('-')
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}
fn is_hash(value: &str) -> bool {
    engine_model::is_lowercase_sha256(value)
}
fn bounded_schema(schema: &Value) -> Result<(), String> {
    let bytes = bounded_value_bytes(schema).map_err(|e| e.to_string())?;
    if !schema.is_object() || bytes > 64 * 1024 {
        return Err("Progress schema requires an object of at most 64 KiB".into());
    }
    Ok(())
}
fn check_value_tree(pending: &mut Vec<(&Value, usize)>, nodes: &mut usize) -> ProgressResult<()> {
    const SAFE: u64 = 9_007_199_254_740_991;
    let mut wire_invalid = false;
    while let Some((value, depth)) = pending.pop() {
        *nodes += 1;
        if depth > 64 || *nodes > 32768 {
            return Err(failure(
                "progress_bounds",
                "Progress JSON exceeds its depth or node bound",
            ));
        }
        match value {
            Value::Number(number) => {
                if number.as_u64().is_some_and(|v| v > SAFE)
                    || number.as_i64().is_some_and(|v| v < -(SAFE as i64))
                    || number.as_f64().is_some_and(|v| v.abs() > SAFE as f64)
                {
                    wire_invalid = true;
                }
            }
            Value::Array(values) => pending.extend(values.iter().map(|v| (v, depth + 1))),
            Value::Object(values) => pending.extend(values.values().map(|v| (v, depth + 1))),
            _ => {}
        }
    }
    if wire_invalid {
        return Err(failure(
            "progress_numeric",
            "Integer exceeds JavaScript safe range; use a decimal-string serde adapter",
        ));
    }
    Ok(())
}
fn bounded_value_tree_only(value: &Value) -> ProgressResult<()> {
    let mut pending = vec![(value, 0usize)];
    let mut nodes = 0usize;
    check_value_tree(&mut pending, &mut nodes)
}
fn bounded_value_bytes(value: &Value) -> ProgressResult<usize> {
    bounded_value_tree_only(value)?;
    let bytes =
        crate::canonical_hash::json_byte_len(value).map_err(|e| failure("progress_json", e))?;
    if bytes > MAX_PROGRESS_BYTES {
        return Err(failure("progress_size", "Progress JSON exceeds 1 MiB"));
    }
    Ok(bytes)
}
fn bounded_value(value: &Value) -> ProgressResult<()> {
    let _ = bounded_value_bytes(value)?;
    Ok(())
}
fn diff(
    path: &str,
    before: Option<&Value>,
    after: Option<&Value>,
    changes: &mut Vec<ProgressChange>,
    truncated: &mut bool,
) {
    if before == after {
        return;
    }
    if changes.len() >= MAX_CHANGES {
        *truncated = true;
        return;
    }
    if let (Some(Value::Object(left)), Some(Value::Object(right))) = (before, after) {
        let keys: BTreeSet<_> = left.keys().chain(right.keys()).collect();
        for key in keys {
            let l = left.get(key);
            let r = right.get(key);
            if l == r {
                continue;
            }
            let child_path = if key.contains('~') || key.contains('/') {
                format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"))
            } else {
                format!("{path}/{key}")
            };
            diff(&child_path, l, r, changes, truncated);
        }
    } else {
        // Diff payloads are capped separately from the full migrated document.
        let bytes = before
            .into_iter()
            .chain(after)
            .map(|v| crate::canonical_hash::json_byte_len(v).unwrap_or(MAX_PROGRESS_BYTES))
            .sum::<usize>();
        if bytes > 8192 {
            *truncated = true;
            return;
        }
        changes.push(ProgressChange {
            path: path.into(),
            before: before.cloned(),
            after: after.cloned(),
        });
    }
}
