//! Bounded structural differences, shared by authored documents and runtime evidence.
//!
//! Paths always address the original JSON trees. A missing field is distinct from
//! an explicit null. Exhausting a budget stops traversal and makes completeness
//! false; an empty retained list must never imply equality in that case.
use crate::{CliError, scenario::semantic_equal};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug)]
pub(crate) struct DiffLimits {
    pub entries: usize,
    pub visited_nodes: usize,
    pub value_bytes: usize,
    pub path_bytes: usize,
}

impl Default for DiffLimits {
    fn default() -> Self {
        Self {
            entries: 32,
            visited_nodes: 100_000,
            value_bytes: 256,
            path_bytes: 512,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct DiffValue {
    pub present: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes: Option<usize>,
    pub omitted: bool,
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Difference {
    pub path: String,
    pub path_truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_sha256: Option<String>,
    pub before: DiffValue,
    pub after: DiffValue,
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct DiffReport {
    pub changes: Vec<Difference>,
    pub complete: bool,
    pub visited_nodes: usize,
    pub retained_changes: usize,
    pub coverage: String,
}

#[cfg(test)]
pub(crate) fn compare(
    before: Option<&Value>,
    after: Option<&Value>,
) -> Result<DiffReport, CliError> {
    compare_with_limits(before, after, DiffLimits::default())
}

pub(crate) fn compare_with_limits(
    before: Option<&Value>,
    after: Option<&Value>,
    limits: DiffLimits,
) -> Result<DiffReport, CliError> {
    let mut collector = Collector {
        limits,
        changes: Vec::new(),
        complete: true,
        visited: 0,
    };
    collector.visit("", before, after)?;
    Ok(DiffReport {
        retained_changes: collector.changes.len(),
        changes: collector.changes,
        complete: collector.complete,
        visited_nodes: collector.visited,
        coverage: "JSON pointer traversal of the complete supplied trees; arrays compare by index. No gameplay fields are excluded. Values and paths may be omitted independently of traversal completeness. A truncated path is display text, not a usable JSON pointer.".into(),
    })
}

struct Collector {
    limits: DiffLimits,
    changes: Vec<Difference>,
    complete: bool,
    visited: usize,
}

impl Collector {
    fn visit(
        &mut self,
        path: &str,
        before: Option<&Value>,
        after: Option<&Value>,
    ) -> Result<(), CliError> {
        if self.visited >= self.limits.visited_nodes {
            self.complete = false;
            return Ok(());
        }
        self.visited += 1;
        match (before, after) {
            (Some(Value::Object(left)), Some(Value::Object(right))) => {
                let keys: BTreeSet<_> = left.keys().chain(right.keys()).collect();
                for key in keys {
                    let child = format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"));
                    self.visit(&child, left.get(key), right.get(key))?;
                    if !self.complete {
                        break;
                    }
                }
            }
            (Some(Value::Array(left)), Some(Value::Array(right))) => {
                for index in 0..left.len().max(right.len()) {
                    self.visit(
                        &format!("{path}/{index}"),
                        left.get(index),
                        right.get(index),
                    )?;
                    if !self.complete {
                        break;
                    }
                }
            }
            (None, None) => {}
            (Some(left), Some(right)) if semantic_equal(left, right) => {}
            _ => self.record(path, before, after)?,
        }
        Ok(())
    }

    fn record(
        &mut self,
        path: &str,
        before: Option<&Value>,
        after: Option<&Value>,
    ) -> Result<(), CliError> {
        if self.changes.len() >= self.limits.entries {
            self.complete = false;
            return Ok(());
        }
        let path_truncated = path.len() > self.limits.path_bytes;
        let mut end = path.len().min(self.limits.path_bytes);
        while !path.is_char_boundary(end) {
            end -= 1;
        }
        self.changes.push(Difference {
            path: path[..end].into(),
            path_truncated,
            path_sha256: path_truncated.then(|| crate::store::digest(path.as_bytes())),
            before: value_summary(before, self.limits.value_bytes)?,
            after: value_summary(after, self.limits.value_bytes)?,
        });
        Ok(())
    }
}

pub(crate) fn value_summary(
    value: Option<&Value>,
    maximum_bytes: usize,
) -> Result<DiffValue, CliError> {
    let Some(value) = value else {
        return Ok(DiffValue {
            present: false,
            value: None,
            sha256: None,
            bytes: None,
            omitted: false,
        });
    };
    let bytes = serde_json::to_vec(value).map_err(crate::serialization_error)?;
    let omitted = bytes.len() > maximum_bytes;
    Ok(DiffValue {
        present: true,
        value: (!omitted).then(|| value.clone()),
        sha256: omitted
            .then(|| engine_core::canonical_hash(value).map_err(crate::runtime_error))
            .transpose()?,
        bytes: Some(bytes.len()),
        omitted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compares_numeric_semantics_and_escapes_pointers_without_hiding_missing_null() {
        let report = compare(
            Some(&json!({"a/~b":1.0,"removed":null,"array":[2,3]})),
            Some(&json!({"a/~b":1,"added":null,"array":[2,4]})),
        )
        .unwrap();
        assert!(report.complete);
        assert_eq!(report.changes.len(), 3);
        assert_eq!(report.changes[0].path, "/added");
        assert!(!report.changes[0].before.present);
        assert!(report.changes[0].after.present);
        assert_eq!(report.changes[1].path, "/array/1");
        let escaped = compare(Some(&json!({"a/~b":1})), Some(&json!({"a/~b":2}))).unwrap();
        assert_eq!(escaped.changes[0].path, "/a~1~0b");
    }

    #[test]
    fn budget_exhaustion_is_explicit_and_large_values_are_hashed() {
        let limits = DiffLimits {
            entries: 1,
            visited_nodes: 10,
            value_bytes: 3,
            path_bytes: 2,
        };
        let report = compare_with_limits(
            Some(&json!({"abcdef":"before","second":0})),
            Some(&json!({"abcdef":"after","second":1})),
            limits,
        )
        .unwrap();
        assert!(!report.complete);
        assert_eq!(report.changes.len(), 1);
        assert!(report.changes[0].path_truncated);
        assert!(report.changes[0].before.omitted);
        assert_eq!(report.changes[0].before.sha256.as_ref().unwrap().len(), 64);
        let unvisited = compare_with_limits(
            Some(&json!([1, 2, 3])),
            Some(&json!([1, 2, 4])),
            DiffLimits {
                visited_nodes: 2,
                ..limits
            },
        )
        .unwrap();
        assert!(!unvisited.complete);
        assert!(unvisited.changes.is_empty());
    }
}
