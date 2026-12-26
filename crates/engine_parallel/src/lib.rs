//! Zero-dependency persistent scoped worker pool for deterministic data-parallel passes.
//!
//! This foundation crate is the single audited concurrency primitive shared across all
//! engine crates (re-exported by `engine_model::parallel` and `engine_assets::parallel`),
//! ensuring native processes spawn at most one persistent worker pool.
//!
//! Guarantees:
//! - On native targets, lazily spawns `available_parallelism().clamp(1, 32) - 1` persistent
//!   background workers once via [`std::sync::OnceLock`]; the calling thread participates as
//!   a worker and helps drain tiles alongside background workers.
//! - Lock-free dynamic atomic-tile work stealing: each active dispatch publishes a lightweight
//!   job descriptor into a fixed-size cache-line-aligned slot table (zero heap allocations per
//!   dispatch, zero global dispatch mutex). Workers claim tiles dynamically via
//!   `next_tile.fetch_add(1)` so skewed or uneven workloads load-balance automatically across
//!   all idle cores without straggler stalls.
//! - Composable nested parallelism up to [`MAX_NEST_DEPTH`] levels deep: when a worker inside
//!   an outer parallel wave dispatches an inner parallel job, idle pool workers (and waiting
//!   parent owners in the same dispatch tree) steal tiles from the nested job without deadlock.
//! - All outputs are written to index-addressed disjoint slices/slots and reduced in strict
//!   ascending tile order, ensuring bit-exact `1T == NT` determinism regardless of tile
//!   execution order.
//! - Fallible dispatches short-circuit unclaimed tiles after an error while still guaranteeing
//!   the exact first error in ascending index order.
//! - Panics from any worker (including inside nested dispatches) are caught, all participating
//!   workers finish joining before references expire, the pool remains healthy, and the first
//!   panic is resumed on the calling thread.
//! - On `wasm32`, every helper compiles to a direct inline sequential call with zero thread
//!   code.

use std::ops::Range;

/// Maximum number of threads participating in a single pool dispatch (including the caller).
pub const MAX_WORKERS: usize = 32;

/// Maximum composable nesting depth for parallel dispatches before falling back inline.
pub const MAX_NEST_DEPTH: usize = 8;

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

    /// Create an isolated worker pool with an explicit worker count (clamped to
    /// `1..=MAX_WORKERS`) for deterministic `1T == NT` tests.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn with_workers(workers: usize) -> Self {
        Self {
            inner: native::NativePool::with_workers(workers),
        }
    }

    /// Total number of workers in the pool, including the calling thread.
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
    /// on `wasm32`, when `worker_count() == 1`, or beyond [`MAX_NEST_DEPTH`].
    #[inline]
    pub fn for_each_chunk<F>(&self, len: usize, min_chunk: usize, f: F)
    where
        F: Fn(Range<usize>) + Sync,
    {
        if len == 0 {
            return;
        }
        let tiles = self.tile_count(len, min_chunk);
        if tiles <= 1 {
            f(0..len);
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.inner.dispatch(tiles, |tile_idx| {
                f(chunk_range(len, tiles, tile_idx));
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
        let tiles = self.tile_count(len, min_chunk);
        if tiles <= 1 {
            f(0, slice);
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let base = native::SendMutPtr::new(slice.as_mut_ptr());
            self.inner.dispatch(tiles, |tile_idx| {
                let range = chunk_range(len, tiles, tile_idx);
                // SAFETY: `chunk_range` partitions `0..len` into pairwise-disjoint ranges,
                // `NativePool::dispatch` executes each `tile_idx` in `0..tiles` at most once,
                // `slice` is exclusively borrowed for the duration of `dispatch`, all workers
                // join before `dispatch` returns, and `T: Send` permits mutable access across
                // threads.
                let chunk = unsafe {
                    std::slice::from_raw_parts_mut(
                        base.as_ptr().add(range.start),
                        range.end - range.start,
                    )
                };
                f(range.start, chunk);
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
        let tiles = self.tile_count(len, min_chunk);
        if tiles <= 1 {
            return f(0..len);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let first_err = native::FirstError::<E>::new();
            self.inner.dispatch(tiles, |tile_idx| {
                if first_err.should_skip(tile_idx) {
                    return;
                }
                if let Err(err) = f(chunk_range(len, tiles, tile_idx)) {
                    first_err.record(tile_idx, err);
                }
            });
            first_err.into_result()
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
        let tiles = self.tile_count(len, min_chunk);
        if tiles <= 1 {
            return vec![f(0..len)];
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let outputs = native::TileOutputVec::<T>::new(tiles);
            self.inner.dispatch(tiles, |tile_idx| {
                let value = f(chunk_range(len, tiles, tile_idx));
                // SAFETY: `NativePool::dispatch` executes each `tile_idx` in `0..tiles`
                // at most once, granting exclusive write access to slot `tile_idx`.
                unsafe {
                    outputs.write(tile_idx, value);
                }
            });
            outputs.into_vec()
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
        let tiles = self.tile_count(len, min_chunk);
        if tiles <= 1 {
            return f(0, slice);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let base = native::SendMutPtr::new(slice.as_mut_ptr());
            let first_err = native::FirstError::<E>::new();
            self.inner.dispatch(tiles, |tile_idx| {
                if first_err.should_skip(tile_idx) {
                    return;
                }
                let range = chunk_range(len, tiles, tile_idx);
                // SAFETY: `chunk_range` partitions `0..len` into pairwise-disjoint ranges,
                // `NativePool::dispatch` executes each `tile_idx` in `0..tiles` at most once,
                // `slice` is exclusively borrowed for the duration of `dispatch`, all workers
                // join before `dispatch` returns, and `T: Send` permits mutable access across
                // threads.
                let chunk = unsafe {
                    std::slice::from_raw_parts_mut(
                        base.as_ptr().add(range.start),
                        range.end - range.start,
                    )
                };
                if let Err(err) = f(range.start, chunk) {
                    first_err.record(tile_idx, err);
                }
            });
            first_err.into_result()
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
        let tiles = self.tile_count(len, min_chunk);
        if tiles <= 1 {
            return Ok(vec![f(0..len)?]);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let outputs = native::TileOutputVec::<T>::new(tiles);
            let first_err = native::FirstError::<E>::new();
            self.inner.dispatch(tiles, |tile_idx| {
                if first_err.should_skip(tile_idx) {
                    return;
                }
                match f(chunk_range(len, tiles, tile_idx)) {
                    Ok(value) => {
                        // SAFETY: `NativePool::dispatch` executes each `tile_idx` in `0..tiles`
                        // at most once, granting exclusive write access to slot `tile_idx`.
                        unsafe {
                            outputs.write(tile_idx, value);
                        }
                    }
                    Err(err) => {
                        first_err.record(tile_idx, err);
                    }
                }
            });
            first_err.into_result()?;
            Ok(outputs.into_vec())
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
        let tiles = self.tile_count(total_rows, min_rows);
        if tiles <= 1 {
            f(0, slice);
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let base = native::SendMutPtr::new(slice.as_mut_ptr());
            self.inner.dispatch(tiles, |tile_idx| {
                let row_range = chunk_range(total_rows, tiles, tile_idx);
                let elem_start = row_range.start * row_stride;
                let elem_len = (row_range.end - row_range.start) * row_stride;
                // SAFETY: `chunk_range` partitions `0..total_rows` into pairwise-disjoint row
                // ranges, `total_rows * row_stride <= slice.len()`, each `tile_idx` runs at
                // most once, all workers join before `dispatch` returns, and `T: Send`.
                let band = unsafe {
                    std::slice::from_raw_parts_mut(base.as_ptr().add(elem_start), elem_len)
                };
                f(row_range.start, band);
            });
        }
        #[cfg(target_arch = "wasm32")]
        {
            f(0, slice);
        }
    }

    #[inline]
    fn tile_count(&self, len: usize, min_chunk: usize) -> usize {
        let workers = self.worker_count();
        if workers <= 1 {
            return 1;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if !native::can_dispatch_nested() {
            return 1;
        }
        let min_chunk = min_chunk.max(1);
        let max_tiles = len / min_chunk;
        if max_tiles <= 1 {
            return 1;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let target = workers
                .saturating_mul(native::TILES_PER_WORKER)
                .min(native::MAX_TILES);
            max_tiles.min(target).max(1)
        }
        #[cfg(target_arch = "wasm32")]
        {
            1
        }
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
    use super::{MAX_NEST_DEPTH, MAX_WORKERS};
    use std::any::Any;
    use std::cell::{Cell, UnsafeCell};
    use std::mem::{ManuallyDrop, MaybeUninit};
    use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
    use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    /// Target tile oversubscription factor per worker for dynamic load balancing.
    pub(super) const TILES_PER_WORKER: usize = 4;
    /// Hard upper bound on tiles per dispatch (fits cleanly in two `u64` init-mask words).
    pub(super) const MAX_TILES: usize = MAX_WORKERS * TILES_PER_WORKER;
    /// Maximum concurrently active jobs across all nesting levels and callers.
    const MAX_ACTIVE_JOBS: usize = 64;

    const _: () = assert!(MAX_TILES.is_multiple_of(64));
    const _: () = assert!(MAX_ACTIVE_JOBS == 64);

    /// Bounded spin count before parking on a `Condvar`.
    const SPIN_ITERATIONS: u32 = 1024;
    /// Owner fallback wait timeout when checking for newly spawned descendant jobs.
    const OWNER_WAIT_POLL_US: u64 = 200;

    /// Bit 0: slot is owned by a dispatcher (cannot be acquired by another dispatcher).
    const SLOT_OCCUPIED: u64 = 1 << 0;
    /// Bit 1: job payload is published and helper workers may acquire a reader reference.
    const SLOT_CLAIMABLE: u64 = 1 << 1;
    /// Bits 2..63: count of helper workers currently referencing this slot's payload.
    const READER_SHIFT: u32 = 2;
    const READER_ONE: u64 = 1 << READER_SHIFT;

    #[derive(Clone, Copy)]
    struct ThreadContext {
        root_id: u64,
        depth: u8,
        slot_hint: usize,
    }

    impl ThreadContext {
        const EMPTY: Self = Self {
            root_id: 0,
            depth: 0,
            slot_hint: 0,
        };
    }

    thread_local! {
        static THREAD_CTX: Cell<ThreadContext> = const { Cell::new(ThreadContext::EMPTY) };
    }

    #[inline]
    pub(super) fn can_dispatch_nested() -> bool {
        THREAD_CTX.with(|ctx| (ctx.get().depth as usize) < MAX_NEST_DEPTH)
    }

    struct ContextGuard {
        prev_root: u64,
        prev_depth: u8,
    }

    impl ContextGuard {
        #[inline]
        fn enter(root_id: u64, depth: u8) -> Self {
            THREAD_CTX.with(|cell| {
                let mut cur = cell.get();
                let guard = Self {
                    prev_root: cur.root_id,
                    prev_depth: cur.depth,
                };
                cur.root_id = root_id;
                cur.depth = depth;
                cell.set(cur);
                guard
            })
        }
    }

    impl Drop for ContextGuard {
        #[inline]
        fn drop(&mut self) {
            THREAD_CTX.with(|cell| {
                let mut cur = cell.get();
                cur.root_id = self.prev_root;
                cur.depth = self.prev_depth;
                cell.set(cur);
            });
        }
    }

    /// Raw mutable slice base pointer wrapper for scoped disjoint-tile dispatches.
    pub(super) struct SendMutPtr<T>(*mut T);

    // SAFETY: Used strictly inside scoped `dispatch` calls where `T: Send`, each tile
    // index claims a pairwise-disjoint subrange, and all workers join before the borrow ends.
    unsafe impl<T: Send> Send for SendMutPtr<T> {}
    // SAFETY: Same disjoint-tile invariant as `Send`.
    unsafe impl<T: Send> Sync for SendMutPtr<T> {}

    impl<T> SendMutPtr<T> {
        #[inline]
        pub(super) fn new(ptr: *mut T) -> Self {
            Self(ptr)
        }

        #[inline]
        pub(super) fn as_ptr(&self) -> *mut T {
            self.0
        }
    }

    /// Lock-free-on-happy-path collector for the exact earliest tile error in ascending order.
    pub(super) struct FirstError<E> {
        earliest_tile: AtomicUsize,
        slot: Mutex<Option<(usize, E)>>,
    }

    impl<E> FirstError<E> {
        #[inline]
        pub(super) fn new() -> Self {
            Self {
                earliest_tile: AtomicUsize::new(usize::MAX),
                slot: Mutex::new(None),
            }
        }

        /// Returns `true` if a strictly earlier (or equal) tile has already recorded an error,
        /// allowing later tiles to short-circuit immediately.
        #[inline]
        pub(super) fn should_skip(&self, tile_idx: usize) -> bool {
            tile_idx >= self.earliest_tile.load(Ordering::Acquire)
        }

        #[inline]
        pub(super) fn record(&self, tile_idx: usize, err: E) {
            let prev = self.earliest_tile.fetch_min(tile_idx, Ordering::AcqRel);
            if tile_idx < prev {
                let mut guard = self.slot.lock().unwrap_or_else(|p| p.into_inner());
                if guard.as_ref().is_none_or(|(best, _)| tile_idx < *best) {
                    *guard = Some((tile_idx, err));
                }
            }
        }

        #[inline]
        pub(super) fn into_result(self) -> Result<(), E> {
            match self.slot.into_inner().unwrap_or_else(|p| p.into_inner()) {
                Some((_, err)) => Err(err),
                None => Ok(()),
            }
        }
    }

    /// Single-allocation indexed tile output buffer with panic/error-safe partial drops.
    pub(super) struct TileOutputVec<T> {
        buf: Vec<UnsafeCell<MaybeUninit<T>>>,
        init_mask: [AtomicU64; MAX_TILES / 64],
    }

    // SAFETY: Each `tile_idx` in `0..buf.len()` is written at most once by the unique worker
    // that claimed `tile_idx`. Reads and drops occur only after `dispatch` joins all workers,
    // and `T: Send` permits moving initialized values across threads.
    unsafe impl<T: Send> Sync for TileOutputVec<T> {}

    impl<T> TileOutputVec<T> {
        #[inline]
        pub(super) fn new(len: usize) -> Self {
            debug_assert!(len <= MAX_TILES);
            let mut buf: Vec<UnsafeCell<MaybeUninit<T>>> = Vec::with_capacity(len);
            // SAFETY: `UnsafeCell<MaybeUninit<T>>` requires no initialization; `len <= capacity`.
            unsafe {
                buf.set_len(len);
            }
            Self {
                buf,
                init_mask: std::array::from_fn(|_| AtomicU64::new(0)),
            }
        }

        /// Write `value` into tile slot `idx`.
        ///
        /// # Safety
        /// Caller must have unique access to `idx` (`idx < self.buf.len()`) and must not have
        /// written `idx` previously.
        #[inline]
        pub(super) unsafe fn write(&self, idx: usize, value: T) {
            debug_assert!(idx < self.buf.len());
            // SAFETY: Caller guarantees exclusive write access to `idx`; `UnsafeCell::get()`
            // yields a valid mutable pointer into `self.buf[idx]`.
            unsafe {
                (*self.buf[idx].get()).write(value);
            }
            self.init_mask[idx / 64].fetch_or(1u64 << (idx % 64), Ordering::Release);
        }

        /// Convert the fully initialized tile buffer into `Vec<T>` with zero extra allocation.
        #[inline]
        pub(super) fn into_vec(self) -> Vec<T> {
            let len = self.buf.len();
            for idx in 0..len {
                let initialized =
                    (self.init_mask[idx / 64].load(Ordering::Acquire) & (1u64 << (idx % 64))) != 0;
                assert!(initialized, "parallel tile {idx} was not populated");
            }
            let mut this = ManuallyDrop::new(self);
            let cap = this.buf.capacity();
            let ptr = this.buf.as_mut_ptr().cast::<T>();
            // SAFETY:
            // - Both `UnsafeCell<T>` and `MaybeUninit<T>` are `#[repr(transparent)]`, so
            //   `UnsafeCell<MaybeUninit<T>>` has the exact same layout as `T`.
            // - Every element `0..len` was verified initialized above and all workers joined.
            // - `this` is `ManuallyDrop`, transferring ownership of the backing allocation
            //   exclusively to the returned `Vec<T>`.
            unsafe { Vec::from_raw_parts(ptr, len, cap) }
        }
    }

    impl<T> Drop for TileOutputVec<T> {
        fn drop(&mut self) {
            for (idx, cell) in self.buf.iter_mut().enumerate() {
                let initialized =
                    (self.init_mask[idx / 64].load(Ordering::Acquire) & (1u64 << (idx % 64))) != 0;
                if initialized {
                    // SAFETY: `idx` was initialized exactly once and `Drop` has `&mut self`.
                    unsafe {
                        cell.get_mut().assume_init_drop();
                    }
                }
            }
        }
    }

    #[repr(align(64))]
    struct CachePadded<T>(T);

    #[derive(Clone, Copy)]
    struct JobPayload {
        invoke: unsafe fn(*const (), usize),
        data: *const (),
    }

    #[repr(align(64))]
    struct JobSlot {
        state: AtomicU64,
        next_tile: AtomicUsize,
        total_tiles: AtomicUsize,
        completed_tiles: AtomicUsize,
        root_id: AtomicU64,
        depth: AtomicU8,
        panicked: AtomicBool,
        done_waiting: AtomicBool,
        payload: UnsafeCell<Option<JobPayload>>,
        done_lock: Mutex<()>,
        done_cv: Condvar,
        panic_slot: Mutex<Option<Box<dyn Any + Send>>>,
    }

    // SAFETY: `payload` is written exclusively by the slot owner before publishing
    // `SLOT_CLAIMABLE` (Release), read only by helper workers holding `READER_ONE` (Acquire),
    // and cleared only after `SLOT_CLAIMABLE` is cleared and all readers have exited
    // (`READERS == 0`, Acquire).
    unsafe impl Send for JobSlot {}
    // SAFETY: Same synchronization invariant as `Send`.
    unsafe impl Sync for JobSlot {}

    impl JobSlot {
        fn new() -> Self {
            Self {
                state: AtomicU64::new(0),
                next_tile: AtomicUsize::new(0),
                total_tiles: AtomicUsize::new(0),
                completed_tiles: AtomicUsize::new(0),
                root_id: AtomicU64::new(0),
                depth: AtomicU8::new(0),
                panicked: AtomicBool::new(false),
                done_waiting: AtomicBool::new(false),
                payload: UnsafeCell::new(None),
                done_lock: Mutex::new(()),
                done_cv: Condvar::new(),
                panic_slot: Mutex::new(None),
            }
        }

        #[inline]
        fn record_panic(&self, payload: Box<dyn Any + Send>) {
            let mut slot = self.panic_slot.lock().unwrap_or_else(|p| p.into_inner());
            if slot.is_none() {
                *slot = Some(payload);
            }
            self.panicked.store(true, Ordering::Release);
        }

        #[inline]
        fn is_claimable(&self) -> bool {
            let s = self.state.load(Ordering::Relaxed);
            if (s & SLOT_CLAIMABLE) == 0 {
                return false;
            }
            if self.panicked.load(Ordering::Relaxed) {
                return false;
            }
            self.next_tile.load(Ordering::Relaxed) < self.total_tiles.load(Ordering::Relaxed)
        }
    }

    struct SlotReaderGuard<'a> {
        slot: &'a JobSlot,
    }

    impl Drop for SlotReaderGuard<'_> {
        #[inline]
        fn drop(&mut self) {
            let prev = self.slot.state.fetch_sub(READER_ONE, Ordering::SeqCst);
            let remaining_readers = (prev >> READER_SHIFT).saturating_sub(1);
            if remaining_readers == 0
                && (prev & SLOT_CLAIMABLE) == 0
                && self.slot.done_waiting.load(Ordering::SeqCst)
            {
                let _guard = self
                    .slot
                    .done_lock
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                self.slot.done_cv.notify_one();
            }
        }
    }

    struct PoolShared {
        active_mask: CachePadded<AtomicU64>,
        parked_workers: CachePadded<AtomicUsize>,
        next_root_id: CachePadded<AtomicU64>,
        slot_cursor: CachePadded<AtomicUsize>,
        park_lock: Mutex<()>,
        park_cv: Condvar,
        #[cfg(test)]
        shutdown: AtomicBool,
        slots: [JobSlot; MAX_ACTIVE_JOBS],
    }

    impl PoolShared {
        fn new() -> Self {
            Self {
                active_mask: CachePadded(AtomicU64::new(0)),
                parked_workers: CachePadded(AtomicUsize::new(0)),
                next_root_id: CachePadded(AtomicU64::new(1)),
                slot_cursor: CachePadded(AtomicUsize::new(0)),
                park_lock: Mutex::new(()),
                park_cv: Condvar::new(),
                #[cfg(test)]
                shutdown: AtomicBool::new(false),
                slots: std::array::from_fn(|_| JobSlot::new()),
            }
        }

        #[inline]
        fn is_shutdown(&self) -> bool {
            #[cfg(test)]
            {
                self.shutdown.load(Ordering::SeqCst)
            }
            #[cfg(not(test))]
            {
                false
            }
        }

        #[inline]
        fn allocate_root_id(&self) -> u64 {
            loop {
                let id = self.next_root_id.0.fetch_add(1, Ordering::Relaxed);
                if id != 0 {
                    return id;
                }
            }
        }

        #[inline]
        fn acquire_slot(&self) -> Option<usize> {
            let start = THREAD_CTX.with(|cell| {
                let cur = cell.get();
                if cur.slot_hint == 0 {
                    let h = self.slot_cursor.0.fetch_add(1, Ordering::Relaxed) % MAX_ACTIVE_JOBS;
                    let mut next = cur;
                    next.slot_hint = h.wrapping_add(1);
                    cell.set(next);
                    h
                } else {
                    let h = cur.slot_hint % MAX_ACTIVE_JOBS;
                    let mut next = cur;
                    next.slot_hint = h.wrapping_add(1);
                    cell.set(next);
                    h
                }
            });
            for offset in 0..MAX_ACTIVE_JOBS {
                let idx = (start + offset) % MAX_ACTIVE_JOBS;
                if self.slots[idx]
                    .state
                    .compare_exchange(0, SLOT_OCCUPIED, Ordering::Acquire, Ordering::Relaxed)
                    .is_ok()
                {
                    return Some(idx);
                }
            }
            None
        }

        #[inline]
        fn wake_workers(&self, needed_helpers: usize) {
            if needed_helpers == 0 {
                return;
            }
            let parked = self.parked_workers.0.load(Ordering::SeqCst);
            if parked == 0 {
                return;
            }
            let to_wake = needed_helpers.min(parked);
            let _guard = self.park_lock.lock().unwrap_or_else(|p| p.into_inner());
            if to_wake >= parked {
                self.park_cv.notify_all();
            } else {
                for _ in 0..to_wake {
                    self.park_cv.notify_one();
                }
            }
        }

        #[inline]
        fn has_claimable_work(&self) -> bool {
            let mut mask = self.active_mask.0.load(Ordering::SeqCst);
            while mask != 0 {
                let idx = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                if self.slots[idx].is_claimable() {
                    return true;
                }
            }
            false
        }

        /// Pick the deepest claimable job slot for an idle background worker.
        #[inline]
        fn pick_worker_slot(&self, worker_id: usize) -> Option<usize> {
            let mask = self.active_mask.0.load(Ordering::Acquire);
            if mask == 0 {
                return None;
            }
            if mask.is_power_of_two() {
                let idx = mask.trailing_zeros() as usize;
                return self.slots[idx].is_claimable().then_some(idx);
            }
            let mut best_idx = None;
            let mut best_depth = 0u8;
            let rot = (worker_id as u32) & 63;
            let mut rotated = mask.rotate_right(rot);
            while rotated != 0 {
                let tz = rotated.trailing_zeros();
                rotated &= rotated - 1;
                let idx = ((tz + rot) & 63) as usize;
                let slot = &self.slots[idx];
                if slot.is_claimable() {
                    let d = slot.depth.load(Ordering::Relaxed);
                    if best_idx.is_none() || d > best_depth {
                        best_idx = Some(idx);
                        best_depth = d;
                    }
                }
            }
            best_idx
        }

        /// Pick a strictly deeper claimable descendant job in the same dispatch tree.
        #[inline]
        fn pick_descendant_slot(&self, root_id: u64, min_depth_exclusive: u8) -> Option<usize> {
            let mut mask = self.active_mask.0.load(Ordering::Acquire);
            let mut best_idx = None;
            let mut best_depth = min_depth_exclusive;
            while mask != 0 {
                let idx = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                let slot = &self.slots[idx];
                if slot.is_claimable() && slot.root_id.load(Ordering::Relaxed) == root_id {
                    let d = slot.depth.load(Ordering::Relaxed);
                    if d > best_depth {
                        best_idx = Some(idx);
                        best_depth = d;
                    }
                }
            }
            best_idx
        }

        /// Try to acquire a reader reference on `slot_idx` and execute one or more tiles.
        ///
        /// If `filter` is `Some((root_id, min_depth_exclusive))`, verifies the acquired job
        /// belongs to that exact dispatch tree and is strictly deeper before running a single
        /// tile (preventing any cross-caller deadlock or upward stealing).
        fn help_slot(&self, slot_idx: usize, filter: Option<(u64, u8)>) -> bool {
            let slot = &self.slots[slot_idx];
            let mut s = slot.state.load(Ordering::Relaxed);
            loop {
                if (s & SLOT_CLAIMABLE) == 0 {
                    return false;
                }
                match slot.state.compare_exchange_weak(
                    s,
                    s + READER_ONE,
                    Ordering::Acquire,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => break,
                    Err(actual) => s = actual,
                }
            }
            let _reader_guard = SlotReaderGuard { slot };

            let job_root = slot.root_id.load(Ordering::Relaxed);
            let job_depth = slot.depth.load(Ordering::Relaxed);
            if let Some((req_root, min_depth_exclusive)) = filter
                && (job_root != req_root || job_depth <= min_depth_exclusive)
            {
                return false;
            }

            let total_tiles = slot.total_tiles.load(Ordering::Relaxed);
            // SAFETY: `READER_ONE` was acquired with `Ordering::Acquire` while `SLOT_CLAIMABLE`
            // was set, synchronizing-with the owner's `Release` store after writing `payload`.
            let Some(payload) = (unsafe { *slot.payload.get() }) else {
                return false;
            };

            let _ctx_guard = ContextGuard::enter(job_root, job_depth);
            let mut did_work = false;
            let single_tile_only = filter.is_some();

            loop {
                if slot.panicked.load(Ordering::Acquire) {
                    break;
                }
                let tile_idx = slot.next_tile.fetch_add(1, Ordering::Relaxed);
                if tile_idx >= total_tiles {
                    break;
                }
                did_work = true;
                // SAFETY: `payload.data` remains valid on the owner's stack until `READERS == 0`,
                // which cannot happen while `_reader_guard` is live.
                let res = catch_unwind(AssertUnwindSafe(|| unsafe {
                    (payload.invoke)(payload.data, tile_idx)
                }));
                if let Err(panic_payload) = res {
                    slot.record_panic(panic_payload);
                    slot.completed_tiles.fetch_add(1, Ordering::Release);
                    break;
                }
                slot.completed_tiles.fetch_add(1, Ordering::Release);

                if single_tile_only || tile_idx + 1 >= total_tiles {
                    break;
                }
                // If another job is active (for example, a newly spawned nested job), yield back
                // to the outer loop so workers can pivot to deeper jobs between tiles.
                let other_mask = self.active_mask.0.load(Ordering::Relaxed) & !(1u64 << slot_idx);
                if other_mask != 0 {
                    break;
                }
            }

            did_work
        }
    }

    pub(super) struct NativePool {
        shared: Arc<PoolShared>,
        bg_workers: usize,
        #[cfg(test)]
        handles: Vec<std::thread::JoinHandle<()>>,
    }

    impl NativePool {
        pub(super) fn new() -> Self {
            let desired = std::thread::available_parallelism()
                .map(std::num::NonZeroUsize::get)
                .unwrap_or(1);
            Self::with_workers(desired)
        }

        pub(super) fn with_workers(desired: usize) -> Self {
            let desired = desired.clamp(1, MAX_WORKERS);
            let bg_target = desired.saturating_sub(1);
            let shared = Arc::new(PoolShared::new());
            let mut bg_workers = 0usize;
            #[cfg(test)]
            let mut handles = Vec::with_capacity(bg_target);

            for worker_id in 1..=bg_target {
                let worker_shared = Arc::clone(&shared);
                match std::thread::Builder::new()
                    .name(format!("engine-worker-{worker_id}"))
                    .spawn(move || worker_loop(worker_id, worker_shared))
                {
                    Ok(_handle) => {
                        bg_workers += 1;
                        #[cfg(test)]
                        handles.push(_handle);
                    }
                    Err(_) => break,
                }
            }

            Self {
                shared,
                bg_workers,
                #[cfg(test)]
                handles,
            }
        }

        #[inline]
        pub(super) fn worker_count(&self) -> usize {
            self.bg_workers + 1
        }

        pub(super) fn dispatch<F>(&self, total_tiles: usize, f: F)
        where
            F: Fn(usize) + Sync,
        {
            debug_assert!((2..=MAX_TILES).contains(&total_tiles));

            let (root_id, job_depth) = THREAD_CTX.with(|cell| {
                let cur = cell.get();
                if cur.depth == 0 {
                    (self.shared.allocate_root_id(), 1u8)
                } else {
                    (cur.root_id, cur.depth.saturating_add(1))
                }
            });

            if (job_depth as usize) > MAX_NEST_DEPTH {
                for tile_idx in 0..total_tiles {
                    f(tile_idx);
                }
                return;
            }

            let Some(slot_idx) = self.shared.acquire_slot() else {
                // All `MAX_ACTIVE_JOBS` slots are saturated; run inline with zero deadlock.
                for tile_idx in 0..total_tiles {
                    f(tile_idx);
                }
                return;
            };

            unsafe fn invoke_fn<F: Fn(usize) + Sync>(data: *const (), tile_idx: usize) {
                // SAFETY: `data` points to `f` on the dispatcher stack, valid until
                // `SLOT_CLAIMABLE` is cleared and all reader workers decrement `READERS` to 0.
                let closure = unsafe { &*data.cast::<F>() };
                closure(tile_idx);
            }

            let slot = &self.shared.slots[slot_idx];
            let raw_payload = JobPayload {
                invoke: invoke_fn::<F>,
                data: std::ptr::from_ref(&f).cast::<()>(),
            };

            // SAFETY: We exclusively own `slot_idx` (`state == SLOT_OCCUPIED`, `READERS == 0`).
            unsafe {
                *slot.payload.get() = Some(raw_payload);
            }
            slot.next_tile.store(0, Ordering::Relaxed);
            slot.total_tiles.store(total_tiles, Ordering::Relaxed);
            slot.completed_tiles.store(0, Ordering::Relaxed);
            slot.root_id.store(root_id, Ordering::Relaxed);
            slot.depth.store(job_depth, Ordering::Relaxed);
            slot.panicked.store(false, Ordering::Relaxed);
            slot.done_waiting.store(false, Ordering::Relaxed);

            // Publish job payload to helper workers and set bit in `active_mask`.
            slot.state
                .store(SLOT_OCCUPIED | SLOT_CLAIMABLE, Ordering::Release);
            let slot_bit = 1u64 << slot_idx;
            self.shared
                .active_mask
                .0
                .fetch_or(slot_bit, Ordering::SeqCst);

            // Wake only as many parked workers as there are remaining tiles.
            self.shared
                .wake_workers((total_tiles - 1).min(self.bg_workers));

            // Calling thread enters this job's context and helps drain tiles dynamically.
            let mut local_panic: Option<Box<dyn Any + Send>> = None;
            {
                let _ctx_guard = ContextGuard::enter(root_id, job_depth);
                loop {
                    if slot.panicked.load(Ordering::Acquire) {
                        break;
                    }
                    let tile_idx = slot.next_tile.fetch_add(1, Ordering::Relaxed);
                    if tile_idx >= total_tiles {
                        break;
                    }
                    if let Err(payload) = catch_unwind(AssertUnwindSafe(|| f(tile_idx))) {
                        if local_panic.is_none() {
                            local_panic = Some(payload);
                        }
                        slot.panicked.store(true, Ordering::Release);
                        slot.completed_tiles.fetch_add(1, Ordering::Release);
                        break;
                    }
                    slot.completed_tiles.fetch_add(1, Ordering::Release);
                }

                // Close slot to new helpers BEFORE waiting for in-flight readers to exit.
                slot.state.fetch_and(!SLOT_CLAIMABLE, Ordering::AcqRel);
                self.shared
                    .active_mask
                    .0
                    .fetch_and(!slot_bit, Ordering::Release);

                // Wait for every helper currently referencing `slot` to finish, cooperatively
                // helping strictly deeper descendant jobs in the same dispatch tree while waiting.
                wait_for_slot_readers(&self.shared, slot, root_id, job_depth);
            }

            // SAFETY: `SLOT_CLAIMABLE == 0` and `READERS == 0` (Acquire), so no worker
            // references `slot` anymore.
            unsafe {
                *slot.payload.get() = None;
            }
            let had_panic = slot.panicked.load(Ordering::Relaxed);
            debug_assert!(
                had_panic || slot.completed_tiles.load(Ordering::Acquire) == total_tiles,
                "every tile must complete when no panic occurred"
            );
            let worker_panic = if had_panic {
                slot.panic_slot
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .take()
            } else {
                None
            };

            // Release slot back to FREE (`0`).
            slot.state.store(0, Ordering::Release);

            if let Some(payload) = local_panic.or(worker_panic) {
                resume_unwind(payload);
            }
        }
    }

    #[cfg(test)]
    impl Drop for NativePool {
        fn drop(&mut self) {
            self.shared.shutdown.store(true, Ordering::SeqCst);
            {
                let _guard = self
                    .shared
                    .park_lock
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                self.shared.park_cv.notify_all();
            }
            for handle in self.handles.drain(..) {
                let _ = handle.join();
            }
        }
    }

    #[inline]
    fn wait_for_slot_readers(shared: &PoolShared, slot: &JobSlot, root_id: u64, job_depth: u8) {
        if (slot.state.load(Ordering::Acquire) >> READER_SHIFT) == 0 {
            return;
        }
        let mut spins = 0u32;
        loop {
            if (slot.state.load(Ordering::Acquire) >> READER_SHIFT) == 0 {
                return;
            }
            if let Some(desc_idx) = shared.pick_descendant_slot(root_id, job_depth)
                && shared.help_slot(desc_idx, Some((root_id, job_depth)))
            {
                spins = 0;
                continue;
            }
            if spins < SPIN_ITERATIONS {
                std::hint::spin_loop();
                spins += 1;
                continue;
            }

            // Park briefly on the slot's completion condvar so we do not burn CPU while a
            // helper finishes long work, while still waking promptly for descendant jobs.
            slot.done_waiting.store(true, Ordering::SeqCst);
            let guard = slot.done_lock.lock().unwrap_or_else(|p| p.into_inner());
            if (slot.state.load(Ordering::SeqCst) >> READER_SHIFT) > 0
                && shared.pick_descendant_slot(root_id, job_depth).is_none()
            {
                let _ = slot
                    .done_cv
                    .wait_timeout(guard, Duration::from_micros(OWNER_WAIT_POLL_US))
                    .unwrap_or_else(|p| p.into_inner());
            } else {
                drop(guard);
            }
            slot.done_waiting.store(false, Ordering::SeqCst);
            spins = 0;
        }
    }

    fn worker_loop(worker_id: usize, shared: Arc<PoolShared>) {
        loop {
            if let Some(slot_idx) = shared.pick_worker_slot(worker_id) {
                let _ = shared.help_slot(slot_idx, None);
                continue;
            }

            let mut found = false;
            for _ in 0..SPIN_ITERATIONS {
                if shared.is_shutdown() {
                    return;
                }
                if shared.active_mask.0.load(Ordering::Relaxed) != 0
                    && let Some(slot_idx) = shared.pick_worker_slot(worker_id)
                {
                    let _ = shared.help_slot(slot_idx, None);
                    found = true;
                    break;
                }
                std::hint::spin_loop();
            }
            if found {
                continue;
            }
            if shared.is_shutdown() {
                return;
            }

            // Dekker barrier: advertise parked state BEFORE re-checking `active_mask`.
            shared.parked_workers.0.fetch_add(1, Ordering::SeqCst);
            if shared.has_claimable_work() || shared.is_shutdown() {
                shared.parked_workers.0.fetch_sub(1, Ordering::SeqCst);
                continue;
            }
            let mut guard = shared.park_lock.lock().unwrap_or_else(|p| p.into_inner());
            while !shared.has_claimable_work() && !shared.is_shutdown() {
                guard = shared
                    .park_cv
                    .wait(guard)
                    .unwrap_or_else(|p| p.into_inner());
            }
            drop(guard);
            shared.parked_workers.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[test]
    fn global_pool_is_process_singleton() {
        let a = ParallelPool::global() as *const ParallelPool;
        let b = ParallelPool::global() as *const ParallelPool;
        assert_eq!(a, b);
        assert_eq!(MAX_WORKERS, 32);
        assert!((1..=MAX_WORKERS).contains(&worker_count()));
    }

    #[test]
    fn chunk_ranges_partition_every_length_contiguously() {
        for len in [1usize, 2, 3, 7, 8, 15, 32, 64, 128, 1000] {
            for chunks in 1..=len.min(MAX_WORKERS * 4) {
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

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn nested_parallelism_fans_out_across_multiple_threads_three_levels_deep() {
        let pool = ParallelPool::with_workers(4);
        assert_eq!(pool.worker_count(), 4);

        let level2_threads = Mutex::new(HashSet::new());
        let level3_threads = Mutex::new(HashSet::new());
        let mut grid = vec![vec![vec![0u64; 32]; 8]; 2];

        // Outer wave (only 2 systems) -> level 2 (8 tasks) -> level 3 (32 elements).
        pool.for_each_chunk_mut(&mut grid, 1, |outer_idx, outer_chunk| {
            for (o_off, mid_grid) in outer_chunk.iter_mut().enumerate() {
                let g_idx = outer_idx + o_off;
                pool.for_each_chunk_mut(mid_grid, 1, |mid_idx, mid_chunk| {
                    level2_threads
                        .lock()
                        .unwrap()
                        .insert(std::thread::current().id());
                    for (m_off, leaf) in mid_chunk.iter_mut().enumerate() {
                        let m_idx = mid_idx + m_off;
                        let mapped = pool.map_chunks(leaf.len(), 2, |range| {
                            level3_threads
                                .lock()
                                .unwrap()
                                .insert(std::thread::current().id());
                            // Brief work so idle workers reliably steal inner tiles.
                            std::thread::sleep(std::time::Duration::from_millis(1));
                            range
                                .map(|i| ((g_idx as u64) << 16) | ((m_idx as u64) << 8) | i as u64)
                                .collect::<Vec<_>>()
                        });
                        let flat: Vec<u64> = mapped.into_iter().flatten().collect();
                        leaf.copy_from_slice(&flat);
                    }
                });
            }
        });

        // Verify multiple threads actually executed level-2 and level-3 nested tiles.
        assert!(
            level2_threads.lock().unwrap().len() >= 2,
            "expected multiple threads in level-2 nested dispatch"
        );
        assert!(
            level3_threads.lock().unwrap().len() >= 2,
            "expected multiple threads in level-3 nested dispatch"
        );

        // Verify exact bit-identical output across all 3 nested dimensions.
        for (g, mid) in grid.iter().enumerate() {
            for (m, leaf) in mid.iter().enumerate() {
                for (i, &val) in leaf.iter().enumerate() {
                    let expected = ((g as u64) << 16) | ((m as u64) << 8) | i as u64;
                    assert_eq!(val, expected);
                }
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn nested_try_for_each_and_short_circuit_return_exact_first_error() {
        let pool = ParallelPool::with_workers(4);
        let skipped_check = AtomicUsize::new(0);

        let err: (usize, usize) = pool
            .try_for_each_chunk(4, 1, |outer| {
                for o in outer {
                    let mut inner_buf = vec![0usize; 64];
                    pool.try_for_each_chunk_mut(&mut inner_buf, 2, |offset, chunk| {
                        for (i, slot) in chunk.iter_mut().enumerate() {
                            let idx = offset + i;
                            if o == 1 && idx == 3 {
                                return Err((o, idx));
                            }
                            if o == 1 && idx >= 32 {
                                std::thread::sleep(std::time::Duration::from_millis(2));
                                skipped_check.fetch_add(1, Ordering::Relaxed);
                            }
                            if o == 2 && idx == 0 {
                                return Err((o, idx));
                            }
                            *slot = idx;
                        }
                        Ok(())
                    })?;
                }
                Ok(())
            })
            .unwrap_err();

        // Outer index 1 error (1, 3) MUST beat outer index 2 error (2, 0).
        assert_eq!(err, (1, 3));

        // Verify `try_map_chunks` short-circuits and drops every already-initialized value on Err.
        let created = AtomicUsize::new(0);
        let dropped = AtomicUsize::new(0);
        struct Guard<'a>(&'a AtomicUsize);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
        let map_err = pool
            .try_map_chunks(64, 2, |range| {
                if range.contains(&6) {
                    return Err(6usize);
                }
                created.fetch_add(1, Ordering::Relaxed);
                Ok(Guard(&dropped))
            })
            .err()
            .expect("expected error from tile containing index 6");
        assert_eq!(map_err, 6);
        assert_eq!(
            created.load(Ordering::Relaxed),
            dropped.load(Ordering::Relaxed),
            "all initialized tile outputs must be dropped on Err"
        );

        // Pool must remain healthy after nested error short-circuiting.
        let mut ok_buf = vec![0u32; 256];
        pool.try_for_each_chunk_mut::<u32, (), _>(&mut ok_buf, 8, |offset, chunk| {
            for (i, slot) in chunk.iter_mut().enumerate() {
                *slot = (offset + i) as u32;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(ok_buf, (0..256u32).collect::<Vec<_>>());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn nested_panic_propagates_cleanly_without_poisoning_pool() {
        let pool = ParallelPool::with_workers(4);
        let created = AtomicUsize::new(0);
        let drops = AtomicUsize::new(0);

        struct DropCounter<'a>(&'a AtomicUsize);
        impl Drop for DropCounter<'_> {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            pool.for_each_chunk(4, 1, |outer| {
                for o in outer {
                    let _ = pool.map_chunks(32, 2, |inner| {
                        if o == 2 && inner.contains(&10) {
                            panic!("nested inner panic");
                        }
                        created.fetch_add(1, Ordering::Relaxed);
                        DropCounter(&drops)
                    });
                }
            });
        }));
        assert!(res.is_err());
        assert_eq!(
            created.load(Ordering::Relaxed),
            drops.load(Ordering::Relaxed),
            "every initialized tile output must be dropped when unwinding a nested panic"
        );

        // Pool must remain completely healthy and leak-free after nested panics.
        let sums = pool.map_chunks(1024, 16, |r| r.sum::<usize>());
        assert_eq!(
            sums.into_iter().sum::<usize>(),
            (0..1024usize).sum::<usize>()
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn skewed_uneven_workload_steals_tiles_dynamically_and_deterministically() {
        let pool = ParallelPool::with_workers(4);
        let mut out = vec![0u64; 64];

        // Tile 0 is artificially heavy while tiles 1..63 are cheap; dynamic stealing lets
        // the other 3 workers finish all cheap tiles instead of stalling behind tile 0.
        pool.for_each_chunk_mut(&mut out, 1, |offset, chunk| {
            for (i, slot) in chunk.iter_mut().enumerate() {
                let idx = offset + i;
                if idx == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                let mut acc = idx as u64 + 1;
                for r in 0..32 {
                    acc = acc.wrapping_mul(6364136223846793005).wrapping_add(r);
                }
                *slot = acc;
            }
        });

        let pool_1t = ParallelPool::with_workers(1);
        let mut expected = vec![0u64; 64];
        pool_1t.for_each_chunk_mut(&mut expected, 1, |offset, chunk| {
            for (i, slot) in chunk.iter_mut().enumerate() {
                let idx = offset + i;
                let mut acc = idx as u64 + 1;
                for r in 0..32 {
                    acc = acc.wrapping_mul(6364136223846793005).wrapping_add(r);
                }
                *slot = acc;
            }
        });
        assert_eq!(out, expected);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn bit_exact_1t_vs_nt_parity_across_all_pool_primitives() {
        let pool_1t = ParallelPool::with_workers(1);
        let pool_8t = ParallelPool::with_workers(8);

        let run_suite = |pool: &ParallelPool| -> (Vec<u32>, Vec<u8>, Vec<u64>, Result<(), usize>) {
            // 1. Nested for_each_chunk_mut with float bits
            let mut floats = vec![0u32; 2048];
            pool.for_each_chunk_mut(&mut floats, 32, |offset, chunk| {
                pool.for_each_chunk_mut(chunk, 4, |inner_off, inner| {
                    for (i, slot) in inner.iter_mut().enumerate() {
                        let x = (offset + inner_off + i) as f32 * 0.125;
                        let v = (x * x + 1.0).sqrt() - x;
                        *slot = v.to_bits();
                    }
                });
            });

            // 2. Row bands
            let rows = 96;
            let stride = 48;
            let mut img = vec![0u8; rows * stride];
            pool.for_each_row_band_mut(&mut img, stride, 4, |start_row, band| {
                let band_rows = band.len() / stride;
                for r in 0..band_rows {
                    let y = start_row + r;
                    for x in 0..stride {
                        band[r * stride + x] = ((y * 131 + x * 17) & 0xFF) as u8;
                    }
                }
            });

            // 3. try_map_chunks preserving exact element sequence
            let mapped = pool
                .try_map_chunks(512, 16, |range| -> Result<Vec<u64>, usize> {
                    Ok(range
                        .map(|i| (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
                        .collect())
                })
                .unwrap()
                .into_iter()
                .flatten()
                .collect();

            // 4. try_for_each_chunk deterministic first error
            let err = pool.try_for_each_chunk(512, 8, |range| {
                for i in range {
                    if i == 113 || i == 257 || i == 400 {
                        return Err(i);
                    }
                }
                Ok(())
            });

            (floats, img, mapped, err)
        };

        assert_eq!(run_suite(&pool_1t), run_suite(&pool_8t));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn deep_nesting_beyond_max_depth_and_concurrent_external_callers_never_deadlock() {
        let pool = std::sync::Arc::new(ParallelPool::with_workers(4));

        // 1. Recursive nesting beyond MAX_NEST_DEPTH (depth 10 > 8) falls back cleanly.
        fn recurse(pool: &ParallelPool, depth: usize) -> usize {
            if depth == 0 {
                return 1;
            }
            pool.map_chunks(2, 1, |r| r.map(|_| recurse(pool, depth - 1)).sum::<usize>())
                .into_iter()
                .sum()
        }
        assert_eq!(
            recurse(&pool, MAX_NEST_DEPTH + 2),
            1usize << (MAX_NEST_DEPTH + 2)
        );

        // 2. Concurrent external threads dispatching into the same pool simultaneously.
        let mut threads = Vec::new();
        for tid in 0..6usize {
            let p = std::sync::Arc::clone(&pool);
            threads.push(std::thread::spawn(move || {
                for iter in 0..20usize {
                    let mut buf = vec![0usize; 128];
                    p.for_each_chunk_mut(&mut buf, 4, |off, chunk| {
                        for (i, slot) in chunk.iter_mut().enumerate() {
                            *slot = tid * 10_000 + iter * 100 + off + i;
                        }
                    });
                    for (i, &v) in buf.iter().enumerate() {
                        assert_eq!(v, tid * 10_000 + iter * 100 + i);
                    }
                }
            }));
        }
        for t in threads {
            t.join().unwrap();
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn max_workers_32_pool_executes_parallel_and_nested_work_cleanly() {
        let pool = ParallelPool::with_workers(MAX_WORKERS);
        assert_eq!(pool.worker_count(), MAX_WORKERS);

        let mut data = vec![0u64; 4096];
        pool.for_each_chunk_mut(&mut data, 16, |off, chunk| {
            pool.for_each_chunk_mut(chunk, 4, |inner_off, inner| {
                for (i, slot) in inner.iter_mut().enumerate() {
                    let idx = (off + inner_off + i) as u64;
                    *slot = idx.wrapping_mul(17).wrapping_add(3);
                }
            });
        });

        for (i, &v) in data.iter().enumerate() {
            assert_eq!(v, (i as u64).wrapping_mul(17).wrapping_add(3));
        }
    }
}
