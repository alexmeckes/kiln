//! Deterministic data-parallel helpers backed by the shared [`engine_model::parallel`]
//! persistent worker pool (single process-wide pool across all runtime crates).

pub use engine_model::parallel::{
    for_each_chunk_mut, for_each_row_band_mut, try_for_each_chunk_mut, worker_count,
};

#[inline]
pub fn for_each_chunk<F: Fn(usize, usize) + Sync>(len: usize, min_chunk: usize, f: F) {
    engine_model::parallel::for_each_chunk(len, min_chunk, |range| f(range.start, range.end));
}

#[inline]
pub fn try_for_each_chunk<E: Send, F: Fn(usize, usize) -> Result<(), E> + Sync>(
    len: usize,
    min_chunk: usize,
    f: F,
) -> Result<(), E> {
    engine_model::parallel::try_for_each_chunk(len, min_chunk, |range| f(range.start, range.end))
}

#[inline]
pub fn map_chunks<T: Send, F: Fn(usize, usize) -> T + Sync>(
    len: usize,
    min_chunk: usize,
    f: F,
) -> Vec<T> {
    engine_model::parallel::map_chunks(len, min_chunk, |range| f(range.start, range.end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_pool_chunks_row_bands_and_error_order() {
        let mut buf = vec![0u32; 64 * 8];
        for_each_row_band_mut(&mut buf, 8, 4, |start_row, band| {
            for (local_row, row) in band.as_chunks_mut::<8>().0.iter_mut().enumerate() {
                for (x, pixel) in row.iter_mut().enumerate() {
                    *pixel = ((start_row + local_row) * 8 + x) as u32;
                }
            }
        });
        for (idx, &val) in buf.iter().enumerate() {
            assert_eq!(val, idx as u32);
        }

        let err = try_for_each_chunk(128, 8, |start, end| {
            for idx in start..end {
                if idx == 37 || idx == 91 {
                    return Err(idx);
                }
            }
            Ok(())
        });
        assert_eq!(err, Err(37));
    }
}
