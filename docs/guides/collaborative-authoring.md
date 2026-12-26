# Collaborative authoring

Kiln supports live, multi-actor collaborative game authoring where multiple humans
and coding agents edit the same project concurrently while playtesting in real
time. Pair `kiln collab` with `kiln play --hot-reload` so scene edits and newly
generated assets appear in every running native window within a fraction of a
second—without restarting the game or handing out remote shell access.

## 1-Command Co-op Jam (`kiln collab jam` / `kiln collab play`)

Start a live 2-human + 2-agent co-op editing session with a **single command per
machine** and **one shared ticket file** (see the zero-compile 2-player starter
in [examples/coop-arena/README.md](../../examples/coop-arena/README.md)):

```sh
# 1. Host: starts collab hub (+ optional relay), authoritative TCP co-op with
#    live scene hot-reload, derived 0600 per-peer co-op tickets, and `kiln play`
kiln collab jam \
  --project examples/coop-arena \
  --actor host \
  --guests guest

# (Add `--relay <URL> --room-code <CODE> --coop-bind 0.0.0.0:7777 --allow-lan`
#  for remote sessions, or `--no-play` for headless servers/CI.)
```

`kiln collab jam` emits a structured `collab_jam_ready` JSON event on stderr
with a ready-to-paste `join_command` and zero secret bytes. Share only
`.engine/collab.ticket` out-of-band; each peer derives its own `0600` co-op
ticket locally via `sha256("kiln-coop-jam-v1:" + collab_ticket + ":" + peer)`:

```sh
# 2. Friend: syncs mirror scenes + SHA-256 assets, derives `.engine/coop-guest.ticket`,
#    keeps live mirror sync running, and launches `kiln play --hot-reload`
kiln collab play \
  --url http://<host-ip>:<hub-port> \
  --coop-join <host-ip>:<coop-port> \
  --ticket-file ./collab.ticket \
  --project ./coop-mirror \
  --actor guest
```

For internet room-code relay sessions, replace `--url` with
`--relay <URL> --room-code <CODE>`.

## Two humans + two agents workflow

A typical session pairs a host project directory with one or more synchronized
mirrors, where each human can drive a local coding agent over MCP while keeping
a live native player open beside their editor.

### 1. Start the collaborative host

On the host machine, start a session rooted at the canonical project directory:

```sh
kiln collab host --project .
```

The host binds the session endpoint, writes per-actor invitation tickets to
disk, and serves the authoritative scene revision, presence roster, soft claims,
and content-addressed asset store.

### 2. Join from a collaborator machine or agent workspace

On a second machine (or in a separate workspace for an AI agent), join the
session into a dedicated mirror directory using a ticket file:

```sh
kiln collab join \
  --url http://192.168.1.42:4190 \
  --ticket-file ./sam.ticket \
  --project ./mirror \
  --actor sam \
  --agent
```

- Pass `--actor <name>` to identify the participant in presence and claim
  rosters.
- Pass `--agent` when the participant is an autonomous coding agent so humans
  and peer agents can distinguish agent activity in `kiln collab status` and
  `collab_status`.
- Keep `--ticket-file` out of version control and never pass raw ticket secrets
  as positional arguments.

## Zero-port-forwarding internet relay (room-code sessions)

When you and a friend are on different home networks behind NAT or firewalls,
neither of you needs to open router ports or configure a VPN. Connect both ends
through a room-code relay:

- **Self-hosted binary relay (`kiln collab relay`)**: runs on any VPS or shared
  machine (`kiln collab relay --bind 0.0.0.0:7790 --allow-lan`, behind TLS for
  public internet traffic).
- **Cloudflare Workers + Durable Object relay
  ([deploy/collab-relay-worker/README.md](../../deploy/collab-relay-worker/README.md))**:
  one-command `npx wrangler deploy` onto a global `https://...workers.dev` URL
  with zero servers to maintain.

The relay is **opaque to your session secret**: peer `Authorization: Bearer`
tickets are forwarded end-to-end to the host and validated only by the host's
`CollabServer`.

```sh
# 1. Start a local or remote relay (or deploy deploy/collab-relay-worker/)
kiln collab relay --bind 127.0.0.1:7790

# 2. Host connects outbound to the relay with a memorable room code
kiln collab host \
  --project . \
  --relay http://127.0.0.1:7790 \
  --room-code SKY-COOP-1 \
  --actor alex

# 3. Friend joins by room code (no inbound port on the host needed!)
kiln collab join \
  --relay http://127.0.0.1:7790 \
  --room-code SKY-COOP-1 \
  --ticket-file ./collab.ticket \
  --project ./mirror \
  --actor sam
```

### 3. Run live hot-reload alongside collaboration

On both the host and each collaborator machine, launch the native desktop player
with `--hot-reload`:

```sh
# Solo mirror preview (host or collaborator)
kiln play --project . --hot-reload
kiln play --project ./mirror --hot-reload
```

### 4. Synchronized live co-op hot-reload (play together while editing)

Pair `kiln collab` with authoritative native TCP co-op so both friends stay in
the **same multiplayer world** while agents and humans edit scenes and swap in
newly generated SHA-256 assets—no disconnect or restart required:

```sh
# Host: serve authoritative TCP co-op with live scene watching enabled
kiln network-serve \
  --project . \
  --scene scenes/main.scene.json \
  --tickets ./coop-tickets.json \
  --native-bind 0.0.0.0:7777 \
  --hot-reload

# Host & friend: join the live co-op session with `--hot-reload`
# (automatically forwards `--hot-reload-assets <project>/assets` for live SHA-256 swaps)
kiln play \
  --project . \
  --coop-join 127.0.0.1:7777 \
  --coop-peer alex \
  --coop-ticket-file ./alex.ticket \
  --hot-reload

kiln play \
  --project ./mirror \
  --coop-join <host-ip>:7777 \
  --coop-peer sam \
  --coop-ticket-file ./sam.ticket \
  --hot-reload
```

When the host scene file changes (from a local edit or a rebased `kiln collab`
commit), the authoritative co-op host validates the new scene, atomically bumps
`ownership_epoch`, and broadcasts the new scene revision to every connected peer.
Each peer's `engine-native` client snaps presentation cleanly, admits any newly
synced SHA-256 meshes/textures/audio from `--hot-reload-assets`, and increments
`reloads=<N>` in the **F3** diagnostics HUD. If an edit is broken or invalid,
the host rejects it and keeps the live co-op match running untouched.

See [Native desktop player](native-player.md) for window controls (`F3`
performance HUD, `F5`/`F9` saves, `Alt+Enter` fullscreen). While `--hot-reload`
is active:

- **Sub-second scene updates:** `engine-native` polls the watched scene JSON
  every `250 ms` by default (configurable via `--hot-reload-poll-ms <1..=60000>`)
  and supports immediate manual reloads via **F6**.
- **Atomic rollback on broken edits:** Every candidate scene is parsed, schema-
  validated, and resource-admitted before replacing the active simulation. If an
  in-progress edit has invalid JSON, a schema error, or a missing asset, the
  player rolls back cleanly, displays the error in the title/HUD, and keeps the
  running session alive until the next valid save.
- **Automatic live asset fallback (`--hot-reload-assets`):** `kiln play --hot-reload`
  automatically passes `--hot-reload-assets <project>/assets` to `engine-native`
  (creating `<project>/assets` automatically for manifest projects if it does
  not exist yet). When a newly synced scene references a brand-new SHA-256 asset
  that was not present in the initial staged package, the native player loads
  and verifies it directly from `<project>/assets` without restarting
  `kiln play`.

## Semantic auto-rebase and conflict handling

Kiln scenes are structured entity/component documents rather than fragile
line-based text files (see [Guarded project transactions](project-transactions.md)).
Collaborative mutations apply at semantic **entity**, **component**, and **JSON
pointer** granularity:

- **Disjoint edits auto-rebase:** When two participants edit different entities,
  different components on the same entity, or non-overlapping pointers inside a
  component (for example, one agent tunes enemy patrol waypoints while another
  swaps the arena lighting or updates a mesh reference), the host automatically
  rebases the incoming mutation onto the latest revision and broadcasts the
  merged result to every mirror.
- **Overlapping edits fail closed:** When two mutations target the same entity,
  component, and JSON pointer from a stale base revision, the host rejects the
  conflicting write with a structured conflict diagnostic instead of silently
  clobbering either author's work. The caller inspects the updated state,
  resolves the intent, and re-applies cleanly. A cascading `entity.delete`
  overlaps every descendant it would remove, so it is rejected when a newer
  commit edited, added, or moved an entity in or out of that subtree.

## Agent coordination: presence, soft claims, and MCP tools

When multiple humans and agents edit the same scene in parallel, soft claims and
live presence prevent wasted duplicate work before a conflict even occurs.

### CLI commands

Inspect who is connected, what scopes are claimed, and what asset jobs are in
flight:

```sh
# View connected actors (human/agent), current revision, claims, and asset jobs
kiln collab status --project ./mirror

# Declare a soft claim before editing entities in a scene
kiln collab claim \
  --project ./mirror \
  --scene scenes/main.scene.json \
  --entities hero-boss \
  --intent "tuning attack phase"

# Release the claim when finished
kiln collab release --project ./mirror --claim-id <claim-id>
```

Soft claims are advisory coordination signals with bounded TTLs—they inform
other humans and agents what you are actively working on without wedging the
session if a participant disconnects.

### MCP tools for coding agents

Coding agents connected via MCP (see [Agent workflow reference](agent-workflows.md))
coordinate through five collaborative tools:

| MCP tool | Purpose |
| --- | --- |
| `collab_status` | Read the live session revision, connected human/agent presence roster, active soft claims, and in-flight asset jobs. |
| `collab_claim` | Acquire or renew a soft claim on a scene, entity, or component scope before making edits. |
| `collab_release` | Release a previously acquired soft claim once edits are verified and applied. |
| `collab_apply` | Submit a guarded semantic scene mutation through the collaborative session, using automatic entity/component/pointer rebase on disjoint edits and failing closed on true conflicts. |
| `collab_asset_job` | Announce, update, or complete an asynchronous asset-generation job (such as mesh, sprite, or audio synthesis) so teammates see pending art/audio work and do not duplicate generation. |

Recommended agent loop:

1. Call `collab_status` to check active claims and in-flight `collab_asset_job`
   entries.
2. Call `collab_claim` for the entity or component scope you plan to change.
3. Apply guarded mutations via `collab_apply` (or register an async asset job
   via `collab_asset_job`).
4. Call `collab_release` as soon as the edit lands so peers can iterate on that
   entity.

## Placeholder-first async asset generation and live SHA-256 hot-swap

Generating high-quality 3D meshes, sprite sheets, or audio clips can take tens
of seconds, while gameplay iteration should stay interactive every second. Use a
placeholder-first workflow paired with live SHA-256 asset hot-swap:

1. **Block out with a placeholder immediately:** Add the gameplay entity with a
   primitive mesh, solid color material, or proxy sprite via `collab_apply` so
   both humans can playtest movement, collision, and timing right away in
   `kiln play --hot-reload`.
2. **Announce the async asset job:** Claim the visual/audio target with
   `collab_claim` and publish a pending job via `collab_asset_job` so no other
   agent generates the same asset.
3. **Generate and import content-addressed bytes:** Once generation finishes,
   import the validated asset (`.glb`, `.png`, `.jpg`, `.wav`, `.flac`, `.mp3`,
   `.aac`, `.opus`, `.material`, `.instances`, `.rig`, `.tile`, `.terrain`, or
   `.audio`) into the project's content-addressed store under
   `assets/<sha256>.<ext>` (see [Tracked assets and reviewed reimport](../reference/asset-pipeline.md)).
4. **Sync and swap the SHA-256 reference:** `kiln collab` replicates the new
   content-addressed asset file to each mirror's `assets/` directory, and the
   agent submits a single `collab_apply` update pointing the entity's component
   at the new 64-character lowercase hex SHA-256 ID, then closes the job and
   calls `collab_release`.
5. **Live admission without restart:** Every running `engine-native` instance
   with `--hot-reload` and `--hot-reload-assets` detects the scene update, sees
   that the SHA-256 ID was not in the initial startup package, resolves
   `<hot-reload-assets>/<sha256>` or `<hot-reload-assets>/<sha256>.<ext>`,
   verifies `sha256(bytes) == id`, decodes the asset on a background resource
   worker (see [Shared resource loading and lifetime](../architecture/resource-loading.md)),
   uploads it to the GPU/audio mixer, and atomically swaps the placeholder out
   while the game stays open.

### Direct `engine-native` hot-reload flags

When invoking `engine-native` directly outside `kiln play`:

| Flag | Default | Validation |
| --- | --- | --- |
| `--hot-reload <SCENE>` | off | Existing ordinary scene JSON file (`<= 8 MiB`); incompatible with `--offscreen`, `--coop-join`, and `--udp-join`. |
| `--hot-reload-assets <DIR>` | none | Requires `--hot-reload` or `--coop-join`; must be an existing ordinary non-symlink directory. |
| `--hot-reload-poll-ms <MS>` | `250` | Requires `--hot-reload`; integer in `1..=60000` milliseconds. |

## Networking: LAN, Tailscale, and relay

Choose the simplest transport that reaches all collaborators safely:

- **LAN (recommended for co-located pairing):** Bind the host on your local
  network interface and share the LAN URL plus individual ticket files. Gives
  single-digit millisecond edit sync and fast binary asset transfers.
- **Tailscale / WireGuard mesh VPN (recommended for remote friends and cloud
  agents):** Join both hosts (and any remote agent box) to a private tailnet and
  connect over the Tailscale IP. Encrypted end-to-end with zero public port
  forwarding.
- **Relay (fallback behind strict NAT/firewalls):** When neither LAN nor a mesh
  VPN is available, route through a session relay endpoint (similar to
  [Authoritative multiplayer](../architecture/multiplayer.md)) while keeping
  per-actor ticket authentication enabled.

## Security model

Collaborative authoring is explicitly scoped to bounded project data and never
grants remote code execution:

- **Ticket-file authentication:** Every remote collaborator authenticates with a
  per-actor invitation ticket read from `--ticket-file`. Tickets are never
  echoed in structured logs or diagnostics.
- **Confined paths and symlink rejection:** Both project sync and the native
  player's `--hot-reload-assets` loader confine lookups to valid project scene
  paths and `assets/<sha256>[.<ext>]` IDs (strictly 64 lowercase hexadecimal
  characters). Path traversal (`..`), arbitrary paths, and symlinks (for either
  the assets directory or individual asset files) are unconditionally rejected.
- **Content-addressed integrity and byte caps:** Every hot-reloaded asset is
  bounded to `32 MiB`, checked against `sha256(bytes) == id` before admission,
  and validated by the native mesh/texture/audio decoders before entering the
  live frame. Corrupt or tampered files fail closed and roll back the hot-reload
  without disturbing the running game.
- **No remote shell execution:** The collaborative protocol exchanges only
  structured scene edits, presence/claim records, asset job metadata, and
  verified content-addressed asset payloads. Joining a session never permits a
  peer or remote agent to run shell commands, read files outside the project
  root, or execute unverified binaries on another participant's machine.
