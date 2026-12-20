//! Deterministic data-parallel helpers backed by the shared [`engine_parallel`]
//! persistent scoped worker pool.

pub use engine_parallel::{for_each_chunk_mut, try_for_each_chunk_mut, worker_count};

/// Execute `f(start, end)` over disjoint index ranges covering `0..len`.
#[inline]
pub fn for_each_chunk<F: Fn(usize, usize) + Sync>(len: usize, min_chunk: usize, f: F) {
    engine_parallel::for_each_chunk(len, min_chunk, |range| f(range.start, range.end));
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
    engine_parallel::for_each_row_band_mut(buf, row_bytes, min_rows, f);
}

/// Fallible parallel chunk iteration returning the exact first error in ascending chunk order.
#[inline]
pub fn try_for_each_chunk<E: Send, F: Fn(usize, usize) -> Result<(), E> + Sync>(
    len: usize,
    min_chunk: usize,
    f: F,
) -> Result<(), E> {
    engine_parallel::try_for_each_chunk(len, min_chunk, |range| f(range.start, range.end))
}

/// Map disjoint index chunks covering `0..len` and return results in strict ascending chunk order.
#[inline]
pub fn map_chunks<T: Send, F: Fn(usize, usize) -> T + Sync>(
    len: usize,
    min_chunk: usize,
    f: F,
) -> Vec<T> {
    engine_parallel::map_chunks(len, min_chunk, |range| f(range.start, range.end))
}

/// Fallible map over disjoint index chunks covering `0..len`, returning either all chunk
/// outputs in strict ascending order or the exact first error in ascending chunk order.
#[inline]
pub fn try_map_chunks<T: Send, E: Send, F: Fn(usize, usize) -> Result<T, E> + Sync>(
    len: usize,
    min_chunk: usize,
    f: F,
) -> Result<Vec<T>, E> {
    engine_parallel::try_map_chunks(len, min_chunk, |range| f(range.start, range.end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_helpers_preserve_exact_order_and_first_error() {
        let mut data = vec![0u32; 4096];
        for_each_chunk_mut(&mut data, 128, |start, chunk| {
            for (offset, slot) in chunk.iter_mut().enumerate() {
                *slot = ((start + offset) as u32).wrapping_mul(3).wrapping_add(7);
            }
        });
        for (i, &v) in data.iter().enumerate() {
            assert_eq!(v, (i as u32).wrapping_mul(3).wrapping_add(7));
        }

        let err = try_for_each_chunk(4096, 128, |start, end| {
            if start <= 2000 && end > 2000 {
                return Err(2000usize);
            }
            if start <= 500 && end > 500 {
                return Err(500usize);
            }
            Ok(())
        })
        .unwrap_err();
        assert_eq!(err, 500);

        let nested = map_chunks(1024, 64, |start, end| {
            let inner = map_chunks(end - start, 16, |a, b| (start + a)..(start + b));
            inner.into_iter().flatten().sum::<usize>()
        });
        let total: usize = nested.into_iter().sum();
        assert_eq!(total, (0..1024usize).sum::<usize>());
    }

    #[test]
    fn row_bands_cover_all_rows_without_gaps_or_overlap() {
        let rows = 128;
        let row_bytes = 64;
        let mut buf = vec![0u8; rows * row_bytes];
        for_each_row_band_mut(&mut buf, rows, row_bytes, 8, |start_row, band| {
            let band_rows = band.len() / row_bytes;
            for r in 0..band_rows {
                let y = start_row + r;
                let row = &mut band[r * row_bytes..(r + 1) * row_bytes];
                row.fill(y as u8);
            }
        });
        for y in 0..rows {
            let row = &buf[y * row_bytes..(y + 1) * row_bytes];
            assert!(row.iter().all(|&b| b == y as u8));
        }
    }

    #[test]
    fn panics_propagate_cleanly_without_poisoning_pool() {
        let result = std::panic::catch_unwind(|| {
            for_each_chunk(2048, 128, |start, end| {
                if start <= 1024 && end > 1024 {
                    panic!("expected parallel worker panic");
                }
            });
        });
        assert!(result.is_err());

        let sums = map_chunks(2048, 128, |start, end| (start..end).sum::<usize>());
        assert_eq!(
            sums.into_iter().sum::<usize>(),
            (0..2048usize).sum::<usize>()
        );
    }
}
