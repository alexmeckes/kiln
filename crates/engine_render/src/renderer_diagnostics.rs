//! Last-view diagnostic data owns its IDs; JSON construction belongs to readers.
use serde::ser::{SerializeSeq, SerializeStruct};
use serde::{Serialize, Serializer};

pub(super) const RETAINED_CAPACITY_LIMIT: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy)]
struct Span {
    start: usize,
    end: usize,
}

#[derive(Clone, Copy)]
struct EnvironmentDrawEntry {
    entity: Span,
    environment: Option<Span>,
    lightmap: Option<Span>,
}

struct BorrowedDraw<'a> {
    entity: &'a str,
    environment: Option<&'a str>,
    lightmap: Option<&'a str>,
}

impl Serialize for BorrowedDraw<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut state = serializer.serialize_struct("EnvironmentDraw", 3)?;
        state.serialize_field("entity", self.entity)?;
        state.serialize_field("environment", &self.environment)?;
        state.serialize_field("lightmap", &self.lightmap)?;
        state.end()
    }
}

/// Preserve receipt order, explicit nulls and partial results from rejected draws.
/// Strings are packed into one bounded view arena so steady-state draws avoid
/// per-entity heap allocations while oversized views still retire their backing storage.
#[derive(Default)]
pub(super) struct EnvironmentDraws {
    entries: Vec<EnvironmentDrawEntry>,
    text: String,
}

impl EnvironmentDraws {
    pub fn begin_view(&mut self) {
        self.entries.clear();
        self.text.clear();
        // A large current report must remain readable until the next view begins.
        // Retire its oversized backing arrays once its contents are no longer live.
        if self.capacity_bytes() > RETAINED_CAPACITY_LIMIT {
            self.entries = Vec::new();
            self.text = String::new();
        }
    }

    #[inline]
    fn push_str(&mut self, value: &str) -> Span {
        let start = self.text.len();
        self.text.push_str(value);
        Span {
            start,
            end: self.text.len(),
        }
    }

    pub fn push(&mut self, entity: &str, environment: Option<&str>, lightmap: Option<&str>) {
        let entity = self.push_str(entity);
        let environment = environment.map(|value| self.push_str(value));
        let lightmap = lightmap.map(|value| self.push_str(value));
        self.entries.push(EnvironmentDrawEntry {
            entity,
            environment,
            lightmap,
        });
    }

    pub fn capacity_bytes(&self) -> usize {
        self.entries.capacity() * std::mem::size_of::<EnvironmentDrawEntry>() + self.text.capacity()
    }
}

impl Serialize for EnvironmentDraws {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.entries.len()))?;
        for entry in &self.entries {
            let slice = |span: Span| &self.text[span.start..span.end];
            seq.serialize_element(&BorrowedDraw {
                entity: slice(entry.entity),
                environment: entry.environment.map(slice),
                lightmap: entry.lightmap.map(slice),
            })?;
        }
        seq.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn arena_serializes_exact_json_and_reuses_bounded_storage() {
        let mut draws = EnvironmentDraws::default();
        draws.push("e1", None, Some("lm1"));
        draws.push("e2", Some("env1"), None);
        assert_eq!(
            serde_json::to_value(&draws).unwrap(),
            json!([
                {"entity": "e1", "environment": null, "lightmap": "lm1"},
                {"entity": "e2", "environment": "env1", "lightmap": null},
            ])
        );
        let text_ptr = draws.text.as_ptr();
        let entry_ptr = draws.entries.as_ptr();
        draws.begin_view();
        draws.push("e3", None, None);
        assert_eq!(draws.text.as_ptr(), text_ptr);
        assert_eq!(draws.entries.as_ptr(), entry_ptr);
        assert_eq!(
            serde_json::to_value(&draws).unwrap(),
            json!([{"entity": "e3", "environment": null, "lightmap": null}])
        );
    }

    #[test]
    fn oversized_arena_retires_backing_storage_on_next_view() {
        let mut draws = EnvironmentDraws::default();
        draws.text.reserve(RETAINED_CAPACITY_LIMIT + 1);
        assert!(draws.capacity_bytes() > RETAINED_CAPACITY_LIMIT);
        draws.begin_view();
        assert_eq!(draws.capacity_bytes(), 0);
    }
}
