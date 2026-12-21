# Scoped scalar value modifiers

`engine_core::value_modifiers` supplies typed, bounded scalar values whose base
is separate from temporary contributions. Game systems explicitly read the
resolved value and pass it to their existing movement, animation or other
subsystem adapters. The ledger does not write components, alter physics authority,
run effects or decide game rules.

For example, sprint and a slowing effect can contribute separate multipliers to
movement speed. Cancelling sprint removes its multiplier while the slowing effect
remains. Changing the base speed during either effect updates the base directly;
removal never restores an obsolete saved copy of it.

## Registration and use

Install `OwnershipScopesPlugin` and `ValueModifiersPlugin`, then register a Rust
marker with a versioned name and scalar bounds. Registration is part of the
application catalog. Markers require no callbacks, serialization implementation
or gameplay dependencies.

```rust,ignore
use engine_core::{Plugin, scopes::OwnershipScopesPlugin, value_modifiers::*};
struct MoveSpeed;
OwnershipScopesPlugin.build(&mut builder)?;
ValueModifiersPlugin.build(&mut builder)?;
builder.register_scalar_value::<MoveSpeed>(
    "game.move_speed@1",
    ScalarValueSpec {
        base_min: 0.0, base_max: 100.0,
        resolved_min: 0.0, resolved_max: 200.0,
    },
)?;

let actor = world.entity_lifetime(actor_id).ok_or("Missing actor")?;
let speed = world.create_scalar_value::<MoveSpeed>(&actor, 10.0)?;
let sprint = world.create_scope(&actor, None)?;
let slow = world.create_scope(&actor, None)?;
world.add_scoped_value_modifier(&speed, &sprint, ScalarModifier::Multiply { factor: 2.0 })?;
world.add_scoped_value_modifier(&speed, &slow, ScalarModifier::Multiply { factor: 0.5 })?;
assert_eq!(world.scalar_value(&speed)?.unwrap().resolved, 10.0);
world.set_scalar_base(&speed, 12.0)?;
world.cancel_scope(&sprint)?;
assert_eq!(world.scalar_value(&speed)?.unwrap().resolved, 6.0);
world.release_scope(&sprint)?;
```

`resolved_scalar_value(&id)` returns the cached scalar without allocating a
contribution report; use it in gameplay loops. `scalar_value(&id)` returns the
full inspection report, including contribution ownership and the winning override.
Both return `None` after a value has been removed.

Store typed value handles and modifier handles in registered game state when
needed across saves. Handles identify a scene-local monotonic serial, not an ECS
slot or entity label. Removing a value and recreating it never revives its old
handle. IDs are local to a scene checkpoint lineage, not portable references
between unrelated runs that happen to use the same scene. Multiple values of one
registered kind may belong to an entity; game state keeps their distinct handles.

## Resolution order and numeric contract

Resolution always starts from the current base:

1. Apply additive contributions in ascending modifier-ID order.
2. Apply multiplicative contributions in ascending modifier-ID order.
3. If overrides exist, use the highest priority override. The oldest retained
   modifier ID wins an equal-priority tie.
4. Clamp the result to the registered resolved range.

An override replaces the arithmetic result; it does not become a new base for
multipliers. Lower-priority overrides remain present and become effective when a
winner is removed. Additions and multipliers still exist while an override wins.
Inspection exposes the base, resolved result and retained contributions so authors
can explain the result rather than guessing which effect last wrote a field.

All serialized scalar numbers must be finite and within the engine's JavaScript
safe numeric magnitude (`MAX_SCALAR_MAGNITUDE`, 9,007,199,254,740,991). Each
arithmetic operation saturates to that magnitude
before the next operation, and zero is canonical positive zero. This is a defined
ordered calculation, not an associative or unlimited-precision sum/product.
In particular, saturation followed by a multiplier can differ from a final-only
clamp. Cancellation and removal cannot fail from arithmetic overflow.

Base writes outside the registered base range are rejected, not silently clamped.
The resolved range may differ from the base range. Modifier operands are validated
against the shared numeric bounds; only the final result uses the registered
resolved range. Bounds and ordering participate in the discoverable contract.

## Lifetimes and mutation

Every value pins its target entity incarnation. Every modifier pins a live scope
and that scope's owner incarnation. The scope owner may differ from the target:
one entity can own an effect applied to another. Destroying and recreating either
UUID does not retarget historical records to its replacement.

Cancelling a scope immediately removes its contributions, including contributions
on other entities' values, and recursively handles child scopes. Unrelated
contributions remain. Removing a value removes its own contributions without
cancelling their scopes or affecting other values. Modifier removal is explicit;
there are no timer-driven expirations or implicit activation rules. Use existing
scoped timers and game logic for duration policy.

At each accepted boundary, including paused calls, expired scope owners and value
targets are settled before deferred work and again after deferred destruction.
Zero-time edits and restore do not perform cleanup. Retained observations can
therefore describe an expired owner awaiting its boundary; stale owners cannot
admit new work. Invalid input calls do not advance cleanup.

Creation, base updates and modifier admission validate before publication. Failed
operations preserve the previous ledger and serial counters. Cancelled modifiers
are removed rather than retained as terminal receipts, so they do not require an
acknowledgement before releasing their scope. Timers and jobs attached to that
scope still retain their own acknowledgement requirements.

## Saves, bounds and access

The scene-local ledger saves value identities, bases, target incarnations,
modifier identities, operations and scope bindings. Restore validates those
bindings and the registered kinds without executing gameplay or cleanup.
Independent scene runs and entity-only travel do not share this ledger.

The initial bounds are 32 registered scalar kinds, 256 retained values, 1,024
modifiers overall, 64 modifiers per value and 1 MiB for the serialized ledger.
Registered names are versioned identifiers of at most 128 bytes. Capacity is explicit; the engine
never evicts another effect to make room. This first primitive supports scalar
numbers. Vector/quaternion blends, curve evaluation, stat dependencies and effect
stacking policies belong to other contracts or game code.

Checked callbacks use the explicit `$values` capability. Reads inspect
values; writes mutate the ledger. Live-owner admissions additionally declare
entity access, and scoped modifier admission declares scope access. `$scopes`
write continues to authorize broad cancellation of attached work. These are
trusted serial-system access declarations, not per-entity security boundaries.

## Verification

```sh
CARGO_BUILD_JOBS=2 cargo test -p engine_core --locked \
  --test value_modifiers --test value_modifiers_fixture
node scripts/check-value-modifiers.mjs test-results/NEW-VALUE-MODIFIERS-PROOF
```

The eight-case engine-only fixture compares complete native/Node-Wasm snapshots,
checkpoints and eight restored continuation boundaries per case. Checkpoints and
retained typed handles pass through actual JSON text serialization and parsing. It uses the shared SDK target, two Cargo
jobs and compressed traces, with no game project or separate compiler cache.

The [recorded acceptance](../evidence/value-modifiers-acceptance.json) includes 16 focused
tests (15 integration tests and the shared fixture), 56 scope/access regressions,
16 core unit tests, exact scalar/scope/motion native-Wasm checks, both Clippy
routes and matching CLI/web builds. It also records the retained evidence and
measured cleanup of idle generated test executables.
