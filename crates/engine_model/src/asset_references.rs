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
    RigClips,
    VatAtlas,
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
            Self::RigClips => "rig_clips",
            Self::VatAtlas => "vat_atlas",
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
        let declarations = spec.asset_references.as_deref().unwrap_or_default();
        if declarations.is_empty() {
            return Ok(Vec::new());
        }
        let mut budget = ResolutionBudget::default();
        if !collect {
            if resolve_validate_only(declarations, value, &mut budget).is_ok() {
                return Ok(Vec::new());
            }
            // Fall back to exact path-building walk only on failure to preserve
            // byte-identical diagnostics, escaped pointers, and first-error order.
            budget = ResolutionBudget::default();
        }
        let mut references = collect.then(Vec::new);
        let mut path = String::new();
        resolve(
            component,
            declarations,
            value,
            &mut path,
            &mut budget,
            &mut references,
        )
        .map_err(|error| vec![error])?;
        let mut references = references.unwrap_or_default();
        if !references
            .windows(2)
            .all(|pair| pair[0].field <= pair[1].field)
        {
            references.sort_by(|left, right| left.field.cmp(&right.field));
        }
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
            if !collect {
                let saved_budget = budget;
                if resolve_validate_only(declarations, value, &mut budget).is_ok() {
                    continue;
                }
                budget = saved_budget;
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
        if !references.windows(2).all(|pair| {
            (&pair[0].component, &pair[0].field) <= (&pair[1].component, &pair[1].field)
        }) {
            references.sort_by(|left, right| {
                (&left.component, &left.field).cmp(&(&right.component, &right.field))
            });
        }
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

#[derive(Clone, Copy, Default)]
struct ResolutionBudget {
    visits: usize,
    references: usize,
}

#[inline]
fn decimal_len(n: usize) -> usize {
    if n < 10 {
        1
    } else if n < 100 {
        2
    } else if n < 1_000 {
        3
    } else if n < 10_000 {
        4
    } else {
        let mut len = 5;
        let mut v = n / 10_000;
        while v >= 10 {
            v /= 10;
            len += 1;
        }
        len
    }
}

#[inline]
fn escaped_segment_len(path_len: usize, key: &str) -> Result<usize, ()> {
    let raw_total = path_len + 1 + key.len();
    if raw_total > MAX_ASSET_REFERENCE_POINTER_BYTES {
        return Err(());
    }
    if path_len + 1 + 2 * key.len() <= MAX_ASSET_REFERENCE_POINTER_BYTES {
        let extra = key.bytes().filter(|&b| b == b'~' || b == b'/').count();
        return Ok(raw_total + extra);
    }
    let extra = key.bytes().filter(|&b| b == b'~' || b == b'/').count();
    let escaped_total = raw_total + extra;
    if escaped_total > MAX_ASSET_REFERENCE_POINTER_BYTES {
        Err(())
    } else {
        Ok(escaped_total)
    }
}

#[inline]
fn map_keys_sorted(values: &serde_json::Map<String, Value>) -> bool {
    let mut prev: Option<&str> = None;
    for key in values.keys() {
        let k = key.as_str();
        if let Some(p) = prev
            && k < p
        {
            return false;
        }
        prev = Some(k);
    }
    true
}

fn resolve_validate_only(
    declarations: &[AssetReferenceDeclaration],
    value: &Value,
    budget: &mut ResolutionBudget,
) -> Result<(), ()> {
    for declaration in declarations {
        walk_validate_only(&declaration.path, value, 0, budget)?;
    }
    Ok(())
}

/// Zero-allocation validation traversal that tracks only the exact escaped
/// pointer byte length and shared visit/reference budgets. Any error returns
/// `Err(())` so the caller replays `walk` to construct the exact `Diagnostic`.
fn walk_validate_only(
    segments: &[AssetPathSegment],
    value: &Value,
    path_len: usize,
    budget: &mut ResolutionBudget,
) -> Result<(), ()> {
    budget.visits += 1;
    if budget.visits > MAX_ASSET_REFERENCE_VISITS {
        return Err(());
    }
    let Some((segment, rest)) = segments.split_first() else {
        let Some(asset_id) = value.as_str() else {
            return Err(());
        };
        if !crate::is_lowercase_sha256(asset_id) {
            return Err(());
        }
        budget.references += 1;
        if budget.references > MAX_RESOLVED_ASSET_REFERENCES {
            return Err(());
        }
        return Ok(());
    };
    match segment {
        AssetPathSegment::Field { name, optional } => {
            let fields = value.as_object().ok_or(())?;
            let field = fields.get(name);
            if *optional && field.is_none_or(Value::is_null) {
                if path_len + 1 + 2 * name.len() > MAX_ASSET_REFERENCE_POINTER_BYTES {
                    let _ = escaped_segment_len(path_len, name)?;
                }
                return Ok(());
            }
            let next_len = escaped_segment_len(path_len, name)?;
            let child = field.ok_or(())?;
            walk_validate_only(rest, child, next_len, budget)
        }
        AssetPathSegment::ArrayItems { max_items } => {
            let values = value.as_array().ok_or(())?;
            if values.len() > *max_items as usize {
                return Err(());
            }
            if rest.is_empty() {
                // Leaf array fast path: check all SHA-256 items & bounds directly.
                let count = values.len();
                if count == 0 {
                    return Ok(());
                }
                if budget.visits + count > MAX_ASSET_REFERENCE_VISITS
                    || budget.references + count > MAX_RESOLVED_ASSET_REFERENCES
                    || path_len + 1 + decimal_len(count - 1) > MAX_ASSET_REFERENCE_POINTER_BYTES
                {
                    return Err(());
                }
                for item in values {
                    let Some(id) = item.as_str() else {
                        return Err(());
                    };
                    if !crate::is_lowercase_sha256(id) {
                        return Err(());
                    }
                }
                budget.visits += count;
                budget.references += count;
                return Ok(());
            }
            for (index, item) in values.iter().enumerate() {
                let next_len = path_len + 1 + decimal_len(index);
                if next_len > MAX_ASSET_REFERENCE_POINTER_BYTES {
                    return Err(());
                }
                walk_validate_only(rest, item, next_len, budget)?;
            }
            Ok(())
        }
        AssetPathSegment::ObjectValues { max_entries } => {
            let values = value.as_object().ok_or(())?;
            if values.len() > *max_entries as usize {
                return Err(());
            }
            if map_keys_sorted(values) {
                for (key, item) in values {
                    let next_len = escaped_segment_len(path_len, key)?;
                    walk_validate_only(rest, item, next_len, budget)?;
                }
            } else {
                let mut entries: Vec<_> = values.iter().collect();
                entries.sort_by_key(|(key, _)| *key);
                for (key, item) in entries {
                    let next_len = escaped_segment_len(path_len, key)?;
                    walk_validate_only(rest, item, next_len, budget)?;
                }
            }
            Ok(())
        }
    }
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
            .filter(|id| crate::is_lowercase_sha256(id))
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
            if rest.is_empty()
                && let Some(refs) = references.as_mut()
            {
                refs.reserve(values.len());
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
                // Decimal ASCII digits never contain '~' or '/', so push directly without escaping.
                if path.len() + 1 + index_str.len() > MAX_ASSET_REFERENCE_POINTER_BYTES {
                    return Err(Diagnostic::new(
                        "asset_reference_limit",
                        path.as_str(),
                        "Concrete asset reference pointer exceeds 1024 bytes.",
                    ));
                }
                path.push('/');
                path.push_str(index_str);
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
            if rest.is_empty()
                && let Some(refs) = references.as_mut()
            {
                refs.reserve(values.len());
            }
            // Explicit sorting preserves order even if serde_json's map backend
            // changes to insertion order through feature unification. Skip the
            // temporary Vec when keys are already in ascending order.
            if map_keys_sorted(values) {
                for (key, value) in values {
                    push_segment(path, key)?;
                    let result = walk(component, kind, rest, value, path, budget, references);
                    path.truncate(parent_len);
                    result?;
                }
            } else {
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
    }
    Ok(())
}

#[cfg(test)]
mod wave50_tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn wave50_validate_only_fast_path_matches_full_resolution_and_diagnostics() {
        let mut registry = ComponentRegistry::new();
        registry
            .register_raw("test.refs@1", json!({}), |_, _| vec![])
            .unwrap();
        registry
            .register_component_asset_references(
                "test.refs@1",
                vec![
                    AssetReferenceDeclaration::new(
                        AssetKind::Texture,
                        vec![
                            AssetPathSegment::field("items"),
                            AssetPathSegment::array_items(1024),
                        ],
                    ),
                    AssetReferenceDeclaration::new(
                        AssetKind::Mesh,
                        vec![
                            AssetPathSegment::optional_field("slots"),
                            AssetPathSegment::object_values(64),
                            AssetPathSegment::field("mesh~id/0"),
                        ],
                    ),
                ],
            )
            .unwrap();

        let valid_hash = "a".repeat(64);
        let valid_value = json!({
            "items": vec![valid_hash.clone(); 512],
            "slots": {
                "alpha/one": { "mesh~id/0": "b".repeat(64) },
                "beta~two": { "mesh~id/0": "c".repeat(64) }
            }
        });
        assert!(
            registry
                .validate_component_asset_references("test.refs@1", &valid_value)
                .is_ok()
        );
        let refs = registry
            .component_asset_references("test.refs@1", &valid_value)
            .unwrap();
        assert_eq!(refs.len(), 514);
        assert!(refs.windows(2).all(|w| w[0].field <= w[1].field));

        // Escaped key pushing pointer over 1024 bytes must produce identical diagnostics.
        let long_tilde_key = "~".repeat(600);
        let over_limit = json!({
            "items": [valid_hash.clone()],
            "slots": { long_tilde_key: { "mesh~id/0": valid_hash.clone() } }
        });
        let err_collect = registry
            .component_asset_references("test.refs@1", &over_limit)
            .unwrap_err();
        let err_validate = registry
            .validate_component_asset_references("test.refs@1", &over_limit)
            .unwrap_err();
        assert_eq!(err_validate, err_collect);
        assert_eq!(err_validate[0].code, "asset_reference_limit");

        // Invalid SHA-256 inside leaf array fast path must report exact index path.
        let bad_array = json!({ "items": [valid_hash.clone(), "not-a-hash"] });
        let err_collect = registry
            .component_asset_references("test.refs@1", &bad_array)
            .unwrap_err();
        let err_validate = registry
            .validate_component_asset_references("test.refs@1", &bad_array)
            .unwrap_err();
        assert_eq!(err_validate, err_collect);
        assert_eq!(err_validate[0].code, "invalid_asset_id");
        assert_eq!(err_validate[0].path, "/items/1");

        // Entity-level validation matches entity_asset_references error path prefixing.
        let entity = EntityDef {
            label: "RefEntity".into(),
            parent: None,
            components: BTreeMap::from([("test.refs@1".into(), bad_array)]),
        };
        let e_collect = registry.entity_asset_references(&entity).unwrap_err();
        let e_validate = registry
            .validate_entity_asset_references(&entity)
            .unwrap_err();
        assert_eq!(e_validate, e_collect);
        assert_eq!(e_validate[0].path, "/components/test.refs@1/items/1");
    }
}
