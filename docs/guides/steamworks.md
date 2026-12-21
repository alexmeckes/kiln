# Steam and Steam Deck integration

`engine_platform_host::steam` defines the engine-side Steamworks desktop
platform boundary without bundling Valve's proprietary Steamworks SDK or
`steam_api64` binary inside the engine workspace. Game repositories keep the
proprietary SDK dependency in a thin game-owned desktop wrapper crate that
implements `SteamBackend` and passes it into `SteamPlatformProvider`.

See [platform services](../architecture/platform-services.md) for the shared deterministic host
driver (`PlatformHost`, `engine.platform@1`) and [native player](native-player.md)
for desktop export layout and controls.

## Why the Steamworks SDK stays outside the engine

- **License and redistribution hygiene**: Valve's Steamworks SDK (`steam_api64.dll`
  / `libsteam_api.so` / `libsteam_api.dylib`) is governed by the Steamworks SDK
  Access Agreement and cannot be redistributed in an open engine repository.
- **Deterministic simulation identity**: `engine_platform_host` is host-only
  (never linked into the simulation catalog or Wasm build). Updating a Steam
  wrapper does not alter `identities.simulation`, invalidate exact checkpoints,
  or break native/Wasm parity.
- **Offline and CI verification**: Every achievement mapping, overlay pause
  signal, cloud quota bound, and lobby invite path can be tested deterministically
  in CI and on Steam Deck devkits without a running Steam client using
  `MockSteamBackend`.

## Engine boundary (`engine_platform_host::steam`)

| Type | Responsibility |
| --- | --- |
| `SteamAppConfig` | Validated app configuration: non-zero `app_id: u32`, logical-to-Steam achievement map (`achievements: BTreeMap<String, String>`, keys/values `1..=64` ASCII), `cloud_quota_bytes` (`<= 64 MiB`), `enable_rich_presence`, and `enable_overlay_pause`. |
| `SteamEvent` | Non-blocking callback events drained on the engine thread: `OverlayToggled { active }`, `AchievementStored { api_name, unlocked }`, `CloudSyncCompleted { slot, ok, detail }`, `LobbyJoinRequested { lobby_id, friend_steam_id }`, `RichPresenceUpdated { ok }`, and `ConnectionState { online, steam_id }`. |
| `SteamBackend` | Engine-thread, non-blocking trait implemented by a game's Steamworks wrapper (or `MockSteamBackend`). |
| `SteamCloudBridge` | Validates save slot names (rejects `..`, `/`, `\`, NUL, empty, and `> 64` bytes) and mirrors bounded desktop save slots onto `SteamBackend` within `cloud_quota_bytes`. |
| `SteamPlatformProvider<B>` | Implements `engine_platform_host::host::PlatformProvider` over any `B: SteamBackend`. Polls `run_callbacks`, tracks `overlay_active`, `online`, and `pending_lobby_joins`, unlocks achievements idempotently through the logical map, updates rich presence, mirrors bounded cloud saves, and degrades gracefully offline or when Steam is uninitialized. |
| `SteamAppManifest` / `write_steam_appid_file` / `validate_steam_appid` / `SteamworksRuntimePlan` | Wave 43 Steamworks shipping helpers validating positive non-zero Steam AppIDs, writing clean `steam_appid.txt` manifests, and describing the native desktop wrapper hookup for games opting into `steamworks-rs`. |
| `MockSteamBackend` | Deterministic in-memory `SteamBackend` for unit/integration tests and CI verification without `steam_api64`. |

### `SteamBackend` contract

Every `SteamBackend` method executes on the engine thread and **must not block**
on network I/O or modal dialogs:

```rust
pub trait SteamBackend {
    fn is_initialized(&self) -> bool;
    fn run_callbacks(&mut self, out: &mut Vec<SteamEvent>);
    fn unlock_achievement(&mut self, api_name: &str) -> Result<(), String>;
    fn set_rich_presence(&mut self, key: &str, value: &str) -> Result<(), String>;
    fn clear_rich_presence(&mut self);
    fn write_cloud_file(&mut self, name: &str, bytes: &[u8]) -> Result<(), String>;
    fn read_cloud_file(&mut self, name: &str, max_bytes: usize) -> Result<Option<Vec<u8>>, String>;
    fn delete_cloud_file(&mut self, name: &str) -> Result<(), String>;
}
```

## Wiring a game-owned Steamworks wrapper

In your game's desktop launcher crate (outside the shared simulation crate),
add your Steamworks binding (such as `steamworks` / `steamworks-rs` or a thin
C ABI wrapper over `steam_api_flat.h`) and implement `SteamBackend`:

1. **Initialize safely with offline fallback**: Call `SteamAPI_Init` at launch
   (or `Client::init_app(app_id)`). If the Steam client is absent, offline, or
   uninitialized, return `is_initialized() == false`. `SteamPlatformProvider`
   never panics or blocks; the game continues running with local desktop saves.
2. **Pump callbacks once per frame**: Inside `run_callbacks(&mut self, out)`,
   invoke `SteamAPI_RunCallbacks` and forward queued Steam callbacks into `out`
   (`GameOverlayActivated_t` → `SteamEvent::OverlayToggled`,
   `UserStatsStored_t` → `SteamEvent::AchievementStored`,
   `GameLobbyJoinRequested_t` → `SteamEvent::LobbyJoinRequested`).
3. **Map logical achievements**: Register logical achievement keys in
   `SteamAppConfig.achievements` (for example, `"first_clear" -> "ACH_FIRST_CLEAR"`).
   Simulation code emits logical keys; `SteamPlatformProvider` translates them
   to Steam API names and deduplicates already-unlocked achievements.
4. **Pause on Steam Overlay**: When `enable_overlay_pause` is true and
   `SteamEvent::OverlayToggled { active: true }` arrives, the host observes
   `overlay_active` and can deliver a recorded pause/lifecycle transition into
   the game without mutating simulation state directly from a callback.
5. **Handle lobby join invites**: `SteamEvent::LobbyJoinRequested` is captured
   in `pending_lobby_joins` for the desktop host/game flow to inspect and act
   on explicitly.
6. **Mirror saves with `SteamCloudBridge`**: Keep local desktop storage as the
   authoritative immediate store (`engine_desktop::storage`), and mirror bounded
   slot payloads through `SteamCloudBridge::{save_slot, load_slot, delete_slot}`.
   Slot names are strictly sanitized (no path separators, traversal `..`, NUL,
   or `> 64`-byte names) and total cloud usage is enforced against
   `cloud_quota_bytes` (`<= 64 MiB`).

## Deterministic testing without `steam_api64`

Use `MockSteamBackend` with `SteamPlatformProvider` and `PlatformHost` to verify
Steam integration deterministically in unit tests and CI:

```sh
cargo test -p engine_platform_host --test steam_adapter --locked -j2
cargo test -p engine_platform_host --locked -j2
```

`crates/engine_platform_host/tests/steam_adapter.rs` exercises:

- Validated `SteamAppConfig` bounds and uninitialized/offline fallback.
- `SteamEvent::OverlayToggled` tracking and `SteamEvent::LobbyJoinRequested`
  capture.
- Logical-to-Steam achievement name mapping and idempotent unlock handling.
- `SteamCloudBridge` save/load/delete round-trips, `cloud_quota_bytes`
  enforcement, and path-traversal rejection.
- Rich presence updates and clearing.

## Shipping checklist for Steam and Steam Deck

Before uploading a desktop build to SteamPipe, verify these prerequisites
alongside Valve's Steamworks Partner checklist:

- **Native builds & GPU**: Build native desktop packages (`engine export
  --backend native`, [desktop exports](desktop-exports.md)) — Windows DX12
  (Windows 10/11) and Linux native or Proton-validated Windows builds for Steam
  Deck.
- **Fullscreen & windowing**: Verify `Alt+Enter` borderless/fullscreen toggle
  and clean DPI/resize handling in the native window (`engine_desktop`).
- **Pause & controller navigation**: Provide a game-owned `Escape` / Start
  pause menu and full controller navigation (see [controller input](../reference/controller-input.md)
  and [UI visuals](../reference/ui-visuals.md)) for Steam Deck Verified/Playable readiness.
- **Save slots & Steam Cloud**: Configure Steam Cloud Auto-Cloud or
  `SteamCloudBridge` slot mirroring, and verify restore after relaunch.
- **End-to-end Steam desktop export & verification (`--steam-appid`, Wave 45)**:
  Export a native desktop package targeting Steam and verify `steam_appid.txt`
  in one repeatable pipeline:
  ```sh
  kiln export --project "$PROJECT" --target windows --backend native \
    --app-id com.example.mygame --steam-appid 480 --output "$OUT"
  kiln verify-package --package "$OUT" --require-steam --steam-appid 480
  ```
  `kiln export` validates `--steam-appid` (positive non-zero `u32`, desktop
  targets `windows`/`macos`/`linux` only; rejected on web/android/ios), writes
  `steam_appid.txt` via `engine_platform_host::steam::write_steam_appid_file`,
  and records `steam_appid` in the export manifest. Confirm the exported
  desktop package (`desktop.json`, executable, `steam_appid.txt`, and `player/`
  directory) contains no `.engine/` build caches, no private multiplayer
  invitation/ticket files, and no dev-only markers.
- **Scope reminder**: The engine provides the `engine_platform_host::steam`
  adapter boundary and `MockSteamBackend`, not bundled Valve binaries, SteamPipe
  upload scripts, Steam Networking Sockets/NAT punch-through, or Valve
  certification.
