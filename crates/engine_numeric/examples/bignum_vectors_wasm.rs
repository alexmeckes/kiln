//! Raw wasm32 cdylib (no wasm-bindgen, no imports) driven by `verify_bignum.mjs`.
//!
//! `alloc(len)` reserves the input buffer, the host copies the vectors file in,
//! `run(ptr, len)` fills the output buffer with the results document and returns
//! a status (0 ok), `out_ptr`/`out_len` locate it, and `bench(op, iters)` times
//! the shared bench kernels from the host side.
#[path = "support/bench.rs"]
mod bench_kernels;
#[path = "support/vectors.rs"]
mod vectors;

use std::sync::Mutex;

static INPUT: Mutex<Vec<u8>> = Mutex::new(Vec::new());
static OUTPUT: Mutex<Vec<u8>> = Mutex::new(Vec::new());

fn lock(buffer: &Mutex<Vec<u8>>) -> std::sync::MutexGuard<'_, Vec<u8>> {
    buffer
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[unsafe(no_mangle)]
pub extern "C" fn alloc(len: u32) -> *mut u8 {
    let mut input = lock(&INPUT);
    *input = vec![0; len as usize];
    input.as_mut_ptr()
}

/// Status: 0 ok, 1 vectors unreadable, 2 a vector is malformed or unknown.
#[unsafe(no_mangle)]
pub extern "C" fn run(_ptr: *const u8, len: u32) -> u32 {
    let input = lock(&INPUT);
    let Ok(all) = vectors::parse_vectors(&input[..len as usize]) else {
        return 1;
    };
    match vectors::results_document(&all) {
        Ok(document) => {
            *lock(&OUTPUT) = document.into_bytes();
            0
        }
        Err(_) => 2,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn out_ptr() -> *const u8 {
    lock(&OUTPUT).as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn out_len() -> u32 {
    lock(&OUTPUT).len() as u32
}

/// Run `iters` passes of bench op `op` (see `OPS`) and return a checksum.
#[unsafe(no_mangle)]
pub extern "C" fn bench(op: u32, iters: u32) -> u64 {
    bench_kernels::bench(op, iters)
}
