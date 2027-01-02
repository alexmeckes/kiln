# Authoritative multiplayer

`engine_runtime::network` provides bounded authoritative sessions and predictive
clients for the same compiled application. Add `NetworkPlugin` to a custom game
factory; the bundled factory already registers it. Sessions support up to eight peers. Full-checkpoint prediction shares complete
simulation state. The explicit private-view mode below instead publishes only
reviewed peer projections. Private views also support authoritative WorldSession travel.

Attach `engine.network_owner@1: {"peer":"alice"}` to controlled entities. Game
systems read `network::owned_action(world, entity, "move_x")` during the current
fixed tick. Register those logical actions normally. Inputs carry only action
values, never component writes. `engine.network_inputs@1` is transient tick input
inside the checkpoint; a later unnetworked tick cannot reuse an old action.
Missing or late inputs are neutral. Game rules decide how an owned action moves
an entity; the networking layer does not add gameplay or transform authority.

`NetworkServer` owns the simulation. Construct it with a unique session ID and a
map of peer names to distinct invitation tickets. Peer names are 1–32 ASCII
letters/digits/underscore/hyphen; tickets are 32–256 ASCII characters. Generate
unpredictable tickets outside the scene and keep them private. Tickets never enter
bootstrap, replication, checkpoints or browser status. Joining requires matching
protocol, catalog, application and initial source identities. Reconnection
increments the peer generation and retires queued inputs from the old connection.
The host may call `transfer` for an existing owned entity; this advances the
ownership epoch and clears queued inputs. Do not mutate ownership from gameplay
callbacks. There is no client ownership-transfer operation.

Input packets include session, peer, connection generation, ownership epoch,
sequence and intended tick. Admission rejects foreign or obsolete authority,
unregistered/out-of-range actions, conflicting duplicate sequence numbers and
multiple inputs for one peer/tick. Exact retries are idempotent within the bounded
64-sequence receipt window. At most eight future ticks, 64 actions and 16 KiB per
packet are accepted. Late inputs receive a `late` receipt without rewinding the
server. A peer lease expires after 600 server service ticks without input or polling,
including ticks while a world is waiting for admission.
Trusted callback failures quarantine the server; overload does not skip ticks.

`PredictedClient` restores complete authoritative checkpoints, drops acknowledged
past inputs and replays its remaining local inputs. Other peers are neutral during
prediction. Lead is explicit (1–7 ticks); the maximum horizon is eight. Old frames
are ignored, same-tick conflicting frames fail, and invalid checkpoints leave the
client simulation unchanged. Reconciliation can visibly correct prediction; this
mode has no rollback server; interest management uses the separate private-view mode below. Exact delta replication and a remote-pose interpolation buffer are described below. Transport retry and packet loss do not alter simulation RNG.
Checkpoint saves preserve gameplay state, not live tickets, connections or device
prediction history; restoring an offline save starts a new session explicitly.

## Local transport and browser host

```sh
engine network-serve --project ROOT --scene scenes/main.scene.json \
  --tickets /absolute/private/invitations.json --port 4198 --web web
```

The invitation file is a bounded JSON peer-to-ticket map and must be outside the
served web root. Manifest projects dispatch to their matching native application
and selected Wasm publication. This listener binds loopback only. It serves a
bootstrap at `/net/bootstrap`, same-origin JSON `join`, `input`, `poll` and
`disconnect` operations at `/net`, immutable project assets and bounded static
files. It exposes no authoring API. Host/Origin checks, strict JSON and byte limits
apply. The optional authenticated HTTPS proxy mode below supports Internet hosting. The
engine does not itself terminate TLS or provide accounts, matchmaking or WebSockets.

`web/network-host.js` adapts `WasmSimulation` to this transport. Create the matching
simulation from bootstrap source/seed, then `host.connect(peer, ticket, {lead:3})`.
Use `predict`/`send`/`poll` explicitly for retry policies, or `start({actions,
onFrame,onError})` for a serialized 60 Hz device loop. Operations time out after
five seconds; responses are streamed under a size bound. `stop` stops the pump;
`disconnect` also clears local prediction, cancels pending device requests and
retires the server connection when reachable. An unreachable peer eventually
expires by lease. Keep normal GameHost stepping stopped while NetworkHost owns
the simulation. Connected Wasm clients reject ordinary stepping, reset, scene
replacement, checkpoint load and pause changes. Full-checkpoint clients reject composed WorldSession
and editor admission; use private views for the world travel flow below.
Rendering/audio consume the resulting state through ordinary host admission.
Load declared assets normally; replication does not distribute executable code.

## Native co-op transport

For native desktop co-op without a browser or HTTP polling loop,
`engine_runtime::network::transport` (non-`wasm32` targets, pure `std::net`)
provides `NativeNetworkHost` and `NativeNetworkClient` over persistent
`TCP_NODELAY` connections:

- **Bounded framing**: each message is a `u32` big-endian byte length followed
  by UTF-8 JSON, capped at `2 MiB` per wire frame (`MAX_WIRE_FRAME_BYTES`) with
  configurable read/write timeouts and bounded concurrent peer connections
  (default `16`).
- **Loopback and LAN binding**: `NativeNetworkHost::bind` accepts any
  `SocketAddr`, including loopback (`127.0.0.1:0` / `127.0.0.1:<port>`) and
  direct LAN interfaces (`0.0.0.0:<port>`). The host drives fixed 60 Hz
  authoritative stepping (`step_and_pump` / `serve_until`) over the same
  `NetworkServer` contract.
- **Full protocol parity**: the wire layer supports `Bootstrap`, `Join`,
  `JoinView`, `Input`, `Poll`, `PollUpdate` (exact acknowledged deltas),
  `PollView`, `PreparedWorldView`, `ReadyForWorld`, and `Disconnect`, so both
  full-checkpoint `PredictedClient` and private-view `ViewClient` share identical
  validation, ownership epochs, leases, and determinism.
- **Private ticket hygiene**: `Bootstrap` returns only `session_id`, initial
  `source` scene (in full-checkpoint mode), `seed`, `identity`, and `view_mode`.
  Private invitation tickets never appear in bootstrap payloads, checkpoints,
  `Debug` formatting, error messages, logs, or CLI receipts.
- **Scope limits**: native TCP transport is intended for loopback and trusted
  LAN sessions. It does **not** terminate TLS or provide hole-punching, accounts,
  or matchmaking. To cross NAT, run the optional
  [room-code relay](#room-code-wan-co-op-relay) yourself. Internet hosting still
  needs an external encrypted tunnel/VPN or the HTTPS proxy mode below.

### Native desktop host and CLI workflow

Host a native TCP co-op session via `engine network-serve --native-bind`:

```sh
engine network-serve --project ROOT --scene scenes/main.scene.json \
  --tickets /absolute/private/invitations.json --native-bind 0.0.0.0:4199
```

Join from a native desktop player (`engine_desktop` `NativeCoopSession` /
`CoopJoinConfig`):

```sh
engine play --native --coop-join 192.168.1.10:4199 --coop-peer alice \
  --coop-ticket-file /absolute/private/invitations.json --coop-lead 3
```

`--coop-peer` accepts 1–32 ASCII identifier characters, `--coop-lead` accepts
`1..=7` ticks, and `--coop-ticket-file` (`<= 64 KiB`) accepts either the shared
JSON peer-to-ticket map (`{"alice":"<32..256>"}`) or a single raw ticket file
without echoing secrets on validation failures.

### Live desktop window co-op loop

When `engine_desktop` launches with `options.coop = Some(cfg)` (either from
`engine play --native --coop-join ...` or direct `native::Options`), the live
window loop (`crates/engine_desktop/src/native/window.rs`) connects
`NativeCoopSession::connect_tcp(cfg, sim)` into `PlayerRuntime::Coop` on
startup:

- **Non-blocking background TCP I/O**: after the one-time startup `Join`
  handshake, `NonBlockingTcpTransport` moves `NativeNetworkClient` onto a
  dedicated background I/O thread communicating with the window thread over
  `mpsc` channels. Each `step_actions` / `poll_authoritative` call enqueues
  inputs and coalesced polls without waiting for TCP replies, so network jitter
  or stalled servers never freeze the render/window loop.
- **Scene-mode requirement**: full-checkpoint desktop co-op requires a
  single-scene package and returns an explicit startup error if launched against
  a composed `World` package (matching the browser full-checkpoint rule).
- **Fixed 60 Hz authoritative step**: each fixed tick feeds mapped logical
  actions from `NativeInput` into `coop.step_actions(actions)` instead of
  offline `sim.step(...)`, and renders/interpolates from `coop.presentation()`
  and `coop.simulation().engine()`.
- **Offline mutation guards**: while connected to an authoritative co-op
  session, offline save, load, reset, pause toggle, and scene-replacement
  actions are rejected rather than diverging locally.
- **F3 diagnostics HUD**: toggling the F3 performance overlay displays compact
  live co-op telemetry (`peer`, `server_tick`, `predicted_tick`,
  `reconciliations`, `late_inputs`) and never displays invitation tickets.
- **Clean shutdown**: closing the native window explicitly invokes
  `coop.disconnect()` (also backed by `Drop`), retiring the peer connection
  cleanly on the host. Offline single-player playback (`options.coop.is_none()`)
  is unchanged.

### Room-code WAN co-op relay

When players cannot reach the host directly over a LAN `SocketAddr` (for
example, behind consumer NAT), `engine_runtime::network::relay` (non-`wasm32`,
pure `std::net`) provides a bounded TCP room-code relay reusing the exact same
length-prefixed `2 MiB` JSON framing and `WireRequest`/`WireResponse` protocol:

- **`CoopRelayServer`**: binds any `SocketAddr` (`RelayServerConfig`:
  `max_rooms` default `64`, `max_peers_per_room` default `16`,
  `max_frame_bytes` up to `2 MiB`, `io_timeout`). Accepts persistent
  `TCP_NODELAY` connections where the first frame is either
  `RelayHandshake::RegisterHost { room_code }` (allocating a room and rejecting
  invalid/duplicate codes or `max_rooms` overflow) or
  `RelayHandshake::JoinRoom { room_code }` (attaching a peer with a `u64`
  `client_id` or rejecting missing/full rooms).
- **Bounded room codes**: `valid_room_code` accepts `4..=16` ASCII `[A-Z0-9-]`
  characters starting and ending with an alphanumeric character. CLI spec
  validation (`engine_cli::network_native::NativeRelaySpec`) validates
  `--relay <IP:PORT> --room <CODE>` against the same rules.
- **Transparent forwarding & fast cleanup**: after handshake, the relay wraps
  bounded client `WireRequest` payloads as `RelayHostEnvelope::Request` to
  `RelayNetworkHost`, and returns `RelayHostEnvelope::Response` frames to the
  matching `client_id`. If the host disconnects, the relay removes the room and
  closes attached client sockets immediately so peers fail fast rather than
  hanging.
- **Unchanged client API**: `NativeNetworkClient::connect_via_relay(relay_addr,
  room_code, config)` completes the `JoinRoom` handshake and returns a standard
  `NativeNetworkClient`, so `engine_desktop`'s `NativeCoopSession` and
  `PlayerRuntime::Coop` work identically over direct TCP or a relay. Private
  invitation tickets still authenticate each peer end-to-end with the host and
  never appear in bootstrap payloads, checkpoints, `Debug` output, or logs.
- **Scope limits**: `CoopRelayServer` is a lightweight TCP packet forwarder
  intended for private VPS, LAN, or tunnelled deployments. It does **not**
  provide built-in TLS termination, user accounts, public lobby browsers, or
  matchmaking; run it behind TLS termination or a VPN/private tunnel on
  untrusted networks.

### Pure-`std::net` authoritative UDP host, compact snapshots, NAT room relay & rollback

For latency-sensitive action games, `engine_runtime::network::udp` (non-`wasm32`,
zero external crates), `engine_runtime::network::compact`, and
`engine_runtime::network::rollback` (native + `wasm32`) provide an authoritative
MTU-safe UDP server, compact binary world-state snapshots, reliable chunked
join/resync transfers, and P2P room-relay rollback:

- **MTU-safe binary framing (`udp/`)**: 24-byte header (`ENGU` v1, channel
  `UnreliableInput` | `UnreliableSnapshot` | `ReliableControl` | `Heartbeat`,
  RFC-1982 wraparound `u16` sequence/ack, 32-bit rolling `AckTracker`, session
  token, payload `<= 1,176 B`, total datagram `<= 1,200 B` MTU cap). Unreliable
  input/snapshot channels use latest-wins semantics with zero head-of-line
  blocking (with 4-tick redundant input history); reliable control messages use
  a bounded resend queue (`<= 64` unacked entries) with secret-redacted `Debug`.
  Resends keep their original sequence; one that lands behind the 32-packet
  window is still delivered exactly once and acknowledged by naming its sequence.
- **Authoritative UDP host (`AuthoritativeUdpHost`, `kiln network-serve --udp-bind <IP:PORT>`)**:
  binds a non-blocking `UdpNetworkHost` directly onto `NetworkServer` for
  single-scene full-world sessions:
  - **Join & slot lifecycle**: authenticated `JoinRequest`s connect the peer to
    `NetworkServer` (incrementing connection generation) and immediately start a
    paced, chunked reliable `UdpFullStateBundle` (`ServerFrame` +
    `CompactLayoutTable`) transfer over `UdpControlMessage::FullStateChunk`
    (`750 B` raw chunks paced in a 16-packet reliable window so multi-kilobyte
    checkpoints never overflow the 64-entry resend queue). Explicit `Leave`
    messages or `peer_timeout` evictions cleanly disconnect the peer from both
    `UdpNetworkHost` and `NetworkServer` while the server and remaining peers
    keep running. Rejoining on a fresh socket resets per-peer sequence/ACK
    state, bumps `NetworkServer` generation, and delivers a fresh reliable
    `UdpFullStateBundle` at the live server tick.
  - **Input admission & compact `<= 1,200 B` snapshots**: every 60 Hz tick,
    `AuthoritativeUdpHost` drains `UdpNetworkHost::poll_inputs()`, deduplicates
    redundant `recent_inputs` per tick, submits valid `InputPacket`s to
    `NetworkServer`, steps the simulation, encodes per-peer binary
    `CompactWorldState` (`<= 1,176 B` payload, `<= 1,200 B` wire datagram via
    nearest-first dynamic trimming), and broadcasts it over
    `UdpChannel::UnreliableSnapshot`.
  - **On-demand & epoch-change resync**: if a client falls out of its local
    `FastSnapshotRing`, sees a changed `ownership_epoch` / `scene_revision`, or
    sends `UdpControlMessage::ResyncRequest`, the host automatically pushes a
    fresh chunked reliable `UdpFullStateBundle` (`transfer_id` monotonic so
    newer transfers supersede stale incomplete ones).
- **Non-blocking native desktop direct UDP client (`engine_desktop/src/native/udp_coop.rs`)**:
  launch via `engine play --udp-join <IP:PORT> --coop-peer <PEER> --coop-ticket-file <PATH>`
  (optional `--rollback-window <1..=30>`, clamped to the server's prediction
  lead window). `PlayerRuntime::UdpCoop(Box<NativeUdpCoopSession>)` waits for
  `JoinAccepted` + the initial reliable `UdpFullStateBundle` on startup, then
  runs `PredictedClient` completely non-blockingly on every 60 Hz frame:
  sending redundant 4-tick `UdpInputDatagram`s, reconciling incoming compact
  binary `CompactWorldState` snapshots against `FastSnapshotRing`, automatically
  requesting reliable full-state resyncs if needed, keeping `PresentationHistory`
  smooth, and holding prediction cleanly without stalling if the server goes
  silent.
- **NAT room relay & deterministic P2P rollback (`UdpRoomRelay`, `rollback.rs`)**:
  for peer-to-peer rollback behind NAT without a dedicated authoritative host,
  `engine play --udp-relay <IP:PORT> --room <CODE> --coop-peer <PEER> --coop-ticket-file <PATH>`
  connects through `UdpRoomRelay` (`ENGR` framing with `4..=16`-char `[A-Z0-9-]`
  room codes) and drives `RollbackSession` (bounded `1..=30` tick `Checkpoint`
  ring buffer with deterministic `restored_candidate` resimulation). Both UDP
  modes enforce uniform offline F5/F9 save & pause guards alongside TCP co-op
  and render redacted 2-line F3 HUD telemetry (`UDP` / `UDP-RELAY`, peer,
  current & confirmed tick, corrections/rollbacks, replayed ticks, packets
  sent/received, status). Invalid flag combinations (`--target web`,
  `--coop-join`, `--hot-reload`, `--offscreen`, partial relay flags, or
  out-of-range rollback window) are rejected before launch.

### Cross-platform `NetTransport` & browser `ENGF` v1 WebSocket/WebRTC bridge

To share one deterministic packet contract across native TCP/UDP, in-process
tests, and browser WebSocket/WebRTC transports:

- **Unified `NetTransport` (`crates/engine_runtime/src/network/channel.rs`)**:
  defines unconditional native + `wasm32` `NetTransport`,
  `TransportKind::{Tcp, Udp, Memory, BrowserFramed}`, `NetChannel`, `NetPacket`,
  loopback `MemoryNetTransport`, and `BrowserFramedTransport` supporting both a
  compact 18-byte-header `ENGF` v1 binary layout and zero-dep RFC 4648 base64
  JSON framing, plus native `TcpTransportAdapter` / `UdpTransportAdapter`
  wrappers.
- **Wasm & JS browser bridge (`crates/engine_web/src/net_bridge.rs`, `web/network-host.js`)**:
  exposes `encode_net_frame_binary` / `decode_net_frame_binary`,
  `encode_net_frame_json` / `decode_net_frame_json`, and stateful
  `WasmFramedChannel` bridging inbound/outbound browser socket frames directly
  into `BrowserFramedTransport`. `web/network-host.js` exports matching zero-dep
  JS codecs (`NET_CHANNELS`, `ENGF_MAGIC`, `ENGF_VERSION`, `encodeEngfBinary`,
  `decodeEngfBinary`, `encodeEngfJson`, `decodeEngfJson`,
  `createFramedSocketBridge`) verified byte-for-byte against Rust golden vectors
  by `node scripts/check-browser-net-transport.mjs`.
- **Pure-`std::net` RFC 6455 WebSocket `ENGF` v1 server (`crates/engine_runtime/src/network/ws.rs`, `kiln network-serve --ws-bind <IP:PORT>`)**:
  provides a zero-dependency, zero-`unsafe` native WebSocket server
  (`WsServerConfig`, `WsNetworkServer`) performing the RFC 6455 SHA-1 + Base64
  `Sec-WebSocket-Accept` handshake, enforcing client-to-server frame masking
  (§5.1), capping frame payloads (`max_frame_bytes`, default `256 KiB`, max
  `2 MiB`), handling `Ping`→`Pong` and `Close`, and bridging `Binary` (`0x2`)
  and `Text` (`0x1`) frames directly through `ENGF` v1 binary/JSON codecs into
  `NetPacket` peer events (`Connected`, `Packet`, `Disconnected`). `kiln
  network-serve --ws-bind <IP:PORT>` binds the WebSocket endpoint alongside
  existing HTTP, `--native-bind` (TCP), and `--udp-bind` (UDP) transports and
  reports `ws_bind` in structured readiness output without leaking secrets.

### Scaling horde games past the 512 replicated-entity view cap

Private-view replication caps each peer observation at `512` replicated scene
entities (and `2 MiB` encoded JSON) so per-entity ECS projection stays bounded.
Horde-scale games with 4,000–65,000 active sprites or projectiles should not
model each horde actor as an individual replicated scene entity; instead, store
dense visual/simulation pools in compact game-owned typed resources such as
`engine.sprite_batches@1` (`EngineBuilder::enable_sprite_batches()`). That
keeps deterministic simulation, acknowledged delta updates (`PollUpdate`), and
explicit private-view resource projections well inside the 512 scene-entity cap
and 2 MiB wire frame limit.

## Verification

- `cargo test -p engine_runtime --test native_transport --test coop_relay --locked -j2`:
  real loopback TCP `NativeNetworkHost` / `NativeNetworkClient` lifecycle plus
  live `CoopRelayServer` / `RelayNetworkHost` / `connect_via_relay` two-peer
  convergence, delta `PollUpdate`, framing bounds, host-disconnect room cleanup,
  and ticket redaction.
- `cargo test -p engine_runtime --lib --locked -j2 -- network::`: UDP framing,
  wraparound sequence/ACK bitmasks, `UdpRoomRelay`, and live 2-peer UDP +
  `RollbackSession` bit-exact `Checkpoint` convergence under simulated packet
  loss and out-of-order delay.
- `cargo test -p engine_desktop --features native --lib --locked -- coop`:
  `NativeCoopSession` and `NativeUdpCoopSession` deterministic convergence, live
  direct-UDP and 2-peer `UdpRoomRelay` rollback convergence, delta reconciliation,
  offline save/pause guards, F3 HUD formatting, config validation, and ticket
  redaction in `Debug`.
- `cargo test -p engine_cli --lib --locked -- network_native`: native co-op CLI
  host/join and `--udp-join` / `--udp-relay --room` / `--rollback-window` spec
  validation, ticket-file loading, and secret redaction.

- `node scripts/check-network-lifecycle.mjs test-results/NEW`: the combined
  preload/travel/save/return fixture compares native authority with Chromium and
  WebKit Wasm, drives real HTTP asset preloading between stages, and checks
  cancellation, reconnect readiness, stale inputs, terrain/collider unloading and
  exact saved continuation. This is an in-process authority/peer fixture, not
  network transport or GPU evidence. See integration review.
- `cargo test -p engine_runtime --test it --locked -- network::`: loss/reordering,
  duplicate conflicts, ownership, reconnect, leases and malformed frame atomicity.
- `cargo test -p engine_cli --test it --locked -- network_transport::`: real loopback HTTP
  lifecycle, credentials, origin and payload/path bounds (requires local sockets).
- `node scripts/check-network.mjs test-results/NEW`: exact native/release-Wasm
  protocol continuation; this reuses SDK caches and creates no game project.
- `node scripts/prepare-network-browser.mjs test-results/NEW`: build the small
  two-probe native/Wasm fixture; run its printed server command and open
  `/network.html`, then press Run. Preparation alone is not acceptance. Preserve
  the actual browser report and stop the task-owned server afterward.
- `npm run test:host`: request cancellation, bounded responses and exact retries.

Browser evidence uses two production Wasm clients against the native HTTP service,
with deliberate loss, delays, duplicates, reconnect and exact final convergence.
The canvas displays observed probe positions; it is not renderer/GPU evidence.

## Exact delta replication and remote presentation

Protocol version 2 adds `presentation_epoch` to authoritative frames and an opt-in
`poll_update` request. The production NetworkHost uses this path. Its
`acknowledged` hash names the last frame successfully admitted by the client,
including transport receipts. The server retains one sent frame per peer. If the
acknowledgement does not identify that frame, or connection/ownership/scene identity
changes, it sends a full frame. A dropped response therefore needs no guessed
baseline. The legacy `poll` operation still returns a full frame.

`FrameUpdate` uses bounded object-key edits; arrays are replaced atomically.
Deletion is explicit and distinct from a JSON null value. A delta has at most
1,024 edits and 64 path segments, preserves the 8 MiB reconstructed-frame limit,
and carries original-base and result hashes. The server chooses a delta only when
its encoded size is smaller than a full update. This is exact state compression,
not a lossy quantization or a promise that every physics checkpoint compresses.
The client validates the reconstructed checkpoint normally before advancing its
acknowledgement or changing simulation. Bad hashes, missing parents, malformed
paths and obsolete generations fail without changing the client.

Remote transform/rig presentation uses up to 16 authoritative pose frames with a
three-tick delay. Call `host.samplePresentation()` on every animation frame before
`draw_interpolated` (or before `render_presentation_json`). This passes bounded
elapsed device time to Rust; it does not advance simulation. The display cursor
never rewinds and holds the latest known pose when samples run out. Gaps over
15 ticks, changed parent/skin/ownership topology, reconnects and explicit server
presentation discontinuities reset the history. A missed frame between compatible
samples is interpolated over its actual tick interval.

The nearest owning ancestor determines whether a transform is remote. Local-owned
subtrees retain predicted presentation. Local TRS interpolation precedes hierarchy
composition and skin palette reconstruction, preserving parent scale/shear.
Materials, sprite-frame choices, particles and audio retain their existing latest
state semantics; this buffer is for remote transforms and skeletal poses. It is
transient device state and is absent from checkpoints. Picking through the
interpolated renderer uses the same sampled matrices as drawing.

`NetworkHost.poll()` returns `{update, frame, report}`: the wire update, the admitted
complete authoritative frame and the prediction receipt. This preserves the full
frame inspection API while reducing network bytes. Acknowledgements and elapsed
render clocks remain separate from peer input sequences and gameplay RNG.

## Private views and server-selected interest

Choose replication mode before the first join. Full checkpoint mode still shares
all simulation data and supports deterministic client prediction. For hidden
information, call `NetworkServer::configure_view(ReplicationViewPolicy)` instead.
Private mode rejects `join`, `poll` and `poll_update`; its bootstrap contains no
source scene, seed, resource defaults or checkpoint. `join_view` and `poll_view`
return bounded observations, never a restorable simulation. The checksum covers
only the published view, so hidden checkpoint changes do not reveal a hidden-state
hash. Policy/catalog/application identities and connection generations must match.

An entity is server-only unless it has `engine.network_visibility@1`. Its
`audience` is `public`, `owner` or `server` (default). Ownership follows the nearest
`engine.network_owner@1` ancestor. The server policy selects explicit component
JSON pointers for public and owner fields. Resource rules separately select public
pointers and a `peer_map` object whose current peer child supplies `peer_fields`.
Missing fields are omitted. Selected values can be objects: choosing the empty
pointer deliberately publishes the complete selected value. Do not choose a
parent object containing fields that should remain private.

`set_peer_interest(peer, PeerInterest { anchor, radius, groups })` is host-only.
The anchor must be owned by that peer and have a transform; its live composed
position centers a radius of 0–1,000,000 meters. Visibility and interest group masks
must overlap. Within that group, owned entities and `always_relevant` entities
bypass distance; all other entities require the radius test. With no interest
anchor, only owned/always-relevant entities appear. Lost anchor ownership stops
the radius admission. Complete replacement views remove entities immediately on
interest exit; monotonic revisions reject stale resurrection even at the same tick.
Each view has at most 512 entities and 2 MiB encoded JSON. Policies have at most
64 component/resource rules and 32 pointers per public/owner selection.

`presentation: true` explicitly publishes the entity's complete RenderEntity
projection, including world pose, material/asset identifiers and skin palette.
Labels are cleared. This is a reviewed disclosure, separate from component field
selection. Hidden parents need not be transmitted for a child to render. Projected
references and selected values are observations; they do not grant authoring or
simulation authority. `public_assets` is a reviewed allowlist of immutable hashes;
asset requests require the peer ticket and current generation, and reject all
other project assets. Publishing a mesh/atlas may reveal all of that asset's
content, including parts not currently drawn.

For CLI hosting, supply `--view /absolute/private/view-policy.json`, containing
`{"policy": {...}, "interests": {"alice": {...}}}`. Both this policy and invitations
must be outside the web root. In private mode, `--web` must point at an explicitly
reviewed public client bundle: the service does **not** substitute the game's
selected Wasm publication. Server-linked game Wasm can embed private resource
defaults or rules. Do not publish it as a private client. The stock SDK Wasm exports
`WasmNetworkView(session, identity_json)` without requiring the server factory.
Only place public files in the static web directory; policy filtering does not
sanitize arbitrary static files.

Use `new NetworkHost(view, { mode: 'view' })`, then ordinary connect/input/poll.
`predict` in this mode creates a retryable input packet; it does not execute local
gameplay. `view.presentation_json()` and the renderer's `prepare_network_view`,
`draw_network_view` and `pick_network_view` consume only the admitted projection.
Use `missing_network_view_assets` and `host.loadViewAsset(hash)` with the renderer's
normal import methods; the latter enforces the admitted allowlist, a 32 MiB stream
bound, current generation, same origin and no redirects. Finish asset preparation
before starting the serialized input pump. Private views currently display latest
authoritative poses, without full-checkpoint prediction/interpolation, particles,
audio or automatic UI resource binding. Field projections are available to a
client-specific UI. These limits do not weaken hidden-state isolation.

Additional checks: `cargo test -p engine_runtime --test it --locked -- network_view::`,
`node scripts/check-network.mjs test-results/NEW --view`, and
`node scripts/prepare-network-view-browser.mjs test-results/NEW`. The latter uses
the stock public SDK Wasm plus a native-only private fixture. Run both printed
WebGPU/WebGL URLs, preserve their actual reports, then stop the owned server.

## HTTPS proxy hosting

`network-serve --proxy /private/ingress.json` enables an authenticated same-host
HTTPS proxy boundary while retaining the loopback-only engine listener. The file
contains `{"origin":"https://game.example","bridge_token":"<64 lowercase hex>"}`;
it must be outside the public web root and is forwarded through selected native
application dispatch. Generate the bridge token with a cryptographic random
source. It is separate from player invitations and never goes to a browser.

Every upstream request must carry that exact Host, `X-Forwarded-Proto: https`,
and `X-Engine-Proxy-Token`. POST additionally requires the exact configured Origin;
GET Origin, when present, must match too. Duplicate identity headers fail. The
proxy must overwrite these headers, terminate verified HTTPS, buffer the complete
request body before forwarding, cap it at 16 KiB and enforce header/body deadlines.
The engine has a 2,048-request/second aggregate admission budget; edge connection,
flood and account controls remain the deployment's responsibility. Never expose
the upstream port or let a client choose its trusted proxy headers.

[The Caddy template](../../deploy/multiplayer.Caddyfile) shows this contract with body
buffering and read deadlines. Set its public host and bridge-token environment
variables to the same private configuration. Review and validate it for the
installed Caddy version before deployment. The directives follow Caddy's
[reverse proxy](https://caddyserver.com/docs/caddyfile/directives/reverse_proxy),
[body limit](https://caddyserver.com/docs/caddyfile/directives/request_body) and
[server timeout](https://caddyserver.com/docs/caddyfile/options#timeouts)
contracts. The repository TLS acceptance uses an isolated test proxy, not Caddy;
it does not establish public certificate issuance, load capacity or deployment.

The same NetworkHost works from the HTTPS origin. Invitation tickets remain
per-peer authentication. Provision them outside game content. Host-only
`replace_ticket(peer, replacement)` revokes the existing connection and pending
inputs immediately; joining with the replacement creates a new generation.
Replacement tickets must be distinct printable ASCII, 32–256 bytes. This does
not add accounts, matchmaking, a relay or WebSocket transport to this HTTP path.
HTTP polling is its supported transport, including over HTTPS.

`python3 scripts/check-network-https.py --output test-results/NEW` exercises a real
certificate-verified TLS connection through the authenticated proxy into the
native private-view server. It proves input application and rejects untrusted
certificates, missing/foreign origins, bad tickets, untrusted bridge headers,
private checkpoint access and oversized bodies. It generates temporary test keys,
never changes the machine trust store, and stops its owned server/proxy in `finally`.

## Bounded lag compensation

Register `NetworkPlugin`, author `engine.network_hitbox@1` on selected entities,
and configure `NetworkServer::configure_lag_compensation(LagSettings)` before any
join. Hitboxes are explicit boxes (`half_extents`) or spheres (`radius`) with a
nonzero `groups` mask. They are separate from physical colliders and do not alter
collision or movement. Composed transforms are sampled after each complete server
tick. Local boxes follow the complete affine transform; spheres may become
ellipsoids under nonuniform scale. At most 256 proxies and 1–60 ticks of history
are retained (default 12 ticks). Failed sampling quarantines a stepped server.

The trusted host calls `historical_hits(peer, ticket, generation, &LagQuery)`.
The query selects an exact completed tick, shooter, ownership epoch, world ray,
range and collision mask. The shooter must be owned at both sampling and query
time. Ray origin must lie within the server-configured allowance around its
sampled origin; direction must be normalized and range bounded. Queries before
the current connection, outside history, in the future or across an ownership
transfer/presentation discontinuity are rejected. Results are ordered by world
ray distance then UUID, and include the sampled tick and hit point. Include
blocker groups to apply game-specific occlusion policy.

History and hit results are server observations. Casting does not rewind the
live solver, execute gameplay callbacks or change checkpoints. The host/game owns
fire cadence, damage, friendly-fire and what results to disclose. No raw HTTP hit
query is exposed, so hidden proxies do not become a client inspection endpoint.
This is historical declared-proxy ray testing, not rollback physics or arbitrary
mesh hit testing. History is intentionally not an offline save: a new/restored
server starts with its current sample and builds a fresh connection history.

`cargo test -p engine_runtime --test it --locked -- network_lag::` and
`node scripts/check-network.mjs test-results/NEW --lag` cover a moving target's
historical hit/current miss, transformed blocker ordering, bounded queries,
revoked generations/ownership and unchanged authoritative continuation.

## Authoritative world travel

Construct `NetworkServer::from_world(WorldSession, session, tickets)` and configure
private views before joining. The world must use the composed continuous clock
(explicit scene layers or persistence); legacy resetting-clock worlds are rejected.
The CLI recognizes `engine.world@1` on the selected root, resolves the complete
world through Project, and requires `--view`. Game callbacks request declared
edges through the ordinary world command resource, or the trusted host calls
`prepare_world_transition(edge, observed_epoch)`. Clients cannot choose or author
world destinations.

Every live view carries `world`: active scene, transition sequence, phase, epoch
and optional destination. It omits hidden world/source hashes and failure details.
While preparation is pending, simulation time freezes and new input is rejected;
`NetworkHost.step` only polls. Peer leases still advance so a disconnected peer
cannot permanently hold the barrier. Keep polling during asset admission.

Stop the ordinary input pump when the phase becomes `prepared`. For each client:

1. Call `host.travelCandidate(epoch)` using the observed preparation epoch.
2. Admit that projection in a **separate** `WasmNetworkView` and prepare its renderer
   and allowlisted assets. A candidate is not a live replication acknowledgement.
3. Only after successful admission call `host.readyForTravel(epoch)`.
4. Poll the original client until it observes the destination in phase `active`,
   prepare/draw that live view, and resume ordinary input.

The server activates only after all connected peers acknowledge that exact epoch.
It checks destination owners, application/catalog, projected view limits, lag
proxies and continuous time before activation. Connections retain their generation;
activation advances the ownership epoch, discards queued old-world inputs and
rebases historical hit samples. Stale acknowledgements and old authority packets
cannot activate or mutate the new world. Failed destination admission keeps the
source world intact in phase `failed`; the trusted host can cancel with the
original epoch. No client cancellation or destination-authoring endpoint exists.

`save_world(label)` returns the complete WorldSession save, including persistent
groups and archived scenes. Restore through the ordinary guarded WorldSession
factory, then create a new NetworkServer with a fresh session ID and credentials.
Connections, readiness acknowledgements and tickets are not campaign state.
Full-checkpoint prediction across travel is not supported; private clients use
published observations and ordinary read-only renderer admission.

Checks: `cargo test -p engine_runtime --test it --locked -- network_world::`,
`node scripts/check-network.mjs test-results/NEW --world`, and
`node scripts/prepare-network-view-browser.mjs test-results/NEW --world`.
The last command prepares `/network-world.html?backend=webgpu` (also `webgl`);
run its printed native server command, press Run, preserve reports/screenshots,
and stop the server. The fixture tests a two-peer barrier, forward/return travel,
prepared rendering/picking and rejection of old-world packets. Exact campaign
save continuation is covered separately by the native/Wasm comparison.

## Streamed geometry and private-view detail

`NetworkServer::page_plan` returns the complete current immutable page selection
and original state hash, with an optional prepared-world epoch. `admit_pages`
validates the complete bytes against that observation before replacing anything.
The native HTTP service loads project assets at startup and between authoritative
ticks, including newly prepared destinations. Missing pages hold simulation and
queued input; transport leases still advance. Failed or stale delivery never
partially replaces geometry. Prepared views/readiness/activation reject unadmitted
pages, and successful delivery retires any prior readiness acknowledgment. Saved
worlds retain page cache/residency and exact solver continuation.

Generated terrain/tile children remain private unless their source owner opts into
`NetworkVisibility.streamed_children`. That flag shares the owner's audience/groups
and permits only generated **presentation**, not implicit component/resource fields.
Interest uses each child's observed position. Ordinary children never inherit this
permission. Page source bytes are not automatically added to `public_assets`.

Mesh presentation requires its base and every `mesh_lod` level in the reviewed
public asset allowlist. Browser `network-view-runtime.js` exports
`loadNetworkViewAssets`, `updateNetworkViewMeshStreaming` and
`networkViewMeshStatus`. These adapt the stock renderer and reuse ordinary
admission, fallback, eviction, 16-asset/32-MiB optional batches and failure backoff.
`NetworkHost.loadViewAsset` checks the admitted allowlist, uses credential headers,
verifies SHA256 bytes and has a separate bounded download slot so input/poll/lease
traffic continues. Host disconnect and world ownership changes supersede old
admission; callers should also provide `isCurrent` when replacing view owners.

`node scripts/check-network.mjs OUTPUT --pages` compares native/Wasm page plans,
travel readiness, generated presentation and saved continuation exactly. The
`network_assets_server` SDK example and `network-assets` browser fixture exercise
project asset delivery, private views, streamed terrain travel and delayed mesh
refinement together. They create no game.

The browser host permits two concurrent asset requests (32 MiB each, five-second
request deadline), independently of serialized control traffic. This allows one
foreground admission to overlap optional detail. A third request rejects at the
capacity boundary. Disconnect aborts both; generation and SHA256 checks still
reject late or altered bytes. The view adapter also rejects a superseded world
epoch before importing results.
