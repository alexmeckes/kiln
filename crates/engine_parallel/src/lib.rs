//! Zero-dependency persistent scoped worker pool for deterministic data-parallel passes.
//!
//! This foundation crate is the single audited concurrency primitive shared across all
//! engine crates (re-exported by `engine_model::parallel` and `engine_assets::parallel`),
//! ensuring native processes spawn at most one persistent worker pool.
//!
//! Guarantees:
//! - On native targets, lazily spawns `available_parallelism().clamp(1, 8) - 1` persistent
//!   background workers once via [`std::sync::OnceLock`]; the calling thread participates as
//!   worker `0`.
//! - Each background worker owns an isolated cache-line-aligned slot with its own atomic
//!   epoch, bounded spin, and [`std::sync::Condvar`] park state: only participating workers
//!   are woken (zero thundering herd) and every worker slot has strict single-writer /
//!   single-reader happens-before ordering.
//! - Zero heap allocations per dispatch (chunk slots live on the dispatcher's stack).
//! - Nested/reentrant calls (from worker `0` or any pool worker) run inline automatically via
//!   a thread-local guard, making deadlock impossible.
//! - Panics from any worker are caught, all participating workers finish joining before
//!   references expire, the pool remains healthy, and the first panic is resumed on the
//!   calling thread.
//! - On `wasm32`, every helper compiles to a direct inline sequential call with zero thread
//!   code.

use std::ops::Range;

/// Maximum number of threads participating in a single pool dispatch (including worker 0).
pub const MAX_WORKERS: usize = 8;

/// Global persistent worker pool.
pub struct ParallelPool {
    #[cfg(not(target_arch = "wasm32"))]
    inner: native::NativePool,
}

impl ParallelPool {
    /// Return the process-wide persistent worker pool.
    #[inline]
    pub fn global() -> &'static Self {
        #[cfg(not(target_arch = "wasm32"))]
        {
            static GLOBAL: std::sync::OnceLock<ParallelPool> = std::sync::OnceLock::new();
            GLOBAL.get_or_init(|| ParallelPool {
                inner: native::NativePool::new(),
            })
        }
        #[cfg(target_arch = "wasm32")]
        {
            static GLOBAL: ParallelPool = ParallelPool {};
            &GLOBAL
        }
    }

    /// Total number of workers in the pool, including the calling thread (worker `0`).
    /// Always `1` on `wasm32` and in `1..=MAX_WORKERS` on native targets.
    #[inline]
    pub fn worker_count(&self) -> usize {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.inner.worker_count()
        }
        #[cfg(target_arch = "wasm32")]
        {
            1
        }
    }

    /// Execute `f` over contiguous non-overlapping chunks covering `0..len`.
    ///
    /// Falls back inline without pool overhead when `len < min_chunk.max(1) * 2`,
    /// on `wasm32`, when `worker_count() == 1`, or during nested reentrant calls.
    #[inline]
    pub fn for_each_chunk<F>(&self, len: usize, min_chunk: usize, f: F)
    where
        F: Fn(Range<usize>) + Sync,
    {
        if len == 0 {
            return;
        }
        let chunks = self.chunk_count(len, min_chunk);
        if chunks <= 1 {
            f(0..len);
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.inner.dispatch(chunks, |worker_id| {
                f(chunk_range(len, chunks, worker_id));
            });
        }
        #[cfg(target_arch = "wasm32")]
        {
            f(0..len);
        }
    }

    /// Execute `f(offset, chunk)` over disjoint mutable slices covering `slice`.
    ///
    /// `offset` is the starting element index of `chunk` in `slice`.
    #[inline]
    pub fn for_each_chunk_mut<T, F>(&self, slice: &mut [T], min_chunk: usize, f: F)
    where
        T: Send,
        F: Fn(usize, &mut [T]) + Sync,
    {
        let len = slice.len();
        if len == 0 {
            return;
        }
        let chunks = self.chunk_count(len, min_chunk);
        if chunks <= 1 {
            f(0, slice);
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let slots = native::SyncSlotArray::<(usize, &mut [T])>::new();
            let mut rest = slice;
            let mut offset = 0usize;
            for idx in 0..chunks {
                let range = chunk_range(len, chunks, idx);
                let chunk_len = range.end - range.start;
                let (head, tail) = rest.split_at_mut(chunk_len);
                // SAFETY: exclusive before dispatch starts; `idx < chunks <= MAX_WORKERS`.
                unsafe {
                    slots.write_slot(idx, (offset, head));
                }
                offset += chunk_len;
                rest = tail;
            }
            self.inner.dispatch(chunks, |worker_id| {
                // SAFETY: each participating `worker_id` in `0..chunks` is unique per thread.
                let (chunk_offset, chunk_slice) = unsafe {
                    slots
                        .take_slot(worker_id)
                        .expect("assigned mutable slice chunk")
                };
                f(chunk_offset, chunk_slice);
            });
        }
        #[cfg(target_arch = "wasm32")]
        {
            f(0, slice);
        }
    }

    /// Execute fallible `f` over contiguous chunks covering `0..len`, returning the
    /// **exact first** error in ascending chunk order.
    #[inline]
    pub fn try_for_each_chunk<E, F>(&self, len: usize, min_chunk: usize, f: F) -> Result<(), E>
    where
        E: Send,
        F: Fn(Range<usize>) -> Result<(), E> + Sync,
    {
        if len == 0 {
            return Ok(());
        }
        let chunks = self.chunk_count(len, min_chunk);
        if chunks <= 1 {
            return f(0..len);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let errors = native::SyncSlotArray::<E>::new();
            self.inner.dispatch(chunks, |worker_id| {
                if let Err(err) = f(chunk_range(len, chunks, worker_id)) {
                    // SAFETY: each participating `worker_id` in `0..chunks` is unique per thread.
                    unsafe {
                        errors.write_slot(worker_id, err);
                    }
                }
            });
            for idx in 0..chunks {
                // SAFETY: dispatch has joined all workers before returning.
                if let Some(err) = unsafe { errors.take_slot(idx) } {
                    return Err(err);
                }
            }
            Ok(())
        }
        #[cfg(target_arch = "wasm32")]
        {
            f(0..len)
        }
    }

    /// Map contiguous chunks covering `0..len` into a `Vec<T>` ordered strictly by
    /// ascending chunk index.
    #[inline]
    pub fn map_chunks<T, F>(&self, len: usize, min_chunk: usize, f: F) -> Vec<T>
    where
        T: Send,
        F: Fn(Range<usize>) -> T + Sync,
    {
        if len == 0 {
            return Vec::new();
        }
        let chunks = self.chunk_count(len, min_chunk);
        if chunks <= 1 {
            return vec![f(0..len)];
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let outputs = native::SyncSlotArray::<T>::new();
            self.inner.dispatch(chunks, |worker_id| {
                let value = f(chunk_range(len, chunks, worker_id));
                // SAFETY: each participating `worker_id` in `0..chunks` is unique per thread.
                unsafe {
                    outputs.write_slot(worker_id, value);
                }
            });
            let mut result = Vec::with_capacity(chunks);
            for idx in 0..chunks {
                // SAFETY: dispatch has joined all workers before returning.
                if let Some(value) = unsafe { outputs.take_slot(idx) } {
                    result.push(value);
                }
            }
            result
        }
        #[cfg(target_arch = "wasm32")]
        {
            vec![f(0..len)]
        }
    }

    /// Execute fallible `f(offset, chunk)` over disjoint mutable slices covering `slice`,
    /// returning the **exact first** error in ascending chunk order.
    #[inline]
    pub fn try_for_each_chunk_mut<T, E, F>(
        &self,
        slice: &mut [T],
        min_chunk: usize,
        f: F,
    ) -> Result<(), E>
    where
        T: Send,
        E: Send,
        F: Fn(usize, &mut [T]) -> Result<(), E> + Sync,
    {
        let len = slice.len();
        if len == 0 {
            return Ok(());
        }
        let chunks = self.chunk_count(len, min_chunk);
        if chunks <= 1 {
            return f(0, slice);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let slots = native::SyncSlotArray::<(usize, &mut [T])>::new();
            let errors = native::SyncSlotArray::<E>::new();
            let mut rest = slice;
            let mut offset = 0usize;
            for idx in 0..chunks {
                let range = chunk_range(len, chunks, idx);
                let chunk_len = range.end - range.start;
                let (head, tail) = rest.split_at_mut(chunk_len);
                // SAFETY: exclusive before dispatch starts; `idx < chunks <= MAX_WORKERS`.
                unsafe {
                    slots.write_slot(idx, (offset, head));
                }
                offset += chunk_len;
                rest = tail;
            }
            self.inner.dispatch(chunks, |worker_id| {
                // SAFETY: each participating `worker_id` in `0..chunks` is unique per thread.
                let (chunk_offset, chunk_slice) = unsafe {
                    slots
                        .take_slot(worker_id)
                        .expect("assigned mutable slice chunk")
                };
                if let Err(err) = f(chunk_offset, chunk_slice) {
                    // SAFETY: each participating `worker_id` in `0..chunks` is unique per thread.
                    unsafe {
                        errors.write_slot(worker_id, err);
                    }
                }
            });
            for idx in 0..chunks {
                // SAFETY: dispatch has joined all workers before returning.
                if let Some(err) = unsafe { errors.take_slot(idx) } {
                    return Err(err);
                }
            }
            Ok(())
        }
        #[cfg(target_arch = "wasm32")]
        {
            f(0, slice)
        }
    }

    /// Execute fallible `f` over contiguous chunks covering `0..len`, returning either the
    /// mapped chunks in ascending order or the **exact first** error in ascending chunk order.
    #[inline]
    pub fn try_map_chunks<T, E, F>(&self, len: usize, min_chunk: usize, f: F) -> Result<Vec<T>, E>
    where
        T: Send,
        E: Send,
        F: Fn(Range<usize>) -> Result<T, E> + Sync,
    {
        if len == 0 {
            return Ok(Vec::new());
        }
        let chunks = self.chunk_count(len, min_chunk);
        if chunks <= 1 {
            return Ok(vec![f(0..len)?]);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let outputs = native::SyncSlotArray::<Result<T, E>>::new();
            self.inner.dispatch(chunks, |worker_id| {
                let outcome = f(chunk_range(len, chunks, worker_id));
                // SAFETY: each participating `worker_id` in `0..chunks` is unique per thread.
                unsafe {
                    outputs.write_slot(worker_id, outcome);
                }
            });
            let mut result = Vec::with_capacity(chunks);
            for idx in 0..chunks {
                // SAFETY: dispatch has joined all workers before returning.
                if let Some(outcome) = unsafe { outputs.take_slot(idx) } {
                    result.push(outcome?);
                }
            }
            Ok(result)
        }
        #[cfg(target_arch = "wasm32")]
        {
            Ok(vec![f(0..len)?])
        }
    }

    /// Execute `f(start_row, band)` over row-aligned disjoint mutable slices of `slice`,
    /// where each row occupies `row_stride` elements (`slice.len() % row_stride == 0`).
    #[inline]
    pub fn for_each_row_band_mut<T, F>(
        &self,
        slice: &mut [T],
        row_stride: usize,
        min_rows: usize,
        f: F,
    ) where
        T: Send,
        F: Fn(usize, &mut [T]) + Sync,
    {
        if row_stride == 0 || slice.is_empty() {
            return;
        }
        debug_assert_eq!(slice.len() % row_stride, 0);
        let total_rows = slice.len() / row_stride;
        if total_rows == 0 {
            return;
        }
        let chunks = self.chunk_count(total_rows, min_rows);
        if chunks <= 1 {
            f(0, slice);
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let slots = native::SyncSlotArray::<(usize, &mut [T])>::new();
            let mut rest = slice;
            for idx in 0..chunks {
                let row_range = chunk_range(total_rows, chunks, idx);
                let take = (row_range.end - row_range.start) * row_stride;
                let (head, tail) = rest.split_at_mut(take);
                // SAFETY: exclusive before dispatch starts; `idx < chunks <= MAX_WORKERS`.
                unsafe {
                    slots.write_slot(idx, (row_range.start, head));
                }
                rest = tail;
            }
            self.inner.dispatch(chunks, |worker_id| {
                // SAFETY: each participating `worker_id` in `0..chunks` is unique per thread.
                let (start_row, band) = unsafe {
                    slots
                        .take_slot(worker_id)
                        .expect("assigned mutable row band")
                };
                f(start_row, band);
            });
        }
        #[cfg(target_arch = "wasm32")]
        {
            f(0, slice);
        }
    }

    #[inline]
    fn chunk_count(&self, len: usize, min_chunk: usize) -> usize {
        let workers = self.worker_count();
        if workers <= 1 {
            return 1;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if native::is_in_pool() {
            return 1;
        }
        let min_chunk = min_chunk.max(1);
        let max_chunks = len / min_chunk;
        workers.min(max_chunks).max(1)
    }
}

/// Return the global pool's worker count (including the calling thread).
#[inline]
pub fn worker_count() -> usize {
    ParallelPool::global().worker_count()
}

/// Convenience wrapper for [`ParallelPool::for_each_chunk`] on the global pool.
#[inline]
pub fn for_each_chunk<F>(len: usize, min_chunk: usize, f: F)
where
    F: Fn(Range<usize>) + Sync,
{
    ParallelPool::global().for_each_chunk(len, min_chunk, f);
}

/// Convenience wrapper for [`ParallelPool::for_each_chunk_mut`] on the global pool.
#[inline]
pub fn for_each_chunk_mut<T, F>(slice: &mut [T], min_chunk: usize, f: F)
where
    T: Send,
    F: Fn(usize, &mut [T]) + Sync,
{
    ParallelPool::global().for_each_chunk_mut(slice, min_chunk, f);
}

/// Convenience wrapper for [`ParallelPool::try_for_each_chunk`] on the global pool.
#[inline]
pub fn try_for_each_chunk<E, F>(len: usize, min_chunk: usize, f: F) -> Result<(), E>
where
    E: Send,
    F: Fn(Range<usize>) -> Result<(), E> + Sync,
{
    ParallelPool::global().try_for_each_chunk(len, min_chunk, f)
}

/// Convenience wrapper for [`ParallelPool::try_for_each_chunk_mut`] on the global pool.
#[inline]
pub fn try_for_each_chunk_mut<T, E, F>(slice: &mut [T], min_chunk: usize, f: F) -> Result<(), E>
where
    T: Send,
    E: Send,
    F: Fn(usize, &mut [T]) -> Result<(), E> + Sync,
{
    ParallelPool::global().try_for_each_chunk_mut(slice, min_chunk, f)
}

/// Convenience wrapper for [`ParallelPool::map_chunks`] on the global pool.
#[inline]
pub fn map_chunks<T, F>(len: usize, min_chunk: usize, f: F) -> Vec<T>
where
    T: Send,
    F: Fn(Range<usize>) -> T + Sync,
{
    ParallelPool::global().map_chunks(len, min_chunk, f)
}

/// Convenience wrapper for [`ParallelPool::try_map_chunks`] on the global pool.
#[inline]
pub fn try_map_chunks<T, E, F>(len: usize, min_chunk: usize, f: F) -> Result<Vec<T>, E>
where
    T: Send,
    E: Send,
    F: Fn(Range<usize>) -> Result<T, E> + Sync,
{
    ParallelPool::global().try_map_chunks(len, min_chunk, f)
}

/// Convenience wrapper for [`ParallelPool::for_each_row_band_mut`] on the global pool.
#[inline]
pub fn for_each_row_band_mut<T, F>(slice: &mut [T], row_stride: usize, min_rows: usize, f: F)
where
    T: Send,
    F: Fn(usize, &mut [T]) + Sync,
{
    ParallelPool::global().for_each_row_band_mut(slice, row_stride, min_rows, f);
}

/// Deterministically map `0..len` in parallel chunks, returning results in ascending index
/// order or the exact first error in ascending index order.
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

#[cfg(any(not(target_arch = "wasm32"), test))]
#[inline]
fn chunk_range(len: usize, chunks: usize, idx: usize) -> Range<usize> {
    debug_assert!(chunks > 0 && idx < chunks && chunks <= len);
    let base = len / chunks;
    let rem = len % chunks;
    let start = idx * base + idx.min(rem);
    let end = start + base + usize::from(idx < rem);
    start..end
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::MAX_WORKERS;
    use std::any::Any;
    use std::cell::{Cell, UnsafeCell};
    use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex};

    const SPIN_ITERATIONS: u32 = 2048;

    thread_local! {
        static IN_POOL: Cell<bool> = const { Cell::new(false) };
    }

    #[inline]
    pub(super) fn is_in_pool() -> bool {
        IN_POOL.with(Cell::get)
    }

    struct ReentrancyGuard(bool);

    impl ReentrancyGuard {
        #[inline]
        fn enter() -> Self {
            let prev = IN_POOL.with(|flag| flag.replace(true));
            Self(prev)
        }
    }

    impl Drop for ReentrancyGuard {
        #[inline]
        fn drop(&mut self) {
            IN_POOL.with(|flag| flag.set(self.0));
        }
    }

    /// Stack-allocated per-worker slot array (`MAX_WORKERS` entries, zero heap allocation).
    pub(super) struct SyncSlotArray<T>([UnsafeCell<Option<T>>; MAX_WORKERS]);

    // SAFETY: During a dispatch each participating worker `w` accesses only slot `w`.
    // The dispatcher accesses slots exclusively before dispatch begins and after all
    // workers have joined via `remaining == 0` (Acquire).
    unsafe impl<T: Send> Sync for SyncSlotArray<T> {}

    impl<T> SyncSlotArray<T> {
        #[inline]
        pub(super) fn new() -> Self {
            Self(std::array::from_fn(|_| UnsafeCell::new(None)))
        }

        /// # Safety
        /// Caller must have exclusive access to `idx` (`idx < MAX_WORKERS`).
        #[inline]
        pub(super) unsafe fn write_slot(&self, idx: usize, value: T) {
            debug_assert!(idx < MAX_WORKERS);
            // SAFETY: guaranteed exclusive access by caller invariant.
            unsafe {
                *self.0[idx].get() = Some(value);
            }
        }

        /// # Safety
        /// Caller must have exclusive access to `idx` (`idx < MAX_WORKERS`).
        #[inline]
        pub(super) unsafe fn take_slot(&self, idx: usize) -> Option<T> {
            debug_assert!(idx < MAX_WORKERS);
            // SAFETY: guaranteed exclusive access by caller invariant.
            unsafe { (*self.0[idx].get()).take() }
        }
    }

    #[derive(Clone, Copy)]
    struct RawJob {
        invoke: unsafe fn(*const (), usize),
        data: *const (),
    }

    /// Dedicated per-worker wakeup & job slot. Only the dispatcher (holding `dispatch_lock`)
    /// writes `job` and advances `epoch`, and only after this worker completed its previous
    /// job (`remaining == 0`, Acquire). Non-participating workers never wake or read `job`.
    #[repr(align(64))]
    struct WorkerSlot {
        epoch: AtomicU64,
        parked: AtomicBool,
        park_lock: Mutex<()>,
        park_cv: Condvar,
        job: UnsafeCell<Option<RawJob>>,
    }

    // SAFETY: Single-writer (`dispatch_lock` holder when this worker is idle) and
    // single-reader (the dedicated worker thread after `epoch` Acquire load).
    unsafe impl Send for WorkerSlot {}
    // SAFETY: Same synchronization invariant as `Send`.
    unsafe impl Sync for WorkerSlot {}

    #[repr(align(64))]
    struct CompletionBarrier {
        remaining: AtomicUsize,
        done_waiting: AtomicBool,
        has_panic: AtomicBool,
        done_lock: Mutex<()>,
        done_cv: Condvar,
        panic_slot: Mutex<Option<Box<dyn Any + Send>>>,
    }

    pub(super) struct NativePool {
        dispatch_lock: Mutex<()>,
        workers: Vec<Arc<WorkerSlot>>,
        barrier: Arc<CompletionBarrier>,
    }

    impl NativePool {
        pub(super) fn new() -> Self {
            let desired = std::thread::available_parallelism()
                .map(std::num::NonZeroUsize::get)
                .unwrap_or(1)
                .clamp(1, MAX_WORKERS);
            let bg_target = desired.saturating_sub(1);
            let barrier = Arc::new(CompletionBarrier {
                remaining: AtomicUsize::new(0),
                done_waiting: AtomicBool::new(false),
                has_panic: AtomicBool::new(false),
                done_lock: Mutex::new(()),
                done_cv: Condvar::new(),
                panic_slot: Mutex::new(None),
            });

            let mut workers = Vec::with_capacity(bg_target);
            for worker_id in 1..=bg_target {
                let slot = Arc::new(WorkerSlot {
                    epoch: AtomicU64::new(0),
                    parked: AtomicBool::new(false),
                    park_lock: Mutex::new(()),
                    park_cv: Condvar::new(),
                    job: UnsafeCell::new(None),
                });
                let worker_slot = Arc::clone(&slot);
                let worker_barrier = Arc::clone(&barrier);
                match std::thread::Builder::new()
                    .name(format!("engine-worker-{worker_id}"))
                    .spawn(move || worker_loop(worker_id, worker_slot, worker_barrier))
                {
                    Ok(_) => workers.push(slot),
                    Err(_) => break,
                }
            }

            Self {
                dispatch_lock: Mutex::new(()),
                workers,
                barrier,
            }
        }

        #[inline]
        pub(super) fn worker_count(&self) -> usize {
            self.workers.len() + 1
        }

        pub(super) fn dispatch<F>(&self, active_total: usize, f: F)
        where
            F: Fn(usize) + Sync,
        {
            debug_assert!(active_total >= 2 && active_total <= self.worker_count());
            let _dispatch_guard = self
                .dispatch_lock
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let _reentrancy = ReentrancyGuard::enter();

            unsafe fn invoke_fn<F: Fn(usize) + Sync>(data: *const (), worker_id: usize) {
                // SAFETY: `data` points to `f` on the dispatcher stack, valid until every
                // participating worker decrements `remaining` to 0 and joins.
                let closure = unsafe { &*data.cast::<F>() };
                closure(worker_id);
            }

            let bg_participants = active_total - 1;
            let raw_job = RawJob {
                invoke: invoke_fn::<F>,
                data: std::ptr::from_ref(&f).cast::<()>(),
            };
            self.barrier
                .remaining
                .store(bg_participants, Ordering::Relaxed);

            // Publish job to each participating background worker's private slot.
            for slot in &self.workers[..bg_participants] {
                // SAFETY: worker is idle (previous dispatch joined before releasing lock).
                unsafe {
                    *slot.job.get() = Some(raw_job);
                }
                let next_epoch = slot.epoch.load(Ordering::Relaxed).wrapping_add(1);
                // SeqCst pairs with worker's `parked.store(true, SeqCst)` (Dekker barrier).
                slot.epoch.store(next_epoch, Ordering::SeqCst);
                if slot.parked.load(Ordering::SeqCst) {
                    let _guard = slot
                        .park_lock
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner());
                    slot.park_cv.notify_one();
                }
            }

            // Calling thread participates as worker 0.
            let local_panic = catch_unwind(AssertUnwindSafe(|| f(0))).err();

            // Wait for every participating background worker to finish BEFORE clearing slots,
            // dropping stack references, or propagating any panic.
            wait_for_completion(&self.barrier);

            for slot in &self.workers[..bg_participants] {
                // SAFETY: all participating workers have joined (`remaining == 0`, Acquire).
                unsafe {
                    *slot.job.get() = None;
                }
            }
            let worker_panic = if self.barrier.has_panic.swap(false, Ordering::Relaxed) {
                self.barrier
                    .panic_slot
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .take()
            } else {
                None
            };

            drop(_reentrancy);
            drop(_dispatch_guard);

            if let Some(payload) = local_panic.or(worker_panic) {
                resume_unwind(payload);
            }
        }
    }

    #[inline]
    fn wait_for_completion(barrier: &CompletionBarrier) {
        if barrier.remaining.load(Ordering::Acquire) == 0 {
            return;
        }
        for _ in 0..SPIN_ITERATIONS {
            std::hint::spin_loop();
            if barrier.remaining.load(Ordering::Acquire) == 0 {
                return;
            }
        }
        barrier.done_waiting.store(true, Ordering::SeqCst);
        let mut guard = barrier
            .done_lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        while barrier.remaining.load(Ordering::Acquire) > 0 {
            guard = barrier
                .done_cv
                .wait(guard)
                .unwrap_or_else(|poison| poison.into_inner());
        }
        drop(guard);
        barrier.done_waiting.store(false, Ordering::SeqCst);
    }

    fn worker_loop(worker_id: usize, slot: Arc<WorkerSlot>, barrier: Arc<CompletionBarrier>) {
        let mut seen_epoch = 0u64;
        loop {
            let mut next_epoch = slot.epoch.load(Ordering::Acquire);
            if next_epoch == seen_epoch {
                for _ in 0..SPIN_ITERATIONS {
                    std::hint::spin_loop();
                    next_epoch = slot.epoch.load(Ordering::Acquire);
                    if next_epoch != seen_epoch {
                        break;
                    }
                }
            }
            if next_epoch == seen_epoch {
                slot.parked.store(true, Ordering::SeqCst);
                let mut guard = slot
                    .park_lock
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                loop {
                    next_epoch = slot.epoch.load(Ordering::Acquire);
                    if next_epoch != seen_epoch {
                        break;
                    }
                    guard = slot
                        .park_cv
                        .wait(guard)
                        .unwrap_or_else(|poison| poison.into_inner());
                }
                drop(guard);
                slot.parked.store(false, Ordering::SeqCst);
            }
            seen_epoch = next_epoch;

            // SAFETY: `slot.epoch` Acquire synchronizes with dispatcher's SeqCst store.
            let job = unsafe { *slot.job.get() };
            if let Some(job) = job {
                let panic_result = {
                    let _reentrancy = ReentrancyGuard::enter();
                    // SAFETY: `job.data` remains valid until `remaining` reaches 0 below.
                    catch_unwind(AssertUnwindSafe(|| unsafe {
                        (job.invoke)(job.data, worker_id)
                    }))
                };
                if let Err(payload) = panic_result {
                    let mut panic_slot = barrier
                        .panic_slot
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner());
                    if panic_slot.is_none() {
                        *panic_slot = Some(payload);
                    }
                    barrier.has_panic.store(true, Ordering::Relaxed);
                }
            }

            if barrier.remaining.fetch_sub(1, Ordering::SeqCst) == 1
                && barrier.done_waiting.load(Ordering::SeqCst)
            {
                let _guard = barrier
                    .done_lock
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                barrier.done_cv.notify_one();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[test]
    fn global_pool_is_process_singleton() {
        let a = ParallelPool::global() as *const ParallelPool;
        let b = ParallelPool::global() as *const ParallelPool;
        assert_eq!(a, b);
        assert!((1..=MAX_WORKERS).contains(&worker_count()));
    }

    #[test]
    fn chunk_ranges_partition_every_length_contiguously() {
        for len in [1usize, 2, 3, 7, 8, 15, 64, 1000] {
            for chunks in 1..=len.min(MAX_WORKERS) {
                let mut cursor = 0usize;
                for idx in 0..chunks {
                    let r = chunk_range(len, chunks, idx);
                    assert_eq!(r.start, cursor);
                    assert!(r.end > r.start);
                    cursor = r.end;
                }
                assert_eq!(cursor, len);
            }
        }
    }

    #[test]
    fn for_each_chunk_mut_and_map_chunks_preserve_exact_order() {
        let mut data: Vec<u64> = (0..4096).collect();
        let expected: Vec<u64> = data
            .iter()
            .enumerate()
            .map(|(i, v)| v.wrapping_mul(31).wrapping_add(i as u64))
            .collect();
        for_each_chunk_mut(&mut data, 64, |offset, chunk| {
            for (i, slot) in chunk.iter_mut().enumerate() {
                *slot = slot.wrapping_mul(31).wrapping_add((offset + i) as u64);
            }
        });
        assert_eq!(data, expected);

        let chunk_sums = map_chunks(4096, 64, |range| range.map(|i| i as u64).sum::<u64>());
        let total: u64 = chunk_sums.into_iter().sum();
        assert_eq!(total, (0..4096u64).sum::<u64>());
    }

    #[test]
    fn row_bands_cover_all_rows_without_gaps_or_overlap() {
        let rows = 128;
        let row_bytes = 64;
        let mut buf = vec![0u8; rows * row_bytes];
        for_each_row_band_mut(&mut buf, row_bytes, 8, |start_row, band| {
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
    fn try_for_each_chunk_returns_exact_first_error_in_ascending_order() {
        // Chunk containing index 3 fails slowly; later chunks fail immediately.
        let err = try_for_each_chunk(1024, 64, |range| {
            if range.contains(&3) {
                #[cfg(not(target_arch = "wasm32"))]
                std::thread::sleep(std::time::Duration::from_millis(15));
                return Err(3usize);
            }
            if range.start > 3 {
                return Err(range.start);
            }
            Ok(())
        })
        .unwrap_err();
        assert_eq!(err, 3);
    }

    #[test]
    fn nested_reentrant_calls_run_inline_without_deadlock() {
        let count = AtomicUsize::new(0);
        for_each_chunk(128, 16, |outer| {
            let nested = map_chunks(outer.len(), 2, |inner| {
                count.fetch_add(inner.len(), Ordering::Relaxed);
                inner.len()
            });
            assert_eq!(nested.into_iter().sum::<usize>(), outer.len());
        });
        assert_eq!(count.load(Ordering::Relaxed), 128);
    }

    #[test]
    fn try_map_indexed_preserves_exact_order_and_first_error() {
        let values = try_map_indexed(64, 4, |i| Ok::<usize, usize>(i * 3 + 1)).unwrap();
        let expected: Vec<usize> = (0..64).map(|i| i * 3 + 1).collect();
        assert_eq!(values, expected);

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

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn panic_propagates_after_joining_all_workers_and_pool_recovers() {
        let sibling_started = AtomicBool::new(false);
        let sibling_finished = AtomicBool::new(false);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            for_each_chunk(8, 1, |range| {
                if range.start == 0 {
                    // Wait briefly for a sibling worker to begin chunk 1 before panicking so
                    // chunk 0 does not abort the pool before chunk 1 is ever claimed on
                    // busy 2-core CI runners.
                    if worker_count() > 1 {
                        for _ in 0..200 {
                            if sibling_started.load(Ordering::SeqCst) {
                                break;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                    }
                    panic!("deliberate pool test panic");
                }
                if range.start == 1 {
                    sibling_started.store(true, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    sibling_finished.store(true, Ordering::SeqCst);
                }
            });
        }));
        assert!(result.is_err());
        if sibling_started.load(Ordering::SeqCst) {
            assert!(
                sibling_finished.load(Ordering::SeqCst),
                "sibling worker must finish before panic unwinds"
            );
        }

        // Pool must remain completely healthy after a caught panic.
        let mut buf = vec![0u32; 512];
        for_each_chunk_mut(&mut buf, 32, |offset, chunk| {
            for (i, slot) in chunk.iter_mut().enumerate() {
                *slot = (offset + i) as u32;
            }
        });
        assert_eq!(buf, (0..512u32).collect::<Vec<_>>());
    }
}
