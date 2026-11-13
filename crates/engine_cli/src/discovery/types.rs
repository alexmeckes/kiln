use serde::{Deserialize, Serialize};

/// Which declaration to discover. Components expose engine descriptors, which
/// are not necessarily JSON Schema; operation entries are request schemas.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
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
    },
    Get {
        kind: DiscoveryKind,
        name: String,
        #[serde(default)]
        pointer: String,
        #[serde(default)]
        catalog_revision: Option<String>,
    },
}

fn default_limit() -> usize {
    25
}
