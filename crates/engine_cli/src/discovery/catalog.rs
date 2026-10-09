use super::{DiscoveryKind, error};
use crate::CliError;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Serialize)]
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
    pub entries: BTreeMap<(DiscoveryKind, String), Entry>,
    pub validation_catalog: String,
    pub runtime_catalog_revision: String,
    pub revision: String,
}

impl Catalog {
    pub fn observe() -> Result<Self, CliError> {
        // Factories are trusted registration code. Catalog observation does not
        // construct a world, invoke game startup or scan authored documents.
        let authoring =
            engine_runtime::application_authoring_catalog().map_err(crate::runtime_error)?;
        let runtime = engine_runtime::application_catalog().map_err(crate::runtime_error)?;
        let validation_catalog = crate::store::digest(
            &serde_json::to_vec(&authoring).map_err(crate::serialization_error)?,
        );
        Self::from_values(
            validation_catalog,
            runtime,
            crate::schema::operation_schemas(),
        )
    }

    pub fn from_values(
        validation_catalog: String,
        runtime: Value,
        operations: BTreeMap<String, Value>,
    ) -> Result<Self, CliError> {
        let runtime_catalog_revision =
            engine_core::canonical_hash(&runtime).map_err(crate::runtime_error)?;
        let mut entries = BTreeMap::new();
        for (kind, field) in [
            (DiscoveryKind::Component, "components"),
            (DiscoveryKind::Resource, "resources"),
            (DiscoveryKind::Action, "actions"),
        ] {
            let descriptors = runtime[field].as_object().ok_or_else(|| {
                error(
                    "discovery_catalog",
                    "Runtime catalog is missing a declaration map",
                    json!({"field":field}),
                )
            })?;
            for (name, descriptor) in descriptors {
                insert(&mut entries, kind, name, descriptor.clone(), None)?;
            }
        }
        for (kind, field) in [
            (DiscoveryKind::System, "systems"),
            (DiscoveryKind::Startup, "startup"),
        ] {
            let descriptors = runtime[field].as_array().ok_or_else(|| {
                error(
                    "discovery_catalog",
                    "Runtime catalog is missing a schedule",
                    json!({"field":field}),
                )
            })?;
            for (index, descriptor) in descriptors.iter().enumerate() {
                let name = descriptor["name"].as_str().ok_or_else(|| {
                    error(
                        "discovery_catalog",
                        "Scheduled declaration is missing its name",
                        json!({"field":field,"index":index}),
                    )
                })?;
                insert(&mut entries, kind, name, descriptor.clone(), Some(index))?;
            }
        }
        for (name, descriptor) in operations {
            insert(
                &mut entries,
                DiscoveryKind::Operation,
                &name,
                descriptor,
                None,
            )?;
        }
        // Schema changes can occur without changing the application's runtime
        // catalog. Include operation contracts and the discovery protocol itself
        // so pagination cannot silently cross either boundary.
        let revision = engine_core::canonical_hash(&json!({
            "format":"engine_discovery_catalog", "version":1,
            "validation_catalog":validation_catalog,
            "runtime_catalog_revision":runtime_catalog_revision,
            "entries":entries.values().collect::<Vec<_>>()
        }))
        .map_err(crate::runtime_error)?;
        Ok(Self {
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
    let entry = Entry {
        kind,
        name: name.to_owned(),
        description: descriptor["description"]
            .as_str()
            .or_else(|| {
                (kind == DiscoveryKind::Operation)
                    .then(|| crate::schema::operation_description(name))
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
