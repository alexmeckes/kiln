//! Zero-dependency persistent low-latency worker pool for deterministic parallel physics passes.
//!
//! - Calling thread participates as worker 0; `worker_count() - 1` persistent background workers
//!   use a brief bounded spin followed by `Condvar` parking (zero per-dispatch thread spawns
//!   and zero heap allocations per dispatch).
//! - Thread-local reentrancy guard runs nested dispatches inline (zero deadlock risk).
//! - Panics in any worker are caught, waited for all workers to finish borrowing stack frames,
//!   and propagated cleanly on the calling thread.
//! - On `wasm32`, every helper executes inline sequentially with zero threading overhead.

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use std::any::Any;
    use std::cell::{Cell, UnsafeCell};
    use std::hint::spin_loop;
    use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};
    use std::thread;

    const MAX_WORKERS: usize = 8;
    const SPIN_LIMIT: u32 = 256;

    thread_local! {
        static IN_POOL: Cell<bool> = const { Cell::new(false) };
    }

    struct ReentrancyGuard(bool);

    impl ReentrancyGuard {
        fn enter() -> Self {
            let prev = IN_POOL.with(|flag| {
                let was = flag.get();
                flag.set(true);
                was
            });
            Self(prev)
        }
    }

    impl Drop for ReentrancyGuard {
        fn drop(&mut self) {
            IN_POOL.with(|flag| flag.set(self.0));
        }
    }

    #[derive(Clone, Copy)]
    struct Task {
        run: unsafe fn(*const (), usize, usize),
        ctx: *const (),
        chunks: usize,
    }

    // SAFETY: `dispatch` only publishes pointers to `Sync` stack contexts and blocks until
    // every worker finishes executing the task before returning or unwinding.
    unsafe impl Send for Task {}

    struct PoolShared {
        wake_lock: Mutex<()>,
        wake: Condvar,
        epoch_atomic: AtomicU64,
        task: UnsafeCell<Option<Task>>,
        remaining: AtomicUsize,
        done_lock: Mutex<()>,
        done_cv: Condvar,
        panic: Mutex<Option<Box<dyn Any + Send>>>,
    }

    // SAFETY: `task` is written exclusively by the single active dispatcher while `remaining == 0`
    // before publishing `epoch_atomic` with `Release`, and read by workers only after observing
    // the new `epoch_atomic` with `Acquire` and before decrementing `remaining`.
    unsafe impl Sync for PoolShared {}

    struct ParallelPool {
        workers: usize,
        dispatch_lock: Mutex<()>,
        shared: Arc<PoolShared>,
    }

    static POOL: OnceLock<ParallelPool> = OnceLock::new();

    fn pool() -> &'static ParallelPool {
        POOL.get_or_init(|| {
            let workers = thread::available_parallelism()
                .map(usize::from)
                .unwrap_or(1)
                .clamp(1, MAX_WORKERS);
            let shared = Arc::new(PoolShared {
                wake_lock: Mutex::new(()),
                wake: Condvar::new(),
                epoch_atomic: AtomicU64::new(0),
                task: UnsafeCell::new(None),
                remaining: AtomicUsize::new(0),
                done_lock: Mutex::new(()),
                done_cv: Condvar::new(),
                panic: Mutex::new(None),
            });
            for worker_id in 1..workers {
                let worker_shared = Arc::clone(&shared);
                let _ = thread::Builder::new()
                    .name(format!("engine-physics-worker-{worker_id}"))
                    .spawn(move || worker_loop(worker_id, worker_shared));
            }
            ParallelPool {
                workers,
                dispatch_lock: Mutex::new(()),
                shared,
            }
        })
    }

    fn worker_loop(worker_id: usize, shared: Arc<PoolShared>) {
        let mut seen_epoch = 0u64;
        loop {
            let mut spun = 0u32;
            let epoch = 'wait: loop {
                let current = shared.epoch_atomic.load(Ordering::Acquire);
                if current != seen_epoch {
                    break current;
                }
                if spun < SPIN_LIMIT {
                    spun += 1;
                    spin_loop();
                } else {
                    let mut guard = shared.wake_lock.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        let current = shared.epoch_atomic.load(Ordering::Acquire);
                        if current != seen_epoch {
                            break 'wait current;
                        }
                        guard = shared.wake.wait(guard).unwrap_or_else(|e| e.into_inner());
                    }
                }
            };
            seen_epoch = epoch;
            // SAFETY: Observing `epoch != seen_epoch` with `Acquire` synchronizes-with the
            // dispatcher's `Release` store after writing `shared.task`.
            let task = unsafe { *shared.task.get() };
            if let Some(task) = task
                && worker_id < task.chunks
            {
                let _guard = ReentrancyGuard::enter();
                if let Err(payload) = catch_unwind(AssertUnwindSafe(|| unsafe {
                    (task.run)(task.ctx, worker_id, task.chunks);
                })) {
                    let mut slot = shared.panic.lock().unwrap_or_else(|e| e.into_inner());
                    if slot.is_none() {
                        *slot = Some(payload);
                    }
                }
            }
            if shared.remaining.fetch_sub(1, Ordering::AcqRel) == 1 {
                let _done = shared.done_lock.lock().unwrap_or_else(|e| e.into_inner());
                shared.done_cv.notify_one();
            }
        }
    }

    pub fn worker_count() -> usize {
        pool().workers
    }

    fn dispatch<C: Sync>(chunks: usize, ctx: &C, run: fn(&C, usize, usize)) {
        let p = pool();
        if chunks <= 1 || p.workers <= 1 || IN_POOL.with(Cell::get) {
            for idx in 0..chunks {
                run(ctx, idx, chunks);
            }
            return;
        }

        let _dispatch_guard = p.dispatch_lock.lock().unwrap_or_else(|e| e.into_inner());
        let bg_workers = p.workers - 1;
        let run_erased: unsafe fn(*const (), usize, usize) =
            // SAFETY: `C` is `Sync` and `trampoline::<C>` casts `raw` back to `&C` while
            // `ctx` remains alive on the caller's stack until `remaining` reaches 0.
            |raw, idx, total| unsafe {
                let wrapper = &*(raw as *const (&C, fn(&C, usize, usize)));
                (wrapper.1)(wrapper.0, idx, total);
            };
        let wrapper: (&C, fn(&C, usize, usize)) = (ctx, run);
        let task = Task {
            run: run_erased,
            ctx: (&wrapper as *const (&C, fn(&C, usize, usize))).cast::<()>(),
            chunks,
        };

        p.shared.remaining.store(bg_workers, Ordering::Release);
        // SAFETY: We hold `dispatch_lock` and `remaining` from any prior dispatch reached 0,
        // so no worker is currently accessing `p.shared.task`.
        unsafe {
            *p.shared.task.get() = Some(task);
        }
        {
            let _wake_guard = p.shared.wake_lock.lock().unwrap_or_else(|e| e.into_inner());
            let next_epoch = p
                .shared
                .epoch_atomic
                .load(Ordering::Relaxed)
                .wrapping_add(1);
            p.shared.epoch_atomic.store(next_epoch, Ordering::Release);
        }
        p.shared.wake.notify_all();

        let main_panic = {
            let _guard = ReentrancyGuard::enter();
            catch_unwind(AssertUnwindSafe(|| run(ctx, 0, chunks))).err()
        };

        let mut spun = 0u32;
        while p.shared.remaining.load(Ordering::Acquire) != 0 {
            if spun < SPIN_LIMIT {
                spun += 1;
                spin_loop();
            } else {
                let mut done = p.shared.done_lock.lock().unwrap_or_else(|e| e.into_inner());
                while p.shared.remaining.load(Ordering::Acquire) != 0 {
                    done = p
                        .shared
                        .done_cv
                        .wait(done)
                        .unwrap_or_else(|e| e.into_inner());
                }
                break;
            }
        }

        // SAFETY: `remaining == 0` with `Acquire` guarantees all workers finished reading `task`.
        unsafe {
            *p.shared.task.get() = None;
        }

        let worker_panic = p
            .shared
            .panic
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(payload) = main_panic.or(worker_panic) {
            resume_unwind(payload);
        }
    }

    struct SendMutPtr<T>(*mut T);
    // SAFETY: Workers only dereference strictly disjoint index ranges of the underlying buffer.
    unsafe impl<T: Send> Sync for SendMutPtr<T> {}

    #[inline]
    fn chunk_range(len: usize, chunk_idx: usize, chunks: usize) -> (usize, usize) {
        let base = len / chunks;
        let rem = len % chunks;
        let start = chunk_idx * base + chunk_idx.min(rem);
        let size = base + usize::from(chunk_idx < rem);
        (start, size)
    }

    pub fn for_each_chunk_mut<T, F>(slice: &mut [T], min_chunk: usize, f: F)
    where
        T: Send,
        F: Fn(usize, &mut [T]) + Sync,
    {
        let len = slice.len();
        if len == 0 {
            return;
        }
        let workers = worker_count();
        let chunks = (len / min_chunk.max(1)).min(workers);
        if chunks <= 1 || IN_POOL.with(Cell::get) {
            f(0, slice);
            return;
        }
        struct Ctx<'a, T, F> {
            ptr: SendMutPtr<T>,
            len: usize,
            f: &'a F,
        }
        let ctx = Ctx {
            ptr: SendMutPtr(slice.as_mut_ptr()),
            len,
            f: &f,
        };
        dispatch(chunks, &ctx, |ctx, chunk_idx, total_chunks| {
            let (start, size) = chunk_range(ctx.len, chunk_idx, total_chunks);
            // SAFETY: `chunk_range` partitions `0..ctx.len` into strictly disjoint ranges.
            let sub = unsafe { std::slice::from_raw_parts_mut(ctx.ptr.0.add(start), size) };
            (ctx.f)(start, sub);
        });
    }

    pub fn try_for_each_chunk_mut<T, E, F>(slice: &mut [T], min_chunk: usize, f: F) -> Result<(), E>
    where
        T: Send,
        E: Send,
        F: Fn(usize, &mut [T]) -> Result<(), E> + Sync,
    {
        let len = slice.len();
        if len == 0 {
            return Ok(());
        }
        let workers = worker_count();
        let chunks = (len / min_chunk.max(1)).min(workers);
        if chunks <= 1 || IN_POOL.with(Cell::get) {
            return f(0, slice);
        }
        let mut errors: [Option<E>; MAX_WORKERS] = std::array::from_fn(|_| None);
        struct Ctx<'a, T, E, F> {
            ptr: SendMutPtr<T>,
            len: usize,
            errors: SendMutPtr<Option<E>>,
            f: &'a F,
        }
        let ctx = Ctx {
            ptr: SendMutPtr(slice.as_mut_ptr()),
            len,
            errors: SendMutPtr(errors.as_mut_ptr()),
            f: &f,
        };
        dispatch(chunks, &ctx, |ctx, chunk_idx, total_chunks| {
            let (start, size) = chunk_range(ctx.len, chunk_idx, total_chunks);
            // SAFETY: `chunk_range` partitions `0..ctx.len` into disjoint sub-slices, and each
            // worker writes exclusively to its own `errors[chunk_idx]` slot (`chunk_idx < MAX_WORKERS`).
            let sub = unsafe { std::slice::from_raw_parts_mut(ctx.ptr.0.add(start), size) };
            if let Err(error) = (ctx.f)(start, sub) {
                unsafe {
                    *ctx.errors.0.add(chunk_idx) = Some(error);
                }
            }
        });
        if let Some(error) = errors.into_iter().take(chunks).flatten().next() {
            return Err(error);
        }
        Ok(())
    }
}

#[cfg(target_arch = "wasm32")]
mod imp {
    pub fn worker_count() -> usize {
        1
    }

    pub fn for_each_chunk_mut<T, F>(slice: &mut [T], _min_chunk: usize, f: F)
    where
        T: Send,
        F: Fn(usize, &mut [T]) + Sync,
    {
        if !slice.is_empty() {
            f(0, slice);
        }
    }

    pub fn try_for_each_chunk_mut<T, E, F>(
        slice: &mut [T],
        _min_chunk: usize,
        f: F,
    ) -> Result<(), E>
    where
        T: Send,
        E: Send,
        F: Fn(usize, &mut [T]) -> Result<(), E> + Sync,
    {
        if slice.is_empty() {
            return Ok(());
        }
        f(0, slice)
    }
}

pub use imp::{for_each_chunk_mut, try_for_each_chunk_mut, worker_count};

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

        // Deterministic first error in ascending index order regardless of thread scheduling.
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
