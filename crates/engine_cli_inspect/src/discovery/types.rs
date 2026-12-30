use serde::{Deserialize, Serialize};

/// Which declaration to discover. Components expose engine descriptors, which
/// are not necessarily JSON Schema; operation entries are request schemas.
#[derive(
    Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord, clap::ValueEnum,
)]
#[value(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum DiscoveryKind {
    Component,
    Resource,
    Action,
    System,
    Startup,
    Operation,
    Recipe,
    NumericType,
    HostChannel,
    Extension,
}

/// Page position in one exact catalog and selection. This is not a scene guard.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryCursor {
    pub catalog_revision: String,
    pub selection_hash: String,
    pub offset: usize,
}

/// One item inside a batched `get_many` discovery request.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryGetItem {
    pub kind: DiscoveryKind,
    pub name: String,
    #[serde(default)]
    pub pointer: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum DiscoveryRequest {
    List {
        #[serde(default)]
        kind: Option<DiscoveryKind>,
        #[serde(default)]
        search: Option<String>,
        #[serde(default = "default_limit")]
        limit: usize,
        #[serde(default)]
        cursor: Option<DiscoveryCursor>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        include_metadata: Option<bool>,
    },
    Get {
        kind: DiscoveryKind,
        name: String,
        #[serde(default)]
        pointer: String,
        #[serde(default)]
        catalog_revision: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        include_metadata: Option<bool>,
    },
    GetMany {
        items: Vec<DiscoveryGetItem>,
        #[serde(default)]
        catalog_revision: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        include_metadata: Option<bool>,
    },
}

fn default_limit() -> usize {
    25
}
