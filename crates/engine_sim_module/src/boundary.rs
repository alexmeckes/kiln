//! State and operations behind the exported functions. Kept free of `extern`
//! so the same code is exercised by native unit tests.
use engine_core::{Checkpoint, InputState};
use engine_runtime::Simulation;
use std::cell::RefCell;

/// Version of the exported function set and of what each payload means. The host
/// refuses a module that reports another version.
pub const ABI_VERSION: u32 = 1;

/// Result of a boundary call. `Ok` leaves the payload in the result buffer;
/// every other status leaves a UTF-8 message there.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ok = 0,
    /// The request bytes were not the expected JSON document.
    InvalidRequest = 1,
    /// The engine refused the operation (scene admission, a system error, a
    /// checkpoint from another simulation identity).
    Refused = 2,
    /// `kiln_sim_create` has not succeeded yet.
    NotCreated = 3,
}

/// One module instance: at most one simulation and the last call's result.
#[derive(Default)]
pub struct Module {
    simulation: Option<Simulation>,
    /// Payload or error text of the last call; valid until the next call.
    result: Vec<u8>,
}

thread_local! {
    // A Wasm instance is single-threaded and owns exactly one of these.
    static MODULE: RefCell<Module> = RefCell::new(Module::default());
}

impl Module {
    /// Runs one boundary call against this instance's module and returns its status.
    pub fn with(call: impl FnOnce(&mut Module) -> Result<Vec<u8>, (Status, String)>) -> u32 {
        MODULE.with(|slot| {
            let mut module = slot.borrow_mut();
            match call(&mut module) {
                Ok(payload) => {
                    module.result = payload;
                    Status::Ok as u32
                }
                Err((status, message)) => {
                    module.result = message.into_bytes();
                    status as u32
                }
            }
        })
    }

    /// Current tick, or `u64::MAX` before creation.
    pub fn with_tick() -> u64 {
        MODULE.with(|slot| {
            slot.borrow()
                .simulation
                .as_ref()
                .map_or(u64::MAX, |simulation| simulation.engine().tick())
        })
    }

    pub fn result_ptr() -> u32 {
        MODULE.with(|slot| slot.borrow().result.as_ptr() as usize as u32)
    }

    pub fn result_len() -> u32 {
        MODULE.with(|slot| slot.borrow().result.len() as u32)
    }

    /// Allocates `len` bytes the host may fill before a call. Zero-length
    /// requests need no allocation and return a null offset.
    pub fn alloc(len: u32) -> u32 {
        if len == 0 {
            return 0;
        }
        let mut buffer = Vec::<u8>::with_capacity(len as usize);
        let pointer = buffer.as_mut_ptr();
        std::mem::forget(buffer);
        pointer as usize as u32
    }

    /// # Safety
    /// `ptr`/`len` must be an allocation returned by [`Module::alloc`] with the same `len`.
    pub unsafe fn free(ptr: u32, len: u32) {
        if ptr != 0 && len != 0 {
            // SAFETY: the caller returns an allocation made by `alloc` with this capacity.
            drop(unsafe { Vec::from_raw_parts(ptr as usize as *mut u8, 0, len as usize) });
        }
    }

    /// # Safety
    /// `ptr`/`len` must name `len` initialized bytes that outlive the returned slice.
    pub unsafe fn bytes<'a>(ptr: u32, len: u32) -> &'a [u8] {
        if len == 0 {
            &[]
        } else {
            // SAFETY: the caller guarantees the range is initialized and live.
            unsafe { std::slice::from_raw_parts(ptr as usize as *const u8, len as usize) }
        }
    }

    pub fn create(&mut self, scene: &[u8], seed: u64) -> Result<Vec<u8>, (Status, String)> {
        let text = std::str::from_utf8(scene)
            .map_err(|error| (Status::InvalidRequest, error.to_string()))?;
        let simulation =
            Simulation::from_json(text, seed, false).map_err(|error| (Status::Refused, error))?;
        self.simulation = Some(simulation);
        Ok(Vec::new())
    }

    pub fn step(&mut self, input: &[u8]) -> Result<Vec<u8>, (Status, String)> {
        // An empty request is the neutral input, so an idle tick crosses no JSON.
        let input: InputState = if input.is_empty() {
            InputState::default()
        } else {
            serde_json::from_slice(input)
                .map_err(|error| (Status::InvalidRequest, error.to_string()))?
        };
        // The generic engine step: logical actions, no legacy arena input mapping.
        self.simulation_mut()?
            .engine_mut()
            .step(input)
            .map_err(|error| (Status::Refused, error))?;
        Ok(Vec::new())
    }

    pub fn state_hash(&mut self) -> Result<Vec<u8>, (Status, String)> {
        self.simulation_mut()?
            .engine()
            .state_hash()
            .map(String::into_bytes)
            .map_err(|error| (Status::Refused, error))
    }

    pub fn snapshot(&mut self) -> Result<Vec<u8>, (Status, String)> {
        let snapshot = self
            .simulation_mut()?
            .engine()
            .snapshot()
            .map_err(|error| (Status::Refused, error))?;
        serde_json::to_vec(&snapshot).map_err(|error| (Status::Refused, error.to_string()))
    }

    pub fn checkpoint(&mut self) -> Result<Vec<u8>, (Status, String)> {
        let checkpoint = self
            .simulation_mut()?
            .try_checkpoint()
            .map_err(|error| (Status::Refused, error))?;
        serde_json::to_vec(&checkpoint).map_err(|error| (Status::Refused, error.to_string()))
    }

    pub fn restore(&mut self, checkpoint: &[u8]) -> Result<Vec<u8>, (Status, String)> {
        let checkpoint: Checkpoint = serde_json::from_slice(checkpoint)
            .map_err(|error| (Status::InvalidRequest, error.to_string()))?;
        self.simulation_mut()?
            .restore(checkpoint)
            .map_err(|error| (Status::Refused, error))?;
        Ok(Vec::new())
    }

    fn simulation_mut(&mut self) -> Result<&mut Simulation, (Status, String)> {
        self.simulation.as_mut().ok_or_else(|| {
            (
                Status::NotCreated,
                "kiln_sim_create has not succeeded".to_owned(),
            )
        })
    }
}
