//! Explicit component asset dependencies shared by validation and project tools.
//! Selectors describe JSON structure; hashes in undeclared fields are ordinary
//! game data. Resolution is deterministic and never opens files or runs gameplay.
use crate::{ComponentRegistry, Diagnostic, EntityDef, pointer_segment};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const MAX_ASSET_REFERENCE_DECLARATIONS: usize = 64;
pub const MAX_ASSET_REFERENCE_DEPTH: usize = 16;
pub const MAX_ASSET_REFERENCE_COLLECTION: u32 = 4096;
pub const MAX_RESOLVED_ASSET_REFERENCES: usize = 4096;
pub const MAX_ASSET_REFERENCE_VISITS: usize = 65_536;
pub const MAX_ASSET_REFERENCE_POINTER_BYTES: usize = 1024;
const MAX_FIELD_BYTES: usize = 256;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    Mesh,
    Texture,
    Audio,
    MaterialProgram,
    TileChunk,
    TerrainPage,
    InstanceTable,
}
impl AssetKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mesh => "mesh",
            Self::Texture => "texture",
            Self::Audio => "audio",
            Self::MaterialProgram => "material_program",
            Self::TileChunk => "tile_chunk",
            Self::TerrainPage => "terrain_page",
            Self::InstanceTable => "instance_table",
        }
    }
}

/// Object fields are literal, including names containing `*`, `/`, or `~`.
/// An optional field may be absent or null; any other value follows the remaining
/// declared shape. Collection selectors have mandatory positive upper bounds.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AssetPathSegment {
    Field {
        name: String,
        #[serde(default)]
        optional: bool,
    },
    ArrayItems {
        max_items: u32,
    },
    ObjectValues {
        max_entries: u32,
    },
}
impl AssetPathSegment {
    pub fn field(name: impl Into<String>) -> Self {
        Self::Field {
            name: name.into(),
            optional: false,
        }
    }
    pub fn optional_field(name: impl Into<String>) -> Self {
        Self::Field {
            name: name.into(),
            optional: true,
        }
    }
    pub fn array_items(max_items: u32) -> Self {
        Self::ArrayItems { max_items }
    }
    pub fn object_values(max_entries: u32) -> Self {
        Self::ObjectValues { max_entries }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct AssetReferenceDeclaration {
    pub kind: AssetKind,
    pub path: Vec<AssetPathSegment>,
}
impl AssetReferenceDeclaration {
    pub fn new(kind: AssetKind, path: impl IntoIterator<Item = AssetPathSegment>) -> Self {
        Self {
            kind,
            path: path.into_iter().collect(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResolvedAssetReference {
    pub component: String,
    /// Concrete, escaped JSON pointer relative to the component value.
    pub field: String,
    pub asset_id: String,
    pub kind: AssetKind,
}

pub fn asset_reference_limits() -> Value {
    json!({"semantic_version":1,"declarations_per_component":MAX_ASSET_REFERENCE_DECLARATIONS,
        "selector_depth":MAX_ASSET_REFERENCE_DEPTH,"field_name_bytes":MAX_FIELD_BYTES,
        "collection_items":MAX_ASSET_REFERENCE_COLLECTION,
        "references_per_entity":MAX_RESOLVED_ASSET_REFERENCES,
        "visited_values_per_entity":MAX_ASSET_REFERENCE_VISITS,
        "concrete_pointer_bytes":MAX_ASSET_REFERENCE_POINTER_BYTES,
        "optional_field":"missing or null skips; other shapes are validated",
        "scope":"authored component data; no resource defaults, gameplay execution or asset I/O"})
}

impl ComponentRegistry {
    /// Register once after registering the component. These declarations are
    /// registry-owned metadata, not arbitrary descriptor JSON. Removing a
    /// component removes its declarations; a clone retains the same contract.
    pub fn register_component_asset_references(
        &mut self,
        name: &str,
        mut declarations: Vec<AssetReferenceDeclaration>,
    ) -> Result<&mut Self, String> {
        let spec = self
            .components
            .get_mut(name)
            .ok_or_else(|| format!("Component {name} is not registered."))?;
        if spec.asset_references.is_some() {
            return Err(format!(
                "Component {name} already declares asset references."
            ));
        }
        if !spec.descriptor.is_object() || name.len() > 128 {
            return Err("Asset declarations require an object descriptor and a component name of at most 128 bytes.".into());
        }
        validate_declarations(&declarations)?;
        // Declarations are a set; input order cannot alter catalog identity or
        // the first diagnostic. Concrete references are sorted after expansion.
        declarations.sort();
        spec.asset_references = Some(declarations);
        Ok(self)
    }

    pub fn component_asset_references(
        &self,
        component: &str,
        value: &Value,
    ) -> Result<Vec<ResolvedAssetReference>, Vec<Diagnostic>> {
        self.resolve_component_asset_references(component, value, true)
    }

    pub(crate) fn validate_component_asset_references(
        &self,
        component: &str,
        value: &Value,
    ) -> Result<(), Vec<Diagnostic>> {
        self.resolve_component_asset_references(component, value, false)
            .map(|_| ())
    }

    fn resolve_component_asset_references(
        &self,
        component: &str,
        value: &Value,
        collect: bool,
    ) -> Result<Vec<ResolvedAssetReference>, Vec<Diagnostic>> {
        let spec = self.components.get(component).ok_or_else(|| {
            vec![Diagnostic::new(
                "unknown_component",
                "",
                format!("Component {component} is not registered."),
            )]
        })?;
        let mut budget = ResolutionBudget::default();
        let mut references = collect.then(Vec::new);
        let mut path = String::new();
        resolve(
            component,
            spec.asset_references.as_deref().unwrap_or_default(),
            value,
            &mut path,
            &mut budget,
            &mut references,
        )
        .map_err(|error| vec![error])?;
        let mut references = references.unwrap_or_default();
        references.sort_by(|left, right| left.field.cmp(&right.field));
        Ok(references)
    }

    /// All selectors/components share one expansion budget. Failure returns only
    /// diagnostics, never a partial dependency list that export could mistake for
    /// complete. Diagnostic paths start at `/components`; fields stay relative.
    pub fn entity_asset_references(
        &self,
        entity: &EntityDef,
    ) -> Result<Vec<ResolvedAssetReference>, Vec<Diagnostic>> {
        self.resolve_entity_asset_references(entity, true, &mut String::new())
    }

    #[cfg(test)]
    pub(crate) fn validate_entity_asset_references(
        &self,
        entity: &EntityDef,
    ) -> Result<(), Vec<Diagnostic>> {
        self.resolve_entity_asset_references(entity, false, &mut String::new())
            .map(|_| ())
    }

    pub(crate) fn validate_entity_asset_references_with_buf(
        &self,
        entity: &EntityDef,
        path_buf: &mut String,
    ) -> Result<(), Vec<Diagnostic>> {
        self.resolve_entity_asset_references(entity, false, path_buf)
            .map(|_| ())
    }

    fn resolve_entity_asset_references(
        &self,
        entity: &EntityDef,
        collect: bool,
        path_buf: &mut String,
    ) -> Result<Vec<ResolvedAssetReference>, Vec<Diagnostic>> {
        let mut budget = ResolutionBudget::default();
        let mut references = collect.then(Vec::new);
        for (component, value) in &entity.components {
            let spec = self.components.get(component).ok_or_else(|| {
                vec![Diagnostic::new(
                    "unknown_component",
                    format!("/components/{}", pointer_segment(component)),
                    format!("Component {component} is not registered."),
                )]
            })?;
            let declarations = spec.asset_references.as_deref().unwrap_or_default();
            if declarations.is_empty() {
                continue;
            }
            path_buf.clear();
            resolve(
                component,
                declarations,
                value,
                path_buf,
                &mut budget,
                &mut references,
            )
            .map_err(|mut error| {
                error.path = format!("/components/{}{}", pointer_segment(component), error.path);
                vec![error]
            })?;
        }
        let mut references = references.unwrap_or_default();
        references.sort_by(|left, right| {
            (&left.component, &left.field).cmp(&(&right.component, &right.field))
        });
        Ok(references)
    }
}

fn validate_declarations(declarations: &[AssetReferenceDeclaration]) -> Result<(), String> {
    if declarations.is_empty() || declarations.len() > MAX_ASSET_REFERENCE_DECLARATIONS {
        return Err("Asset references require 1..64 declarations per component.".into());
    }
    for declaration in declarations {
        if declaration.path.is_empty() || declaration.path.len() > MAX_ASSET_REFERENCE_DEPTH {
            return Err("Asset reference paths require 1..16 segments.".into());
        }
        let mut fixed_pointer_bytes = 0;
        for segment in &declaration.path {
            match segment {
                AssetPathSegment::Field { name, .. } => {
                    if name.len() > MAX_FIELD_BYTES {
                        return Err("Asset field names permit at most 256 bytes.".into());
                    }
                    fixed_pointer_bytes += 1 + pointer_segment(name).len();
                }
                AssetPathSegment::ArrayItems { max_items } => {
                    validate_collection_bound(*max_items)?
                }
                AssetPathSegment::ObjectValues { max_entries } => {
                    validate_collection_bound(*max_entries)?
                }
            }
        }
        if fixed_pointer_bytes > MAX_ASSET_REFERENCE_POINTER_BYTES {
            return Err(
                "Asset reference literal fields exceed the 1024-byte pointer limit.".into(),
            );
        }
    }
    for (index, declaration) in declarations.iter().enumerate() {
        if declarations[..index]
            .iter()
            .any(|other| paths_conflict(&other.path, &declaration.path))
        {
            return Err(
                "Asset reference paths must not overlap or require incompatible container shapes."
                    .into(),
            );
        }
    }
    Ok(())
}

fn validate_collection_bound(bound: u32) -> Result<(), String> {
    if !(1..=MAX_ASSET_REFERENCE_COLLECTION).contains(&bound) {
        return Err("Asset collection bounds must be 1..4096.".into());
    }
    Ok(())
}

fn paths_conflict(left: &[AssetPathSegment], right: &[AssetPathSegment]) -> bool {
    use AssetPathSegment::{ArrayItems, Field, ObjectValues};
    for (left, right) in left.iter().zip(right) {
        match (left, right) {
            (Field { name: left, .. }, Field { name: right, .. }) if left != right => return false,
            (ArrayItems { .. }, Field { .. } | ObjectValues { .. })
            | (Field { .. } | ObjectValues { .. }, ArrayItems { .. }) => return true,
            _ => (),
        }
    }
    // Equal paths, or a leaf that is a prefix of another declared container,
    // cannot have independent interpretations, even with different optionality.
    true
}

#[derive(Default)]
struct ResolutionBudget {
    visits: usize,
    references: usize,
}

fn resolve(
    component: &str,
    declarations: &[AssetReferenceDeclaration],
    value: &Value,
    path: &mut String,
    budget: &mut ResolutionBudget,
    references: &mut Option<Vec<ResolvedAssetReference>>,
) -> Result<(), Diagnostic> {
    for declaration in declarations {
        path.clear();
        walk(
            component,
            declaration.kind,
            &declaration.path,
            value,
            path,
            budget,
            references,
        )?;
    }
    Ok(())
}

fn push_segment(path: &mut String, key: &str) -> Result<(), Diagnostic> {
    // Check the raw key before allocating its escaped form. An untrusted map
    // key may itself be much larger than the complete allowed result pointer.
    if path.len() + 1 + key.len() > MAX_ASSET_REFERENCE_POINTER_BYTES {
        return Err(Diagnostic::new(
            "asset_reference_limit",
            path.as_str(),
            "Concrete asset reference pointer exceeds 1024 bytes.",
        ));
    }
    let escaped = pointer_segment(key);
    if path.len() + 1 + escaped.len() > MAX_ASSET_REFERENCE_POINTER_BYTES {
        return Err(Diagnostic::new(
            "asset_reference_limit",
            path.as_str(),
            "Escaped asset reference pointer exceeds 1024 bytes.",
        ));
    }
    path.reserve(1 + escaped.len());
    path.push('/');
    path.push_str(&escaped);
    Ok(())
}

fn shape(path: &str, expected: &str) -> Diagnostic {
    Diagnostic::new(
        "asset_reference_shape",
        path,
        format!("Declared asset reference requires {expected}."),
    )
}

fn walk(
    component: &str,
    kind: AssetKind,
    segments: &[AssetPathSegment],
    value: &Value,
    path: &mut String,
    budget: &mut ResolutionBudget,
    references: &mut Option<Vec<ResolvedAssetReference>>,
) -> Result<(), Diagnostic> {
    budget.visits += 1;
    if budget.visits > MAX_ASSET_REFERENCE_VISITS {
        return Err(Diagnostic::new(
            "asset_reference_limit",
            path.as_str(),
            "Asset resolution exceeds 65536 visited values per entity.",
        ));
    }
    let Some((segment, rest)) = segments.split_first() else {
        let asset_id = value
            .as_str()
            .filter(|id| {
                id.len() == 64
                    && id
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
            .ok_or_else(|| {
                Diagnostic::new(
                    "invalid_asset_id",
                    path.as_str(),
                    "Declared asset reference must be a 64-character lowercase SHA256 content ID.",
                )
            })?;
        budget.references += 1;
        if budget.references > MAX_RESOLVED_ASSET_REFERENCES {
            return Err(Diagnostic::new(
                "asset_reference_limit",
                path.as_str(),
                "Asset resolution exceeds 4096 references per entity.",
            ));
        }
        // Validation still walks every selector and enforces the complete shared
        // budget. Only callers consuming dependencies need owned output strings.
        if let Some(references) = references {
            references.push(ResolvedAssetReference {
                component: component.into(),
                field: path.clone(),
                asset_id: asset_id.into(),
                kind,
            });
        }
        return Ok(());
    };
    let parent_len = path.len();
    match segment {
        AssetPathSegment::Field { name, optional } => {
            let fields = value.as_object().ok_or_else(|| shape(path, "an object"))?;
            let field = fields.get(name);
            if *optional && field.is_none_or(Value::is_null) {
                // Escaping a byte can at most double its size. A path that might
                // reach the limit must retain the precise pointer error,
                // including for absent optional fields under dynamic map keys.
                if path.len() + 1 + 2 * name.len() > MAX_ASSET_REFERENCE_POINTER_BYTES {
                    push_segment(path, name)?;
                    path.truncate(parent_len);
                }
                return Ok(());
            }
            push_segment(path, name)?;
            let child = field.ok_or_else(|| {
                Diagnostic::new(
                    "asset_reference_missing",
                    path.as_str(),
                    "Required declared asset reference field is missing.",
                )
            })?;
            let result = walk(component, kind, rest, child, path, budget, references);
            path.truncate(parent_len);
            result?;
        }
        AssetPathSegment::ArrayItems { max_items } => {
            let values = value
                .as_array()
                .ok_or_else(|| shape(path.as_str(), "an array"))?;
            if values.len() > *max_items as usize {
                return Err(Diagnostic::new(
                    "asset_reference_limit",
                    path.as_str(),
                    format!("Declared asset array exceeds its {max_items}-item bound."),
                ));
            }
            for (index, value) in values.iter().enumerate() {
                let mut digits = [0u8; 20];
                let mut n = index;
                let mut pos = digits.len();
                loop {
                    pos -= 1;
                    digits[pos] = b'0' + (n % 10) as u8;
                    n /= 10;
                    if n == 0 {
                        break;
                    }
                }
                let index_str = std::str::from_utf8(&digits[pos..]).expect("ASCII decimal digits");
                push_segment(path, index_str)?;
                let result = walk(component, kind, rest, value, path, budget, references);
                path.truncate(parent_len);
                result?;
            }
        }
        AssetPathSegment::ObjectValues { max_entries } => {
            let values = value
                .as_object()
                .ok_or_else(|| shape(path.as_str(), "an object"))?;
            if values.len() > *max_entries as usize {
                return Err(Diagnostic::new(
                    "asset_reference_limit",
                    path.as_str(),
                    format!("Declared asset map exceeds its {max_entries}-entry bound."),
                ));
            }
            // Explicit sorting preserves order even if serde_json's map backend
            // changes to insertion order through feature unification.
            let mut entries: Vec<_> = values.iter().collect();
            entries.sort_by_key(|(key, _)| *key);
            for (key, value) in entries {
                push_segment(path, key)?;
                let result = walk(component, kind, rest, value, path, budget, references);
                path.truncate(parent_len);
                result?;
            }
        }
    }
    Ok(())
}
