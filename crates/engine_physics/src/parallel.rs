//! Deterministic data-parallel helpers backed by the shared [`engine_model::parallel`]
//! persistent worker pool (single process-wide pool across all runtime crates).

pub use engine_model::parallel::{
    for_each_chunk_mut, try_for_each_chunk_mut, try_map_indexed, worker_count,
};
