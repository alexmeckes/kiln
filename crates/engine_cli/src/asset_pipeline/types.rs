//! Authoring identities and reproducible import recipes. Runtime assets remain
//! immutable SHA256 references; recipes never become runtime lookup aliases.
use crate::character::ClipSelection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Importer {
    /// Copy one bounded engine-supported source without transcoding it.
    Copy,
    /// Generate the existing character fragment using pinned clip selections.
    Character {
        clips: BTreeMap<String, ClipSelection>,
        #[serde(default)]
        autoplay: Option<String>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Binding {
    Reference {
        scene: String,
        entity_id: String,
        component: String,
        /// Component-relative JSON pointer from dependency inspection.
        field: String,
    },
    Character {
        scene: String,
        root_id: String,
    },
}

impl Binding {
    pub fn scene(&self) -> &str {
        match self {
            Self::Reference { scene, .. } | Self::Character { scene, .. } => scene,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecipeSpec {
    pub id: String,
    pub label: String,
    pub source_path: String,
    /// Existing immutable content used to establish the initial generated baseline.
    pub asset_id: String,
    pub importer: Importer,
    pub bindings: Vec<Binding>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecipeRecord {
    pub format: String,
    pub version: u32,
    pub id: String,
    pub label: String,
    pub source_path: String,
    pub source_hash: String,
    pub asset_id: String,
    pub importer: Importer,
    pub bindings: Vec<Binding>,
    /// One generated value per binding, before local authored overrides.
    pub generated: Vec<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreparationRequest {
    pub path: String,
    /// Explicit null admits a new recipe. Existing recipes require exact bytes.
    #[serde(deserialize_with = "explicit_optional_revision")]
    pub expected_revision: Option<String>,
    /// Exact source bytes reviewed by the caller, never refreshed on apply.
    pub source_hash: String,
    /// Required only for initial adoption; settings are immutable in this version.
    #[serde(default)]
    pub track: Option<RecipeSpec>,
    /// Full payloads are opt-in; ordinary plans return changes and candidate hashes.
    #[serde(default)]
    pub include_candidates: bool,
    /// Pin the inventory/catalog observed while choosing explicit bindings.
    /// A retry retains this original observation rather than refreshing it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_observation: Option<crate::query::ProjectObservation>,
}

fn explicit_optional_revision<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Option::<String>::deserialize(deserializer)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum AssetRequest {
    Inspect {
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        source_path: Option<String>,
        #[serde(default)]
        include_generated: bool,
    },
    Prepare {
        request: PreparationRequest,
    },
    Apply {
        request_id: String,
        request: PreparationRequest,
        preparation_hash: String,
    },
}
