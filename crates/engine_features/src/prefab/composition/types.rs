use crate::prefab::{PrefabExpansion, PrefabOverride, PrefabTemplate};
use engine_core::{Component, Transform};
use engine_model::EntityDef;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const PREFAB_COMPOSITION: &str = "engine.prefab_composition@1";
pub const MAX_PREFAB_SOURCES: usize = 64;
pub const MAX_PREFAB_DEPTH: usize = 16;
pub const MAX_PREFAB_SOURCE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_PREFAB_CLOSURE_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_PREFAB_PARAMETERS: usize = 64;
pub const MAX_PREFAB_BINDINGS: usize = 256;
pub const MAX_PREFAB_PROVENANCE_FIELDS: usize = 65_536;

/// Flat documents deserialize unchanged. Composition is an authoring contract;
/// runtime entities remain a single flat ownership group.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PrefabSource {
    pub schema_version: u32,
    pub id: String,
    pub label: String,
    pub entities: BTreeMap<String, EntityDef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composition: Option<PrefabComposition>,
}

impl From<PrefabTemplate> for PrefabSource {
    fn from(template: PrefabTemplate) -> Self {
        Self {
            schema_version: template.schema_version,
            id: template.id,
            label: template.label,
            entities: template.entities,
            composition: None,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PrefabComposition {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<PrefabSourceReference>,
    #[serde(default)]
    pub nested: Vec<PrefabNestedInstance>,
    #[serde(default)]
    pub overrides: Vec<PrefabOverride>,
    #[serde(default)]
    pub parameters: BTreeMap<String, PrefabParameter>,
}

/// Revision identifies source content, never the current contents at this path.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct PrefabSourceReference {
    pub path: String,
    pub revision: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PinnedPrefabSource {
    pub revision: String,
    pub source: PrefabSource,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PrefabNestedInstance {
    /// Stable source-local anchor UUID. Reordering slots does not change IDs.
    pub id: String,
    pub source: PrefabSourceReference,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub transform: Transform,
    #[serde(default)]
    pub parameters: BTreeMap<String, Value>,
    #[serde(default)]
    pub overrides: Vec<PrefabOverride>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PrefabParameter {
    pub kind: PrefabParameterKind,
    pub default: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximum: Option<f64>,
    #[serde(default)]
    pub choices: Vec<Value>,
    pub bindings: Vec<PrefabParameterBinding>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PrefabParameterKind {
    Boolean,
    Number,
    Integer,
    String,
    Vec2,
    Vec3,
    Vec4,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PrefabParameterBinding {
    pub entity: String,
    pub component: String,
    /// Exact JSON pointer to an existing scalar or fixed-size numeric vector.
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PrefabValueStage {
    Source,
    NestedPlacement,
    VariantOverride,
    ParameterDefault,
    ParameterArgument,
    InstanceOverride,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PrefabValueOrigin {
    pub stage: PrefabValueStage,
    pub source: PrefabSourceReference,
    pub local_entity: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nested_path: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub override_index: Option<usize>,
}

/// JSON pointers address fields in the resolved local template. Histories also
/// retain removed fields so inspectors can explain an explicit removal.
pub type PrefabProvenance = BTreeMap<String, Vec<PrefabValueOrigin>>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ResolvedPrefab {
    pub template: PrefabTemplate,
    pub root: PrefabSourceReference,
    /// Sorted complete closure, including the root source itself.
    pub dependencies: Vec<PrefabSourceReference>,
    pub parameters: BTreeMap<String, PrefabParameter>,
    pub provenance: PrefabProvenance,
}

/// Parameter intent is retained separately from the effective flat overrides.
/// A future source update must rebind these names, not replay old property paths.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PrefabCompositionLink {
    pub root: PrefabSourceReference,
    pub dependencies: Vec<PrefabSourceReference>,
    pub parameters: BTreeMap<String, Value>,
    pub overrides: Vec<PrefabOverride>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ComposedPrefabExpansion {
    pub expansion: PrefabExpansion,
    pub metadata: PrefabCompositionLink,
    pub provenance: PrefabProvenance,
}
