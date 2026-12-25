//! Deterministic data-parallel helpers backed by the shared [`engine_model::parallel`]
//! persistent worker pool (single process-wide pool across all runtime crates).

pub use engine_model::parallel::{
    for_each_chunk_mut, try_for_each_chunk_mut, try_map_indexed, worker_count,
};

/// Execute `f(start, end)` over contiguous non-overlapping index chunks covering `0..len`.
#[inline]
pub fn for_each_chunk<F: Fn(usize, usize) + Sync>(len: usize, min_chunk: usize, f: F) {
    engine_model::parallel::for_each_chunk(len, min_chunk, |range| f(range.start, range.end));
}

/// Execute fallible `f(start, end)` over contiguous chunks covering `0..len`, returning the
/// exact first error in ascending chunk order.
#[inline]
pub fn try_for_each_chunk<E: Send, F: Fn(usize, usize) -> Result<(), E> + Sync>(
    len: usize,
    min_chunk: usize,
    f: F,
) -> Result<(), E> {
    engine_model::parallel::try_for_each_chunk(len, min_chunk, |range| f(range.start, range.end))
}

/// Map contiguous chunks covering `0..len` in ascending chunk order.
#[inline]
pub fn map_chunks<T: Send, F: Fn(usize, usize) -> T + Sync>(
    len: usize,
    min_chunk: usize,
    f: F,
) -> Vec<T> {
    engine_model::parallel::map_chunks(len, min_chunk, |range| f(range.start, range.end))
}

/// Fallible map over contiguous chunks covering `0..len`, preserving ascending chunk order
/// and exact first-error priority.
#[inline]
pub fn try_map_chunks<T: Send, E: Send, F: Fn(usize, usize) -> Result<T, E> + Sync>(
    len: usize,
    min_chunk: usize,
    f: F,
) -> Result<Vec<T>, E> {
    engine_model::parallel::try_map_chunks(len, min_chunk, |range| f(range.start, range.end))
}

/// Execute `f(start_row, band_bytes)` over row-aligned disjoint mutable slices of an image
/// buffer (`buf.len() == rows * row_bytes`).
#[inline]
pub fn for_each_row_band_mut<F: Fn(usize, &mut [u8]) + Sync>(
    buf: &mut [u8],
    rows: usize,
    row_bytes: usize,
    min_rows: usize,
    f: F,
) {
    if rows == 0 || row_bytes == 0 || buf.is_empty() {
        return;
    }
    debug_assert_eq!(buf.len(), rows * row_bytes);
    engine_model::parallel::for_each_row_band_mut(buf, row_bytes, min_rows, f);
}
