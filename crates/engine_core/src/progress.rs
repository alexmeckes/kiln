//! Explicit game-owned durable progress, separate from exact engine checkpoints.
//!
//! Migration callbacks are trusted, deterministic, side-effect-free Rust. They
//! transform bounded domain JSON; they never receive an ECS or physical world.
use crate::{
    Engine, EngineBuilder, EngineWorld, canonical_hash, catalog, ordered, validate_wire_numbers,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    any::TypeId,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub const MAX_PROGRESS_BYTES: usize = 1024 * 1024;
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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProgressSave {
    pub format: String,
    pub version: u32,
    pub game_id: String,
    pub schema_version: u32,
    pub label: String,
    pub data: Value,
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
    pub fn digest(&self) -> ProgressResult<String> {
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
        .map_err(|error| failure("progress_numeric", error))
    }
    pub fn validate(&self) -> ProgressResult<()> {
        if self.format != "engine-progress-save"
            || self.version != 1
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
        bounded_value(&self.data)?;
        if serde_json::to_vec(self)
            .map_err(|e| failure("progress_json", e.to_string()))?
            .len()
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
                        validate(
                            &serde_json::from_value::<T>(value.clone())
                                .map_err(|e| e.to_string())?,
                        )
                    }),
                },
            )]),
            migrations: BTreeMap::new(),
            capture: Arc::new(move |world| {
                serde_json::to_value(capture(world)?).map_err(|e| e.to_string())
            }),
            resume: Arc::new(move |value| {
                resume(&serde_json::from_value::<T>(value.clone()).map_err(|e| e.to_string())?)
            }),
        })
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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ProgressMigrationStep {
    pub from_version: u32,
    pub to_version: u32,
    pub before_hash: String,
    pub after_hash: String,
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
            bounded_value(&value)?;
            let decoded = (binding.decode)(value.clone())
                .map_err(|e| failure("progress_resource_invalid", e))?;
            (binding.validate)(decoded.as_ref())
                .map_err(|e| failure("progress_resource_invalid", e))?;
            result.insert(name, value);
        }
        bounded_value(&json!(result))?;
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
            });
            data = next;
        }
        let resource_seeds = self.validated_progress_resources(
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
        let mut save = ProgressSave {
            format: "engine-progress-save".into(),
            version: 1,
            game_id: contract.game_id.clone(),
            schema_version: contract.current_version,
            label: label.into(),
            data,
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
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn bounded_schema(schema: &Value) -> Result<(), String> {
    bounded_value(schema).map_err(|e| e.to_string())?;
    if !schema.is_object()
        || serde_json::to_vec(schema).map_err(|e| e.to_string())?.len() > 64 * 1024
    {
        return Err("Progress schema requires an object of at most 64 KiB".into());
    }
    Ok(())
}
fn bounded_value(value: &Value) -> ProgressResult<()> {
    let mut pending = vec![(value, 0usize)];
    let mut nodes = 0usize;
    while let Some((value, depth)) = pending.pop() {
        nodes += 1;
        if depth > 64 || nodes > 32768 {
            return Err(failure(
                "progress_bounds",
                "Progress JSON exceeds its depth or node bound",
            ));
        }
        match value {
            Value::Array(values) => pending.extend(values.iter().map(|v| (v, depth + 1))),
            Value::Object(values) => pending.extend(values.values().map(|v| (v, depth + 1))),
            _ => {}
        }
    }
    validate_wire_numbers(value).map_err(|e| failure("progress_numeric", e))?;
    if serde_json::to_vec(value)
        .map_err(|e| failure("progress_json", e.to_string()))?
        .len()
        > MAX_PROGRESS_BYTES
    {
        return Err(failure("progress_size", "Progress JSON exceeds 1 MiB"));
    }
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
            diff(
                &format!("{path}/{}", key.replace('~', "~0").replace('/', "~1")),
                left.get(key),
                right.get(key),
                changes,
                truncated,
            );
        }
    } else {
        // Diff payloads are capped separately from the full migrated document.
        let bytes = before
            .into_iter()
            .chain(after)
            .map(|v| {
                serde_json::to_vec(v)
                    .map(|v| v.len())
                    .unwrap_or(MAX_PROGRESS_BYTES)
            })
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
