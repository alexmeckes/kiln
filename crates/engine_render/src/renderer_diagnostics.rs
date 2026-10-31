//! Last-view diagnostic data owns its IDs; JSON construction belongs to readers.
use serde::Serialize;

pub(super) const RETAINED_CAPACITY_LIMIT: usize = 2 * 1024 * 1024;

#[derive(Serialize)]
struct EnvironmentDraw {
    entity: String,
    environment: Option<String>,
    lightmap: Option<String>,
}

/// Preserve receipt order, explicit nulls and partial results from rejected draws.
/// Strings describe only the current view; historical string capacity is not kept.
#[derive(Default, Serialize)]
#[serde(transparent)]
pub(super) struct EnvironmentDraws(Vec<EnvironmentDraw>);

impl EnvironmentDraws {
    pub fn begin_view(&mut self) {
        self.0.clear();
        // A large current report must remain readable until the next view begins.
        // Retire its oversized backing array once its contents are no longer live.
        if self.capacity_bytes() > RETAINED_CAPACITY_LIMIT {
            self.0 = Vec::new();
        }
    }

    pub fn push(&mut self, entity: &str, environment: Option<&str>, lightmap: Option<&str>) {
        self.0.push(EnvironmentDraw {
            entity: entity.to_owned(),
            environment: environment.map(str::to_owned),
            lightmap: lightmap.map(str::to_owned),
        });
    }

    pub fn capacity_bytes(&self) -> usize {
        self.0.capacity() * std::mem::size_of::<EnvironmentDraw>()
    }
}
