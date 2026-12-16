//! Deterministic data-parallel helpers backed by the shared [`engine_model::parallel`]
//! persistent worker pool (single process-wide pool across all runtime crates).

pub use engine_model::parallel::{for_each_chunk_mut, try_for_each_chunk_mut, worker_count};

pub fn try_map_indexed<T, E, F>(len: usize, min_chunk: usize, f: F) -> Result<Vec<T>, E>
where
    T: Send,
    E: Send,
    F: Fn(usize) -> Result<T, E> + Sync,
{
    if len == 0 {
        return Ok(Vec::new());
    }
    let mut slots: Vec<Option<T>> = (0..len).map(|_| None).collect();
    try_for_each_chunk_mut(&mut slots, min_chunk, |base, chunk| {
        for (offset, slot) in chunk.iter_mut().enumerate() {
            *slot = Some(f(base + offset)?);
        }
        Ok(())
    })?;
    Ok(slots
        .into_iter()
        .map(|slot| slot.expect("every parallel slot populated"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_chunks_preserve_exact_values_error_order_and_reentrancy() {
        let mut data: Vec<usize> = vec![0; 129];
        for_each_chunk_mut(&mut data, 4, |base, chunk| {
            // Nested dispatch inside a worker must run inline without deadlocking.
            for_each_chunk_mut(chunk, 1, |inner_base, inner| {
                for (i, slot) in inner.iter_mut().enumerate() {
                    *slot = (base + inner_base + i) * 3 + 1;
                }
            });
        });
        let expected: Vec<usize> = (0..129).map(|i| i * 3 + 1).collect();
        assert_eq!(data, expected);

        let err = try_map_indexed(64, 4, |i| {
            if i == 17 || i == 41 || i == 60 {
                Err(format!("err-{i}"))
            } else {
                Ok(i)
            }
        })
        .unwrap_err();
        assert_eq!(err, "err-17");
    }
}
