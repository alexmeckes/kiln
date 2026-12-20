//! The authoritative simulation behind a narrow, import-free Wasm boundary.
//!
//! This is a prototype of the split described in `docs/wasm-simulation-module.md`:
//! fixed-tick simulation runs inside a Wasm module and a native host observes it.
//! The module needs nothing from its host (no imports), so the host can run it in
//! any conforming interpreter or JIT, replace it without restarting, and bound what
//! it can reach. The boundary carries the engine's existing JSON contracts
//! (`InputState`, `Checkpoint`, `Snapshot`); it defines no new simulation semantics.
//!
//! A module owns one simulation. Every call returns a [`Status`]; the payload or
//! the error text is then read from the result buffer
//! (`kiln_sim_result_ptr` / `kiln_sim_result_len`), which stays valid until the
//! next call. Callers pass bytes by allocating with `kiln_sim_alloc`.

mod boundary;

pub use boundary::{ABI_VERSION, Module, Status};

/// Exports the boundary for the application currently installed with
/// `engine_runtime::install_application`, or the bundled registry when none is.
///
/// A game crate that builds its own module installs its factory first:
///
/// ```ignore
/// engine_sim_module::export_simulation!(game::application);
/// ```
#[macro_export]
macro_rules! export_simulation {
    () => {
        $crate::export_simulation!(@exports {});
    };
    ($factory:path) => {
        $crate::export_simulation!(@exports {
            // Installing twice is refused by the runtime; a module is created once.
            let _ = ::engine_runtime::install_application($factory);
        });
    };
    (@exports { $($install:tt)* }) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn kiln_sim_abi_version() -> u32 {
            $crate::ABI_VERSION
        }
        #[unsafe(no_mangle)]
        pub extern "C" fn kiln_sim_alloc(len: u32) -> u32 {
            $crate::Module::alloc(len)
        }
        /// # Safety
        /// `ptr`/`len` must be an allocation returned by `kiln_sim_alloc`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn kiln_sim_free(ptr: u32, len: u32) {
            unsafe { $crate::Module::free(ptr, len) }
        }
        /// # Safety
        /// `ptr`/`len` must name initialized bytes inside this module's memory.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn kiln_sim_create(ptr: u32, len: u32, seed: u64) -> u32 {
            $($install)*
            $crate::Module::with(|module| module.create(unsafe { $crate::Module::bytes(ptr, len) }, seed))
        }
        /// # Safety
        /// `ptr`/`len` must name initialized bytes inside this module's memory.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn kiln_sim_step(ptr: u32, len: u32) -> u32 {
            $crate::Module::with(|module| module.step(unsafe { $crate::Module::bytes(ptr, len) }))
        }
        #[unsafe(no_mangle)]
        pub extern "C" fn kiln_sim_tick() -> u64 {
            $crate::Module::with_tick()
        }
        #[unsafe(no_mangle)]
        pub extern "C" fn kiln_sim_state_hash() -> u32 {
            $crate::Module::with(|module| module.state_hash())
        }
        #[unsafe(no_mangle)]
        pub extern "C" fn kiln_sim_snapshot() -> u32 {
            $crate::Module::with(|module| module.snapshot())
        }
        #[unsafe(no_mangle)]
        pub extern "C" fn kiln_sim_checkpoint() -> u32 {
            $crate::Module::with(|module| module.checkpoint())
        }
        /// # Safety
        /// `ptr`/`len` must name initialized bytes inside this module's memory.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn kiln_sim_restore(ptr: u32, len: u32) -> u32 {
            $crate::Module::with(|module| module.restore(unsafe { $crate::Module::bytes(ptr, len) }))
        }
        #[unsafe(no_mangle)]
        pub extern "C" fn kiln_sim_result_ptr() -> u32 {
            $crate::Module::result_ptr()
        }
        #[unsafe(no_mangle)]
        pub extern "C" fn kiln_sim_result_len() -> u32 {
            $crate::Module::result_len()
        }
    };
}

// The bundled module. Only a Wasm build exports the symbols: linking this crate
// as an `rlib` into a native binary must not add unmangled C symbols to it.
#[cfg(all(feature = "bundled", target_arch = "wasm32"))]
export_simulation!();
