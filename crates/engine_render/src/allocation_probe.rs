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
thread_local! {
    static STAGE: Cell<Option<usize>> = const { Cell::new(None) };
    static COUNTS: Cell<[[u64; 2]; 6]> = const { Cell::new([[0; 2]; 6]) };
}
/// Caller-thread allocation calls and requested bytes, grouped by active stage.
/// Safe for allocator callbacks: only constant-initialized TLS and integer math.
pub fn record(bytes: usize) {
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
    COUNTS.with(|c| c.set([[0; 2]; 6]));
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
