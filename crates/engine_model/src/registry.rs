//! Component and scene-validator registration, built-in schemas, and legacy component admission.
use crate::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Transform {
    translation: [f64; 3],
    rotation: [f64; 4],
    scale: [f64; 3],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Shape {
    #[serde(rename = "kind")]
    _kind: ShapeKind,
    color: [f64; 3],
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum ShapeKind {
    Box,
    Sphere,
    Capsule,
    Cylinder,
    Ring,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    #[serde(rename = "kind")]
    _kind: BodyKind,
    #[serde(rename = "solid")]
    _solid: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum BodyKind {
    Static,
    Dynamic,
}

/// Catalog metadata mirrors the validator above. It is descriptive structured
/// documentation, not a claim to accept arbitrary JSON Schema dialects.
fn legacy_catalog() -> Value {
    json!({
        "format": "engine-component-catalog",
        "version": 1,
        "scene_schema_version": 1,
        "unknown_fields": "reject",
        "component_fields_required": true,
        "max_json_bytes": MAX_JSON_BYTES,
        "max_components_per_entity": MAX_COMPONENTS_PER_ENTITY,
        "scene": {
            "id": "lowercase hyphenated UUID; distinct from entity IDs",
            "label": {"type":"string", "min_length":1, "max_length":96, "non_whitespace":true, "control_characters":false},
            "entities": {"type":"map", "key":"lowercase hyphenated UUID", "max_entries":4096},
            "parent": "null or an existing entity UUID; no cycles"
        },
        "components": {
            TRANSFORM: {
                "description":"Transform in meters; right-handed, Y up, negative Z forward.",
                "fields": {
                    "translation":{"type":"number_array", "length":3, "minimum":-100000, "maximum":100000, "finite":true, "units":"meters"},
                    "rotation":{"type":"number_array", "length":4, "finite":true, "order":"XYZW", "squared_norm":1, "squared_norm_tolerance":0.001},
                    "scale":{"type":"number_array", "length":3, "minimum":0.001, "maximum":1000, "finite":true}
                }
            },
            SHAPE: {
                "description":"Centered visual geometry with UV0. Box/sphere diameter 1; Y-axis cylinder radius .5 height 1; capsule radius .25 straight .5; Y-axis torus ring major radius .35 tube .15. Scale supplies dimensions; colliders are separate.",
                "requires":[TRANSFORM],
                "fields": {
                    "kind":{"type":"string", "enum":["box", "sphere", "capsule", "cylinder", "ring"]},
                    "color":{"type":"number_array", "length":3, "minimum":0, "maximum":1, "finite":true, "order":"RGB"}
                }
            },
            BODY: {
                "description":"Collision and movement classification.",
                "requires":[TRANSFORM,SHAPE],
                "fields": {
                    "kind":{"type":"string", "enum":["static","dynamic"]},
                    "solid":{"type":"boolean"}
                }
            },

        }
    })
}

type ComponentValidator = std::sync::Arc<dyn Fn(&Value, &str) -> Vec<Diagnostic> + Send + Sync>;
type SceneValidator = std::sync::Arc<dyn Fn(&Scene) -> Vec<Diagnostic> + Send + Sync>;
type ContextSceneValidator =
    std::sync::Arc<dyn Fn(&ValidationContext<'_>) -> Vec<Diagnostic> + Send + Sync>;
type ContextComponentValidator = std::sync::Arc<
    dyn for<'scene> Fn(
            &ValidationContext<'scene>,
            &'scene str,
            &'scene Value,
            &str,
        ) -> Vec<Diagnostic>
        + Send
        + Sync,
>;

#[derive(Clone)]
pub(crate) struct TypedComponentValidation {
    pub(crate) type_id: std::any::TypeId,
    pub(crate) validate: ContextComponentValidator,
}

#[derive(Clone)]
#[doc(hidden)]
pub struct LiveComponentValidation {
    pub(crate) type_id: std::any::TypeId,
    pub(crate) validate: LiveComponentValidator,
    pub(crate) live_asset_refs: Option<LiveAssetRefValidator>,
}
impl LiveComponentValidation {
    pub fn validate_at(&self, value: &dyn std::any::Any, path: &str) -> Option<Vec<Diagnostic>> {
        if self.type_id != value.type_id() {
            return None;
        }
        (self.validate)(value, path)
    }

    pub fn has_live_asset_refs(&self) -> bool {
        self.live_asset_refs.is_some()
    }

    pub fn validate_asset_refs(
        &self,
        value: &dyn std::any::Any,
        visits: &mut usize,
        references: &mut usize,
    ) -> Option<Result<(), Diagnostic>> {
        let check = self.live_asset_refs.as_ref()?;
        if self.type_id != value.type_id() {
            return None;
        }
        Some(check(value, visits, references))
    }
}

type LiveComponentValidator =
    std::sync::Arc<dyn Fn(&dyn std::any::Any, &str) -> Option<Vec<Diagnostic>> + Send + Sync>;
pub(crate) type LiveAssetRefValidator = std::sync::Arc<
    dyn Fn(&dyn std::any::Any, &mut usize, &mut usize) -> Result<(), Diagnostic> + Send + Sync,
>;

#[derive(Clone)]
pub(crate) enum SceneValidatorCallback {
    Raw(SceneValidator),
    Context(ContextSceneValidator),
}

/// Opt-in steady-state dirty-dependency declaration for a scene validator.
///
/// When a world was already fully validated on the prior tick and no structural
/// change (spawn, despawn, component insert/remove, reparent, world swap, restore,
/// or forced full validation) occurred, a watched scene validator only needs to
/// re-run if at least one of its declared dependencies mutated on the current tick.
///
/// Unannotated / custom scene validators default to un-scoped ("always run"),
/// preserving exact legacy behavior.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SceneValidatorWatch {
    /// Component names whose in-place mutations require re-running this validator.
    pub watched_components: Vec<String>,
    /// Conditional component watches: `(triggers, watched)`. When any component in
    /// `triggers` is present in the scene, in-place mutations to any component in
    /// `watched` require re-running this validator.
    pub conditional_watches: Vec<(Vec<String>, Vec<String>)>,
    /// Whether in-place `Transform` mutations on any ancestor of a parented entity
    /// require re-running this validator (no-op when no entity in the scene has a parent).
    pub watch_ancestor_transforms: bool,
    /// Whether parent/hierarchy changes require re-running this validator.
    pub watch_hierarchy: bool,
    /// Whether entity label changes require re-running this validator.
    pub watch_labels: bool,
    /// Whether any resource mutation requires re-running this validator.
    pub watch_resources: bool,
}

impl SceneValidatorWatch {
    pub fn new(watched_components: &[&str]) -> Self {
        Self {
            watched_components: watched_components.iter().map(|s| (*s).to_owned()).collect(),
            ..Self::default()
        }
    }

    pub fn with_conditional(mut self, conditional_watches: &[(&[&str], &[&str])]) -> Self {
        self.conditional_watches
            .extend(conditional_watches.iter().map(|(triggers, watched)| {
                (
                    triggers.iter().map(|s| (*s).to_owned()).collect(),
                    watched.iter().map(|s| (*s).to_owned()).collect(),
                )
            }));
        self
    }

    pub fn with_ancestor_transforms(mut self, watch: bool) -> Self {
        self.watch_ancestor_transforms = watch;
        self
    }

    pub fn with_hierarchy(mut self, watch: bool) -> Self {
        self.watch_hierarchy = watch;
        self
    }

    pub fn with_labels(mut self, watch: bool) -> Self {
        self.watch_labels = watch;
        self
    }

    pub fn with_resources(mut self, watch: bool) -> Self {
        self.watch_resources = watch;
        self
    }

    /// Resolve all component names watched for the given set of present components.
    pub fn effective_watched_components<'a>(
        &'a self,
        present: &BTreeSet<&str>,
    ) -> BTreeSet<&'a str> {
        let mut out: BTreeSet<&'a str> =
            self.watched_components.iter().map(String::as_str).collect();
        for (triggers, watched) in &self.conditional_watches {
            if triggers.iter().any(|t| present.contains(t.as_str())) {
                out.extend(watched.iter().map(String::as_str));
            }
        }
        out
    }
}

#[derive(Clone)]
pub(crate) struct RegisteredSceneValidator {
    pub(crate) identity: std::sync::Arc<()>,
    pub(crate) callback: SceneValidatorCallback,
    pub(crate) runtime_reads: Option<RuntimeSceneReads>,
    pub(crate) watch: Option<SceneValidatorWatch>,
    pub(crate) builtin_surface_owners: bool,
}

#[derive(Clone)]
pub(crate) struct RuntimeSceneReads {
    components: BTreeSet<String>,
    borrowed: Vec<(String, std::any::TypeId)>,
    blocked_present: BTreeSet<String>,
    conditional_reads: Vec<(Vec<String>, Vec<String>)>,
    pub(crate) active_when_present: Option<Vec<String>>,
    pub(crate) active_when_pairs: Vec<(String, String)>,
}

/// Opaque identities captured before a trusted registration batch. Cloning a
/// registry preserves identities; re-registering a callback creates a new one.
#[doc(hidden)]
pub struct SceneValidatorRegistrations(BTreeMap<String, std::sync::Arc<()>>);

/// Identity of the exact model registration paired with a live component codec.
#[doc(hidden)]
#[derive(Clone)]
pub struct RuntimeComponentRegistration(std::sync::Arc<()>);

#[derive(Clone)]
pub(crate) struct ComponentSpec {
    pub(crate) identity: std::sync::Arc<()>,
    // Immutable schema shared by the builder snapshots used for plugin rollback.
    pub(crate) descriptor: std::sync::Arc<Value>,
    pub(crate) requires: Vec<String>,
    pub(crate) validate: ComponentValidator,
    pub(crate) typed: Option<TypedComponentValidation>,
    pub(crate) live: Option<LiveComponentValidation>,
    pub(crate) cache_decode: bool,
    pub(crate) share_identical_decode: bool,
    pub(crate) runtime_live: bool,
    pub(crate) original_typed_semantics: bool,
    pub(crate) asset_references: Option<Vec<AssetReferenceDeclaration>>,
}

/// Explicit registration is the authority for both parsing and discovery.
#[derive(Clone, Default)]
pub struct ComponentRegistry {
    pub(crate) components: BTreeMap<String, ComponentSpec>,
    pub(crate) scene_validators: BTreeMap<String, RegisteredSceneValidator>,
    pub(crate) has_cache_decode: bool,
    pub(crate) has_shared_decode: bool,
}
impl ComponentRegistry {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn contains(&self, name: &str) -> bool {
        self.components.contains_key(name)
    }
    pub fn remove(&mut self, name: &str) {
        self.components.remove(name);
    }
    pub fn register_raw(
        &mut self,
        name: &str,
        descriptor: Value,
        validate: impl Fn(&Value, &str) -> Vec<Diagnostic> + Send + Sync + 'static,
    ) -> Result<(), String> {
        if name.is_empty() || !name.contains('@') {
            return Err("Component names require an explicit @version.".into());
        }
        if self.components.contains_key(name) {
            return Err(format!("Component {name} is already registered."));
        }
        if descriptor.get("asset_references").is_some() {
            return Err("asset_references is reserved registry metadata; use register_component_asset_references.".into());
        }
        let requires = descriptor
            .get("requires")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        self.components.insert(
            name.into(),
            ComponentSpec {
                identity: std::sync::Arc::new(()),
                descriptor: std::sync::Arc::new(descriptor),
                requires,
                validate: std::sync::Arc::new(validate),
                typed: None,
                live: None,
                cache_decode: false,
                share_identical_decode: false,
                runtime_live: false,
                original_typed_semantics: false,
                asset_references: None,
            },
        );
        Ok(())
    }
    pub fn register<T: serde::de::DeserializeOwned + 'static>(
        &mut self,
        name: &str,
        descriptor: Value,
        validate: fn(&T) -> Result<(), String>,
    ) -> Result<(), String> {
        self.register_raw(name, descriptor, move |value, path| {
            match T::deserialize(value) {
                Ok(component) => validate(&component)
                    .err()
                    .map(|error| vec![Diagnostic::new("invalid_component", path, error)])
                    .unwrap_or_default(),
                Err(error) => vec![Diagnostic::new(
                    "invalid_component",
                    path,
                    error.to_string(),
                )],
            }
        })?;
        let spec = self.components.get_mut(name).unwrap();
        spec.typed = Some(TypedComponentValidation {
            type_id: std::any::TypeId::of::<T>(),
            validate: std::sync::Arc::new(move |context, name, value, path| {
                match context.decode_value::<T>(name, value) {
                    Ok(component) => validate(&component)
                        .err()
                        .map(|error| vec![Diagnostic::new("invalid_component", path, error)])
                        .unwrap_or_default(),
                    Err(error) => vec![Diagnostic::new("invalid_component", path, error)],
                }
            }),
        });
        spec.live = Some(LiveComponentValidation {
            type_id: std::any::TypeId::of::<T>(),
            validate: std::sync::Arc::new(move |value, path| {
                let component = value
                    .downcast_ref::<T>()
                    .expect("Live component type checked");
                Some(
                    validate(component)
                        .err()
                        .map(|error| vec![Diagnostic::new("invalid_component", path, error)])
                        .unwrap_or_default(),
                )
            }),
            live_asset_refs: None,
        });
        spec.original_typed_semantics = true;
        Ok(())
    }

    /// Attach a trusted live typed validator for a built-in raw registration
    /// (`Transform`, `Shape`, `Body`) without altering its JSON/catalog contract.
    /// Returning `None` signals fallback to the original JSON validator.
    #[doc(hidden)]
    pub fn attach_live_component_validator<T: 'static>(
        &mut self,
        name: &str,
        validate: impl Fn(&T, &str) -> Option<Vec<Diagnostic>> + Send + Sync + 'static,
    ) -> Result<(), String> {
        let spec = self
            .components
            .get_mut(name)
            .ok_or_else(|| format!("Component {name} is not registered."))?;
        if spec.typed.is_some() || spec.live.is_some() {
            return Err(format!(
                "Component {name} already has a typed or live registration."
            ));
        }
        spec.live = Some(LiveComponentValidation {
            type_id: std::any::TypeId::of::<T>(),
            validate: std::sync::Arc::new(move |value, path| {
                let component = value
                    .downcast_ref::<T>()
                    .expect("Live component type checked");
                validate(component, path)
            }),
            live_asset_refs: None,
        });
        spec.original_typed_semantics = true;
        Ok(())
    }

    /// Attach a trusted live typed validator plus live asset-reference checker
    /// for a built-in component (e.g., `engine.sprite@1`) whose runtime ECS type
    /// lives in `engine_core` while its JSON validator is a built-in borrowed
    /// fast path in `engine_model`.
    #[doc(hidden)]
    pub fn attach_live_component_validator_with_assets<T: 'static>(
        &mut self,
        name: &str,
        validate: impl Fn(&T, &str) -> Option<Vec<Diagnostic>> + Send + Sync + 'static,
        live_asset_refs: impl Fn(&T, &mut usize, &mut usize) -> Result<(), Diagnostic>
        + Send
        + Sync
        + 'static,
    ) -> Result<(), String> {
        let spec = self
            .components
            .get_mut(name)
            .ok_or_else(|| format!("Component {name} is not registered."))?;
        if spec.live.is_some() {
            return Err(format!("Component {name} already has a live registration."));
        }
        spec.live = Some(LiveComponentValidation {
            type_id: std::any::TypeId::of::<T>(),
            validate: std::sync::Arc::new(move |value, path| {
                let component = value
                    .downcast_ref::<T>()
                    .expect("Live component type checked");
                validate(component, path)
            }),
            live_asset_refs: Some(std::sync::Arc::new(move |value, visits, references| {
                let component = value
                    .downcast_ref::<T>()
                    .expect("Live component type checked");
                live_asset_refs(component, visits, references)
            })),
        });
        spec.original_typed_semantics = true;
        Ok(())
    }

    /// Replace the live typed validator of an already-registered built-in component whose
    /// runtime ECS type lives in `engine_core` (e.g., `engine.camera2d@1`, `engine.tilemap@1`).
    #[doc(hidden)]
    pub fn replace_live_component_validator<T: 'static>(
        &mut self,
        name: &str,
        validate: impl Fn(&T, &str) -> Option<Vec<Diagnostic>> + Send + Sync + 'static,
        live_asset_refs: Option<
            impl Fn(&T, &mut usize, &mut usize) -> Result<(), Diagnostic> + Send + Sync + 'static,
        >,
    ) -> Result<(), String> {
        let spec = self
            .components
            .get_mut(name)
            .ok_or_else(|| format!("Component {name} is not registered."))?;
        if !spec.original_typed_semantics || spec.runtime_live {
            return Err(format!(
                "Component {name} cannot replace its live validator after override or activation."
            ));
        }
        spec.live = Some(LiveComponentValidation {
            type_id: std::any::TypeId::of::<T>(),
            validate: std::sync::Arc::new(move |value, path| {
                let component = value
                    .downcast_ref::<T>()
                    .expect("Live component type checked");
                validate(component, path)
            }),
            live_asset_refs: live_asset_refs.map(|check| -> LiveAssetRefValidator {
                std::sync::Arc::new(move |value, visits, references| {
                    let component = value
                        .downcast_ref::<T>()
                        .expect("Live component type checked");
                    check(component, visits, references)
                })
            }),
        });
        Ok(())
    }

    /// Trusted experimental opt-in: the live adapter must prove that the
    /// borrowed value equals its JSON roundtrip and satisfies numeric transport.
    /// Its serde codecs must be deterministic and have no observable effects;
    /// opting in explicitly permits skipping those codecs during validation.
    /// The original semantic validator still runs at its normal ordered slot.
    /// Raw registrations cannot opt in unless paired with a live validator;
    /// removal/re-registration drops this flag.
    #[doc(hidden)]
    pub fn enable_runtime_component_validation<T: 'static>(
        &mut self,
        name: &str,
    ) -> Result<(), String> {
        let spec = self
            .components
            .get_mut(name)
            .ok_or_else(|| format!("Component {name} is not registered."))?;
        if !spec
            .live
            .as_ref()
            .is_some_and(|live| live.type_id == std::any::TypeId::of::<T>())
        {
            return Err(format!(
                "Component {name} is not registered with the requested Rust type."
            ));
        }
        if !spec.original_typed_semantics {
            return Err(format!(
                "Component {name} has an overridden JSON validator and cannot use its original typed callback."
            ));
        }
        spec.runtime_live = true;
        Ok(())
    }

    #[doc(hidden)]
    pub fn capture_scene_validator_registrations(&self) -> SceneValidatorRegistrations {
        SceneValidatorRegistrations(
            self.scene_validators
                .iter()
                .map(|(name, validator)| (name.clone(), validator.identity.clone()))
                .collect(),
        )
    }

    /// Certify only callbacks installed since the captured registration batch.
    /// Trusted callbacks may inspect all metadata and component membership, but
    /// promise to read JSON payloads only from `components`. They may receive an
    /// internal projection with other payloads withheld. `blocked_present`
    /// disables that projection whenever any listed component exists, including
    /// owners that can invoke custom callbacks with unrestricted scene access.
    /// Existing raw/context registrations remain opaque unless explicitly paired
    /// with this contract. This declaration is not inferred from public names.
    #[doc(hidden)]
    pub fn declare_runtime_scene_reads_since(
        &mut self,
        before: &SceneValidatorRegistrations,
        components: &BTreeSet<String>,
        blocked_present: &BTreeSet<String>,
    ) -> Result<(), String> {
        for (name, validator) in &mut self.scene_validators {
            if before
                .0
                .get(name)
                .is_some_and(|identity| std::sync::Arc::ptr_eq(identity, &validator.identity))
            {
                continue;
            }
            validator.runtime_reads = Some(RuntimeSceneReads {
                components: components.clone(),
                borrowed: Vec::new(),
                blocked_present: blocked_present.clone(),
                conditional_reads: Vec::new(),
                active_when_present: None,
                active_when_pairs: Vec::new(),
            });
        }
        Ok(())
    }

    /// Fine-grained payload-read and trigger declaration for built-in pure engine
    /// scene validators. `conditional_reads` pairs `(triggers, reads)`: when any
    /// trigger is present in the scene, `reads` are treated as inspected payloads.
    /// `active_when_present`: when `Some(triggers)` and none are present, the
    /// validator is guaranteed to emit no diagnostics and have no side effects.
    #[doc(hidden)]
    pub fn declare_builtin_scene_validator_reads(
        &mut self,
        name: &str,
        unconditional_reads: &[&str],
        conditional_reads: &[(&[&str], &[&str])],
        active_when_present: Option<&[&str]>,
    ) -> Result<(), String> {
        self.declare_builtin_scene_validator_reads_with_blockers(
            name,
            unconditional_reads,
            conditional_reads,
            active_when_present,
            &[],
        )
    }

    /// Fine-grained payload-read, trigger, and blocker declaration for built-in
    /// pure engine scene validators that must fall back to complete-scene
    /// projection whenever any `blocked_present` component is present.
    #[doc(hidden)]
    pub fn declare_builtin_scene_validator_reads_with_blockers(
        &mut self,
        name: &str,
        unconditional_reads: &[&str],
        conditional_reads: &[(&[&str], &[&str])],
        active_when_present: Option<&[&str]>,
        blocked_present: &[&str],
    ) -> Result<(), String> {
        let validator = self
            .scene_validators
            .get_mut(name)
            .ok_or_else(|| format!("Scene validator {name} is not registered."))?;
        validator.runtime_reads = Some(RuntimeSceneReads {
            components: unconditional_reads
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            borrowed: Vec::new(),
            blocked_present: blocked_present.iter().map(|s| (*s).to_owned()).collect(),
            conditional_reads: conditional_reads
                .iter()
                .map(|(triggers, reads)| {
                    (
                        triggers.iter().map(|s| (*s).to_owned()).collect(),
                        reads.iter().map(|s| (*s).to_owned()).collect(),
                    )
                })
                .collect(),
            active_when_present: active_when_present
                .map(|triggers| triggers.iter().map(|s| (*s).to_owned()).collect()),
            active_when_pairs: Vec::new(),
        });
        Ok(())
    }

    fn add_builtin_scene_validator_active_pairs(
        &mut self,
        name: &str,
        pairs: &[(&str, &str)],
    ) -> Result<(), String> {
        let reads = self
            .scene_validators
            .get_mut(name)
            .and_then(|validator| validator.runtime_reads.as_mut())
            .ok_or_else(|| format!("Validator {name} needs a declared read contract."))?;
        reads.active_when_pairs.extend(
            pairs
                .iter()
                .map(|(a, b)| ((*a).to_owned(), (*b).to_owned())),
        );
        Ok(())
    }

    /// Require a matching Rust type before withholding a payload that a
    /// context validator borrows. Resolve the type at projection time because
    /// the component can belong to a different, later-installed plugin.
    /// Unconditional and conditional JSON reads still take precedence.
    #[doc(hidden)]
    pub fn declare_builtin_scene_validator_borrow<T: 'static>(
        &mut self,
        name: &str,
        component: &str,
    ) -> Result<(), String> {
        let reads = self
            .scene_validators
            .get_mut(name)
            .filter(|validator| matches!(validator.callback, SceneValidatorCallback::Context(_)))
            .and_then(|validator| validator.runtime_reads.as_mut())
            .ok_or_else(|| format!("Context validator {name} needs a declared read contract."))?;
        reads
            .borrowed
            .push((component.into(), std::any::TypeId::of::<T>()));
        Ok(())
    }

    /// Whether every registered scene validator has declared a runtime read contract.
    #[doc(hidden)]
    pub fn all_scene_validators_declared(&self) -> bool {
        self.scene_validators
            .values()
            .all(|v| v.runtime_reads.is_some())
    }

    /// Determine payloads that every paired callback promises not to inspect.
    /// An opaque callback or present blocker selects the complete legacy path
    /// before any serializers or semantic callbacks execute.
    #[doc(hidden)]
    pub fn runtime_validation_components(&self, present: &BTreeSet<&str>) -> BTreeSet<String> {
        self.runtime_validation_components_matching(|name| present.contains(name))
    }

    /// Ask about live membership only for payloads and blockers that can affect
    /// this projection. A callback's read contract applies even when it is idle.
    #[doc(hidden)]
    pub fn runtime_validation_components_matching(
        &self,
        mut present: impl FnMut(&str) -> bool,
    ) -> BTreeSet<String> {
        let mut candidates = BTreeSet::new();
        for (name, spec) in &self.components {
            if !spec.runtime_live
                || (spec
                    .asset_references
                    .as_ref()
                    .is_some_and(|refs| !refs.is_empty())
                    && spec
                        .live
                        .as_ref()
                        .is_none_or(|live| live.live_asset_refs.is_none()))
            {
                continue;
            }
            let can_withhold = self.scene_validators.values().all(|v| {
                v.runtime_reads
                    .as_ref()
                    .is_some_and(|reads| !reads.components.contains(name))
            });
            if can_withhold && present(name) {
                candidates.insert(name.clone());
            }
        }
        if !candidates.is_empty() {
            for validator in self.scene_validators.values() {
                let Some(reads) = &validator.runtime_reads else {
                    candidates.clear();
                    break;
                };
                if reads.blocked_present.iter().any(|name| present(name)) {
                    candidates.clear();
                    break;
                }
                for (name, expected) in &reads.borrowed {
                    if candidates.contains(name)
                        && self.runtime_validation_type(name) != Some(*expected)
                    {
                        candidates.remove(name);
                    }
                }
                for (triggers, read_list) in &reads.conditional_reads {
                    if triggers.iter().any(|t| present(t)) {
                        candidates.retain(|name| !read_list.iter().any(|r| r == name));
                    }
                }
                if candidates.is_empty() {
                    break;
                }
            }
        }
        candidates
    }

    /// Whether any registered scene validator needs to execute for the given
    /// set of present component names. Returns `true` for any opaque validator
    /// or any validator without an `active_when_present` trigger guard.
    #[doc(hidden)]
    pub fn has_active_scene_validators(&self, present: &BTreeSet<&str>) -> bool {
        self.scene_validators.values().any(|validator| {
            let Some(reads) = validator.runtime_reads.as_ref() else {
                return true;
            };
            let Some(triggers) = reads.active_when_present.as_ref() else {
                return true;
            };
            triggers.iter().any(|name| present.contains(name.as_str()))
                || reads
                    .active_when_pairs
                    .iter()
                    .any(|(a, b)| present.contains(a.as_str()) && present.contains(b.as_str()))
        })
    }

    /// Whether every currently-active scene validator for `present` is solely the
    /// built-in `engine.render_extensions.owners@1` validator operating strictly on
    /// `engine.surface@1` (with `engine.render_pipeline@1`, `engine.particle_emitter@1`,
    /// and `engine.gpu_particle_emitter@1` all absent).
    ///
    /// When this returns `true`, `engine.render_extensions.owners@1` reduces to a pure
    /// per-archetype membership check: every entity carrying `engine.surface@1` must
    /// also carry one of the supported geometry or trail-emitter components.
    #[doc(hidden)]
    pub fn active_scene_validators_only_builtin_surface_owners(
        &self,
        present: &BTreeSet<&str>,
    ) -> bool {
        if !present.contains("engine.surface@1")
            || present.contains("engine.render_pipeline@1")
            || present.contains("engine.particle_emitter@1")
            || present.contains("engine.gpu_particle_emitter@1")
        {
            return false;
        }
        let mut saw_surface_owners = false;
        for validator in self.scene_validators.values() {
            let active = match validator.runtime_reads.as_ref() {
                None => true,
                Some(reads) => match reads.active_when_present.as_ref() {
                    None => true,
                    Some(triggers) => {
                        triggers.iter().any(|name| present.contains(name.as_str()))
                            || reads.active_when_pairs.iter().any(|(a, b)| {
                                present.contains(a.as_str()) && present.contains(b.as_str())
                            })
                    }
                },
            };
            if active {
                if validator.builtin_surface_owners {
                    saw_surface_owners = true;
                } else {
                    return false;
                }
            }
        }
        saw_surface_owners
    }

    #[doc(hidden)]
    pub fn runtime_validation_type(&self, name: &str) -> Option<std::any::TypeId> {
        let spec = self.components.get(name)?;
        spec.runtime_live
            .then(|| spec.live.as_ref().expect("Live runtime component").type_id)
    }

    #[doc(hidden)]
    pub fn capture_runtime_component_registration(
        &self,
        name: &str,
    ) -> Option<RuntimeComponentRegistration> {
        let spec = self.components.get(name)?;
        spec.runtime_live
            .then(|| RuntimeComponentRegistration(spec.identity.clone()))
    }

    #[doc(hidden)]
    pub fn runtime_component_registration_matches(
        &self,
        name: &str,
        registration: &RuntimeComponentRegistration,
    ) -> bool {
        self.components.get(name).is_some_and(|spec| {
            spec.runtime_live
                && (spec.asset_references.as_ref().is_none_or(Vec::is_empty)
                    || spec
                        .live
                        .as_ref()
                        .is_some_and(|live| live.live_asset_refs.is_some()))
                && std::sync::Arc::ptr_eq(&spec.identity, &registration.0)
        })
    }

    /// Whether `name` declares any component asset references.
    #[doc(hidden)]
    pub fn component_has_asset_references(&self, name: &str) -> bool {
        self.components.get(name).is_some_and(|spec| {
            spec.asset_references
                .as_ref()
                .is_some_and(|refs| !refs.is_empty())
        })
    }

    /// Reuse this typed decode during one scene validation. Semantic validation
    /// still runs at its original position and standalone component validation is
    /// unchanged. Raw or differently typed registrations cannot opt in.
    pub fn cache_component_decode<T: 'static>(&mut self, name: &str) -> Result<(), String> {
        let spec = self
            .components
            .get_mut(name)
            .ok_or_else(|| format!("Component {name} is not registered."))?;
        if !spec
            .typed
            .as_ref()
            .is_some_and(|typed| typed.type_id == std::any::TypeId::of::<T>())
        {
            return Err(format!(
                "Component {name} is not registered with the requested Rust type."
            ));
        }
        spec.cache_decode = true;
        self.has_cache_decode = true;
        Ok(())
    }
    /// Built-in fast path for validators that can inspect borrowed JSON without
    /// decoding. Keep the typed registration available to validation-context
    /// consumers; opting into shared decoding still uses its typed validator.
    pub(crate) fn set_borrowed_validator(
        &mut self,
        name: &str,
        validate: impl Fn(&Value, &str) -> Vec<Diagnostic> + Send + Sync + 'static,
    ) {
        let spec = self.components.get_mut(name).expect("registered built-in");
        // Replacing even a built-in JSON validation path requires a new live
        // opt-in; the earlier paired semantic callback is no longer authority.
        spec.runtime_live = false;
        spec.identity = std::sync::Arc::new(());
        spec.original_typed_semantics = false;
        spec.live = None;
        assert!(
            spec.typed.is_some(),
            "borrowed path retains a typed registration"
        );
        spec.validate = std::sync::Arc::new(validate);
    }
    /// Also reuse the last identical value decoded for this component across
    /// entities during one immutable scene validation. This is an explicit
    /// promise that `T` deserializes deterministically from JSON alone and that
    /// consumers treat its decoded value as immutable (including interior state).
    /// Semantic validators still execute for every entity in their original order.
    /// Numeric representation and signed-zero bits must match; nothing is retained
    /// across validation calls. Raw and differently typed registrations cannot opt in.
    pub fn share_identical_component_decode<T: 'static>(
        &mut self,
        name: &str,
    ) -> Result<(), String> {
        self.cache_component_decode::<T>(name)?;
        self.components
            .get_mut(name)
            .unwrap()
            .share_identical_decode = true;
        self.has_shared_decode = true;
        Ok(())
    }

    pub fn register_scene_validator(
        &mut self,
        name: &str,
        validate: impl Fn(&Scene) -> Vec<Diagnostic> + Send + Sync + 'static,
    ) -> Result<(), String> {
        if self.scene_validators.contains_key(name) {
            return Err(format!("Scene validator {name} already exists."));
        }
        self.scene_validators.insert(
            name.into(),
            RegisteredSceneValidator {
                identity: std::sync::Arc::new(()),
                callback: SceneValidatorCallback::Raw(std::sync::Arc::new(validate)),
                runtime_reads: None,
                watch: None,
                builtin_surface_owners: false,
            },
        );
        Ok(())
    }

    /// Opt-in scene validation with typed decode reuse. Ordering remains the
    /// same lexical registration-name order as ordinary scene validators.
    pub fn register_context_scene_validator(
        &mut self,
        name: &str,
        validate: impl Fn(&ValidationContext<'_>) -> Vec<Diagnostic> + Send + Sync + 'static,
    ) -> Result<(), String> {
        if self.scene_validators.contains_key(name) {
            return Err(format!("Scene validator {name} already exists."));
        }
        self.scene_validators.insert(
            name.into(),
            RegisteredSceneValidator {
                identity: std::sync::Arc::new(()),
                callback: SceneValidatorCallback::Context(std::sync::Arc::new(validate)),
                runtime_reads: None,
                watch: None,
                builtin_surface_owners: false,
            },
        );
        Ok(())
    }

    /// Register a context scene validator with an explicit steady-state watch
    /// declaration so unchanged ticks can skip re-running it when none of its
    /// watched dependencies mutated.
    pub fn register_watched_context_scene_validator(
        &mut self,
        name: &str,
        watch: SceneValidatorWatch,
        validate: impl Fn(&ValidationContext<'_>) -> Vec<Diagnostic> + Send + Sync + 'static,
    ) -> Result<(), String> {
        self.register_context_scene_validator(name, validate)?;
        self.set_scene_validator_watch(name, watch)
    }

    /// Attach an opt-in steady-state dirty-dependency watch to an existing scene
    /// validator. Unannotated validators default to un-scoped ("always run").
    pub fn set_scene_validator_watch(
        &mut self,
        name: &str,
        watch: SceneValidatorWatch,
    ) -> Result<(), String> {
        let validator = self
            .scene_validators
            .get_mut(name)
            .ok_or_else(|| format!("Scene validator {name} is not registered."))?;
        validator.watch = Some(watch);
        Ok(())
    }

    /// Declare a steady-state dirty-dependency watch for a built-in engine scene validator.
    #[doc(hidden)]
    pub fn declare_builtin_scene_validator_watch(
        &mut self,
        name: &str,
        watched_components: &[&str],
        conditional_watches: &[(&[&str], &[&str])],
        watch_ancestor_transforms: bool,
        watch_hierarchy: bool,
    ) -> Result<(), String> {
        self.set_scene_validator_watch(
            name,
            SceneValidatorWatch::new(watched_components)
                .with_conditional(conditional_watches)
                .with_ancestor_transforms(watch_ancestor_transforms)
                .with_hierarchy(watch_hierarchy),
        )
    }

    /// Opaque identity of a registered scene validator, used by runtime live guards
    /// to ensure overrides automatically invalidate previously paired guards.
    #[doc(hidden)]
    pub fn scene_validator_identity(&self, name: &str) -> Option<std::sync::Arc<()>> {
        self.scene_validators
            .get(name)
            .map(|validator| std::sync::Arc::clone(&validator.identity))
    }

    /// Return all active scene validators for `present` along with their watch specs,
    /// in canonical lexical registration-name order. Returns `None` if ANY active
    /// scene validator is un-scoped (`watch == None`), preserving legacy behavior.
    #[doc(hidden)]
    pub fn active_watched_scene_validators(
        &self,
        present: &BTreeSet<&str>,
    ) -> Option<Vec<(String, std::sync::Arc<()>, SceneValidatorWatch)>> {
        let mut active = Vec::new();
        for (name, validator) in &self.scene_validators {
            let is_active = match validator.runtime_reads.as_ref() {
                None => true,
                Some(reads) => match reads.active_when_present.as_ref() {
                    None => true,
                    Some(triggers) => {
                        triggers.iter().any(|t| present.contains(t.as_str()))
                            || reads.active_when_pairs.iter().any(|(a, b)| {
                                present.contains(a.as_str()) && present.contains(b.as_str())
                            })
                    }
                },
            };
            if !is_active {
                continue;
            }
            let watch = validator.watch.as_ref()?;
            active.push((
                name.clone(),
                std::sync::Arc::clone(&validator.identity),
                watch.clone(),
            ));
        }
        Some(active)
    }
    pub fn validate_component(&self, name: &str, value: &Value) -> Vec<Diagnostic> {
        let Some(spec) = self.components.get(name) else {
            return vec![Diagnostic::new(
                "unknown_component",
                "",
                format!("Component {name} is not registered."),
            )];
        };
        let mut diagnostics = (spec.validate)(value, "");
        if let Err(errors) = self.validate_component_asset_references(name, value) {
            diagnostics.extend(errors);
        }
        diagnostics
    }
    /// Validate a live `&dyn Any` value at `path` using an enabled runtime live validator.
    #[doc(hidden)]
    pub fn validate_live_component_at(
        &self,
        name: &str,
        value: &dyn std::any::Any,
        path: &str,
    ) -> Option<Vec<Diagnostic>> {
        self.live_component_validator(name)?
            .validate_at(value, path)
    }

    /// Resolve once for a validation pass. The borrow pins the exact registration.
    #[doc(hidden)]
    pub fn live_component_validator(&self, name: &str) -> Option<&LiveComponentValidation> {
        let spec = self.components.get(name)?;
        spec.live.as_ref().filter(|_| spec.runtime_live)
    }
    /// Whether `name` has an active live asset-reference validator that can run without
    /// JSON materialization.
    #[doc(hidden)]
    pub fn component_has_live_asset_refs(&self, name: &str) -> bool {
        self.components.get(name).is_some_and(|spec| {
            spec.runtime_live
                && spec
                    .live
                    .as_ref()
                    .is_some_and(|live| live.live_asset_refs.is_some())
        })
    }
    /// Required sibling component names pre-extracted from the component descriptor.
    #[doc(hidden)]
    pub fn component_requires(&self, name: &str) -> &[String] {
        self.components
            .get(name)
            .map_or(&[], |spec| spec.requires.as_slice())
    }
    /// Whether `name` can validate a live `&T` directly without a JSON DOM roundtrip.
    #[doc(hidden)]
    pub fn can_validate_typed_component<T: 'static>(&self, name: &str) -> bool {
        self.components.get(name).is_some_and(|spec| {
            spec.original_typed_semantics
                && spec.live.as_ref().is_some_and(|live| {
                    live.type_id == std::any::TypeId::of::<T>()
                        && (spec.asset_references.as_ref().is_none_or(Vec::is_empty)
                            || live.live_asset_refs.is_some())
                })
        })
    }
    /// Validate a live `&T` directly when `can_validate_typed_component::<T>(name)` holds.
    /// Returns `None` if fallback to JSON validation is required.
    #[doc(hidden)]
    pub fn validate_typed_component<T: 'static>(
        &self,
        name: &str,
        value: &T,
    ) -> Option<Vec<Diagnostic>> {
        let spec = self.components.get(name)?;
        if !spec.original_typed_semantics {
            return None;
        }
        let live = spec.live.as_ref()?;
        if live.type_id != std::any::TypeId::of::<T>() {
            return None;
        }
        let has_asset_refs = spec
            .asset_references
            .as_ref()
            .is_some_and(|refs| !refs.is_empty());
        if has_asset_refs && live.live_asset_refs.is_none() {
            return None;
        }
        let mut diagnostics = (live.validate)(value, "")?;
        if let Some(check_assets) = &live.live_asset_refs {
            let mut visits = 0usize;
            let mut references = 0usize;
            if let Err(err) = check_assets(value, &mut visits, &mut references) {
                diagnostics.push(err);
            }
        }
        Some(diagnostics)
    }
    pub fn catalog(&self) -> Value {
        let components: serde_json::Map<_, _> = self
            .components
            .iter()
            .map(|(name, spec)| {
                let mut descriptor = spec.descriptor.as_ref().clone();
                if let Some(object) = descriptor.as_object_mut() {
                    object.insert(
                        "asset_references".into(),
                        json!(spec.asset_references.as_deref().unwrap_or_default()),
                    );
                }
                (name.clone(), descriptor)
            })
            .collect();
        let mut catalog = json!({
            "format": "engine-component-catalog",
            "version": 3,
            "scene_schema_version": 1,
            "scene_unknown_fields": "reject",
            "component_unknown_fields": "registered serde/validator contract",
            "component_fields_required": "registered serde/validator contract",
            "max_json_bytes": MAX_JSON_BYTES,
            "max_components_per_entity": MAX_COMPONENTS_PER_ENTITY,
            "max_entities": MAX_ENTITIES,
            "asset_reference_limits": asset_reference_limits(),
            "scene_validators": self.scene_validators.keys().collect::<Vec<_>>(),
        });
        catalog["components"] = Value::Object(components);
        catalog
    }
}

#[doc(hidden)]
pub fn validate_transform_fields(
    translation: [f64; 3],
    rotation: [f64; 4],
    scale: [f64; 3],
    path: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let [tx, ty, tz] = translation;
    let [sx, sy, sz] = scale;
    let [rx, ry, rz, rw] = rotation;
    let norm_sq = ((rx * rx + ry * ry) + rz * rz) + rw * rw;
    if (-100_000.0..=100_000.0).contains(&tx)
        && (-100_000.0..=100_000.0).contains(&ty)
        && (-100_000.0..=100_000.0).contains(&tz)
        && (0.001..=1000.0).contains(&sx)
        && (0.001..=1000.0).contains(&sy)
        && (0.001..=1000.0).contains(&sz)
        && (norm_sq - 1.0).abs() <= 0.001
    {
        return;
    }
    for (index, v) in translation.iter().enumerate() {
        check_number(
            *v,
            -100_000.0,
            100_000.0,
            format_args!("{path}/translation/{index}"),
            diagnostics,
        );
    }
    for (index, v) in scale.iter().enumerate() {
        check_number(
            *v,
            0.001,
            1000.0,
            format_args!("{path}/scale/{index}"),
            diagnostics,
        );
    }
    let norm_squared: f64 = rotation.iter().map(|v| v.powi(2)).sum();
    if rotation.iter().any(|v| !v.is_finite()) || (norm_squared - 1.0).abs() > 0.001 {
        diagnostics.push(Diagnostic::new(
            "invalid_rotation",
            format!("{path}/rotation"),
            "Rotation must be a finite, normalized XYZW quaternion (squared norm within 0.001 of 1).",
        ));
    }
}

#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct SpriteFieldValues<'a> {
    pub texture: &'a str,
    pub tint: &'a [f32; 4],
    pub layer: i32,
    pub filter: &'a str,
    pub pixel_scale: bool,
    pub size: &'a [f32; 2],
    pub anchor: &'a [f32; 2],
    pub uv_rect: &'a [f32; 4],
}

#[doc(hidden)]
pub fn validate_sprite_fields(fields: SpriteFieldValues<'_>) -> Result<(), String> {
    if !is_lowercase_sha256(fields.texture) {
        return Err("Texture must be a lowercase SHA256 content ID".into());
    }
    presentation2d::validate_sprite_tint(fields.tint)?;
    if !(-32768..=32767).contains(&fields.layer) || !matches!(fields.filter, "nearest" | "linear") {
        return Err("Layer must fit signed16-bit; filter must be nearest or linear".into());
    }
    if fields.pixel_scale && fields.filter == "linear" {
        return Err("pixel sprites need nearest filtering".into());
    }
    validate_sprite_geometry(fields.size, fields.anchor, fields.uv_rect)
}

#[doc(hidden)]
pub fn validate_required_field_asset_ref(
    field_path: &str,
    asset_id: &str,
    visits: &mut usize,
    references: &mut usize,
) -> Result<(), Diagnostic> {
    *visits += 1;
    if *visits > MAX_ASSET_REFERENCE_VISITS {
        return Err(Diagnostic::new(
            "asset_reference_limit",
            "",
            "Asset resolution exceeds 65536 visited values per entity.",
        ));
    }
    *visits += 1;
    if *visits > MAX_ASSET_REFERENCE_VISITS {
        return Err(Diagnostic::new(
            "asset_reference_limit",
            field_path,
            "Asset resolution exceeds 65536 visited values per entity.",
        ));
    }
    if !is_lowercase_sha256(asset_id) {
        return Err(Diagnostic::new(
            "invalid_asset_id",
            field_path,
            "Declared asset reference must be a 64-character lowercase SHA256 content ID.",
        ));
    }
    *references += 1;
    if *references > MAX_RESOLVED_ASSET_REFERENCES {
        return Err(Diagnostic::new(
            "asset_reference_limit",
            field_path,
            "Asset resolution exceeds 4096 references per entity.",
        ));
    }
    Ok(())
}

#[doc(hidden)]
pub fn validate_optional_field_asset_ref(
    field_path: &str,
    asset_id: Option<&str>,
    visits: &mut usize,
    references: &mut usize,
) -> Result<(), Diagnostic> {
    let Some(asset_id) = asset_id else {
        *visits += 1;
        if *visits > MAX_ASSET_REFERENCE_VISITS {
            return Err(Diagnostic::new(
                "asset_reference_limit",
                "",
                "Asset resolution exceeds 65536 visited values per entity.",
            ));
        }
        return Ok(());
    };
    validate_required_field_asset_ref(field_path, asset_id, visits, references)
}

#[doc(hidden)]
pub fn validate_sprite_texture_asset_ref(
    texture: &str,
    visits: &mut usize,
    references: &mut usize,
) -> Result<(), Diagnostic> {
    validate_required_field_asset_ref("/texture", texture, visits, references)
}

#[doc(hidden)]
pub fn validate_shape_color(color: [f64; 3], path: &str, diagnostics: &mut Vec<Diagnostic>) {
    for (index, v) in color.iter().enumerate() {
        check_number(
            *v,
            0.0,
            1.0,
            format_args!("{path}/color/{index}"),
            diagnostics,
        );
    }
}

#[inline]
fn parse_f64_array<const N: usize>(value: &Value) -> Option<[f64; N]> {
    let items = value.as_array()?;
    if items.len() != N {
        return None;
    }
    let mut out = [0.0f64; N];
    for (slot, item) in out.iter_mut().zip(items) {
        *slot = item.as_f64()?;
    }
    Some(out)
}

fn validate_legacy_component(
    kind: &str,
    value: &Value,
    path: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    match kind {
        TRANSFORM => {
            if let Some(obj) = value.as_object()
                && obj.len() == 3
                && let Some(translation) = obj.get("translation").and_then(parse_f64_array::<3>)
                && let Some(rotation) = obj.get("rotation").and_then(parse_f64_array::<4>)
                && let Some(scale) = obj.get("scale").and_then(parse_f64_array::<3>)
            {
                validate_transform_fields(translation, rotation, scale, path, diagnostics);
                return;
            }
            if let Some(component) = parse_component::<Transform>(value, path, diagnostics) {
                validate_transform_fields(
                    component.translation,
                    component.rotation,
                    component.scale,
                    path,
                    diagnostics,
                );
            }
        }
        SHAPE => {
            if let Some(obj) = value.as_object()
                && obj.len() == 2
                && obj.get("kind").and_then(Value::as_str).is_some_and(|k| {
                    matches!(k, "box" | "sphere" | "capsule" | "cylinder" | "ring")
                })
                && let Some(color) = obj.get("color").and_then(parse_f64_array::<3>)
            {
                validate_shape_color(color, path, diagnostics);
                return;
            }
            if let Some(component) = parse_component::<Shape>(value, path, diagnostics) {
                validate_shape_color(component.color, path, diagnostics);
            }
        }
        BODY => {
            if let Some(obj) = value.as_object()
                && obj.len() == 2
                && obj
                    .get("kind")
                    .and_then(Value::as_str)
                    .is_some_and(|k| matches!(k, "static" | "dynamic"))
                && obj.get("solid").and_then(Value::as_bool).is_some()
            {
                return;
            }
            let _ = parse_component::<Body>(value, path, diagnostics);
        }
        _ => diagnostics.push(Diagnostic::new(
            "unknown_component",
            path,
            format!("Component {kind} is not registered in catalog version 1."),
        )),
    }
}

/// Engine-only authoring types. There is no required player or game rule here.
pub fn builtin_registry() -> ComponentRegistry {
    let mut registry = ComponentRegistry::new();
    let catalog = legacy_catalog();
    for kind in [TRANSFORM, SHAPE, BODY] {
        registry
            .register_raw(
                kind,
                catalog["components"][kind].clone(),
                move |value, path| {
                    let mut diagnostics = Vec::new();
                    validate_legacy_component(kind, value, path, &mut diagnostics);
                    diagnostics
                },
            )
            .expect("unique builtin registration");
    }
    registry
        .register_raw(
            "engine.mesh@1",
            json!({"requires":[TRANSFORM],"fields":{"asset":{"type":"string","format":"sha256"},"node_index":{"type":"integer_or_null","minimum":0,"maximum":2047,"optional":true}}}),
            |value, path| {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Mesh {
                    asset: String,
                    #[serde(default)]
                    node_index: Option<u32>,
                }
                match Mesh::deserialize(value) {
                    Ok(mesh)
                        if mesh.node_index.is_none_or(|index| index < 2048)
                            && mesh.asset.len() == 64
                            && mesh
                                .asset
                                .bytes()
                                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) =>
                    {
                        Vec::new()
                    }
                    _ => vec![Diagnostic::new(
                        "invalid_component",
                        path,
                        "Mesh asset must be a 64-character lowercase SHA-256 content ID.",
                    )],
                }
            },
        )
        .unwrap();
    material::register(&mut registry);
    instances::register(&mut registry);
    vat_crowd::register(&mut registry);
    render_detail::register(&mut registry);
    render_detail::register_mesh_lod(&mut registry);
    stability::register(&mut registry);
    terrain::register(&mut registry);
    environment::register(&mut registry);
    decals::register(&mut registry);
    render_pipeline::register(&mut registry);
    view_texture::register(&mut registry);
    debug_draw::register(&mut registry);
    render_extension_validation::register(&mut registry);
    presentation2d::register(&mut registry);
    lighting2d::register(&mut registry);
    for (component, kind, field) in [
        ("engine.mesh@1", AssetKind::Mesh, "asset"),
        ("engine.surface@1", AssetKind::MaterialProgram, "program"),
        ("engine.sprite@1", AssetKind::Texture, "texture"),
        ("engine.tilemap@1", AssetKind::Texture, "texture"),
    ] {
        registry
            .register_component_asset_references(
                component,
                vec![AssetReferenceDeclaration::new(
                    kind,
                    [AssetPathSegment::field(field)],
                )],
            )
            .expect("builtin asset declaration");
    }
    registry
        .register_component_asset_references(
            "engine.light2d_receiver@1",
            vec![
                AssetReferenceDeclaration::new(
                    AssetKind::Texture,
                    [AssetPathSegment::optional_field("normal_texture")],
                ),
                AssetReferenceDeclaration::new(
                    AssetKind::Texture,
                    [AssetPathSegment::optional_field("emissive_texture")],
                ),
            ],
        )
        .expect("builtin2D receiver assets");
    registry
        .register_component_asset_references(
            "engine.material@1",
            [
                "color_texture",
                "normal_texture",
                "metallic_roughness_texture",
                "emissive_texture",
                "occlusion_texture",
            ]
            .into_iter()
            .map(|field| {
                AssetReferenceDeclaration::new(
                    AssetKind::Texture,
                    [AssetPathSegment::optional_field(field)],
                )
            })
            .chain(std::iter::once(AssetReferenceDeclaration::new(
                AssetKind::Texture,
                [
                    AssetPathSegment::optional_field("toon"),
                    AssetPathSegment::optional_field("palette"),
                ],
            )))
            .collect(),
        )
        .expect("builtin material assets");
    // Declare exact per-validator payload reads and presence triggers for every
    // built-in model scene validator. `engine.presentation@1` stays in the
    // unconditional reads of `engine.environment.ownership@1` because core
    // installs it later and multiple model validators inspect its active flag.
    registry
        .declare_builtin_scene_validator_reads(
            "engine.debug_draw.capacity@1",
            &[],
            &[(&[DEBUG_DRAW], &[DEBUG_DRAW])],
            Some(&[DEBUG_DRAW]),
        )
        .expect("debug draw reads");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.decals.receivers@1",
            &[],
            &[(&[DECAL], &[DECAL])],
            Some(&[DECAL]),
        )
        .expect("decals reads");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.environment.ownership@1",
            &["engine.presentation@1"],
            &[(
                &[ENVIRONMENT_LIGHTING, REFLECTION_PROBE, LIGHTMAP],
                &[ENVIRONMENT_LIGHTING, REFLECTION_PROBE, LIGHTMAP],
            )],
            Some(&[ENVIRONMENT_LIGHTING, REFLECTION_PROBE, LIGHTMAP]),
        )
        .expect("environment reads");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.instances.scene_limits@1",
            &[],
            &[(
                &[instances::INSTANCE_SET, instances::INSTANCE_BURST],
                &[instances::INSTANCE_SET, instances::INSTANCE_BURST],
            )],
            Some(&[instances::INSTANCE_SET, instances::INSTANCE_BURST]),
        )
        .expect("instances reads");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.vat_crowd.scene_limits@1",
            &[],
            &[(&[vat_crowd::VAT_CROWD], &[vat_crowd::VAT_CROWD])],
            Some(&[vat_crowd::VAT_CROWD]),
        )
        .expect("vat_crowd reads");
    registry
        .declare_builtin_scene_validator_watch(
            "engine.vat_crowd.scene_limits@1",
            &[vat_crowd::VAT_CROWD],
            &[],
            false,
            false,
        )
        .expect("vat_crowd watch");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.lighting2d@1",
            &[],
            &[
                (
                    &[LIGHT2D, LIGHT2D_OCCLUDER, LIGHT2D_RECEIVER],
                    &[
                        TRANSFORM,
                        LIGHT2D,
                        LIGHT2D_OCCLUDER,
                        "engine.presentation@1",
                    ],
                ),
                (&[LIGHT2D_ENVIRONMENT], &["engine.presentation@1"]),
            ],
            Some(&[
                LIGHT2D,
                LIGHT2D_OCCLUDER,
                LIGHT2D_RECEIVER,
                LIGHT2D_ENVIRONMENT,
            ]),
        )
        .expect("lighting2d reads");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.light.capacity@1",
            &[],
            &[(
                &["engine.light@1"],
                &["engine.light@1", "engine.presentation@1"],
            )],
            Some(&["engine.light@1"]),
        )
        .expect("light capacity reads");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.presentation2d@1",
            &[],
            &[
                (&["engine.camera2d@1"], &["engine.presentation@1"]),
                (&[LIGHT2D_RECEIVER], &["engine.sprite@1"]),
                (&["engine.tilemap@1"], &["engine.tilemap@1"]),
            ],
            Some(&["engine.camera2d@1", "engine.tilemap@1"]),
        )
        .expect("presentation2d reads");
    registry
        .add_builtin_scene_validator_active_pairs(
            "engine.presentation2d@1",
            &[
                ("engine.sprite@1", SHAPE),
                ("engine.sprite@1", "engine.mesh@1"),
                ("engine.sprite@1", LIGHT2D_RECEIVER),
            ],
        )
        .expect("presentation2d active pairs");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.lod.geometry@1",
            &[],
            &[],
            Some(&["engine.lod@1"]),
        )
        .expect("lod geometry reads");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.mesh_lod.owner@1",
            &[],
            &[(
                &["engine.mesh_lod@1"],
                &["engine.mesh_lod@1", "engine.mesh@1"],
            )],
            Some(&["engine.mesh_lod@1"]),
        )
        .expect("mesh lod reads");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.render_extensions.owners@1",
            &[],
            &[
                (&["engine.render_pipeline@1"], &["engine.presentation@1"]),
                (&["engine.surface@1"], &["engine.particle_emitter@1"]),
            ],
            Some(&["engine.render_pipeline@1", "engine.surface@1"]),
        )
        .expect("render extensions reads");
    registry
        .declare_builtin_scene_validator_watch(
            "engine.render_extensions.owners@1",
            &[],
            &[
                (&["engine.render_pipeline@1"], &["engine.presentation@1"]),
                (
                    &["engine.surface@1"],
                    &["engine.particle_emitter@1", "engine.gpu_particle_emitter@1"],
                ),
            ],
            false,
            false,
        )
        .expect("render extensions watch");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.dither_fade.mesh_lod@1",
            &[],
            &[],
            Some(&[DITHER_FADE]),
        )
        .expect("dither fade reads");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.terrain.ownership@1",
            &[],
            &[(&[TERRAIN], &[TERRAIN, "engine.material@1"])],
            Some(&[TERRAIN]),
        )
        .expect("terrain reads");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.view_texture.sources@1",
            &[],
            &[(
                &[VIEW_TEXTURE],
                &[
                    VIEW_TEXTURE,
                    "engine.presentation@1",
                    "engine.render_pipeline@1",
                    SHAPE,
                    "engine.material@1",
                ],
            )],
            Some(&[VIEW_TEXTURE]),
        )
        .expect("view texture reads");
    debug_assert!(
        registry
            .scene_validators
            .values()
            .all(|v| v.runtime_reads.is_some()),
        "Every builtin model scene validator must declare runtime reads"
    );
    registry
}

/// Default model operations admit only engine-owned authored types.
/// Games provide their own registry; bundled arena tools use engine_legacy.
pub fn default_registry() -> ComponentRegistry {
    builtin_registry()
}

pub fn schema_catalog() -> Value {
    default_registry().catalog()
}
