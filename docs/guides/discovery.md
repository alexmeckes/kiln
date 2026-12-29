# Focused application discovery

Use `kiln discover`, MCP `kiln_discover`, or HTTP `POST /api/discover` to find the
selected application's contracts. All three call `Project::discover`. From a game
directory, try these lookups.

```sh
kiln discover --kind action
kiln discover --search checkpoint
kiln discover --name branch
kiln discover --name project.apply
```

Both `apply` and its JSON method `project.apply` resolve to the same `apply`
contract in `get` and `get_many`. Exact names take priority. Use `test-suite`
to list declared scenarios in scripted and native projects and `test --compact`
to run them. Scripted tests run without a build.

A scripted project reads its entry scene and registers the same plugins and
action ranges as the simulation without starting the game. Action rows show
registered names bound in input maps or referenced by literal calls in scripts.
The list description distinguishes these sources. An exact lookup with
`--kind action --name ACTION` returns the original runtime descriptor.
Computed names may be invisible to static inspection. A binding alone does
not prove a move has an effect.
Use [branch](playtest-recording.md#compare-moves-from-one-checkpoint) to check it.

`kiln context --scene PATH` can also inspect another scene. Its `entry_scene`
lists `input_actions`, `script_action_reads`, `script_state_paths` and explicit
entity roles, with truncation flags on bounded lists. These are authored
references. Read a scenario to see which fields exist at a particular moment.

A Rust project uses the selected application factory and does not scan scenes.
It needs a current native build. If you see `build_not_fresh`, check
`kiln build-status --project ROOT` and build explicitly when needed.
Discovery never compiles, changes build selection, recovers transactions, runs
game startup, steps simulation or publishes content.

After a Rust edit, [native authoring](native-authoring.md) can explicitly compile
only the native application and call this same discovery contract. It returns a
native context for subsequent guarded scene edits without selecting a browser
publication. This is a separate opt-in route; ordinary `discover` stays read-only.

For target-aware source checks, discover the `doctor` operation and run
[`engine doctor`](project-doctor.md). Discovery itself only inspects contracts.

## Find a contract, then read only what you need

List matching names and short descriptions:

```json
{"operation":"list","kind":"component","search":"sprite","limit":10}
```

Omit `kind` to search all categories. Kinds are `component`, `resource`, `action`,
`system`, `startup`, `operation`, `recipe`, `numeric_type`, `host_channel` and `extension`. Search matches names
and descriptions without case sensitivity; it is a text filter, not semantic search.
The response includes `rows`, `matched_count` and `next_cursor`. Each row identifies
its kind, exact name and descriptor revision. Shortened descriptions explicitly set
`description_truncated`; schema data is never shortened into a success response.
`numeric_type` lists `engine.bignum@1` (its schema, UI tokens and assertion form)
only for applications that call `enable_big_numbers`; see [big numbers](../reference/big-numbers.md).
`host_channel` lists each registered and reserved host channel (`engine.platform@1` among them) with its
entity, per-step message bound and admission point; `extension` lists each registered extension descriptor
(`engine.platform_manifest@1`, `engine.platform_services_contract@1`). Both appear only when the application
registers one, so a bare application lists neither. See [platform services](../architecture/platform-services.md#agent-discovery).

Fetch an exact registered descriptor:

```json
{"operation":"get","kind":"component","name":"engine.transform3d@1"}
```

For a smaller field description, supply a JSON pointer:

```json
{
  "operation":"get",
  "kind":"component",
  "name":"engine.transform3d@1",
  "pointer":"/fields/translation",
  "catalog_revision":"COPY_THE_OBSERVED_CATALOG_REVISION"
}
```

Replace the placeholder with the original response's `catalog_revision`. Pointer
escaping follows RFC 6901 (`~0` for `~`, `~1` for `/`); an empty pointer returns
the whole descriptor. Missing names and pointers fail explicitly, including a
bounded set of available child pointers when applicable. Large descriptors can
be inspected in smaller exact subtrees; the engine never substitutes a partial
schema without saying so.

Error hints include at most eight child pointers and report truncation. If a
large descriptor has additional unknown branches, use the legacy full schema
interface for exhaustive enumeration; child-pointer pagination is not provided.

Discover request contracts using their public CLI spelling:

```json
{"operation":"get","kind":"operation","name":"tiles"}
```

The operation category covers JSON-request contracts, including `branch`, `why`, `playtest`, `apply`,
`transact`, `query`, `change`, `asset-pipeline`, `ui-layout`, `ui-layout-batch` and `discover`.
It is not a list of every CLI command. Describing an operation does not execute
it or imply that the described operation is read-only. For example, transactions
publish source edits and change preparation can retain candidate records.

Recipe descriptors expose executable engine compositions, including prerequisites,
availability in the selected application, wiring rules and preparation operations.
Start with `{"operation":"list","kind":"recipe"}`; the
[controllable character recipe](controllable-character.md) remains discoverable
even when its opt-in plugin is absent. The [interaction recipe](interaction-recipe.md)
adds explicit target selection and typed completion calls. Read `available` before
preparing either recipe.

## Identities and pagination

Every successful response includes:

| Field | Meaning |
| --- | --- |
| `validation_catalog` | The selected application's authoring validation identity |
| `runtime_catalog_revision` | Canonical hash of the registered runtime catalog |
| `catalog_revision` | Discovery identity covering the catalogs and operation contracts |
| `descriptor_revision` | On rows and detail results, the exact selected descriptor's identity |

Pass `next_cursor` back with the same `kind` and `search`. The cursor binds both
the complete discovery catalog and the selection. Changing the page size is
allowed. Changing the selection or catalogs rejects the cursor; start a new
observation and reconsider dependent work. Supplying `catalog_revision` on a
detail request similarly rejects a changed catalog instead of quietly combining
old search results with a new contract.

Discovery identities are not document revisions. Before publishing a scene edit,
inspect the destination or query the authored sources and retain those original
document/catalog guards. A discovery result never grants permission to refresh
stale authoring guards.

## What the metadata means

- Component descriptors are the registered engine contract. They are not all
  JSON Schema, and omitted fields do not imply a required field or a default.
- Resource `initial` values are registered runtime defaults, not observed live
  state or automatically valid authoring templates.
- `system` and `startup` rows retain their zero-based `declaration_index` even
  though discovery sorts rows for stable pagination. This is registration order;
  the `before`/`after` constraints determine execution order when a runtime is
  built. Access declarations are advisory unless the descriptor explicitly has
  `access_enforcement: "checked"`. Checked callbacks receive the restricted
  typed API described in [system access](../architecture/system-access.md); this does not sandbox
  Rust globals/interior mutability or establish parallel execution safety.
- A pointer result is an exact fragment. References within it may still require
  the containing contract; it is not necessarily a standalone schema.
- Custom game registrations come from the selected application's factory. The
  engine does not silently substitute the bundled arena's types.

## Bounds and compatibility

Requests are limited to 16 KiB and compact operation results to 64 KiB. Transport
envelopes and pretty-printed CLI output can be larger. Lists default to 25
rows and allow at most 100, with whole-row pagination when the byte budget is
reached. Search, name and pointer sizes are bounded. Inspect the response's
`limits` and the discovered `discover` request schema for exact constraints.
An oversized exact detail returns `discovery_limit`; it does not truncate data.

Existing `schema`, `engine_schema`, `/api/schema` and project discovery remain
available with their existing full responses and build behavior. MCP's initial
tool list still carries its ordinary inline input schemas. Focused discovery
reduces subsequent contract lookups, not that initial tool-list cost.

For verification, run `cargo test -p engine_cli --test it --locked -- discovery::` and
the discovery module's unit tests. Preserve transport parity, exact descriptor
equality, custom application isolation, stale cursor/build rejection, no startup
or source mutation, and explicit overflow behavior when extending this API.

The `objective_game_flow2d@1` recipe is also discoverable when its opt-in plugin
is absent. It describes objective sources, prerequisites, run phases, restart
semantics and `prepare_game_flow` / `validate_game_flow` through `character`. See
[objective/game-flow authoring](objective-game-flow.md).
