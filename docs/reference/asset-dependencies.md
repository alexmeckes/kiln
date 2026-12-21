# Declared component asset dependencies

Plugins declare which authored component fields contain immutable asset IDs.
The selected application's registry supplies the same bounded resolver to scene
validation, dependency inspection, tracked reimport and export. Game-specific
field names stay in the game plugin; the generic engine does not infer references
from strings that happen to look like hashes.

This contract covers authored component data. It does not scan resource defaults,
Rust constants, external files or assets chosen by arbitrary runtime code. A game
that creates sprites or sounds during startup must declare the authored fields
that supply those assets. A declaration identifies a dependency; an explicit
recipe binding separately grants reimport ownership of that field.

## Register a declaration

The public types live in `engine_model` and are reexported by `engine_core`:

- `AssetKind::{Mesh, Texture, Audio, MaterialProgram}` describes GLB, PNG/JPEG, WAV
  and validated material-program JSON content.
- `AssetPathSegment::field(name)` selects one required object field.
- `AssetPathSegment::optional_field(name)` skips an absent or null field and its
  remaining subtree. A present non-null value must satisfy the declared shape.
- `AssetPathSegment::array_items(max_items)` visits every array item in index order.
- `AssetPathSegment::object_values(max_entries)` visits every map value in sorted
  key order.
- `AssetReferenceDeclaration::new(kind, path)` combines a kind with those segments.

Call `EngineBuilder::register_component_asset_references` after registering the
component, once for that component. For example, after registering a campaign
configuration with `texture` and `sound` fields:

```rust
use engine_core::{AssetKind, AssetPathSegment, AssetReferenceDeclaration};

builder.register_component_asset_references(
    "example.campaign@1",
    vec![
        AssetReferenceDeclaration::new(
            AssetKind::Texture,
            [AssetPathSegment::field("texture")],
        ),
        AssetReferenceDeclaration::new(
            AssetKind::Audio,
            [AssetPathSegment::field("sound")],
        ),
    ],
)?;
```

A cue library declares all variants, including cues that never play:

```rust
AssetReferenceDeclaration::new(
    AssetKind::Audio,
    [
        AssetPathSegment::field("cues"),
        AssetPathSegment::object_values(128),
        AssetPathSegment::field("variants"),
        AssetPathSegment::array_items(16),
        AssetPathSegment::field("asset"),
    ],
)
```

Field names are literal. A field named `*` is not a wildcard; `/` and `~` are
ordinary characters in names and are escaped when a concrete JSON pointer is
returned. Collection traversal requires its explicit typed segment. A leaf must
be a 64-character lowercase SHA256 content ID. Empty selector paths, duplicate or
overlapping declarations and paths requiring incompatible container shapes are
rejected at registration.

`ComponentRegistry` exposes the same registration method for model-only callers.
`component_asset_references(component, &value)` and
`entity_asset_references(&entity)` return `ResolvedAssetReference` records with
`component`, component-relative escaped `field`, `asset_id` and `kind`. Failure
returns diagnostics rather than a partial dependency list. Resolution reads JSON
only; it neither opens asset files nor runs gameplay.

## Discovery, validation and identity

The component catalog exposes each declaration in
`components[component].asset_references`, alongside its ordinary fields and
constraints. Object descriptors without declarations have an empty array; legacy
non-object descriptors remain unchanged and cannot declare asset fields. The descriptor
key `asset_references` is reserved: inserting arbitrary schema JSON under that key
does not register dependencies. Use the typed API. Catalogs also publish
`asset_reference_limits`, including the resolver contract's semantic version.

Declarations are normalized before catalog publication, so registration order
does not change identity. Changing a kind, selector or bound changes the validation
and runtime catalogs. Rebuild the project's matching native/Wasm applications
after changing declarations. Existing exact checkpoints and prepared operations
retain their original identity rules; never substitute a newer catalog guard into
an already reviewed request.

Scene validation checks declared shapes and IDs alongside component validators.
Project admission additionally checks referenced content existence, integrity and
kind. Missing content, wrong kinds and malformed fields include the concrete
entity/component/pointer address. Mesh binding and device admission keep their
existing validation rules; a declaration does not waive those checks.

The asset pipeline observes declared references in its bounded scene and prefab
inventory, including dormant content. Reference bindings use the concrete
addresses returned by inspection. Only explicitly bound scene fields change;
unbound consumers keep their old immutable assets. Prefab-linked fields retain
the existing ownership restrictions. Export uses the same declarations for the
selected scene or reachable world's asset union. This is closure over the authored
declarations, not discovery of arbitrary assets requested later by game code.

Material programs add an explicit immutable texture closure during project
admission and export. Their `/program` scene field remains the guarded reimport
binding; textures inside program JSON are inspected through `engine material` and
are never presented as mutable scene fields. See [material programs](material-programs.md).

Built-in declarations cover material programs; mesh assets; optional material color, normal,
metallic/roughness and emissive maps; sprite and tilemap textures; level-map
tileset textures; audio sources; optional particle atlas textures; and every
audio-mixer cue variant. Lumen Tactics declares its campaign `texture` and `sound`
fields because startup uses them to create game objects and sounds. Its campaign
texture can therefore share a tracked atlas recipe with the built-in references.

## Bounds

| Contract | Limit |
| --- | --- |
| Declarations per component | 1–64 when registering |
| Selector depth | 1–16 segments |
| Literal field name | 256 bytes |
| Registered component name with declarations | 128 bytes |
| Array/map bound | Explicit 1–4,096 items/entries per selector |
| Resolved references | 4,096 per entity across all components |
| Visited JSON values | 65,536 per entity across all components |
| Concrete escaped pointer | 1,024 bytes |
| Project scene references | 10,000 |

Specific components use tighter bounds, such as 128 mixer cues and 16 variants
per cue. The existing project document, source, transaction and export limits
still apply. Exceeding a traversal budget fails the complete operation rather
than silently omitting dependencies.

## Reproduce evidence

[Recorded acceptance](../evidence/asset-dependencies-acceptance.json) covers 701 workspace
tests, exact native/Wasm comparisons, a fresh independent plugin export, Tactics'
single-transaction atlas reimport, and real browser render/save/load checks with
audio muted. It records the limits of each proof and retained failed attempts.

These commands create or check evidence; the command list is not a claim that a
particular run passed. Build the native CLI after freezing SDK source before
starting the compiled fixture harnesses. Every output directory must be new.

```sh
cargo test -p engine_model --test it --locked -- asset_references::
cargo test -p engine_core --test asset_references --locked
cargo test -p engine_features --test it --locked -- asset_references::
cargo test -p engine_cli --test it --locked -- declared_asset_dependencies::
cargo build -p engine_cli --locked
python3 scripts/check-declared-assets.py --output test-results/NEW_DECLARED_ASSETS_DIRECTORY
python3 scripts/check-asset-reimport.py --game tactics-game --output test-results/NEW_TACTICS_DIRECTORY --export
```

The Tactics harness explicitly binds the declared campaign texture in the same
recipe transaction as its built-in atlas consumers. It checks preserved scene
content, source/inventory conflicts, exact retries, runtime-spawned sprite texture
use, native/Wasm campaign state, save continuation and export inclusion. Actual
browser rendering remains a separate check. The earlier
[asset-pipeline acceptance record](../evidence/asset-pipeline-acceptance.json) is historical:
its Tactics proof required a separate game-configuration repair before this
declaration contract existed. That evidence is not relabelled as a new run.

## Optional selectors in material validation

An absent or null optional field ends that selector. The resolver checks the concrete JSON pointer limit even when the field is absent. For short paths it can establish that the escaped pointer fits without allocating it. Present fields still produce the complete escaped pointer for diagnostics and collected references.

Run `cargo run --locked -p engine_model --example material_asset_allocations` to check the empty-field allocation bound and measure the current Workshop materials. Across the 28 authored materials in the measured fixture, validation went from 309 allocations to 3 and reference collection from 313 to 7. These counts include collecting one result per material. The example also exercises explicit null, textured and invalid inputs.

## Nested selectors in UI styles

Validation and dependency collection reuse one buffer for the concrete JSON
pointer while traversing a component. Each collected reference retains its own
escaped field path. To measure both operations against Workshop’s three authored
UI styles and its theme, run
`cargo run --locked -p engine_features --example ui_asset_selector_allocations`.

On a native build, checking the three authored styles used 13 allocations
(342 requested bytes), down from 58 (888 bytes). Collecting their references
used four allocations, down from 49. With a face texture on each style, the
resolver returned all three paths and used 22 allocations, down from 79.
The example also checks null and invalid faces.
