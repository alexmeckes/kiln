# Material program authoring

A material program is an immutable UTF-8 JSON asset with
`format: "engine-material-program"` and `version: 1`. Import stores the exact bytes
at `assets/<sha256>.material`. General JSON, duplicate keys, unsupported declarations
and invalid WGSL are rejected. Programs declare up to 16 named scalar/vector
parameters, four named textures and 16 KiB of WGSL inside a 64 KiB document.
The shared `engine_assets::MaterialProgram` compiler defines the complete source
contract and returns diagnostics with JSON paths and source-relative WGSL locations.

`domain` defaults to `surface`. Explicit `domain: "post"` selects the
[screen color/depth interface](screen-effects.md) and binds through
`engine.render_pipeline@1.post.effects`. `inspect` accepts both domains;
`prepare`/`preview` target surfaces only.

A visible entity selects its program using `engine.surface@1`:

```json
{
  "program": "<immutable material program SHA-256>",
  "parameters": {"amount": 0.5}
}
```

The entity must also contain supported geometry or a [CPU particle/trail emitter](effect-materials.md). Effect owners accept fragment programs only; their surface also shades attached tails.
Optional [vertex programs](vertex-programs.md) share the same source, typed
parameters and publication workflow, with enforced conservative displacement bounds.

Parameter values are numbers or vectors of two to four numbers. They must match
the names and types declared by the program; unspecified parameters use defaults.
Project admission validates these bindings before a scene is published.

## Inspect, prepare and preview

`engine material --project ROOT --request request.json`, MCP `engine_material`
and `POST /api/material` share `Project::material`. `engine schema` and focused
`engine discover` publish the same request-schema provider. All three actions
require an existing scene. Manifest projects require a current selected application;
observation never builds it, runs game startup, steps a runtime or repairs pending
transactions.

Each request supplies a `source`:

```json
{"kind": "asset", "asset_id": "<material program SHA-256>"}
```

or an unpublished exact JSON string:

```json
{"kind": "inline", "source": "{\"format\":\"engine-material-program\",\"version\":1,\"parameters\":{},\"textures\":{},\"source\":\"fn material_effect(input: MaterialInput) -> MaterialOutput { return material_default(input); }\"}"}
```

Using a string preserves duplicate keys and source locations until the shared
compiler validates them. The asset ID always hashes the original UTF-8 bytes,
including whitespace; responses never silently canonicalize a source asset.

1. Send `{action:"inspect", scene, source}`. The response contains the parsed
   program, complete declared texture observations and the original
   `document_revision` and `validation_catalog`.
2. Send `{action:"prepare", scene, entity_id, source, parameters,
   document_revision, validation_catalog}` with those original guards. Preparation
   validates the complete candidate scene and all declared asset dependencies.
   It returns `candidate_component`, exact remove/add `operations`, and an
   `asset_import` descriptor containing the exact source bytes and expected hash.
3. Import `asset_import.source` as UTF-8 through the existing `assets.import`
   operation. Repeating the same import verifies and reuses the immutable blob.
   Importing never changes a scene.
4. Publish the returned operations through guarded `engine apply` or `transact`,
   retaining the original guards. A concurrent scene or catalog change requires
   a new inspection and reconsideration. Retry an uncertain scene publication
   with the same request ID and payload.

`action:"preview"` accepts the same guarded request as preparation. It additionally
returns an isolated renderer descriptor: program, surface parameters, texture
observations, unit-sphere geometry, camera and lighting. This does not execute the
GPU or mutate a live game. `preview.gpu_verified` is always `false`; successful
source compilation is distinct from device pipeline creation and rendered output.
A renderer can consume the descriptor to produce separate device evidence.

## Dependencies and reimport

`AssetKind::MaterialProgram` declares the surface's `/program` field. The program
JSON explicitly names texture SHA-256 IDs and color/data roles. Imports validate
texture existence, integrity and kind before publishing a program. Scene admission
and export repeat that validation, including texture declarations unused by the
shader. Missing or corrupted content cannot be concealed by an earlier successful
preparation. Only PNG/JPEG texture dependencies are allowed; programs cannot include
other programs or arbitrary URLs.

Export includes programs and their complete texture closure across every declared
world member, including inactive destinations and additive source scenes. The
closure is bounded by the existing scene asset-reference budget. The dependency
registry and project query expose mutable authored `/program` fields; `material
inspect` exposes a program's immutable texture dependencies. A texture inside a
program is not represented as a mutable scene field.

Use the existing asset pipeline's `copy` importer to track a `.material` source,
with an explicit reference binding to `engine.surface@1` `/program`. Reimport
prepares a new immutable program and guarded scene changes; changing a referenced
texture requires new program bytes. It does not rewrite old immutable programs.

## Verification

`cargo test -p engine_cli --test it --locked -- material:: discovery::` checks public
transport parity, source/compiler failures, dependency integrity, unchanged scenes
and asset stores during preparation, stale guards, repeated imports/publications,
parameter admission and dormant world export closure. Renderer tests and actual
WebGPU/WebGL checks establish separate device behavior.
