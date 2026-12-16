//! Zero-dependency persistent scoped worker pool for deterministic data-parallel passes.
//!
//! - Uses a process-wide persistent pool (`available_parallelism().clamp(1, 8) - 1`
//!   background threads + the calling thread participating as worker 0).
//! - Zero per-dispatch OS thread spawns and zero per-dispatch heap allocations for
//!   chunked passes (`MAX_CHUNKS = 32`).
//! - Thread-local reentrancy guard runs nested calls inline to prevent deadlocks.
//! - Propagates panics cleanly after all background workers finish accessing borrowed
//!   stack data.
//! - Falls back cleanly to sequential inline execution under `wasm32` or below the
//!   caller's adaptive threshold.

#[cfg(not(target_arch = "wasm32"))]
use std::{
    any::Any,
    cell::{Cell, UnsafeCell},
    num::NonZeroUsize,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    thread,
};

#[cfg(not(target_arch = "wasm32"))]
const MAX_WORKERS: usize = 8;
#[cfg(not(target_arch = "wasm32"))]
const MAX_CHUNKS: usize = 32;

/// Number of participating threads (calling thread + persistent background workers).
/// Always `1` on `wasm32`.
#[inline]
pub fn worker_count() -> usize {
    #[cfg(target_arch = "wasm32")]
    {
        1
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        pool().total_workers
    }
}

#[cfg(not(target_arch = "wasm32"))]
thread_local! {
    static IN_POOL: Cell<bool> = const { Cell::new(false) };
}

#[cfg(not(target_arch = "wasm32"))]
struct InPoolGuard(bool);

#[cfg(not(target_arch = "wasm32"))]
impl InPoolGuard {
    fn enter() -> Self {
        let prev = IN_POOL.with(|flag| flag.replace(true));
        Self(prev)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for InPoolGuard {
    fn drop(&mut self) {
        IN_POOL.with(|flag| flag.set(self.0));
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy)]
struct Job {
    run: unsafe fn(*const (), usize),
    data: *const (),
    chunk_count: usize,
}

#[cfg(not(target_arch = "wasm32"))]
struct Shared {
    job: UnsafeCell<Option<Job>>,
    epoch: AtomicU64,
    next_chunk: AtomicUsize,
    remaining: AtomicUsize,
    wake: (Mutex<u64>, Condvar),
    done: (Mutex<()>, Condvar),
    panic: Mutex<Option<Box<dyn Any + Send + 'static>>>,
    bg_workers: usize,
}

// SAFETY: `job` is mutated exclusively by the sole holder of `ParallelPool::dispatch_lock`
// while `remaining == 0` (observed with `Acquire`), read by workers only after observing
// the `Release` increment of `epoch`, and cleared only after `remaining` returns to `0`.
#[cfg(not(target_arch = "wasm32"))]
unsafe impl Send for Shared {}
#[cfg(not(target_arch = "wasm32"))]
unsafe impl Sync for Shared {}

#[cfg(not(target_arch = "wasm32"))]
struct ParallelPool {
    total_workers: usize,
    dispatch_lock: Mutex<()>,
    shared: Arc<Shared>,
}

#[cfg(not(target_arch = "wasm32"))]
fn pool() -> &'static ParallelPool {
    static POOL: OnceLock<ParallelPool> = OnceLock::new();
    POOL.get_or_init(|| {
        let total_workers = thread::available_parallelism()
            .map(NonZeroUsize::get)
            .unwrap_or(1)
            .clamp(1, MAX_WORKERS);
        let bg_workers = total_workers.saturating_sub(1);
        let shared = Arc::new(Shared {
            job: UnsafeCell::new(None),
            epoch: AtomicU64::new(0),
            next_chunk: AtomicUsize::new(0),
            remaining: AtomicUsize::new(0),
            wake: (Mutex::new(0), Condvar::new()),
            done: (Mutex::new(()), Condvar::new()),
            panic: Mutex::new(None),
            bg_workers,
        });
        for index in 0..bg_workers {
            let worker_shared = Arc::clone(&shared);
            let _ = thread::Builder::new()
                .name(format!("engine-render-worker-{index}"))
                .spawn(move || worker_loop(worker_shared));
        }
        ParallelPool {
            total_workers,
            dispatch_lock: Mutex::new(()),
            shared,
        }
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn run_available_chunks(shared: &Shared) -> Option<Box<dyn Any + Send + 'static>> {
    // SAFETY: Caller has synchronized via `epoch` (`Acquire`) and `job` remains valid
    // until all workers have decremented `remaining` to 0.
    let job = unsafe { (*shared.job.get()).expect("active parallel job") };
    let _guard = InPoolGuard::enter();
    let mut caught: Option<Box<dyn Any + Send + 'static>> = None;
    loop {
        let chunk = shared.next_chunk.fetch_add(1, Ordering::Relaxed);
        if chunk >= job.chunk_count {
            break;
        }
        if caught.is_none()
            && let Err(payload) = catch_unwind(AssertUnwindSafe(|| unsafe {
                (job.run)(job.data, chunk);
            }))
        {
            caught = Some(payload);
        }
    }
    caught
}

#[cfg(not(target_arch = "wasm32"))]
fn worker_loop(shared: Arc<Shared>) {
    let mut seen_epoch = 0u64;
    loop {
        let mut current = shared.epoch.load(Ordering::Acquire);
        if current == seen_epoch {
            for _ in 0..128 {
                std::hint::spin_loop();
                current = shared.epoch.load(Ordering::Acquire);
                if current != seen_epoch {
                    break;
                }
            }
        }
        if current == seen_epoch {
            let mut guard = shared.wake.0.lock().unwrap_or_else(|e| e.into_inner());
            while *guard == seen_epoch {
                guard = shared.wake.1.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
            current = shared.epoch.load(Ordering::Acquire);
        }
        seen_epoch = current;

        if let Some(payload) = run_available_chunks(&shared) {
            let mut slot = shared.panic.lock().unwrap_or_else(|e| e.into_inner());
            if slot.is_none() {
                *slot = Some(payload);
            }
        }

        if shared.remaining.fetch_sub(1, Ordering::AcqRel) == 1 {
            let _done = shared.done.0.lock().unwrap_or_else(|e| e.into_inner());
            shared.done.1.notify_one();
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn dispatch<F: Fn(usize) + Sync>(chunk_count: usize, f: &F) {
    debug_assert!(chunk_count > 1);
    let p = pool();
    if p.shared.bg_workers == 0 || IN_POOL.with(Cell::get) {
        for chunk in 0..chunk_count {
            f(chunk);
        }
        return;
    }

    unsafe fn trampoline<F: Fn(usize) + Sync>(data: *const (), chunk: usize) {
        // SAFETY: `data` points to `f: &F` on the dispatcher's stack frame, which stays
        // alive until every worker decrements `remaining` to 0.
        let func = unsafe { &*(data as *const F) };
        func(chunk);
    }

    let _dispatch_guard = p.dispatch_lock.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: `dispatch_lock` is held and `remaining == 0` from the previous dispatch.
    unsafe {
        *p.shared.job.get() = Some(Job {
            run: trampoline::<F>,
            data: (f as *const F).cast(),
            chunk_count,
        });
    }
    p.shared.next_chunk.store(0, Ordering::Relaxed);
    p.shared
        .remaining
        .store(p.shared.bg_workers, Ordering::Release);
    {
        let mut wake = p.shared.wake.0.lock().unwrap_or_else(|e| e.into_inner());
        let next_epoch = *wake + 1;
        *wake = next_epoch;
        p.shared.epoch.store(next_epoch, Ordering::Release);
        p.shared.wake.1.notify_all();
    }

    let local_panic = run_available_chunks(&p.shared);

    if p.shared.remaining.load(Ordering::Acquire) != 0 {
        for _ in 0..256 {
            std::hint::spin_loop();
            if p.shared.remaining.load(Ordering::Acquire) == 0 {
                break;
            }
        }
        if p.shared.remaining.load(Ordering::Acquire) != 0 {
            let mut done = p.shared.done.0.lock().unwrap_or_else(|e| e.into_inner());
            while p.shared.remaining.load(Ordering::Acquire) != 0 {
                done = p
                    .shared
                    .done
                    .1
                    .wait(done)
                    .unwrap_or_else(|e| e.into_inner());
            }
        }
    }

    // SAFETY: `remaining == 0` with `Acquire` guarantees no worker references `job`.
    unsafe {
        *p.shared.job.get() = None;
    }
    let worker_panic = p
        .shared
        .panic
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    drop(_dispatch_guard);

    if let Some(payload) = local_panic.or(worker_panic) {
        resume_unwind(payload);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[inline]
fn plan_chunks(len: usize, min_chunk: usize) -> (usize, usize) {
    let min_chunk = min_chunk.max(1);
    let workers = worker_count();
    if workers <= 1 || len < min_chunk.saturating_mul(2) || IN_POOL.with(Cell::get) {
        return (1, len);
    }
    let target_chunks = (len / min_chunk).clamp(1, (workers * 2).min(MAX_CHUNKS));
    let chunk_size = len.div_ceil(target_chunks).max(min_chunk);
    let chunk_count = len.div_ceil(chunk_size).min(MAX_CHUNKS);
    (chunk_count, chunk_size)
}

#[cfg(not(target_arch = "wasm32"))]
struct SlotArray<T> {
    slots: [UnsafeCell<Option<T>>; MAX_CHUNKS],
}

// SAFETY: Each slot `chunk_idx` is accessed exclusively by the single worker that claimed
// `chunk_idx` via `next_chunk.fetch_add(1)`, and read sequentially after dispatch completes.
#[cfg(not(target_arch = "wasm32"))]
unsafe impl<T: Send> Sync for SlotArray<T> {}

#[cfg(not(target_arch = "wasm32"))]
impl<T> SlotArray<T> {
    fn new() -> Self {
        Self {
            slots: std::array::from_fn(|_| UnsafeCell::new(None)),
        }
    }

    /// SAFETY: Caller must guarantee unique access to `index < MAX_CHUNKS`.
    unsafe fn set(&self, index: usize, value: T) {
        unsafe {
            *self.slots[index].get() = Some(value);
        }
    }

    /// SAFETY: Caller must guarantee unique access to `index < MAX_CHUNKS`.
    unsafe fn take(&self, index: usize) -> Option<T> {
        unsafe { (*self.slots[index].get()).take() }
    }
}

/// Execute `f(start, end)` over disjoint index ranges covering `0..len`.
pub fn for_each_chunk<F: Fn(usize, usize) + Sync>(len: usize, min_chunk: usize, f: F) {
    if len == 0 {
        return;
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = min_chunk;
        f(0, len);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (chunk_count, chunk_size) = plan_chunks(len, min_chunk);
        if chunk_count <= 1 {
            f(0, len);
            return;
        }
        dispatch(chunk_count, &|chunk| {
            let start = chunk * chunk_size;
            let end = (start + chunk_size).min(len);
            if start < end {
                f(start, end);
            }
        });
    }
}

/// Execute `f(start_index, chunk_slice)` over disjoint mutable slices covering `slice`.
pub fn for_each_chunk_mut<T: Send, F: Fn(usize, &mut [T]) + Sync>(
    slice: &mut [T],
    min_chunk: usize,
    f: F,
) {
    let len = slice.len();
    if len == 0 {
        return;
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = min_chunk;
        f(0, slice);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (chunk_count, chunk_size) = plan_chunks(len, min_chunk);
        if chunk_count <= 1 {
            f(0, slice);
            return;
        }
        let slots: SlotArray<(usize, &mut [T])> = SlotArray::new();
        let mut actual_chunks = 0usize;
        for (idx, chunk) in slice.chunks_mut(chunk_size).enumerate() {
            // SAFETY: Single-threaded initialization before dispatch.
            unsafe { slots.set(idx, (idx * chunk_size, chunk)) };
            actual_chunks += 1;
        }
        dispatch(actual_chunks, &|chunk| {
            // SAFETY: Each `chunk` index is claimed by at most one worker.
            if let Some((start, sub)) = unsafe { slots.take(chunk) } {
                f(start, sub);
            }
        });
    }
}

/// Execute `f(start_row, band_bytes)` over row-aligned disjoint mutable slices of an image
/// buffer (`buf.len() == rows * row_bytes`).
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
    #[cfg(target_arch = "wasm32")]
    {
        let _ = min_rows;
        f(0, buf);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (chunk_count, rows_per_chunk) = plan_chunks(rows, min_rows);
        if chunk_count <= 1 {
            f(0, buf);
            return;
        }
        let slots: SlotArray<(usize, &mut [u8])> = SlotArray::new();
        let mut actual_chunks = 0usize;
        for (idx, band) in buf.chunks_mut(rows_per_chunk * row_bytes).enumerate() {
            // SAFETY: Single-threaded initialization before dispatch.
            unsafe { slots.set(idx, (idx * rows_per_chunk, band)) };
            actual_chunks += 1;
        }
        dispatch(actual_chunks, &|chunk| {
            // SAFETY: Each `chunk` index is claimed by at most one worker.
            if let Some((start_row, band)) = unsafe { slots.take(chunk) } {
                f(start_row, band);
            }
        });
    }
}

/// Fallible parallel chunk iteration returning the exact first error in ascending chunk order.
pub fn try_for_each_chunk<E: Send, F: Fn(usize, usize) -> Result<(), E> + Sync>(
    len: usize,
    min_chunk: usize,
    f: F,
) -> Result<(), E> {
    if len == 0 {
        return Ok(());
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = min_chunk;
        f(0, len)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (chunk_count, chunk_size) = plan_chunks(len, min_chunk);
        if chunk_count <= 1 {
            return f(0, len);
        }
        let errors: SlotArray<E> = SlotArray::new();
        dispatch(chunk_count, &|chunk| {
            let start = chunk * chunk_size;
            let end = (start + chunk_size).min(len);
            if start < end
                && let Err(err) = f(start, end)
            {
                // SAFETY: Each `chunk` index is claimed by at most one worker.
                unsafe { errors.set(chunk, err) };
            }
        });
        for chunk in 0..chunk_count {
            // SAFETY: Dispatch completed; single-threaded read in ascending order.
            if let Some(err) = unsafe { errors.take(chunk) } {
                return Err(err);
            }
        }
        Ok(())
    }
}

/// Fallible parallel mutable chunk iteration returning the exact first error in ascending chunk order.
pub fn try_for_each_chunk_mut<T: Send, E: Send, F: Fn(usize, &mut [T]) -> Result<(), E> + Sync>(
    slice: &mut [T],
    min_chunk: usize,
    f: F,
) -> Result<(), E> {
    let len = slice.len();
    if len == 0 {
        return Ok(());
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = min_chunk;
        f(0, slice)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (chunk_count, chunk_size) = plan_chunks(len, min_chunk);
        if chunk_count <= 1 {
            return f(0, slice);
        }
        let slots: SlotArray<(usize, &mut [T])> = SlotArray::new();
        let errors: SlotArray<E> = SlotArray::new();
        let mut actual_chunks = 0usize;
        for (idx, chunk) in slice.chunks_mut(chunk_size).enumerate() {
            // SAFETY: Single-threaded initialization before dispatch.
            unsafe { slots.set(idx, (idx * chunk_size, chunk)) };
            actual_chunks += 1;
        }
        dispatch(actual_chunks, &|chunk| {
            // SAFETY: Each `chunk` index is claimed by at most one worker.
            if let Some((start, sub)) = unsafe { slots.take(chunk) }
                && let Err(err) = f(start, sub)
            {
                unsafe { errors.set(chunk, err) };
            }
        });
        for chunk in 0..actual_chunks {
            // SAFETY: Dispatch completed; single-threaded read in ascending order.
            if let Some(err) = unsafe { errors.take(chunk) } {
                return Err(err);
            }
        }
        Ok(())
    }
}

/// Map disjoint index chunks covering `0..len` and return results in strict ascending chunk order.
pub fn map_chunks<T: Send, F: Fn(usize, usize) -> T + Sync>(
    len: usize,
    min_chunk: usize,
    f: F,
) -> Vec<T> {
    if len == 0 {
        return Vec::new();
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = min_chunk;
        vec![f(0, len)]
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (chunk_count, chunk_size) = plan_chunks(len, min_chunk);
        if chunk_count <= 1 {
            return vec![f(0, len)];
        }
        let outputs: SlotArray<T> = SlotArray::new();
        dispatch(chunk_count, &|chunk| {
            let start = chunk * chunk_size;
            let end = (start + chunk_size).min(len);
            if start < end {
                // SAFETY: Each `chunk` index is claimed by at most one worker.
                unsafe { outputs.set(chunk, f(start, end)) };
            }
        });
        let mut result = Vec::with_capacity(chunk_count);
        for chunk in 0..chunk_count {
            // SAFETY: Dispatch completed; single-threaded read in ascending order.
            if let Some(value) = unsafe { outputs.take(chunk) } {
                result.push(value);
            }
        }
        result
    }
}

/// Fallible map over disjoint index chunks covering `0..len`, returning either all chunk
/// outputs in strict ascending order or the exact first error in ascending chunk order.
pub fn try_map_chunks<T: Send, E: Send, F: Fn(usize, usize) -> Result<T, E> + Sync>(
    len: usize,
    min_chunk: usize,
    f: F,
) -> Result<Vec<T>, E> {
    if len == 0 {
        return Ok(Vec::new());
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = min_chunk;
        Ok(vec![f(0, len)?])
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (chunk_count, chunk_size) = plan_chunks(len, min_chunk);
        if chunk_count <= 1 {
            return Ok(vec![f(0, len)?]);
        }
        let outputs: SlotArray<Result<T, E>> = SlotArray::new();
        dispatch(chunk_count, &|chunk| {
            let start = chunk * chunk_size;
            let end = (start + chunk_size).min(len);
            if start < end {
                // SAFETY: Each `chunk` index is claimed by at most one worker.
                unsafe { outputs.set(chunk, f(start, end)) };
            }
        });
        let mut result = Vec::with_capacity(chunk_count);
        for chunk in 0..chunk_count {
            // SAFETY: Dispatch completed; single-threaded read in ascending order.
            if let Some(item) = unsafe { outputs.take(chunk) } {
                result.push(item?);
            }
        }
        Ok(result)
    }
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

        // Exact first error in ascending chunk order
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

        // Nested call runs inline without deadlocking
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

        // Pool remains completely healthy after a panic
        let sums = map_chunks(2048, 128, |start, end| (start..end).sum::<usize>());
        assert_eq!(
            sums.into_iter().sum::<usize>(),
            (0..2048usize).sum::<usize>()
        );
    }
}
