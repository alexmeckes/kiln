# Deterministic gameplay scripting & rules

The engine ships two complementary, opt-in, hot-reloadable gameplay authoring
layers inside `engine_features` so designers and coding agents can iterate on
entity logic without recompiling Rust or sacrificing bit-exact native / `wasm32`
determinism:

1. **Declarative Rules (`RulesPlugin`, `engine.rules@1`)** — JSON-authored
   trigger / condition / action lists for lightweight state machines, triggers,
   and counters (`crates/engine_features/src/rules.rs`).
2. **Deterministic Script VM (`ScriptPlugin`, `engine.script@1`)** — a
   zero-dependency, fuel-bounded, compiled-AST scripting language with
   `libm`-backed math, persistent checkpointed variables, signals, and Studio
   editing (`crates/engine_features/src/script_vm/`, `web/script-panel.js`).

Both plugins are **opt-in**: installing `FeaturesPlugin` alone does not alter
the default component catalog hash or save schema.

---

## 1. Deterministic Script VM (`ScriptPlugin`)

### Plugins & registration

- `ScriptTypesPlugin`: registers the `engine.script@1` component schema,
  `engine.script_state@1` resource schema, and compile-time syntax validation
  at scene admission time (reporting line/column diagnostics before the scene
  ever steps).
- `ScriptPlugin`: installs `ScriptTypesPlugin`, registers the
  `features.script_vm` fixed-tick system, and installs the checkpoint restore
  validator so tampered or over-limit script state is rejected deterministically.
  It also enables `engine.previous_actions@1` so a button held across a save
  and restore cannot trigger `input_pressed` twice. Games can explicitly call
  `enable_action_edges()` in either plugin order. This changes the scripted
  resource catalog. Rebuild native and Wasm together and record new exact
  checkpoints and replay hashes for the new build.

### Component & checkpointed resource

- **Component `engine.script@1` (`ScriptComponent`)** (`#[serde(deny_unknown_fields)]`):
  - `enabled: bool` — disables execution without discarding source or persisted vars.
  - `source: String` — UTF-8 script source, capped at `16_384` bytes.
  - `fuel_limit: u32` — per-entity per-tick instruction fuel budget; default
    `4_096`, validated in `64..=16_384`.
  - `params: BTreeMap<String, ScriptValue>` — up to `32` authored parameters
    read via `get_param(key, default)`.
- **Resource `engine.script_state@1` (`ScriptState`)**:
  - `entity_vars: BTreeMap<String, BTreeMap<String, ScriptValue>>` — per-entity
    persistent variables surviving across ticks, `F6` hot-reloads, and
    checkpoints.
  - `globals: BTreeMap<String, ScriptValue>` — shared cross-entity variables.
  - `signals` / `next_tick_signals` — zero-cycle next-tick signal delivery.
  - `last_fuel_used` — fuel consumed on the most recent tick.
  - `last_events` / `last_errors` — bounded execution receipts (including
    `"script_fuel_exhausted"` on runaway loops).

### Language syntax & value types

Values are strictly deterministic and reject `NaN` / `Infinity` cleanly:

- `Null`, `Bool(bool)`, `Int(i64)`, `Float(f64)`, `Str(String)` (bounded),
  `Vec2([f64; 2])`, `Vec3([f64; 3])`.

Statements & operators:

- Bindings & assignment: `let x = expr;`, `x = expr;`
- Control flow: `if cond { ... } else { ... }`, `while cond { ... }`,
  `for i in start..end { ... }`, `break;`, `continue;`
- Functions: `fn name(a, b) { ... return expr; }` (call stack capped at
  `MAX_CALL_DEPTH = 32`)
- Comments: `// single-line comment`
- Operators: `+ - * / %` (with `vec2`/`vec3` component operations and explicit
  divide-by-zero errors), `== != < <= > >=`, `&& || !`, unary `-`, and vector
  field access `.x`, `.y`, `.z`.
- Syntax limits (reported as `line:col` parse errors): blocks, parentheses,
  calls, and unary operators nest at most `MAX_AST_DEPTH = 64` levels; one
  expression tree is at most `MAX_EXPR_DEPTH = 512` levels tall, where each
  operator in a chain such as `a + b + c` adds a level (split longer chains
  across statements); a call takes at most `MAX_CALL_ARGS = 255` arguments.

### Deterministic `libm` math builtins

All transcendental and vector helpers use `libm` so native and `wasm32`
execution remain bit-for-bit identical:

- Scalar math: `sin`, `cos`, `tan`, `atan2`, `sqrt`, `abs`, `min`, `max`,
  `clamp`, `lerp`, `smoothstep`, `move_toward`, `deg_to_rad`, `rad_to_deg`,
  `floor`, `ceil`, `round`, plus easing & angular helpers
  `ease_in(t)` (quadratic `u^2`, `t` clamped to `[0, 1]`), `ease_out(t)`
  (`1 - (1 - u)^2`), `ease_in_out(t)` (exact polynomial cubic ease-in-out),
  `sign(x)` (`-1`, `0`, or `1`, canonicalizing `-0.0` to `0.0`),
  `wrap(x, lo, hi)` (deterministic modular wrap into `[lo, hi)` via
  `libm::floor`, rejecting `lo >= hi`), and
  `move_toward_angle(current_rad, target_rad, max_delta)` (shortest-arc angular
  step across the `±π` seam), plus damping, remap & interpolation
  helpers `inverse_lerp(a, b, x)` (`(x - a) / (b - a)`, rejecting `a == b`),
  `remap(x, in_lo, in_hi, out_lo, out_hi)` (linear range map, rejecting
  `in_lo == in_hi`), `damp(current, target, rate, dt)` (frame-rate-independent
  `1 - libm::exp(-rate * dt)` exponential smoothing), `lerp_angle(a, b, t)`
  (shortest-arc angular interpolation across `±π`), `ping_pong(t, length)`
  (deterministic `[0, length]` triangle wave), and `fract(x)` (`x - libm::floor(x)`
  in `[0, 1)`) (`lerp` and `move_toward` also accept matching
  `vec2`/`vec3` operands; `smoothstep(edge0, edge1, x)` uses a Hermite S-curve
  and handles equal or inverted edges cleanly without NaN).
- Vector math: `vec2(x, y)`, `vec3(x, y, z)`, `len(v)`, `vec_length(v)`,
  `dot(a, b)`, `normalize(v)` (zero- and NaN-safe: returns the zero vector when
  length `< 1e-6`), `reflect(v, normal)` (2D/3D reflection across normalized
  `normal`; returns `v` if `normal` length `< 1e-6`), `angle_between(a, b)`
  (radians in `[0, pi]` via `libm::acos`, returning `0.0` if either vector is
  zero), `distance_2d(ax, az, bx, bz)` / `distance_2d(vec2_a, vec2_b)` (`libm::hypot`),
  and vector motion helpers `lerp_vec2(a, b, t)`,
  `lerp_vec3(a, b, t)`, `move_toward_vec2(current, target, max_delta)`, and
  `move_toward_vec3(current, target, max_delta)` (`libm::sqrt`, snapping cleanly
  when `dist <= max_delta`, rejecting negative `max_delta` or non-finite values),
  plus deterministic geometry & hit-test builtins
  `angle_diff(a, b)` (shortest signed angular delta `b - a` wrapped into
  `(-π, π]`, canonicalizing `-0.0` to `0.0`), `point_in_rect(px, py, rx, ry, rw, rh)`,
  `point_in_circle(px, py, cx, cy, r)`, `circles_overlap(x1, y1, r1, x2, y2, r2)`,
  `aabb_overlap_2d(ax, ay, aw, ah, bx, by, bw, bh)`, and
  `closest_point_on_segment_2d(px, py, ax, ay, bx, by)` (returns clamped `vec2`
  projection onto segment `AB`, handling degenerate `a == b` cleanly and
  rejecting negative sizes/radii or non-finite inputs).

### Engine host builtins

In a scripted project, give each control a logical name in an `engine.input_map@1`
binding. Use the same name in your script and scenario actions. For example, a
[keyboard binding for `flare`](controller-input.md#naming-an-action-in-a-scripted-game)
lets a script call `input_pressed("flare")`. Run `kiln discover --kind action` to
check the current scene's names.

| Builtin | Purpose |
| --- | --- |
| `tick()` / `dt()` | Current fixed tick index and fixed step delta in seconds. |
| `get_pos()` / `set_pos(x, y, z)` / `translate(dx, dy, dz)` | Read or mutate the entity's transform deterministically. |
| `get_var(key, default)` / `set_var(key, value)` | Per-entity persistent variables stored in `engine.script_state@1`. |
| `get_global(key, default)` / `set_global(key, value)` | Scene-wide shared variables in `engine.script_state@1`. |
| `get_param(key, default)` | Read authored parameter from `engine.script@1.params`. |
| `input_pressed(name)` | True on the first tick of a new press. A held button stays held across checkpoint restore. |
| `input_down(name)` / `action_pressed(name)` | True on every tick where the action value is at least 0.5. |
| `action_value(name)` | Read the logical action value for the current tick. |
| `is_pressed(action)` / `get_input_axis(neg_action, pos_action)` | Ergonomic input helpers: `is_pressed` tests `action_value(action) > 0.5`; `get_input_axis` returns `(action_value(pos) - action_value(neg)).clamp(-1.0, 1.0)`. |
| `emit_signal(name)` / `has_signal(name)` | Broadcast and inspect next-tick signals without ordering cycles. |
| `emit_event(name, value)` | Append a structured script event receipt for telemetry or tests. |
| `set_active(bool)` / `despawn_self()` | Toggle activation or schedule entity removal cleanly. |
| `entity_id()` / `get_entity_pos(id)` / `set_entity_pos(id, x, y, z)` | Query current entity UUID and read or update another entity's position (`Null`/`false` if missing). |
| `distance(a, b)` / `find_nearest_entity(name_prefix, max_radius)` | Compute deterministic distance between `Vec2`/`Vec3`/entity IDs, or scan active entities in ascending-UUID order (excluding self, ascending-UUID tie-break) within `max_radius`. |
| `get_rotation()` / `set_rotation(yaw_rad)` / `set_rotation_euler(rx, ry, rz)` | Read yaw radians or set deterministic `libm`-backed Y-axis / Euler rotation quaternion. |
| `get_scale()` / `set_scale(x, y, z)` | Read or mutate entity scale (`Vec3`). |
| `play_cue(name)` | Record a bounded `ScriptCueRequest { entity_id, cue, tick }` in `ScriptState::last_cues` and dispatch to `AudioMixer` when registered (without requiring `AudioPlugin`). |
| `rand_f32(seed)` / `rand_range(seed, min, max)` / `rand_int(min, max)` | Deterministic SplitMix64 RNG returning `[0.0, 1.0)`, `[min, max)`, or an inclusive integer roll in `[min, max]` (rejecting `min > max`, zero hidden RNG state, bit-exact native/`wasm32` parity). |
| `cooldown_ready(name, interval_ticks)` | Deterministic per-entity tick-stamped cooldown stored in `ScriptState::globals` under `"__cd:<entity_id>:<name>"`; returns `true` and records `current_tick` on first use or when `current_tick - last_tick >= interval_ticks`, surviving checkpoints bit-for-bit. |
| `entity_count()` | Total number of entities carrying `engine.transform3d@1` in the world snapshot. |
| `count_entities_in_radius(x, y, z, radius)` | Count of active entities (excluding self) within Euclidean `radius` of `(x, y, z)` (also accepts `(vec3, radius)`). |
| `find_entity_in_radius(x, y, z, radius, index)` | Return the `index`-th nearest active entity UUID (excluding self) within `radius`, ordered deterministically by `(distance, uuid)`, or `Null` if out of range (also accepts `(vec3, radius, index)`). |
| `look_at(tx, ty, tz)` | Update the entity's quaternion rotation via `libm` so local `-Z` faces `(tx, ty, tz)` (gimbal- and NaN-safe; zero-distance targets are a no-op; also accepts `(vec3)`). |
| `find_entity_by_label(label)` / `get_label(entity_id)` | Look up the lowest-UUID entity matching an authored `label` (`Null` if missing) or read an entity's authored label (`Null` if unlabeled/unknown) in deterministic `BTreeMap` order. |
| `distance_to(other_entity_id)` | Deterministic 3D distance via `libm::sqrt` from the current entity to `other_entity_id` (`-1.0` if missing or lacking a transform). |
| `move_toward_entity(other_entity_id, max_step)` | Advance the current entity toward `other_entity_id` by at most `max_step` meters (`max_step >= 0`); returns `true` when already within `1e-5` or arrived on this tick, `false` while still moving or if target is missing. |
| `get_var_or(key, default)` | Read `ScriptState::globals[key]` if present, otherwise return `default` without mutating state. |
| `get_parent([entity_id])` / `get_children_count([entity_id])` | Read-only hierarchy queries: return the canonical parent UUID (`Null` if root/unknown) or direct child count for `self` (0 args) or `entity_id` (1 arg). |
| `has_component([entity_id,] kind)` | Component presence check: return `Bool` whether `self` (1 arg) or `entity_id` (2 args) holds component kind `kind`. |
| `get_entity_rotation(entity_id)` / `get_entity_scale(entity_id)` | Cross-entity transform reads matching `get_rotation()` / `get_scale()` representation (`Null` if missing or lacking transform). |
| `is_active([entity_id])` | Activation query: return `Bool` whether `self` (0 args) or `entity_id` (1 arg) is currently active (`false` if missing/inactive). |
| `count_entities_with_component(kind)` | Component query: return `Int` count of live active entities holding component kind `kind`. |
| `find_nearest_with_component(kind[, max_dist])` | Component query: return canonical UUID `Str` of the nearest other active entity holding `kind` within optional `max_dist` (ascending-UUID tie-break, `Null` if none). |
| `set_color(r, g, b)` / `set_emissive(r, g, b)` / `set_sprite_tint(r, g, b, a)` | Visual mutators: update the current entity's `Shape`/`Material` base color (`[0.0, 1.0]`), `Material` emissive RGB (`[0.0, 10.0]`), or `Sprite` tint RGBA (`[0.0, 1.0]`), rejecting non-finite inputs and returning `Bool` whether a target component was updated. |
| `set_ui_text(entity_id, text)` | HUD mutator: update an active target entity's `UiText` string (`<= MAX_SCRIPT_STRING_BYTES` valid UTF-8), returning `Bool`. |
| `ray_hits_sphere(ox, oy, oz, dx, dy, dz, cx, cy, cz, radius)` | Analytical 3D ray-sphere intersection via `libm::sqrt`: returns nearest non-negative hit distance along normalized direction (`-1.0` on miss, `0.0` if origin inside sphere; rejects non-finite, zero-length dir, or negative radius). |
| `ray_hits_aabb_2d(ox, oy, dx, dy, min_x, min_y, max_x, max_y)` | Analytical 2D slab ray-AABB intersection: returns nearest non-negative hit distance along normalized direction (`-1.0` on miss, `0.0` if origin inside box; rejects non-finite, zero-length dir, or `min > max`). |
| `trigger_camera_shake(intensity)` | Camera feel trigger: adds bounded quadratic trauma (`0.0..=1.0`, rejecting non-finite or out-of-range values) to active `engine.camera_shake2d@1` (`CameraShake2d`) and `engine.camera_shake3d@1` (`CameraShake3d`, `crates/engine_features/src/camera_shake3d.rs`) rigs, returning `Bool` whether any shake rig was triggered. |

### Fast script validation & dry-run (`kiln script-check`, MCP `engine_script_check`, & `POST /api/script-check`)

Before launching a full game or committing scene edits, use `kiln script-check`,
MCP `engine_script_check`, or the live `kiln serve` HTTP route
`POST /api/script-check` to validate syntax, parameter bounds, and fuel consumption
without starting the game. These entry points share
[`script_check.rs`](../../crates/engine_cli_inspect/src/script_check.rs).

Inline source and file checks use an isolated entity at the origin. Scene
checks and `kiln health` run each script independently with authored entity
IDs, labels, parents, transforms and HUD text components. The script can look
up a neighbor and change text in its private copy. Other scripts and game
systems stay idle. Use a scenario to test shared state, input and interactions.
Set `--dry-run-ticks 0` to check syntax and bounds only.

- CLI/MCP accepts `--file <PATH>`, `--source <CODE>`, `--scene <SCENE_JSON>`
  (validating every `engine.script@1` component in one scene), or
  whole-project `--all-scenes` (MCP `engine_script_check` `"all_scenes": true`,
  HTTP `POST /api/script-check` `{"all_scenes": true}`, reusing bounded
  multi-scene discovery to validate every discovered project scene in one
  zero-compile pass); `POST /api/script-check` accepts `{ source,
  dry_run_ticks, fuel_limit }`, `{ scene_path }`, or `{ all_scenes: true }` and
  returns a structured `ScriptDryRunReport` / aggregated `all_scenes` envelope.
- Optional `--dry-run-ticks <N>`, `--fuel-limit <N>`, and `--compact` return a
  structured `ScriptDryRunReport { valid, diagnostics, source_bytes,
  fuel_limit, ticks_run, total_fuel_used, max_tick_fuel, events, signals, cues,
  vars, final_pos }`.

### Fuel safety, AST cache & `F6` hot-reload

- **Fuel & call-depth guards**: every statement, loop iteration, and operator
  decrements the entity's fuel counter (`64..=16_384`), and recursive calls cap
  at depth `32`. An infinite `while true {}` loop halts deterministically with
  `"script_fuel_exhausted"` rather than stalling the simulation thread.
- **Compiled AST cache**: parsed ASTs are cached by `(entity_id, source_hash)`
  so steady-state 60 Hz ticks never re-parse unchanged scripts.
- **Live hot-reload (`F6`)**: when running native desktop play with
  `engine play --hot-reload` (see
  [desktop hot-reload](../guides/desktop-exports.md#live-scene-hot-reload-development)),
  editing `engine.script@1.source` in the scene JSON and pressing `F6`
  re-validates and re-parses the modified script immediately while preserving
  persistent `entity_vars` in `engine.script_state@1`.

### Studio visual script editor (`web/script-panel.js`)

In Browser Studio, open the **Scripts** bottom tab (`#script-panel`) to author,
validate, and hot-apply `engine.script@1` components on the selected entity:

- Includes four ready-to-use presets (**Orbiting Turret**, **Boss Wave
  Director**, **Dash + Stamina**, **Patrol Guard**) plus composable snippets
  including `label_pursuit_guard` (`find_entity_by_label`, `distance_to`,
  `move_toward_entity`, `look_at`, `get_var_or`).
- Displays live UTF-8 byte count (`<= 16,384` B), line count, and estimated
  per-tick fuel usage alongside client-side delimiter/bounds validation and an
  interactive **Check & Dry-Run** button that invokes the live server Rust VM
  via `POST /api/script-check` when connected (gracefully falling back to
  `runLocalScriptQuickCheck` when offline, labeled `Server VM` vs
  `Local Quick-Check`), showing line/col errors, `max_tick_fuel / fuel_limit`
  utilization bar, emitted event/signal/cue counts, pass/fail badge, and a
  built-in VM v2–v13 builtin reference cheatsheet.
- Commits changes through guarded Studio document operations (`component.add`
  or field-level `component.set` with `expected` guards), preserving undo
  history and optimistic concurrency checks.

---

## 2. Declarative Gameplay Rules (`RulesPlugin`)

For compact data-only triggers that do not need full expression control flow,
`RulesPlugin` (`crates/engine_features/src/rules.rs`) provides bounded JSON
rules evaluated in ascending entity UUID and declared rule order:

- **Component `engine.rules@1` (`RuleSet`)**: up to `32` rules per entity
  (`256` rule entities max), each with up to `8` conditions (`RuleCondition`)
  and `8` actions (`RuleAction`), optional `cooldown_ticks` (`<= 216_000`), and
  trigger comparisons (`CompareOp`: `eq`, `ne`, `lt`, `le`, `gt`, `ge`).
- **Resource `engine.rules_state@1` (`RulesState`)**: checkpoint-serialized
  flags (`<= 256`), integer stats (`<= 256`), signals (`<= 256`), per-rule
  tracked keys (`<= 512`), and recent firing receipts (`<= 64`).
- **Opt-in plugins**: `RulesTypesPlugin` and `RulesPlugin` follow the same
  zero-impact-on-`FeaturesPlugin` isolation contract as `ScriptPlugin`.

---

## 3. Verification

- Script VM & rules unit tests:
  `cargo test -p engine_features --lib --locked -j2`
- `kiln script-check` CLI & MCP tests:
  `cargo test -p engine_cli --lib --locked -j2 -- script_check`
- `wasm32` compilation check:
  `cargo check -p engine_features --target wasm32-unknown-unknown --lib --locked -j2`
- 3D scripting vertical-slice showcase (`examples/sky-citadel/`):
  `cargo test --manifest-path examples/sky-citadel/game/Cargo.toml --offline --locked -j2`
- Browser Studio Script Editor, Post-FX & Curve Inspector host check:
  `node scripts/check-studio-script-fx.mjs`
