# Checked system access

`EngineBuilder::add_checked_system` registers a serial callback that receives
`system_access::SystemWorld`, rather than unrestricted `EngineWorld`. Matching
`add_checked_startup_system` and `add_checked_reconcile_system` methods enforce
the same contract at startup and zero-time candidate reconciliation.

```rust
builder.add_checked_system(
    SystemDescriptor::new("game.move")
        .writes("engine.transform3d@1")
        .writes("game.stats@1"),
    |world, tick| {
        for id in world.query::<Transform>()? {
            world.get_mut::<Transform>(&id)?.unwrap().translation[0] += tick.dt;
        }
        world.resource_mut::<Stats>()?.unwrap().steps += 1;
        Ok(())
    },
)?;
```

Register `Stats` and its validator before building. Component/resource access
resolves the actual Rust type to its registered name. Writes also permit reads.
Declarations can reference types registered later in builder composition, but
unknown or ambiguous names reject before any startup callback. Checked systems
allow at most 128 read/write declarations. Wildcards are not accepted.

The view provides typed component reads, mutable access, queries, iteration,
insertion/removal, and typed resource reads/writes. Explicit whole-world entity
enumeration, parent links and incarnation inspection require a read of
`system_access::ENTITIES` (`"$entities"`); typed component queries return matching
IDs under their component permission. Composed
world transforms additionally require `engine.transform3d@1` read permission,
including ancestor transforms. Tick/input data arrives through `TickContext`.

The view never exposes the underlying world. An undeclared access fails before
returning the requested reference, even for a missing entity. It also latches a
violation: swallowing that error and returning `Ok(())` still fails the callback.
Tick failures use the existing quarantine behavior; prior valid writes are not
rolled back. Failed startup or edited-candidate admission never publishes the
candidate. Component validators and whole-world invariants continue to apply.

Structural spawning/destruction/reparenting, subsystem-specific commands and
message APIs are not currently exposed through this view. Use explicitly trusted
boundary systems for those operations, retaining their normal lifetime and
deferred-command contracts. This makes adoption incremental without weakening a
checked callback's data-access boundary. Internal journal bookkeeping is performed
by the engine; callers do not declare it as a game resource write.

## Discovery and conflicts

Checked descriptors include `access_enforcement: "checked"` in full catalogs
and focused system discovery. Unmarked legacy descriptors remain advisory.
The catalog also includes `system_access`, with per-stage callback modes and
declared read/write conflicts. `EngineBuilder::system_access_plan()` validates
the declarations and returns this information without constructing a world.
Unchecked callbacks are opaque barriers, represented by a `"*"` conflict with
other callbacks. Two checked readers do not conflict; a writer conflicts with
other readers/writers of the same declaration. Existing before/after ordering is
unchanged. Checked versus trusted registration participates in catalog/save
identity; applications using only legacy systems retain their previous catalog.

Execution remains **serial**. This is not a parallel scheduler or a proof that
callbacks can safely run concurrently. Rust plugins remain trusted code: globals,
external effects, unsafe code and interior mutability are not sandboxed by a
borrowed API. The report describes declared data access, not all possible Rust
effects. Do not use it to dispatch arbitrary callbacks onto worker threads.

## Verification

`cargo test -p engine_core --test system_access --locked` covers permitted access,
ignored forbidden operations, missing-entity reads, hierarchy access, invalid
declarations, all three callback stages, conflict reporting, catalog compatibility
and exact JSON save continuation. The combined fixture is exercised by
`node scripts/check-entity-lifecycle.mjs NEW_OUTPUT_DIRECTORY --data-primitives` alongside change
tracking, relationships and spatial queries, in native Rust and Node Wasm.
