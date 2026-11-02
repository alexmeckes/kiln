//! Opt-in fixture instrumentation, never enabled by production players.
//! An executable's allocator must call `record`; this module installs no allocator.
use std::cell::Cell;

pub const STAGES: [&str; 6] = [
    "effects_and_sprites",
    "mesh_selection",
    "mesh_grouping",
    "batch_assembly",
    "transparent_order",
    "materials_and_submission",
];
pub const PREPARATION_STAGES: [&str; 4] = [
    "sprite_extraction",
    "particle_expansion",
    "sprite_sorting",
    "transparent_sorting",
];
thread_local! {
    static SORTING_COUNTS: Cell<[[u64; 3]; 2]> = const { Cell::new([[0; 3]; 2]) };
    static STAGE: Cell<Option<usize>> = const { Cell::new(None) };
    static COUNTS: Cell<[[u64; 2]; 6]> = const { Cell::new([[0; 2]; 6]) };
    static PREPARATION_ACTIVE: Cell<Option<usize>> = const { Cell::new(None) };
    static PREPARATION_COUNTS: Cell<[[u64; 2]; 4]> = const { Cell::new([[0; 2]; 4]) };
    static ENVIRONMENT_ACTIVE: Cell<bool> = const { Cell::new(false) };
    static ENVIRONMENT_COUNTS: Cell<[u64; 2]> = const { Cell::new([0; 2]) };
}
/// Caller-thread allocation calls and requested bytes, grouped by active stage.
/// Safe for allocator callbacks: only constant-initialized TLS and integer math.
pub fn record(bytes: usize) {
    let _ = PREPARATION_ACTIVE.try_with(|active| {
        if let Some(index) = active.get() {
            let _ = PREPARATION_COUNTS.try_with(|counts| {
                let mut value = counts.get();
                value[index][0] += 1;
                value[index][1] += bytes as u64;
                counts.set(value);
            });
        }
    });
    let _ = ENVIRONMENT_ACTIVE.try_with(|active| {
        if active.get() {
            let _ = ENVIRONMENT_COUNTS.try_with(|counts| {
                let [calls, total] = counts.get();
                counts.set([calls + 1, total + bytes as u64]);
            });
        }
    });
    let _ = STAGE.try_with(|stage| {
        if let Some(index) = stage.get() {
            let _ = COUNTS.try_with(|counts| {
                let mut value = counts.get();
                value[index][0] += 1;
                value[index][1] += bytes as u64;
                counts.set(value);
            });
        }
    });
}
pub fn reset() {
    SORTING_COUNTS.with(|c| c.set([[0; 3]; 2]));
    COUNTS.with(|c| c.set([[0; 2]; 6]));
    ENVIRONMENT_COUNTS.with(|c| c.set([0; 2]));
    PREPARATION_COUNTS.with(|c| c.set([[0; 2]; 4]));
}
pub fn counts() -> [[u64; 2]; 6] {
    COUNTS.with(Cell::get)
}
pub(crate) struct Scope(Option<usize>);
impl Scope {
    pub(crate) fn new() -> Self {
        Self(STAGE.with(|s| s.replace(Some(0))))
    }
    pub(crate) fn stage(&mut self, index: usize) {
        STAGE.with(|s| s.set(Some(index)));
    }
}
impl Drop for Scope {
    fn drop(&mut self) {
        STAGE.with(|s| s.set(self.0));
    }
}

/// Subset of mesh-grouping traffic; do not add it to the stage totals.
pub fn environment_counts() -> [u64; 2] {
    ENVIRONMENT_COUNTS.with(Cell::get)
}
pub(crate) struct EnvironmentScope(bool);
impl EnvironmentScope {
    pub(crate) fn new() -> Self {
        Self(ENVIRONMENT_ACTIVE.with(|active| active.replace(true)))
    }
}
impl Drop for EnvironmentScope {
    fn drop(&mut self) {
        ENVIRONMENT_ACTIVE.with(|active| active.set(self.0));
    }
}

/// Exclusive preparation subsets; already included in the six draw-stage totals.
pub fn preparation_counts() -> [[u64; 2]; 4] {
    PREPARATION_COUNTS.with(Cell::get)
}
pub(crate) struct PreparationScope(Option<usize>);
impl PreparationScope {
    pub(crate) fn new(index: usize) -> Self {
        Self(PREPARATION_ACTIVE.with(|active| active.replace(Some(index))))
    }
}
impl Drop for PreparationScope {
    fn drop(&mut self) {
        PREPARATION_ACTIVE.with(|active| active.set(self.0));
    }
}

/// Sprite and transparent sort invocations, input items and key comparisons.
pub fn sorting_counts() -> [[u64; 3]; 2] {
    SORTING_COUNTS.with(Cell::get)
}
pub(crate) fn record_sort(index: usize, items: usize, comparisons: u64) {
    SORTING_COUNTS.with(|c| {
        let mut counts = c.get();
        counts[index][0] += 1;
        counts[index][1] += items as u64;
        counts[index][2] += comparisons;
        c.set(counts);
    });
}
