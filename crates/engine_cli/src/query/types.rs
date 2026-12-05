use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Complete authored inventory and selected application identity. This token is
/// an observation guard, never permission to overwrite a newer observation.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectObservation {
    pub project_id: String,
    pub inventory_hash: String,
    pub validation_catalog: String,
    pub runtime_catalog: String,
}

/// A page offset is meaningful only for its exact inventory and selection.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct QueryCursor {
    pub observation: ProjectObservation,
    pub query_hash: String,
    pub offset: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocumentKind {
    Scene,
    Prefab,
}

impl DocumentKind {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Scene => "scene",
            Self::Prefab => "prefab",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PredicateOp {
    Eq,
    Exists,
}

/// Entity-relative JSON pointer predicate. Equality requires an explicit value;
/// a missing value is distinct from an explicit JSON null.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EntityPredicate {
    pub path: String,
    pub op: PredicateOp,
    #[serde(
        default,
        deserialize_with = "present_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub value: Option<Value>,
}

fn present_value<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EntityFilter {
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub document_kind: Option<DocumentKind>,
    /// Every listed registered component must be present.
    #[serde(default)]
    pub components: Vec<String>,
    #[serde(default)]
    pub predicates: Vec<EntityPredicate>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum QueryRequest {
    Entities {
        #[serde(default)]
        filter: EntityFilter,
        #[serde(default)]
        fields: Vec<String>,
        #[serde(default = "default_limit")]
        limit: usize,
        #[serde(default)]
        cursor: Option<QueryCursor>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        include_metadata: Option<bool>,
    },
    AssetConsumers {
        asset_id: String,
        #[serde(default = "default_limit")]
        limit: usize,
        #[serde(default)]
        cursor: Option<QueryCursor>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        include_metadata: Option<bool>,
    },
    Guards {
        observation: ProjectObservation,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        include_metadata: Option<bool>,
    },
}

fn default_limit() -> usize {
    25
}
