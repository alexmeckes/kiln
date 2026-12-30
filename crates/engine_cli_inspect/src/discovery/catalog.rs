use super::{DiscoveryKind, error};
use crate::CliError;
use engine_cli_sim::scripted::ScriptReferences;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

#[derive(Clone, Serialize)]
pub(super) struct Entry {
    pub kind: DiscoveryKind,
    pub name: String,
    pub description: String,
    pub descriptor: Value,
    pub descriptor_revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declaration_index: Option<usize>,
}

pub(super) struct Catalog {
    pub scripted_entry: bool,
    pub entries: BTreeMap<(DiscoveryKind, String), Entry>,
    pub validation_catalog: String,
    pub runtime_catalog_revision: String,
    pub revision: String,
}

/// Borrow the same identity fields that the legacy JSON envelope serialized.
/// canonical_hash materializes its own Value, so an intermediate json! envelope
/// would copy every descriptor an additional time before hashing it.
#[derive(Serialize)]
struct CatalogIdentity<'a> {
    format: &'static str,
    version: u32,
    validation_catalog: &'a str,
    runtime_catalog_revision: &'a str,
    entries: Vec<&'a Entry>,
}

pub fn observe_with_operations(
    operation_schemas: impl Fn() -> &'static BTreeMap<String, Value>,
    operation_description: fn(&str) -> Option<&'static str>,
) -> Result<Arc<Catalog>, CliError> {
    Catalog::observe_with_operations(operation_schemas, operation_description)
}

fn static_operation_entries(
    operation_schemas: impl Fn() -> &'static BTreeMap<String, Value>,
    operation_description: fn(&str) -> Option<&'static str>,
) -> Result<&'static [Entry], CliError> {
    static OPERATIONS: OnceLock<Vec<Entry>> = OnceLock::new();
    if let Some(cached) = OPERATIONS.get() {
        return Ok(cached.as_slice());
    }
    let mut entries = BTreeMap::new();
    for (name, descriptor) in operation_schemas() {
        insert_with_description(
            &mut entries,
            DiscoveryKind::Operation,
            name.as_str(),
            descriptor.clone(),
            None,
            operation_description,
        )?;
    }
    let built: Vec<Entry> = entries.into_values().collect();
    Ok(OPERATIONS.get_or_init(|| built).as_slice())
}

impl Catalog {
    pub(super) fn for_scripted_entry(
        scene: &engine_model::Scene,
        operation_schemas: impl Fn() -> &'static BTreeMap<String, Value>,
        operation_description: fn(&str) -> Option<&'static str>,
    ) -> Result<Self, CliError> {
        // The bundled catalog is process-wide, but a scripted game's registration
        // depends on its scene. Never put this result in the global cache.
        let runtime =
            engine_runtime::Simulation::scene_catalog(scene).map_err(crate::runtime_error)?;
        let runtime_revision =
            engine_core::canonical_hash(&runtime).map_err(crate::runtime_error)?;
        Self::from_runtime_and_static_operations(
            crate::store::catalog_revision(),
            runtime_revision,
            runtime,
            operation_schemas,
            operation_description,
            Some(ScriptReferences::for_scene(scene)),
        )
    }

    pub fn observe_with_operations(
        operation_schemas: impl Fn() -> &'static BTreeMap<String, Value>,
        operation_description: fn(&str) -> Option<&'static str>,
    ) -> Result<Arc<Self>, CliError> {
        if !engine_runtime::has_application() {
            static BUILTIN: OnceLock<Arc<Catalog>> = OnceLock::new();
            if let Some(cached) = BUILTIN.get() {
                return Ok(Arc::clone(cached));
            }
            let built = Arc::new(Self::observe_uncached(
                operation_schemas,
                operation_description,
            )?);
            return Ok(Arc::clone(BUILTIN.get_or_init(|| built)));
        }
        let validation_catalog = crate::store::catalog_revision();
        let runtime = engine_runtime::application_catalog_shared().map_err(crate::runtime_error)?;
        struct CustomCache {
            runtime_source: Arc<Value>,
            catalog: Arc<Catalog>,
        }
        thread_local! {
            static CUSTOM: RefCell<Option<CustomCache>> = const { RefCell::new(None) };
        }
        if let Some(cached) = CUSTOM.with(|slot| {
            slot.borrow()
                .as_ref()
                .filter(|c| {
                    Arc::ptr_eq(&c.runtime_source, &runtime)
                        && c.catalog.validation_catalog == validation_catalog
                })
                .map(|c| Arc::clone(&c.catalog))
        }) {
            return Ok(cached);
        }
        let runtime_catalog_revision =
            engine_core::canonical_hash(&*runtime).map_err(crate::runtime_error)?;
        if let Some(cached) = CUSTOM.with(|slot| {
            slot.borrow()
                .as_ref()
                .filter(|c| {
                    c.catalog.validation_catalog == validation_catalog
                        && c.catalog.runtime_catalog_revision == runtime_catalog_revision
                })
                .map(|c| Arc::clone(&c.catalog))
        }) {
            return Ok(cached);
        }
        let built = Arc::new(Self::from_runtime_and_static_operations(
            validation_catalog,
            runtime_catalog_revision,
            (*runtime).clone(),
            operation_schemas,
            operation_description,
            None,
        )?);
        CUSTOM.with(|slot| {
            *slot.borrow_mut() = Some(CustomCache {
                runtime_source: runtime,
                catalog: Arc::clone(&built),
            });
        });
        Ok(built)
    }

    fn observe_uncached(
        operation_schemas: impl Fn() -> &'static BTreeMap<String, Value>,
        operation_description: fn(&str) -> Option<&'static str>,
    ) -> Result<Self, CliError> {
        let validation_catalog = crate::store::catalog_revision();
        let runtime = engine_runtime::application_catalog_shared().map_err(crate::runtime_error)?;
        let runtime_catalog_revision =
            engine_core::canonical_hash(&*runtime).map_err(crate::runtime_error)?;
        Self::from_runtime_and_static_operations(
            validation_catalog,
            runtime_catalog_revision,
            (*runtime).clone(),
            operation_schemas,
            operation_description,
            None,
        )
    }

    fn from_runtime_and_static_operations(
        validation_catalog: String,
        runtime_catalog_revision: String,
        runtime: Value,
        operation_schemas: impl Fn() -> &'static BTreeMap<String, Value>,
        operation_description: fn(&str) -> Option<&'static str>,
        scripted: Option<ScriptReferences>,
    ) -> Result<Self, CliError> {
        let recipes = BTreeMap::from([
            (
                engine_runtime::recipes::GAME_FLOW_RECIPE.to_owned(),
                engine_runtime::recipes::game_flow_recipe_descriptor(&runtime),
            ),
            (
                engine_runtime::recipes::CHARACTER_RECIPE.to_owned(),
                engine_runtime::recipes::character_recipe_descriptor(&runtime),
            ),
            (
                engine_runtime::recipes::INTERACTION_RECIPE.to_owned(),
                engine_runtime::recipes::interaction_recipe_descriptor(&runtime),
            ),
        ]);
        let mut entries = BTreeMap::new();
        for entry in static_operation_entries(operation_schemas, operation_description)? {
            entries.insert((entry.kind, entry.name.clone()), entry.clone());
        }
        Self::build_with_entries(
            validation_catalog,
            runtime_catalog_revision,
            runtime,
            entries,
            recipes,
            scripted,
        )
    }

    #[cfg(test)]
    pub fn from_values(
        validation_catalog: String,
        runtime: Value,
        operations: BTreeMap<String, Value>,
        recipes: BTreeMap<String, Value>,
    ) -> Result<Self, CliError> {
        // The runtime identity includes all metadata, including fields that do
        // not become discovery entries. Hash before taking owned declarations.
        let runtime_catalog_revision =
            engine_core::canonical_hash(&runtime).map_err(crate::runtime_error)?;
        let mut entries = BTreeMap::new();
        for (name, descriptor) in operations {
            insert(
                &mut entries,
                DiscoveryKind::Operation,
                &name,
                descriptor,
                None,
            )?;
        }
        Self::build_with_entries(
            validation_catalog,
            runtime_catalog_revision,
            runtime,
            entries,
            recipes,
            None,
        )
    }

    fn build_with_entries(
        validation_catalog: String,
        runtime_catalog_revision: String,
        mut runtime: Value,
        mut entries: BTreeMap<(DiscoveryKind, String), Entry>,
        recipes: BTreeMap<String, Value>,
        scripted: Option<ScriptReferences>,
    ) -> Result<Self, CliError> {
        for (kind, field) in [
            (DiscoveryKind::Component, "components"),
            (DiscoveryKind::Resource, "resources"),
            (DiscoveryKind::Action, "actions"),
        ] {
            let Some(Value::Object(descriptors)) = runtime.get_mut(field).map(Value::take) else {
                return Err(error(
                    "discovery_catalog",
                    "Runtime catalog is missing a declaration map",
                    json!({"field":field}),
                ));
            };
            for (name, descriptor) in descriptors {
                insert(&mut entries, kind, &name, descriptor, None)?;
            }
        }
        for (kind, field) in [
            (DiscoveryKind::System, "systems"),
            (DiscoveryKind::Startup, "startup"),
        ] {
            let Some(Value::Array(descriptors)) = runtime.get_mut(field).map(Value::take) else {
                return Err(error(
                    "discovery_catalog",
                    "Runtime catalog is missing a schedule",
                    json!({"field":field}),
                ));
            };
            for (index, descriptor) in descriptors.into_iter().enumerate() {
                // Preserve name inside the exact returned descriptor; only its
                // small lookup key needs a copy before moving the descriptor.
                let name = descriptor["name"]
                    .as_str()
                    .ok_or_else(|| {
                        error(
                            "discovery_catalog",
                            "Scheduled declaration is missing its name",
                            json!({"field":field,"index":index}),
                        )
                    })?
                    .to_owned();
                insert(&mut entries, kind, &name, descriptor, Some(index))?;
            }
        }
        for (name, descriptor) in recipes {
            insert(&mut entries, DiscoveryKind::Recipe, &name, descriptor, None)?;
        }
        // Opt-in: only applications that call enable_big_numbers list numeric types.
        if let Some(Value::Object(types)) = runtime.get_mut("numeric_types").map(Value::take) {
            for (name, descriptor) in types {
                insert(
                    &mut entries,
                    DiscoveryKind::NumericType,
                    &name,
                    descriptor,
                    None,
                )?;
            }
        }
        // Opt-in: only applications that register a host channel list them, each with the
        // channel table's shared admission facts.
        if let Some(channels) = runtime.get_mut("host_channels").map(Value::take) {
            let reserved = channels["reserved"].as_array().cloned().unwrap_or_default();
            let registered = channels["channels"].as_array().cloned().unwrap_or_default();
            for (names, is_reserved) in [(registered, false), (reserved, true)] {
                for name in names.iter().filter_map(Value::as_str) {
                    if entries.contains_key(&(DiscoveryKind::HostChannel, name.to_owned())) {
                        continue;
                    }
                    let descriptor = json!({
                        "name":name,"reserved":is_reserved,"entity":channels["entity"],
                        "max_messages_per_step":channels["max_messages_per_step"],
                        "admission":channels["admission"],
                    });
                    insert(
                        &mut entries,
                        DiscoveryKind::HostChannel,
                        name,
                        descriptor,
                        None,
                    )?;
                }
            }
        }
        // Opt-in: only applications that register an extension list them.
        if let Some(Value::Object(extensions)) = runtime.get_mut("extensions").map(Value::take) {
            for (name, descriptor) in extensions {
                insert(
                    &mut entries,
                    DiscoveryKind::Extension,
                    &name,
                    descriptor,
                    None,
                )?;
            }
        }
        // Only list admitted controls that the game binds or references. Give
        // search rows context while preserving exact descriptors and their hashes.
        if let Some(refs) = &scripted {
            entries.retain(|(kind, name), entry| {
                if *kind != DiscoveryKind::Action {
                    return true;
                }
                entry.description = match (refs.bindings.contains(name), refs.reads.contains(name))
                {
                    (true, true) => "Bound input referenced by a scene script",
                    (true, false) => "Bound in the scene input map",
                    (false, true) => "Referenced by a scene script",
                    (false, false) => return false,
                }
                .into();
                true
            });
        }
        // Schema changes can occur without changing the application's runtime
        // catalog. Include operation contracts and the discovery protocol itself
        // so pagination cannot silently cross either boundary.
        let revision = engine_core::canonical_hash(&CatalogIdentity {
            format: "engine_discovery_catalog",
            version: 1,
            validation_catalog: &validation_catalog,
            runtime_catalog_revision: &runtime_catalog_revision,
            entries: entries.values().collect(),
        })
        .map_err(crate::runtime_error)?;
        Ok(Self {
            scripted_entry: scripted.is_some(),
            entries,
            validation_catalog,
            runtime_catalog_revision,
            revision,
        })
    }
}

fn insert(
    entries: &mut BTreeMap<(DiscoveryKind, String), Entry>,
    kind: DiscoveryKind,
    name: &str,
    descriptor: Value,
    declaration_index: Option<usize>,
) -> Result<(), CliError> {
    insert_with_description(entries, kind, name, descriptor, declaration_index, |_| None)
}

fn insert_with_description(
    entries: &mut BTreeMap<(DiscoveryKind, String), Entry>,
    kind: DiscoveryKind,
    name: &str,
    descriptor: Value,
    declaration_index: Option<usize>,
    operation_description: fn(&str) -> Option<&'static str>,
) -> Result<(), CliError> {
    let entry = Entry {
        kind,
        name: name.to_owned(),
        description: descriptor["description"]
            .as_str()
            .or_else(|| {
                (kind == DiscoveryKind::Operation)
                    .then(|| operation_description(name))
                    .flatten()
            })
            .unwrap_or("")
            .to_owned(),
        descriptor_revision: engine_core::canonical_hash(&descriptor)
            .map_err(crate::runtime_error)?,
        descriptor,
        declaration_index,
    };
    if entries.insert((kind, name.to_owned()), entry).is_some() {
        return Err(error(
            "discovery_catalog",
            "Catalog contains duplicate declaration identities",
            json!({"kind":kind}),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime() -> Value {
        json!({
            "components":{"fixture.data@1":{
                "description":"Unicode café and exact nested values",
                "fields":{"a/b~c":[null,-0.0,1.0,0.125,{"":true}]}
            }},
            "resources":{"fixture.state@1":{"initial":{"count":7},"scope":"scene"}},
            "actions":{"signal":{"description":"Signal","minimum":0.0,"maximum":1.0}},
            "systems":[
                {"name":"z.last","after":["a.first"]},
                {"name":"a.first","before":["z.last"]}
            ],
            "startup":[{"name":"fixture.initialize","writes":["fixture.state@1"]}],
            "other_runtime_metadata":{"must_remain_in_identity":true}
        })
    }

    fn observe(runtime: Value) -> Result<Catalog, CliError> {
        Catalog::from_values("a".repeat(64), runtime, BTreeMap::new(), BTreeMap::new())
    }

    #[test]
    fn checked_callback_contract_survives_focused_discovery() {
        let mut builder = engine_core::EngineBuilder::new();
        builder
            .add_checked_system(
                engine_core::SystemDescriptor::new("fixture.checked").reads("engine.transform3d@1"),
                |_, _| Ok(()),
            )
            .unwrap();
        let runtime = builder.catalog();
        let catalog = observe(runtime.clone()).unwrap();
        let entry = &catalog.entries[&(DiscoveryKind::System, "fixture.checked".into())];
        assert_eq!(entry.descriptor, runtime["systems"][0]);
        assert_eq!(entry.descriptor["access_enforcement"], "checked");
        assert_eq!(entry.descriptor["reads"], json!(["engine.transform3d@1"]));
    }

    #[test]
    fn moved_descriptors_and_borrowed_identity_preserve_the_legacy_envelope() {
        let runtime = runtime();
        let operation = json!({"type":"object","properties":{"operation":{"const":"inspect"}}});
        let catalog = Catalog::from_values(
            "a".repeat(64),
            runtime.clone(),
            BTreeMap::from([("tiles".into(), operation.clone())]),
            BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(
            catalog.runtime_catalog_revision,
            engine_core::canonical_hash(&runtime).unwrap(),
            "Runtime metadata must be hashed before declarations are taken"
        );
        for (kind, field, name) in [
            (DiscoveryKind::Component, "components", "fixture.data@1"),
            (DiscoveryKind::Resource, "resources", "fixture.state@1"),
            (DiscoveryKind::Action, "actions", "signal"),
        ] {
            let entry = &catalog.entries[&(kind, name.into())];
            assert_eq!(entry.descriptor, runtime[field][name]);
            assert_eq!(
                entry.descriptor_revision,
                engine_core::canonical_hash(&runtime[field][name]).unwrap()
            );
        }
        for (kind, field, name, index) in [
            (DiscoveryKind::System, "systems", "z.last", 0),
            (DiscoveryKind::System, "systems", "a.first", 1),
            (DiscoveryKind::Startup, "startup", "fixture.initialize", 0),
        ] {
            let entry = &catalog.entries[&(kind, name.into())];
            assert_eq!(entry.descriptor, runtime[field][index]);
            assert_eq!(entry.declaration_index, Some(index));
        }
        assert_eq!(
            catalog.entries[&(DiscoveryKind::Operation, "tiles".into())].descriptor,
            operation
        );

        // This is the previous complete identity construction. Keep it separate
        // from CatalogIdentity so missing/renamed fields or an array-to-map
        // change cannot silently replace existing discovery pins.
        let legacy = json!({
            "format":"engine_discovery_catalog","version":1,
            "validation_catalog":catalog.validation_catalog,
            "runtime_catalog_revision":catalog.runtime_catalog_revision,
            "entries":catalog.entries.values().collect::<Vec<_>>()
        });
        assert_eq!(
            catalog.revision,
            engine_core::canonical_hash(&legacy).unwrap()
        );

        let mut changed = runtime;
        changed["other_runtime_metadata"]["must_remain_in_identity"] = json!(false);
        assert_ne!(
            observe(changed).unwrap().runtime_catalog_revision,
            catalog.runtime_catalog_revision
        );
    }

    fn assert_catalog_error(runtime: Value, expected_details: Value) {
        let error = match observe(runtime) {
            Ok(_) => panic!("Malformed runtime catalog was accepted"),
            Err(error) => error,
        };
        assert_eq!(error.code, "discovery_catalog");
        assert_eq!(error.details, expected_details);
    }

    #[test]
    fn malformed_runtime_shapes_return_structured_errors_without_indexing_panics() {
        for malformed in [Value::Null, json!(17), json!([])] {
            assert_catalog_error(malformed, json!({"field":"components"}));
        }
        for field in ["components", "resources", "actions", "systems", "startup"] {
            let mut missing = runtime();
            missing.as_object_mut().unwrap().remove(field);
            assert_catalog_error(missing, json!({"field":field}));
            let mut malformed = runtime();
            malformed[field] = json!(false);
            assert_catalog_error(malformed, json!({"field":field}));
        }
        for field in ["systems", "startup"] {
            for declaration in [Value::Null, json!({}), json!({"name":12})] {
                let mut malformed = runtime();
                malformed[field] = json!([declaration]);
                assert_catalog_error(malformed, json!({"field":field,"index":0}));
            }
        }
    }

    #[test]
    fn consuming_schedules_preserves_duplicate_name_rejection() {
        let mut duplicate = runtime();
        duplicate["systems"] = json!([{"name":"same"},{"name":"same"}]);
        assert_catalog_error(duplicate, json!({"kind":"system"}));
    }
}
