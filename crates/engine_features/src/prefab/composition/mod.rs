//! Revision-pinned prefab composition. Resolution is pure: callers supply the
//! complete source closure, and publication persists the exact resolved result.
mod expansion;
mod parameters;
mod provenance;
mod resolve;
mod types;

pub use expansion::{
    expand_resolved_prefab, rebase_resolved_prefab, rebase_resolved_prefab_candidate,
    update_resolved_prefab_parameters,
};
pub use resolve::{
    parse_prefab_source, prefab_source_revision, resolve_prefab, validate_prefab_composition_link,
    validate_prefab_source_shape,
};
pub use types::*;

use engine_model::Diagnostic;

fn failure(code: &str, path: impl Into<String>, message: impl Into<String>) -> Vec<Diagnostic> {
    vec![Diagnostic::new(code, path, message)]
}

fn pointer_segment(value: &str) -> String {
    value.replace('~', "~0").replace('/', "~1")
}
