//! Zero-dependency persistent scoped worker pool for deterministic data-parallel loops.
//!
//! Guarantees:
//! - Calling thread executes as worker 0; background workers (`1..worker_count`)
//!   are spawned once per process via `OnceLock` and reused across frames with
//!   zero per-dispatch heap allocation.
//! - Thread-local `IN_POOL` reentrancy guard runs nested calls inline without deadlocking.
//! - Panics on any worker are caught, joined after all workers finish (preserving
//!   strict scoped lifetime soundness), and re-thrown on the calling thread.
//! - On `wasm32` or below adaptive work thresholds, every helper runs sequentially
//!   inline with zero thread overhead.

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use std::any::Any;
    use std::cell::{Cell, UnsafeCell};
    use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
    use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};

    const MAX_WORKERS: usize = 8;
    const SPIN_ITERS: u32 = 256;

    thread_local! {
        static IN_POOL: Cell<bool> = const { Cell::new(false) };
    }

    struct InPoolGuard(bool);
    impl InPoolGuard {
        fn enter() -> Self {
            let prev = IN_POOL.with(|flag| {
                let prev = flag.get();
                flag.set(true);
                prev
            });
            Self(prev)
        }
    }
    impl Drop for InPoolGuard {
        fn drop(&mut self) {
            IN_POOL.with(|flag| flag.set(self.0));
        }
    }

    struct PoolShared {
        epoch: AtomicUsize,
        pending: AtomicUsize,
        active_workers: AtomicUsize,
        job_fn: AtomicPtr<()>,
        job_data: AtomicPtr<()>,
        park_lock: Mutex<usize>,
        park_cv: Condvar,
        panic_slot: Mutex<Option<Box<dyn Any + Send>>>,
    }

    struct ParallelPool {
        worker_count: usize,
        dispatch_lock: Mutex<()>,
        shared: Arc<PoolShared>,
    }

    struct WaitGuard<'a> {
        shared: &'a PoolShared,
    }
    impl Drop for WaitGuard<'_> {
        fn drop(&mut self) {
            let mut spins = 0u32;
            while self.shared.pending.load(Ordering::Acquire) != 0 {
                if spins < SPIN_ITERS {
                    std::hint::spin_loop();
                    spins += 1;
                } else {
                    std::thread::yield_now();
                }
            }
            self.shared
                .job_fn
                .store(std::ptr::null_mut(), Ordering::Release);
            self.shared
                .job_data
                .store(std::ptr::null_mut(), Ordering::Release);
        }
    }

    static POOL: OnceLock<ParallelPool> = OnceLock::new();

    fn pool() -> &'static ParallelPool {
        POOL.get_or_init(|| {
            let worker_count = std::thread::available_parallelism()
                .map(usize::from)
                .unwrap_or(1)
                .clamp(1, MAX_WORKERS);
            let shared = Arc::new(PoolShared {
                epoch: AtomicUsize::new(0),
                pending: AtomicUsize::new(0),
                active_workers: AtomicUsize::new(0),
                job_fn: AtomicPtr::new(std::ptr::null_mut()),
                job_data: AtomicPtr::new(std::ptr::null_mut()),
                park_lock: Mutex::new(0),
                park_cv: Condvar::new(),
                panic_slot: Mutex::new(None),
            });
            for worker_id in 1..worker_count {
                let shared = Arc::clone(&shared);
                let _ = std::thread::Builder::new()
                    .name(format!("engine-features-worker-{worker_id}"))
                    .spawn(move || worker_loop(worker_id, shared));
            }
            ParallelPool {
                worker_count,
                dispatch_lock: Mutex::new(()),
                shared,
            }
        })
    }

    fn worker_loop(worker_id: usize, shared: Arc<PoolShared>) {
        IN_POOL.with(|flag| flag.set(true));
        let mut seen_epoch = 0usize;
        loop {
            let mut next_epoch = shared.epoch.load(Ordering::Acquire);
            if next_epoch == seen_epoch {
                for _ in 0..SPIN_ITERS {
                    std::hint::spin_loop();
                    next_epoch = shared.epoch.load(Ordering::Acquire);
                    if next_epoch != seen_epoch {
                        break;
                    }
                }
            }
            if next_epoch == seen_epoch {
                let mut guard = shared.park_lock.lock().unwrap_or_else(|e| e.into_inner());
                while *guard == seen_epoch {
                    guard = shared
                        .park_cv
                        .wait(guard)
                        .unwrap_or_else(|e| e.into_inner());
                }
                next_epoch = *guard;
            }
            seen_epoch = next_epoch;

            let active = shared.active_workers.load(Ordering::Acquire);
            if worker_id < active {
                let fn_ptr = shared.job_fn.load(Ordering::Acquire);
                let data_ptr = shared.job_data.load(Ordering::Acquire);
                let result = catch_unwind(AssertUnwindSafe(|| {
                    // SAFETY: The calling thread installed a valid function pointer and
                    // stack-pinned data pointer before publishing `epoch`, and blocks in
                    // `WaitGuard::drop` until `pending` reaches 0 before returning or unwinding.
                    let func: unsafe fn(*const (), usize) = unsafe { std::mem::transmute(fn_ptr) };
                    unsafe { func(data_ptr, worker_id) };
                }));
                if let Err(payload) = result {
                    let mut slot = shared.panic_slot.lock().unwrap_or_else(|e| e.into_inner());
                    if slot.is_none() {
                        *slot = Some(payload);
                    }
                }
                shared.pending.fetch_sub(1, Ordering::AcqRel);
            }
        }
    }

    fn dispatch<F: Fn(usize) + Sync>(active: usize, f: &F) {
        debug_assert!((2..=MAX_WORKERS).contains(&active));
        let pool = pool();
        let _dispatch_guard = pool.dispatch_lock.lock().unwrap_or_else(|e| e.into_inner());
        let shared = &pool.shared;
        // Clear any stale panic slot before launching.
        shared
            .panic_slot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();

        unsafe fn trampoline<F: Fn(usize) + Sync>(data: *const (), worker_id: usize) {
            // SAFETY: `data` points to `f: &F` alive on the calling thread's stack until
            // `WaitGuard::drop` confirms `pending == 0`.
            let f = unsafe { &*data.cast::<F>() };
            f(worker_id);
        }

        let fn_ptr: unsafe fn(*const (), usize) = trampoline::<F>;
        shared.active_workers.store(active, Ordering::Relaxed);
        shared.job_fn.store(fn_ptr as *mut (), Ordering::Relaxed);
        shared.job_data.store(
            std::ptr::from_ref(f).cast::<()>().cast_mut(),
            Ordering::Relaxed,
        );
        shared.pending.store(active - 1, Ordering::Release);

        let next_epoch = shared.epoch.load(Ordering::Relaxed).wrapping_add(1).max(1);
        {
            let mut guard = shared.park_lock.lock().unwrap_or_else(|e| e.into_inner());
            *guard = next_epoch;
            shared.epoch.store(next_epoch, Ordering::Release);
            shared.park_cv.notify_all();
        }

        let wait_guard = WaitGuard { shared };
        let worker0_result = {
            let _in_pool = InPoolGuard::enter();
            catch_unwind(AssertUnwindSafe(|| f(0)))
        };
        drop(wait_guard);

        let worker_panic = shared
            .panic_slot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        drop(_dispatch_guard);

        if let Err(payload) = worker0_result {
            resume_unwind(payload);
        }
        if let Some(payload) = worker_panic {
            resume_unwind(payload);
        }
    }

    struct WorkerSlots<T>([UnsafeCell<Option<T>>; MAX_WORKERS]);
    // SAFETY: Each worker `w` accesses only slot `w` during dispatch, and the caller
    // reads slots only after `dispatch` has joined all workers.
    unsafe impl<T: Send> Sync for WorkerSlots<T> {}

    impl<T> WorkerSlots<T> {
        fn new() -> Self {
            Self(std::array::from_fn(|_| UnsafeCell::new(None)))
        }

        #[inline]
        unsafe fn take(&self, index: usize) -> Option<T> {
            // SAFETY: Caller guarantees exclusive access to `index`.
            unsafe { (*self.0[index].get()).take() }
        }

        #[inline]
        unsafe fn set(&self, index: usize, value: T) {
            // SAFETY: Caller guarantees exclusive access to `index`.
            unsafe {
                *self.0[index].get() = Some(value);
            }
        }
    }

    pub fn worker_count() -> usize {
        pool().worker_count
    }

    fn planned_workers(len: usize, min_chunk: usize) -> usize {
        let min_chunk = min_chunk.max(1);
        if len <= min_chunk || IN_POOL.with(Cell::get) {
            return 1;
        }
        let max_workers = worker_count();
        if max_workers <= 1 {
            return 1;
        }
        (len / min_chunk).min(max_workers).max(1)
    }

    pub fn for_each_chunk<F: Fn(usize, usize) + Sync>(len: usize, min_chunk: usize, f: F) {
        if len == 0 {
            return;
        }
        let active = planned_workers(len, min_chunk);
        if active <= 1 {
            f(0, len);
            return;
        }
        let stride = len.div_ceil(active);
        let used = len.div_ceil(stride).min(active);
        if used <= 1 {
            f(0, len);
            return;
        }
        dispatch(used, &|worker_id| {
            let start = worker_id * stride;
            let end = (start + stride).min(len);
            if start < end {
                f(start, end);
            }
        });
    }

    pub fn try_for_each_chunk<E: Send, F: Fn(usize, usize) -> Result<(), E> + Sync>(
        len: usize,
        min_chunk: usize,
        f: F,
    ) -> Result<(), E> {
        if len == 0 {
            return Ok(());
        }
        let active = planned_workers(len, min_chunk);
        if active <= 1 {
            return f(0, len);
        }
        let stride = len.div_ceil(active);
        let used = len.div_ceil(stride).min(active);
        if used <= 1 {
            return f(0, len);
        }
        let errors: WorkerSlots<E> = WorkerSlots::new();
        dispatch(used, &|worker_id| {
            let start = worker_id * stride;
            let end = (start + stride).min(len);
            if start < end
                && let Err(err) = f(start, end)
            {
                // SAFETY: Each worker writes exclusively to its own `worker_id` slot.
                unsafe { errors.set(worker_id, err) };
            }
        });
        for worker_id in 0..used {
            // SAFETY: All workers have joined before reading.
            if let Some(err) = unsafe { errors.take(worker_id) } {
                return Err(err);
            }
        }
        Ok(())
    }

    pub fn for_each_chunk_mut<T: Send, F: Fn(usize, &mut [T]) + Sync>(
        slice: &mut [T],
        min_chunk: usize,
        f: F,
    ) {
        let len = slice.len();
        if len == 0 {
            return;
        }
        let active = planned_workers(len, min_chunk);
        if active <= 1 {
            f(0, slice);
            return;
        }
        let stride = len.div_ceil(active);
        let slots: WorkerSlots<(usize, &mut [T])> = WorkerSlots::new();
        let mut rest = slice;
        let mut offset = 0usize;
        let mut used = 0usize;
        while !rest.is_empty() {
            let take = stride.min(rest.len());
            let (head, tail) = rest.split_at_mut(take);
            // SAFETY: Caller has exclusive access before dispatch starts.
            unsafe { slots.set(used, (offset, head)) };
            offset += take;
            used += 1;
            rest = tail;
        }
        if used <= 1 {
            if let Some((start, chunk)) = unsafe { slots.take(0) } {
                f(start, chunk);
            }
            return;
        }
        dispatch(used, &|worker_id| {
            // SAFETY: Each worker takes exclusively its own disjoint mutable slice.
            if let Some((start, chunk)) = unsafe { slots.take(worker_id) } {
                f(start, chunk);
            }
        });
    }

    pub fn try_for_each_chunk_mut<
        T: Send,
        E: Send,
        F: Fn(usize, &mut [T]) -> Result<(), E> + Sync,
    >(
        slice: &mut [T],
        min_chunk: usize,
        f: F,
    ) -> Result<(), E> {
        let len = slice.len();
        if len == 0 {
            return Ok(());
        }
        let active = planned_workers(len, min_chunk);
        if active <= 1 {
            return f(0, slice);
        }
        let stride = len.div_ceil(active);
        let slots: WorkerSlots<(usize, &mut [T])> = WorkerSlots::new();
        let mut rest = slice;
        let mut offset = 0usize;
        let mut used = 0usize;
        while !rest.is_empty() {
            let take = stride.min(rest.len());
            let (head, tail) = rest.split_at_mut(take);
            // SAFETY: Caller has exclusive access before dispatch starts.
            unsafe { slots.set(used, (offset, head)) };
            offset += take;
            used += 1;
            rest = tail;
        }
        if used <= 1 {
            if let Some((start, chunk)) = unsafe { slots.take(0) } {
                return f(start, chunk);
            }
            return Ok(());
        }
        let errors: WorkerSlots<E> = WorkerSlots::new();
        dispatch(used, &|worker_id| {
            // SAFETY: Each worker accesses exclusively its own `worker_id` slot.
            if let Some((start, chunk)) = unsafe { slots.take(worker_id) }
                && let Err(err) = f(start, chunk)
            {
                unsafe { errors.set(worker_id, err) };
            }
        });
        for worker_id in 0..used {
            // SAFETY: All workers have joined before reading.
            if let Some(err) = unsafe { errors.take(worker_id) } {
                return Err(err);
            }
        }
        Ok(())
    }

    pub fn for_each_row_band_mut<T: Send, F: Fn(usize, &mut [T]) + Sync>(
        slice: &mut [T],
        row_stride: usize,
        min_rows: usize,
        f: F,
    ) {
        if row_stride == 0 || slice.is_empty() {
            return;
        }
        debug_assert_eq!(slice.len() % row_stride, 0);
        let total_rows = slice.len() / row_stride;
        if total_rows == 0 {
            return;
        }
        let active = planned_workers(total_rows, min_rows);
        if active <= 1 {
            f(0, slice);
            return;
        }
        let rows_per_worker = total_rows.div_ceil(active);
        let slots: WorkerSlots<(usize, &mut [T])> = WorkerSlots::new();
        let mut rest = slice;
        let mut start_row = 0usize;
        let mut used = 0usize;
        while !rest.is_empty() {
            let rows = rows_per_worker.min(total_rows - start_row);
            let take = rows * row_stride;
            let (head, tail) = rest.split_at_mut(take);
            // SAFETY: Caller has exclusive access before dispatch starts.
            unsafe { slots.set(used, (start_row, head)) };
            start_row += rows;
            used += 1;
            rest = tail;
        }
        if used <= 1 {
            if let Some((row0, band)) = unsafe { slots.take(0) } {
                f(row0, band);
            }
            return;
        }
        dispatch(used, &|worker_id| {
            // SAFETY: Each worker takes exclusively its own disjoint row band.
            if let Some((row0, band)) = unsafe { slots.take(worker_id) } {
                f(row0, band);
            }
        });
    }

    pub fn map_chunks<T: Send, F: Fn(usize, usize) -> T + Sync>(
        len: usize,
        min_chunk: usize,
        f: F,
    ) -> Vec<T> {
        if len == 0 {
            return Vec::new();
        }
        let active = planned_workers(len, min_chunk);
        if active <= 1 {
            return vec![f(0, len)];
        }
        let stride = len.div_ceil(active);
        let used = len.div_ceil(stride).min(active);
        if used <= 1 {
            return vec![f(0, len)];
        }
        let results: WorkerSlots<T> = WorkerSlots::new();
        dispatch(used, &|worker_id| {
            let start = worker_id * stride;
            let end = (start + stride).min(len);
            if start < end {
                let value = f(start, end);
                // SAFETY: Each worker writes exclusively to its own `worker_id` slot.
                unsafe { results.set(worker_id, value) };
            }
        });
        let mut out = Vec::with_capacity(used);
        for worker_id in 0..used {
            // SAFETY: All workers have joined before reading.
            if let Some(value) = unsafe { results.take(worker_id) } {
                out.push(value);
            }
        }
        out
    }
}

#[cfg(target_arch = "wasm32")]
mod imp {
    pub fn worker_count() -> usize {
        1
    }

    pub fn for_each_chunk<F: Fn(usize, usize) + Sync>(len: usize, _min_chunk: usize, f: F) {
        if len > 0 {
            f(0, len);
        }
    }

    pub fn try_for_each_chunk<E: Send, F: Fn(usize, usize) -> Result<(), E> + Sync>(
        len: usize,
        _min_chunk: usize,
        f: F,
    ) -> Result<(), E> {
        if len > 0 { f(0, len) } else { Ok(()) }
    }

    pub fn for_each_chunk_mut<T: Send, F: Fn(usize, &mut [T]) + Sync>(
        slice: &mut [T],
        _min_chunk: usize,
        f: F,
    ) {
        if !slice.is_empty() {
            f(0, slice);
        }
    }

    pub fn try_for_each_chunk_mut<
        T: Send,
        E: Send,
        F: Fn(usize, &mut [T]) -> Result<(), E> + Sync,
    >(
        slice: &mut [T],
        _min_chunk: usize,
        f: F,
    ) -> Result<(), E> {
        if !slice.is_empty() {
            f(0, slice)
        } else {
            Ok(())
        }
    }

    pub fn for_each_row_band_mut<T: Send, F: Fn(usize, &mut [T]) + Sync>(
        slice: &mut [T],
        row_stride: usize,
        _min_rows: usize,
        f: F,
    ) {
        if row_stride > 0 && !slice.is_empty() {
            f(0, slice);
        }
    }

    pub fn map_chunks<T: Send, F: Fn(usize, usize) -> T + Sync>(
        len: usize,
        _min_chunk: usize,
        f: F,
    ) -> Vec<T> {
        if len > 0 { vec![f(0, len)] } else { Vec::new() }
    }
}

pub use imp::{
    for_each_chunk, for_each_chunk_mut, for_each_row_band_mut, map_chunks, try_for_each_chunk,
    try_for_each_chunk_mut, worker_count,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_and_row_bands_match_sequential_exactly() {
        let mut par = vec![0u64; 4_097];
        for_each_chunk_mut(&mut par, 128, |start, chunk| {
            for (i, slot) in chunk.iter_mut().enumerate() {
                let idx = (start + i) as u64;
                *slot = idx.wrapping_mul(2654435761) ^ (idx >> 3);
            }
        });
        let seq: Vec<u64> = (0..4_097u64)
            .map(|idx| idx.wrapping_mul(2654435761) ^ (idx >> 3))
            .collect();
        assert_eq!(par, seq);

        let width = 37;
        let height = 99;
        let mut band_buf = vec![0u32; width * height];
        for_each_row_band_mut(&mut band_buf, width, 4, |row0, band| {
            for (local_row, row) in band.chunks_exact_mut(width).enumerate() {
                let y = row0 + local_row;
                for (x, px) in row.iter_mut().enumerate() {
                    *px = (y as u32) * 1000 + x as u32;
                }
            }
        });
        for y in 0..height {
            for x in 0..width {
                assert_eq!(band_buf[y * width + x], (y as u32) * 1000 + x as u32);
            }
        }
    }

    #[test]
    fn nested_reentrancy_runs_inline_without_deadlock() {
        let mut out = vec![0usize; 64];
        for_each_chunk_mut(&mut out, 8, |start, chunk| {
            for_each_chunk_mut(chunk, 2, |inner_start, inner| {
                for (i, slot) in inner.iter_mut().enumerate() {
                    *slot = start + inner_start + i;
                }
            });
        });
        assert_eq!(out, (0..64).collect::<Vec<_>>());
    }

    #[test]
    fn try_for_each_returns_first_error_in_ascending_chunk_order() {
        let err = try_for_each_chunk(2048, 64, |start, end| {
            for idx in start..end {
                if idx == 300 || idx == 900 || idx == 1500 {
                    return Err(idx);
                }
            }
            Ok(())
        });
        assert_eq!(err, Err(300));
    }

    #[test]
    fn panic_propagates_and_pool_recovers_for_next_dispatch() {
        let caught = std::panic::catch_unwind(|| {
            for_each_chunk(1024, 64, |start, end| {
                if start <= 700 && 700 < end {
                    panic!("deliberate worker panic");
                }
            });
        });
        assert!(caught.is_err());

        let parts = map_chunks(512, 32, |start, end| (start..end).sum::<usize>());
        let total: usize = parts.into_iter().sum();
        assert_eq!(total, (0..512).sum::<usize>());
    }
}
