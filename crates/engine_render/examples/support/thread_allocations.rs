//! Benchmark-thread Rust allocation traffic, excluding driver/other-thread heaps.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
pub struct Allocator;
thread_local! { static COUNTS: Cell<(bool, usize, usize)> = const { Cell::new((false, 0, 0)) }; }
fn record(bytes: usize) {
    #[cfg(feature = "allocation-tracing")]
    engine_render::allocation_probe::record(bytes);
    let _ = COUNTS.try_with(|state| {
        let (active, calls, total) = state.get();
        if active {
            state.set((true, calls + 1, total + bytes));
        }
    });
}
// SAFETY: All operations forward the original pointer/layout to System. Constant
// thread-local counters allocate nothing and do not observe another thread's work.
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record(size);
        unsafe { System.realloc(ptr, layout, size) }
    }
}
pub fn measure<T>(f: impl FnOnce() -> T) -> (T, usize, usize) {
    struct Stop;
    impl Drop for Stop {
        fn drop(&mut self) {
            COUNTS.with(|s| {
                let (_, a, b) = s.get();
                s.set((false, a, b));
            });
        }
    }
    COUNTS.with(|s| s.set((true, 0, 0)));
    let stop = Stop;
    let result = f();
    drop(stop);
    let (_, calls, bytes) = COUNTS.with(Cell::get);
    (result, calls, bytes)
}
