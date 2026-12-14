use super::{DiscoveryRequest, MAX_REQUEST_BYTES, error, limit_error};
use crate::CliError;
use serde_json::json;

impl DiscoveryRequest {
    pub fn from_json(bytes: &[u8]) -> Result<Self, CliError> {
        if bytes.len() > MAX_REQUEST_BYTES {
            return Err(limit_error("Discovery request exceeds 16 KiB"));
        }
        let text = std::str::from_utf8(bytes).map_err(parse_error)?;
        let value =
            engine_model::parse_unique_json(text, MAX_REQUEST_BYTES).map_err(parse_error)?;
        let request: Self = serde_json::from_value(value).map_err(parse_error)?;
        request.validate()?;
        Ok(request)
    }

    pub(crate) fn from_value(value: serde_json::Value) -> Result<Self, CliError> {
        if crate::store::json_byte_len(&value)? > MAX_REQUEST_BYTES {
            return Err(limit_error("Discovery request exceeds 16 KiB"));
        }
        let request: Self = serde_json::from_value(value).map_err(parse_error)?;
        request.validate()?;
        Ok(request)
    }

    pub(crate) fn validate(&self) -> Result<(), CliError> {
        if crate::store::json_byte_len(self)? > MAX_REQUEST_BYTES {
            return Err(limit_error("Discovery request exceeds 16 KiB"));
        }
        engine_core::canonical_hash(self)
            .map_err(|cause| error("invalid_discovery", cause, json!({})))?;
        match self {
            Self::List {
                search,
                limit,
                cursor,
                ..
            } => {
                if !(1..=100).contains(limit) {
                    return Err(limit_error("Page limit must be between 1 and 100"));
                }
                if let Some(search) = search {
                    validate_text(search, "search", 128, true)?;
                }
                if let Some(cursor) = cursor {
                    validate_hash(&cursor.catalog_revision)?;
                    validate_hash(&cursor.selection_hash)?;
                }
            }
            Self::Get {
                name,
                pointer,
                catalog_revision,
                ..
            } => {
                validate_text(name, "name", 256, false)?;
                validate_pointer(pointer)?;
                if let Some(revision) = catalog_revision {
                    validate_hash(revision)?;
                }
            }
            Self::GetMany {
                items,
                catalog_revision,
                ..
            } => {
                if !(1..=16).contains(&items.len()) {
                    return Err(limit_error(
                        "Batch discovery get_many requires between 1 and 16 items",
                    ));
                }
                for item in items {
                    validate_text(&item.name, "name", 256, false)?;
                    validate_pointer(&item.pointer)?;
                }
                if let Some(revision) = catalog_revision {
                    validate_hash(revision)?;
                }
            }
        }
        Ok(())
    }
}

fn parse_error(cause: impl ToString) -> CliError {
    let message = cause.to_string();
    let preview: String = message.chars().take(1024).collect();
    let truncated = preview.len() != message.len();
    error(
        "invalid_discovery",
        preview,
        json!({"diagnostic_truncated":truncated}),
    )
}

fn validate_text(value: &str, field: &str, maximum: usize, empty: bool) -> Result<(), CliError> {
    if value.len() > maximum {
        return Err(error(
            "discovery_limit",
            "Discovery text exceeds its byte limit",
            json!({"field":field,"maximum_bytes":maximum}),
        ));
    }
    if (!empty && value.is_empty()) || value.chars().any(char::is_control) {
        return Err(error(
            "invalid_discovery",
            "Use nonempty declaration names and text without control characters",
            json!({"field":field}),
        ));
    }
    Ok(())
}

fn validate_hash(value: &str) -> Result<(), CliError> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(error(
            "invalid_discovery",
            "Catalog revisions and cursor selection hashes must be lowercase SHA-256 identifiers",
            json!({}),
        ));
    }
    Ok(())
}

fn validate_pointer(pointer: &str) -> Result<(), CliError> {
    if pointer.len() > 1024 {
        return Err(limit_error("JSON pointer exceeds 1024 bytes"));
    }
    if pointer.is_empty() {
        return Ok(());
    }
    let mut characters = pointer.chars();
    let mut invalid = characters.next() != Some('/');
    while let Some(character) = characters.next() {
        if character == '~' && !matches!(characters.next(), Some('0' | '1')) {
            invalid = true;
            break;
        }
    }
    if invalid {
        return Err(error(
            "invalid_discovery",
            "Use an empty pointer for the whole descriptor or an RFC 6901 pointer with valid ~0 and ~1 escapes",
            json!({"pointer":pointer}),
        ));
    }
    Ok(())
}

pub(super) fn selection_hash(request: &DiscoveryRequest) -> Result<String, CliError> {
    let mut selection = serde_json::to_value(request).map_err(crate::serialization_error)?;
    if let Some(fields) = selection.as_object_mut() {
        fields.remove("limit");
        fields.remove("cursor");
        fields.remove("include_metadata");
    }
    engine_core::canonical_hash(&selection).map_err(crate::runtime_error)
}
