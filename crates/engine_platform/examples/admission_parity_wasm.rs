//! Raw wasm32 cdylib (no wasm-bindgen, no imports) driven by `verify_admission.mjs`.
//!
//! `run(steps)` renders the parity document (status 0 ok), `out_ptr`/`out_len` locate it.
#[path = "support/lanes.rs"]
mod lanes;

use std::sync::Mutex;

static OUTPUT: Mutex<Vec<u8>> = Mutex::new(Vec::new());

fn lock() -> std::sync::MutexGuard<'static, Vec<u8>> {
    OUTPUT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[unsafe(no_mangle)]
pub extern "C" fn run(steps: u32) -> u32 {
    let mut document = lanes::document(steps as usize).into_bytes();
    document.push(b'\n');
    *lock() = document;
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn out_ptr() -> *const u8 {
    lock().as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn out_len() -> u32 {
    lock().len() as u32
}
