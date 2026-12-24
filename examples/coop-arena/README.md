# Co-op Arena (`examples/coop-arena`)

A 2-player, zero-compile scripted 3D co-op arena (`runtime = "scripted"` in `engine.toml`, zero Rust code, zero `Cargo.toml`) built for live **1-command co-op editing jams** (`kiln collab jam` / `kiln collab play`).

## What's Inside

- Two `engine.network_owner@1` player avatars (`host` at `[-4, 0.75, 0]` in cyan, `guest` at `[+4, 0.75, 0]` in amber) driven by `engine.script@1`
- Six floating collectible crystal beacons (`Beacon_1`..`Beacon_6`) and an oscillating `Center_Bridge`
- `engine.input_map@1` bindings for both players (with `WASD` + `Space`/`Left Shift` for `host` and Arrow keys + `Right Shift`/`Enter` for `guest`)
- Live team score & beacon counter HUD (`HUD_Status`)

## 1-Command Live Co-op Jam

Share `.engine/collab.ticket` once out-of-band; per-peer co-op tickets are derived deterministically via `SHA-256` with `0600` permissions on Unix.

### Host (LAN or Local)

```sh
kiln collab jam --project examples/coop-arena --actor host --guests guest
```

### Host (Internet Room-Code Relay)

```sh
kiln collab jam \
  --project examples/coop-arena \
  --relay https://your-relay.workers.dev \
  --room-code ARENA-01 \
  --coop-bind 0.0.0.0:7777 \
  --allow-lan \
  --actor host \
  --guests guest
```

### Friend (Copy-Paste `join_command` from `collab_jam_ready`)

```sh
kiln collab play \
  --relay https://your-relay.workers.dev \
  --room-code ARENA-01 \
  --coop-join <HOST_IP>:7777 \
  --ticket-file ./collab.ticket \
  --project ./coop-mirror \
  --actor guest
```

Both players stay in the same live arena while humans and coding agents edit `scenes/arena.scene.json` through `kiln collab apply` or MCP `collab_apply`—valid changes hot-reload automatically without disconnecting.

## Instant Offline Verification

```sh
kiln validate-scenes --project examples/coop-arena
kiln health --project examples/coop-arena
```
