//! Native host for a Wasm simulation module (`engine_sim_module`).
//!
//! Prototype of the split in `docs/wasm-simulation-module.md`. The host loads a
//! module that exports the `kiln_sim_*` boundary and imports nothing, then drives
//! fixed ticks and reads state through the engine's existing JSON contracts. A
//! presentation layer would sample [`WasmSimulation::snapshot`] once per frame;
//! nothing here opens a device or renders.
//!
//! What the boundary gives the host:
//! - **Isolation.** A module with any import is refused, so simulation code can
//!   reach only its own linear memory. Faults are traps the host reports.
//! - **Bounded execution.** An optional fuel budget per call turns a runaway tick
//!   into [`HostError::Trap`] instead of a hung process.
//! - **Replaceability.** Loading another module and restoring a checkpoint
//!   continues the same simulation ([`WasmSimulation::checkpoint`]).

use engine_core::{Checkpoint, InputState, Snapshot};
use std::fmt;
use wasmi::{Config, Engine, Instance, Linker, Memory, Module, Store, TypedFunc};

/// Boundary version this host speaks; equals `engine_sim_module::ABI_VERSION`.
pub const ABI_VERSION: u32 = 1;

/// Largest request or result the host copies across the boundary. Mirrors the
/// engine's bounded-document discipline; a module cannot make the host allocate more.
pub const MAX_PAYLOAD_BYTES: usize = 64 * 1024 * 1024;

/// Why a boundary operation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostError {
    /// The bytes are not a valid module, or it lacks part of the boundary.
    InvalidModule(String),
    /// The module asks its host for something. Simulation modules import nothing.
    ImportsRefused { module: String, name: String },
    /// The module speaks another boundary version.
    AbiMismatch { expected: u32, actual: u32 },
    /// Execution trapped: a panic, an out-of-bounds access or exhausted fuel.
    /// The instance must not be used again.
    Trap(String),
    /// The module refused the call and explained why.
    Refused { status: u32, message: String },
    /// A request or result exceeds [`MAX_PAYLOAD_BYTES`] or lies outside memory.
    Payload(String),
    /// A result was not the JSON document its contract names.
    Decode(String),
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidModule(message) => write!(f, "invalid simulation module: {message}"),
            Self::ImportsRefused { module, name } => write!(
                f,
                "simulation modules must not import anything; found {module}.{name}"
            ),
            Self::AbiMismatch { expected, actual } => write!(
                f,
                "simulation module boundary version {actual}; this host speaks {expected}"
            ),
            Self::Trap(message) => write!(f, "simulation module trapped: {message}"),
            Self::Refused { status, message } => {
                write!(
                    f,
                    "simulation module refused the call ({status}): {message}"
                )
            }
            Self::Payload(message) => write!(f, "boundary payload: {message}"),
            Self::Decode(message) => write!(f, "boundary result: {message}"),
        }
    }
}

impl std::error::Error for HostError {}

/// Limits applied to one loaded module.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HostLimits {
    /// Interpreter fuel granted to each boundary call, or `None` for no metering.
    /// Fuel counts executed instructions, so the same module and inputs exhaust
    /// it at the same point on every machine.
    pub fuel_per_call: Option<u64>,
}

struct Boundary {
    alloc: TypedFunc<u32, u32>,
    free: TypedFunc<(u32, u32), ()>,
    create: TypedFunc<(u32, u32, u64), u32>,
    step: TypedFunc<(u32, u32), u32>,
    tick: TypedFunc<(), u64>,
    state_hash: TypedFunc<(), u32>,
    snapshot: TypedFunc<(), u32>,
    checkpoint: TypedFunc<(), u32>,
    restore: TypedFunc<(u32, u32), u32>,
    result_ptr: TypedFunc<(), u32>,
    result_len: TypedFunc<(), u32>,
}

/// One instantiated simulation module.
pub struct WasmSimulation {
    store: Store<()>,
    memory: Memory,
    boundary: Boundary,
    limits: HostLimits,
    /// Set after a trap: the instance's memory may be mid-update.
    poisoned: bool,
}

impl WasmSimulation {
    /// Validates and instantiates `wasm` without limits.
    pub fn load(wasm: &[u8]) -> Result<Self, HostError> {
        Self::load_with_limits(wasm, HostLimits::default())
    }

    /// Validates and instantiates `wasm`. Refuses any import and any other
    /// boundary version before running module code beyond its start section.
    pub fn load_with_limits(wasm: &[u8], limits: HostLimits) -> Result<Self, HostError> {
        let mut config = Config::default();
        config.consume_fuel(limits.fuel_per_call.is_some());
        let engine = Engine::new(&config);
        let module = Module::new(&engine, wasm)
            .map_err(|error| HostError::InvalidModule(error.to_string()))?;
        if let Some(import) = module.imports().next() {
            return Err(HostError::ImportsRefused {
                module: import.module().to_owned(),
                name: import.name().to_owned(),
            });
        }
        let mut store = Store::new(&engine, ());
        if let Some(fuel) = limits.fuel_per_call {
            store.set_fuel(fuel).map_err(trap)?;
        }
        // An empty linker: there is nothing a module could resolve against.
        let instance = Linker::<()>::new(&engine)
            .instantiate_and_start(&mut store, &module)
            .map_err(|error| HostError::InvalidModule(error.to_string()))?;
        let memory = instance
            .get_memory(&store, "memory")
            .ok_or_else(|| HostError::InvalidModule("no exported `memory`".into()))?;
        let version = export::<(), u32>(&instance, &store, "kiln_sim_abi_version")?
            .call(&mut store, ())
            .map_err(trap)?;
        if version != ABI_VERSION {
            return Err(HostError::AbiMismatch {
                expected: ABI_VERSION,
                actual: version,
            });
        }
        let boundary = Boundary {
            alloc: export(&instance, &store, "kiln_sim_alloc")?,
            free: export(&instance, &store, "kiln_sim_free")?,
            create: export(&instance, &store, "kiln_sim_create")?,
            step: export(&instance, &store, "kiln_sim_step")?,
            tick: export(&instance, &store, "kiln_sim_tick")?,
            state_hash: export(&instance, &store, "kiln_sim_state_hash")?,
            snapshot: export(&instance, &store, "kiln_sim_snapshot")?,
            checkpoint: export(&instance, &store, "kiln_sim_checkpoint")?,
            restore: export(&instance, &store, "kiln_sim_restore")?,
            result_ptr: export(&instance, &store, "kiln_sim_result_ptr")?,
            result_len: export(&instance, &store, "kiln_sim_result_len")?,
        };
        Ok(Self {
            store,
            memory,
            boundary,
            limits,
            poisoned: false,
        })
    }

    /// Admits `scene` (authored scene JSON) and runs startup with `seed`.
    pub fn create(&mut self, scene: &str, seed: u64) -> Result<(), HostError> {
        let (ptr, len) = self.send(scene.as_bytes())?;
        let create = self.boundary.create;
        let status = self.call(|store| create.call(store, (ptr, len, seed)));
        self.release(ptr, len)?;
        self.finish(status?).map(drop)
    }

    /// Advances one fixed tick with logical input.
    pub fn step(&mut self, input: &InputState) -> Result<(), HostError> {
        // The neutral input crosses as zero bytes; the module substitutes the default.
        let bytes = if *input == InputState::default() {
            Vec::new()
        } else {
            serde_json::to_vec(input).map_err(|error| HostError::Payload(error.to_string()))?
        };
        let (ptr, len) = self.send(&bytes)?;
        let step = self.boundary.step;
        let status = self.call(|store| step.call(store, (ptr, len)));
        self.release(ptr, len)?;
        self.finish(status?).map(drop)
    }

    /// The simulation's tick, or `None` before [`Self::create`] succeeds.
    pub fn tick(&mut self) -> Result<Option<u64>, HostError> {
        let tick = self.boundary.tick;
        let value = self.call(|store| tick.call(store, ()))?;
        Ok((value != u64::MAX).then_some(value))
    }

    /// The engine's canonical `state_hash()` of authoritative state.
    pub fn state_hash(&mut self) -> Result<String, HostError> {
        let state_hash = self.boundary.state_hash;
        let status = self.call(|store| state_hash.call(store, ()))?;
        String::from_utf8(self.finish(status)?)
            .map_err(|error| HostError::Decode(error.to_string()))
    }

    /// Sampled state for presentation. Reading it never changes the simulation.
    pub fn snapshot(&mut self) -> Result<Snapshot, HostError> {
        let snapshot = self.boundary.snapshot;
        let status = self.call(|store| snapshot.call(store, ()))?;
        decode(&self.finish(status)?)
    }

    /// An exact checkpoint, restorable by this module, another instance of it,
    /// or the natively linked simulation of the same identity.
    pub fn checkpoint(&mut self) -> Result<Checkpoint, HostError> {
        let checkpoint = self.boundary.checkpoint;
        let status = self.call(|store| checkpoint.call(store, ()))?;
        decode(&self.finish(status)?)
    }

    /// Replaces authoritative state with `checkpoint`. The module validates it
    /// exactly as the native engine does.
    pub fn restore(&mut self, checkpoint: &Checkpoint) -> Result<(), HostError> {
        let bytes = serde_json::to_vec(checkpoint)
            .map_err(|error| HostError::Payload(error.to_string()))?;
        let (ptr, len) = self.send(&bytes)?;
        let restore = self.boundary.restore;
        let status = self.call(|store| restore.call(store, (ptr, len)));
        self.release(ptr, len)?;
        self.finish(status?).map(drop)
    }

    /// Bytes of linear memory the module currently owns.
    pub fn memory_bytes(&self) -> usize {
        self.memory.data_size(&self.store)
    }

    /// Runs one export with a fresh fuel budget. A trap poisons the instance.
    fn call<R>(
        &mut self,
        run: impl FnOnce(&mut Store<()>) -> Result<R, wasmi::Error>,
    ) -> Result<R, HostError> {
        if self.poisoned {
            return Err(HostError::Trap(
                "the instance trapped earlier and cannot be reused".into(),
            ));
        }
        if let Some(fuel) = self.limits.fuel_per_call {
            self.store.set_fuel(fuel).map_err(trap)?;
        }
        run(&mut self.store).map_err(|error| {
            self.poisoned = true;
            trap(error)
        })
    }

    /// Copies `bytes` into memory the module allocated. Returns `(0, 0)` for none.
    fn send(&mut self, bytes: &[u8]) -> Result<(u32, u32), HostError> {
        if bytes.is_empty() {
            return Ok((0, 0));
        }
        if bytes.len() > MAX_PAYLOAD_BYTES {
            return Err(HostError::Payload(format!(
                "request of {} bytes exceeds the {MAX_PAYLOAD_BYTES}-byte bound",
                bytes.len()
            )));
        }
        let len = bytes.len() as u32;
        let alloc = self.boundary.alloc;
        let ptr = self.call(|store| alloc.call(store, len))?;
        self.memory
            .write(&mut self.store, ptr as usize, bytes)
            .map_err(|error| HostError::Payload(error.to_string()))?;
        Ok((ptr, len))
    }

    fn release(&mut self, ptr: u32, len: u32) -> Result<(), HostError> {
        if len == 0 || self.poisoned {
            return Ok(());
        }
        let free = self.boundary.free;
        self.call(|store| free.call(store, (ptr, len)))
    }

    /// Reads the result buffer and turns a non-zero status into [`HostError::Refused`].
    fn finish(&mut self, status: u32) -> Result<Vec<u8>, HostError> {
        let (result_ptr, result_len) = (self.boundary.result_ptr, self.boundary.result_len);
        let ptr = self.call(|store| result_ptr.call(store, ()))? as usize;
        let len = self.call(|store| result_len.call(store, ()))? as usize;
        if len > MAX_PAYLOAD_BYTES {
            return Err(HostError::Payload(format!(
                "result of {len} bytes exceeds the {MAX_PAYLOAD_BYTES}-byte bound"
            )));
        }
        let mut bytes = vec![0; len];
        self.memory
            .read(&self.store, ptr, &mut bytes)
            .map_err(|error| HostError::Payload(error.to_string()))?;
        if status == 0 {
            Ok(bytes)
        } else {
            Err(HostError::Refused {
                status,
                message: String::from_utf8_lossy(&bytes).into_owned(),
            })
        }
    }
}

fn export<P, R>(
    instance: &Instance,
    store: &Store<()>,
    name: &str,
) -> Result<TypedFunc<P, R>, HostError>
where
    P: wasmi::WasmParams,
    R: wasmi::WasmResults,
{
    instance
        .get_typed_func::<P, R>(store, name)
        .map_err(|error| HostError::InvalidModule(format!("export `{name}`: {error}")))
}

fn trap(error: wasmi::Error) -> HostError {
    HostError::Trap(error.to_string())
}

fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, HostError> {
    serde_json::from_slice(bytes).map_err(|error| HostError::Decode(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hand-written stand-in for the boundary. `create` refuses with a message,
    /// `step` traps, `state_hash` succeeds with a fixed payload and `snapshot` never returns.
    fn module(version: u32, extra: &str) -> Vec<u8> {
        format!(
            r#"(module
              {extra}
              (memory (export "memory") 1)
              (global $len (mut i32) (i32.const 0))
              (data (i32.const 1024) "scene refused")
              (data (i32.const 1100) "abc123")
              (global $ptr (mut i32) (i32.const 1024))
              (func (export "kiln_sim_abi_version") (result i32) (i32.const {version}))
              (func (export "kiln_sim_alloc") (param i32) (result i32) (i32.const 2048))
              (func (export "kiln_sim_free") (param i32 i32))
              (func (export "kiln_sim_create") (param i32 i32 i64) (result i32)
                (global.set $ptr (i32.const 1024)) (global.set $len (i32.const 13)) (i32.const 2))
              (func (export "kiln_sim_step") (param i32 i32) (result i32) unreachable)
              (func (export "kiln_sim_tick") (result i64) (i64.const -1))
              (func (export "kiln_sim_state_hash") (result i32)
                (global.set $ptr (i32.const 1100)) (global.set $len (i32.const 6)) (i32.const 0))
              (func (export "kiln_sim_snapshot") (result i32) (loop $spin (br $spin)) (i32.const 0))
              (func (export "kiln_sim_checkpoint") (result i32)
                (global.set $ptr (i32.const 65530)) (global.set $len (i32.const 64)) (i32.const 0))
              (func (export "kiln_sim_restore") (param i32 i32) (result i32) (i32.const 0))
              (func (export "kiln_sim_result_ptr") (result i32) (global.get $ptr))
              (func (export "kiln_sim_result_len") (result i32) (global.get $len))
            )"#
        )
        .into_bytes()
    }

    #[test]
    fn a_module_with_any_import_is_refused_before_instantiation() {
        let wasm = module(
            ABI_VERSION,
            r#"(import "env" "read_file" (func (param i32)))"#,
        );
        assert_eq!(
            WasmSimulation::load(&wasm).err(),
            Some(HostError::ImportsRefused {
                module: "env".into(),
                name: "read_file".into()
            })
        );
    }

    #[test]
    fn another_boundary_version_and_missing_exports_are_refused() {
        assert_eq!(
            WasmSimulation::load(&module(ABI_VERSION + 1, "")).err(),
            Some(HostError::AbiMismatch {
                expected: ABI_VERSION,
                actual: ABI_VERSION + 1
            })
        );
        let bare = br#"(module (memory (export "memory") 1)
            (func (export "kiln_sim_abi_version") (result i32) (i32.const 1)))"#;
        assert!(matches!(
            WasmSimulation::load(bare),
            Err(HostError::InvalidModule(message)) if message.contains("kiln_sim_alloc")
        ));
        assert!(matches!(
            WasmSimulation::load(b"not wasm"),
            Err(HostError::InvalidModule(_))
        ));
    }

    #[test]
    fn refusals_carry_the_module_message_and_leave_the_instance_usable() {
        let mut simulation = WasmSimulation::load(&module(ABI_VERSION, "")).unwrap();
        assert_eq!(
            simulation.create("{}", 1),
            Err(HostError::Refused {
                status: 2,
                message: "scene refused".into()
            })
        );
        // A refusal is an ordinary result: later calls still work.
        assert_eq!(simulation.state_hash().unwrap(), "abc123");
        assert_eq!(simulation.tick().unwrap(), None);
    }

    #[test]
    fn a_trap_is_reported_and_poisons_the_instance() {
        let mut simulation = WasmSimulation::load(&module(ABI_VERSION, "")).unwrap();
        assert!(matches!(
            simulation.step(&InputState::default()),
            Err(HostError::Trap(_))
        ));
        assert!(matches!(
            simulation.state_hash(),
            Err(HostError::Trap(message)) if message.contains("cannot be reused")
        ));
    }

    #[test]
    fn fuel_bounds_a_call_that_never_returns() {
        let limits = HostLimits {
            fuel_per_call: Some(10_000),
        };
        let mut simulation =
            WasmSimulation::load_with_limits(&module(ABI_VERSION, ""), limits).unwrap();
        // Metered calls that finish are unaffected; each call gets the full budget.
        assert_eq!(simulation.state_hash().unwrap(), "abc123");
        assert_eq!(simulation.state_hash().unwrap(), "abc123");
        assert!(matches!(simulation.snapshot(), Err(HostError::Trap(_))));
    }

    #[test]
    fn a_result_outside_linear_memory_is_an_error_not_a_host_fault() {
        let mut simulation = WasmSimulation::load(&module(ABI_VERSION, "")).unwrap();
        assert!(matches!(
            simulation.checkpoint(),
            Err(HostError::Payload(_))
        ));
    }
}
