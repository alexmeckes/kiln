use super::{MAX_REQUEST_BYTES, QueryRequest, error, limit_error, types::*};
use crate::CliError;
use serde_json::{Value, json};
use std::collections::BTreeSet;

impl QueryRequest {
    pub fn from_json(bytes: &[u8]) -> Result<Self, CliError> {
        if bytes.len() > MAX_REQUEST_BYTES {
            return Err(limit_error("Query request exceeds 64 KiB"));
        }
        let text = std::str::from_utf8(bytes).map_err(parse_error)?;
        let value =
            engine_model::parse_unique_json(text, MAX_REQUEST_BYTES).map_err(parse_error)?;
        let request: Self = serde_json::from_value(value).map_err(parse_error)?;
        request.validate()?;
        Ok(request)
    }

    pub(crate) fn from_value(value: Value) -> Result<Self, CliError> {
        if crate::store::json_byte_len(&value)? > MAX_REQUEST_BYTES {
            return Err(limit_error("Query request exceeds 64 KiB"));
        }
        let request: Self = serde_json::from_value(value).map_err(parse_error)?;
        request.validate()?;
        Ok(request)
    }

    pub(super) fn validate(&self) -> Result<(), CliError> {
        if crate::store::json_byte_len(self)? > MAX_REQUEST_BYTES {
            return Err(limit_error("Query request exceeds 64 KiB"));
        }
        // Hashing validates the same exact numeric transport accepted by engine
        // state and guards. No rounding or raw serde number equality is used.
        engine_core::canonical_hash(self)
            .map_err(|cause| error("invalid_query", cause, json!({})))?;
        match self {
            Self::Entities {
                filter,
                fields,
                limit,
                cursor,
                ..
            } => {
                validate_page(*limit, cursor)?;
                if filter.paths.len() > 64
                    || filter.components.len() > 16
                    || filter.predicates.len() > 16
                    || fields.len() > 32
                {
                    return Err(limit_error(
                        "Query filter or projection exceeds its item limit",
                    ));
                }
                unique(&filter.paths, "filter.paths")?;
                unique(&filter.components, "filter.components")?;
                unique(fields, "fields")?;
                for path in &filter.paths {
                    if path.len() > 1024 {
                        return Err(limit_error("Document path exceeds 1024 bytes"));
                    }
                    // Filters are lexical selections, not filesystem accesses.
                    // Reject aliases rather than silently treating them as misses.
                    if path.is_empty()
                        || path.contains('\\')
                        || path.chars().any(char::is_control)
                        || path
                            .split('/')
                            .any(|part| part.is_empty() || part.starts_with('.'))
                        || !(crate::project::is_scene_path(std::path::Path::new(path))
                            || path.ends_with(".prefab.json"))
                    {
                        return Err(error(
                            "invalid_query",
                            "Use exact canonical scene or prefab paths",
                            json!({"path":path}),
                        ));
                    }
                }
                for component in &filter.components {
                    if component.len() > 128 {
                        return Err(limit_error("Component name exceeds 128 bytes"));
                    }
                    if component.is_empty() || component.chars().any(char::is_control) {
                        return Err(error(
                            "invalid_query",
                            "Component names must be nonempty",
                            json!({"component":component}),
                        ));
                    }
                }
                for path in fields {
                    validate_pointer(path)?;
                }
                for predicate in &filter.predicates {
                    validate_pointer(&predicate.path)?;
                    match (predicate.op, &predicate.value) {
                        (PredicateOp::Eq, None) => {
                            return Err(error(
                                "invalid_query",
                                "Equality predicates require an explicit value, including null",
                                json!({"path":predicate.path}),
                            ));
                        }
                        (PredicateOp::Exists, Some(_)) => {
                            return Err(error(
                                "invalid_query",
                                "Exists predicates do not accept a value",
                                json!({"path":predicate.path}),
                            ));
                        }
                        _ => {}
                    }
                }
            }
            Self::AssetConsumers {
                asset_id,
                limit,
                cursor,
                ..
            } => {
                validate_page(*limit, cursor)?;
                if !valid_hash(asset_id) {
                    return Err(error(
                        "invalid_query",
                        "asset_id must be a lowercase SHA-256 identifier",
                        json!({}),
                    ));
                }
            }
            Self::Guards { observation, .. } => super::validate_observation_shape(observation)?,
        }
        Ok(())
    }
}

fn parse_error(cause: impl ToString) -> CliError {
    // Serde diagnostics can quote a complete invalid key. Keep that evidence
    // useful without echoing a request-sized string into an error response.
    let message = cause.to_string();
    let preview: String = message.chars().take(1024).collect();
    let truncated = preview.len() != message.len();
    error(
        "invalid_query",
        preview,
        json!({"diagnostic_truncated":truncated}),
    )
}

pub(super) fn valid_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn validate_page(limit: usize, cursor: &Option<QueryCursor>) -> Result<(), CliError> {
    if !(1..=100).contains(&limit) {
        return Err(limit_error("Page limit must be between 1 and 100"));
    }
    if let Some(cursor) = cursor {
        super::validate_observation_shape(&cursor.observation)?;
        if !valid_hash(&cursor.query_hash) {
            return Err(error(
                "invalid_query",
                "Cursor query_hash must be a lowercase SHA-256 identifier",
                json!({}),
            ));
        }
    }
    Ok(())
}

fn validate_pointer(path: &str) -> Result<(), CliError> {
    if path.len() > 1024 {
        return Err(limit_error("JSON pointer exceeds 1024 bytes"));
    }
    let mut chars = path.chars();
    let mut invalid = chars.next() != Some('/');
    while let Some(character) = chars.next() {
        if character == '~' && !matches!(chars.next(), Some('0' | '1')) {
            invalid = true;
            break;
        }
    }
    if invalid {
        return Err(error(
            "invalid_query",
            "Use nonempty entity-relative JSON pointers with valid ~0 and ~1 escapes",
            json!({"path":path}),
        ));
    }
    Ok(())
}

fn unique(values: &[String], field: &str) -> Result<(), CliError> {
    if values.iter().collect::<BTreeSet<_>>().len() != values.len() {
        return Err(error(
            "invalid_query",
            "Repeated selections are not accepted",
            json!({"field":field}),
        ));
    }
    Ok(())
}

pub(super) fn selection_hash(request: &QueryRequest) -> Result<String, CliError> {
    let mut selection = serde_json::to_value(request).map_err(crate::serialization_error)?;
    if let Value::Object(fields) = &mut selection {
        fields.remove("limit");
        fields.remove("cursor");
        fields.remove("include_metadata");
    }
    engine_core::canonical_hash(&selection).map_err(crate::runtime_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_bounds_diagnostics_for_request_sized_unknown_fields() {
        let mut request = json!({"operation":"entities"});
        request
            .as_object_mut()
            .unwrap()
            .insert("x".repeat(MAX_REQUEST_BYTES - 256), Value::Null);
        let bytes = serde_json::to_vec(&request).unwrap();
        assert!(bytes.len() < MAX_REQUEST_BYTES);
        let error = QueryRequest::from_json(&bytes).unwrap_err();
        assert_eq!(error.code, "invalid_query");
        assert!(error.message.chars().count() <= 1024);
        assert_eq!(error.details["diagnostic_truncated"], true);
        assert!(serde_json::to_vec(&error).unwrap().len() <= super::super::MAX_REPORT_BYTES);
    }
}
