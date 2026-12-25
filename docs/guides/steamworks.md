# Steam and Steam Deck integration

`engine_platform_host::steam` and `engine_desktop::steam_host` define Kiln's
complete Steamworks desktop platform boundary without bundling Valve's
proprietary Steamworks SDK or `steam_api64` binary inside the engine workspace.
Game repositories keep the proprietary SDK dependency in a thin game-owned
desktop wrapper crate that implements `SteamBackend` and passes it into
`SteamPlatformProvider`, `SteamSessionDriver`, or `DesktopSteamHost`.

See [platform services](../architecture/platform-services.md) for the shared
deterministic host driver (`PlatformHost`, `engine.platform@1`),
[multiplayer](../architecture/multiplayer.md) for Kiln co-op rooms and relays,
and [native player](native-player.md) for desktop export layout and controls.

## Why the Steamworks SDK stays outside the engine

- **License and redistribution hygiene**: Valve's Steamworks SDK (`steam_api64.dll`
  / `libsteam_api.so` / `libsteam_api.dylib`) is governed by the Steamworks SDK
  Access Agreement and cannot be redistributed in an open engine repository.
- **Zero-SDK-dep default builds**: Non-Steam exports and default workspace builds
  never link C++ Steamworks shims or `steamworks-rs`.
- **Deterministic simulation identity**: `engine_platform_host` is host-only
  (never linked into the simulation catalog or Wasm build). Updating a Steam
  wrapper does not alter `identities.simulation`, invalidate exact checkpoints,
  or break native/Wasm parity.
- **Offline and CI verification**: Every achievement mapping, Rich Presence
  limit, Steam Overlay auto-pause transition, cloud quota bound, and co-op lobby
  invite path can be tested deterministically in CI and on Steam Deck devkits
  without a running Steam client using `MockSteamBackend`.

## Engine boundary (`engine_platform_host::steam`)

| Type | Responsibility |
| --- | --- |
| `SteamAppConfig` | Validated app configuration: non-zero `app_id: u32`, logical-to-Steam achievement map (`achievements: BTreeMap<String, String>`, keys/values `1..=64` ASCII), `cloud_quota_bytes` (`<= 64 MiB`), `enable_rich_presence`, and `enable_overlay_pause`. |
| `SteamEvent` | Non-blocking callback events drained on the engine thread: `OverlayToggled { active }`, `AchievementStored { api_name, unlocked }`, `CloudSyncCompleted { slot, ok, detail }`, `LobbyJoinRequested { lobby_id, friend_steam_id }`, `RichPresenceUpdated { ok }`, and `ConnectionState { online, steam_id }`. |
| `SteamBackend` | Engine-thread, non-blocking trait implemented by a game's Steamworks wrapper (or `MockSteamBackend`). Rich Presence, Overlay, and Lobby/Invite methods have backwards-compatible defaults. |
| `SteamBackendError` | Structured error enum (`NotInitialized`, `InvalidInput`, `LimitExceeded`, `LobbyNotFound`, `Unsupported`, `BackendFailure`) returned by Overlay, Lobby, and `SteamSessionDriver` calls. |
| `SteamOverlayDialog` | Overlay dialog target passed to `activate_overlay`: `Friends`, `Community`, `Players`, `Settings`, `Achievements`, `Store { app_id }`, and `InviteDialog { lobby_id }`. |
| `SteamLobbyType` / `SteamLobbyId` / `SteamLobbyInvite` / `SteamLobbyState` | Matchmaking lobby visibility, 64-bit lobby ID, incoming friend invites, and lobby membership/metadata snapshots. |
| `SteamCloudBridge` | Validates save slot names (rejects `..`, `/`, `\`, NUL, empty, and `> 64` bytes) and mirrors bounded desktop save slots onto `SteamBackend` within `cloud_quota_bytes`. |
| `SteamPlatformProvider<B>` | Implements `engine_platform_host::host::PlatformProvider` over any `B: SteamBackend`. Polls `run_callbacks`, tracks `overlay_active`, `online`, and `pending_lobby_joins`, unlocks achievements idempotently, validates Rich Presence limits, and mirrors bounded cloud saves. |
| `SteamSessionDriver<B>` | High-level per-frame driver wrapping `SteamPlatformProvider<B>`: pumps callbacks, tracks `overlay_just_opened` / `overlay_just_closed` edge transitions, enforces Steam Rich Presence & Lobby bounds, drains unified lobby invites, and bridges Cloud/Achievement calls safely. |
| `SteamAppManifest` / `write_steam_appid_file` / `validate_steam_appid` / `parse_steam_appid` / `SteamworksRuntimePlan` | Steamworks shipping helpers validating positive non-zero Steam AppIDs, writing clean `steam_appid.txt` manifests, and describing the native desktop wrapper hookup. |
| `MockSteamBackend` / `MockSteamFailureOp` | Deterministic in-memory `SteamBackend` supporting Rich Presence maps/limits, overlay toggle + dialog history, full lobby lifecycle + simulated invite queue, and one-shot failure injection. |

### `SteamBackend` contract

Every `SteamBackend` method executes on the engine thread and **must not block**
on network I/O or modal dialogs. Rich Presence, Steam Overlay, and Lobby/Invite
methods carry backwards-compatible defaults so minimal launchers only implement
the hooks they need:

```rust
pub trait SteamBackend {
    fn is_initialized(&self) -> bool;
    fn run_callbacks(&mut self, out: &mut Vec<SteamEvent>);
    fn unlock_achievement(&mut self, api_name: &str) -> Result<(), String>;
    fn set_rich_presence(&mut self, key: &str, value: &str) -> Result<(), String> {
        let _ = (key, value);
        Ok(())
    }
    fn clear_rich_presence(&mut self) {}
    fn write_cloud_file(&mut self, name: &str, bytes: &[u8]) -> Result<(), String>;
    fn read_cloud_file(&mut self, name: &str, max_bytes: usize) -> Result<Option<Vec<u8>>, String>;
    fn delete_cloud_file(&mut self, name: &str) -> Result<(), String>;

    // Steam Overlay (backwards-compatible defaults)
    fn overlay_active(&self) -> bool { false }
    fn activate_overlay(&mut self, dialog: SteamOverlayDialog) -> Result<(), SteamBackendError> {
        let _ = dialog;
        Ok(())
    }

    // Steam Lobbies & Co-op Invites (backwards-compatible defaults)
    fn create_lobby(
        &mut self,
        lobby_type: SteamLobbyType,
        max_members: u16,
    ) -> Result<SteamLobbyId, SteamBackendError> { ... }
    fn join_lobby(&mut self, lobby_id: SteamLobbyId) -> Result<SteamLobbyState, SteamBackendError> { ... }
    fn leave_lobby(&mut self, lobby_id: SteamLobbyId) -> Result<(), SteamBackendError> { ... }
    fn set_lobby_data(
        &mut self,
        lobby_id: SteamLobbyId,
        key: &str,
        value: &str,
    ) -> Result<(), SteamBackendError> { ... }
    fn lobby_state(&self, lobby_id: SteamLobbyId) -> Option<SteamLobbyState> { None }
    fn poll_lobby_invites(&mut self) -> Vec<SteamLobbyInvite> { Vec::new() }
}
```

## Desktop host bridge (`engine_desktop::steam_host`)

`engine_desktop::steam_host` pairs `SteamSessionDriver<B>` with native desktop
launch detection, overlay auto-pause state restoration, Rich Presence formatting,
and Kiln co-op lobby handoff:

- **`SteamLaunchConfig::detect(app_dir)`**: Checks the `SteamAppId` environment
  variable first, then `<app_dir>/steam_appid.txt`, validates the AppID via
  `engine_platform_host::steam::parse_steam_appid`, and builds a
  `SteamworksRuntimePlan`. Returns `Ok(None)` when neither source exists so
  non-Steam standalone builds degrade cleanly.
- **`DesktopSteamHost<B>`**:
  - **Graceful non-Steam / offline fallback**: `DesktopSteamHost::from_app_dir`
    returns an offline no-op host when `steam_appid.txt` is absent (and also
    no-ops safely when Steam is installed but the client is offline/uninitialized).
  - **Overlay-triggered gameplay auto-pause**: `poll()` tracks
    `overlay_just_opened` and `overlay_just_closed` transitions. Opening the
    overlay snapshots the player's prior pause state (for example, whether the
    Escape pause menu was already open) and holds `should_auto_pause() == true`.
    Closing the overlay restores that exact prior pause state instead of
    accidentally unpausing a paused menu.
  - **Rich Presence formatting & Steam limits**: `set_status(status, detail)`
    formats `"status"` and `"detail"` keys while enforcing Steamworks limits
    (`<= 64`-byte graphic ASCII keys, `<= 256`-byte control/NUL-free values, and
    at most `20` simultaneous active keys via `MAX_RICH_PRESENCE_KEYS`).
  - **Co-op lobby room-code / relay handoff**: `host_coop_lobby(room_code, max_players)`
    (or `host_coop_lobby_with_relay(...)`) creates a Steam lobby, writes
    `kiln_room` (and optional `kiln_relay`) lobby metadata, and publishes
    `connect = "+connect_lobby <lobby_id>"` Rich Presence. When a friend accepts
    the invite, `poll()` delivers the `SteamLobbyInvite`, and
    `accept_coop_invite(&invite)` joins the lobby and extracts `CoopLobbyHandoff`
    (`room_code`, `relay_hint`, `members`) so the desktop host can connect
    straight into the Kiln co-op session.

## Copy-paste `steamworks-rs` launcher wrapper example

In your **game's** native desktop launcher crate (outside the shared simulation
crate and outside Kiln's default workspace), add `steamworks = "0.11"` (or your
preferred pinned version) and implement `SteamBackend`:

```rust
use engine_desktop::steam_host::{DesktopSteamHost, SteamLaunchConfig};
use engine_platform_host::steam::{
    SteamBackend, SteamBackendError, SteamEvent, SteamLobbyId, SteamLobbyInvite,
    SteamLobbyState, SteamLobbyType, SteamOverlayDialog,
};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

pub struct SteamworksRsBackend {
    client: steamworks::Client,
    single: steamworks::SingleClient,
    events: Arc<Mutex<Vec<SteamEvent>>>,
    invites: Arc<Mutex<Vec<SteamLobbyInvite>>>,
    overlay_active: Arc<Mutex<bool>>,
    lobbies: BTreeMap<SteamLobbyId, SteamLobbyState>,
}

impl SteamworksRsBackend {
    pub fn init(app_id: u32) -> Result<Self, String> {
        let (client, single) = steamworks::Client::init_app(app_id)
            .map_err(|err| format!("SteamAPI_Init failed: {err}"))?;

        let events = Arc::new(Mutex::new(Vec::new()));
        let invites = Arc::new(Mutex::new(Vec::new()));
        let overlay_active = Arc::new(Mutex::new(false));

        {
            let events = Arc::clone(&events);
            let overlay_active = Arc::clone(&overlay_active);
            let _cb = client.register_callback(move |ev: steamworks::GameOverlayActivated| {
                if let Ok(mut flag) = overlay_active.lock() {
                    *flag = ev.active;
                }
                if let Ok(mut q) = events.lock() {
                    q.push(SteamEvent::OverlayToggled { active: ev.active });
                }
            });
        }
        {
            let events = Arc::clone(&events);
            let invites = Arc::clone(&invites);
            let _cb = client.register_callback(move |ev: steamworks::GameLobbyJoinRequested| {
                let lobby_raw = ev.lobby_steam_id.raw();
                let friend_raw = ev.friend_steam_id.raw().to_string();
                if let Ok(mut q) = invites.lock() {
                    q.push(SteamLobbyInvite {
                        lobby_id: SteamLobbyId(lobby_raw),
                        sender_id: friend_raw.clone(),
                        connect_hint: None,
                    });
                }
                if let Ok(mut q) = events.lock() {
                    q.push(SteamEvent::LobbyJoinRequested {
                        lobby_id: lobby_raw.to_string(),
                        friend_steam_id: Some(friend_raw),
                    });
                }
            });
        }

        let steam_id = client.user().steam_id().raw().to_string();
        if let Ok(mut q) = events.lock() {
            q.push(SteamEvent::ConnectionState {
                online: client.user().logged_on(),
                steam_id: Some(steam_id),
            });
        }

        Ok(Self {
            client,
            single,
            events,
            invites,
            overlay_active,
            lobbies: BTreeMap::new(),
        })
    }
}

impl SteamBackend for SteamworksRsBackend {
    fn is_initialized(&self) -> bool {
        true
    }

    fn run_callbacks(&mut self, out: &mut Vec<SteamEvent>) {
        self.single.run_callbacks();
        if let Ok(mut q) = self.events.lock() {
            out.append(&mut q);
        }
    }

    fn unlock_achievement(&mut self, api_name: &str) -> Result<(), String> {
        let stats = self.client.user_stats();
        stats
            .achievement(api_name)
            .set()
            .map_err(|_| format!("Failed to set Steam achievement '{api_name}'"))?;
        stats
            .store_stats()
            .map_err(|_| "Failed to store Steam user stats".to_owned())
    }

    fn set_rich_presence(&mut self, key: &str, value: &str) -> Result<(), String> {
        if self.client.friends().set_rich_presence(key, Some(value)) {
            Ok(())
        } else {
            Err(format!("Steam rejected rich presence key '{key}'"))
        }
    }

    fn clear_rich_presence(&mut self) {
        self.client.friends().clear_rich_presence();
    }

    fn write_cloud_file(&mut self, name: &str, bytes: &[u8]) -> Result<(), String> {
        use std::io::Write;
        let mut writer = self.client.remote_storage().file(name).write();
        writer
            .write_all(bytes)
            .map_err(|err| format!("Steam Cloud write failed for '{name}': {err}"))
    }

    fn read_cloud_file(&mut self, name: &str, max_bytes: usize) -> Result<Option<Vec<u8>>, String> {
        use std::io::Read;
        let file = self.client.remote_storage().file(name);
        if !file.exists() {
            return Ok(None);
        }
        let mut buf = Vec::new();
        file.read()
            .take((max_bytes as u64).saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(|err| format!("Steam Cloud read failed for '{name}': {err}"))?;
        if buf.len() > max_bytes {
            return Err(format!("Steam Cloud file '{name}' exceeds {max_bytes} bytes"));
        }
        Ok(Some(buf))
    }

    fn delete_cloud_file(&mut self, name: &str) -> Result<(), String> {
        if self.client.remote_storage().file(name).delete() {
            Ok(())
        } else {
            Err(format!("Steam Cloud delete failed for '{name}'"))
        }
    }

    fn overlay_active(&self) -> bool {
        self.overlay_active.lock().map(|g| *g).unwrap_or(false)
    }

    fn activate_overlay(&mut self, dialog: SteamOverlayDialog) -> Result<(), SteamBackendError> {
        let friends = self.client.friends();
        match dialog {
            SteamOverlayDialog::Friends => friends.activate_game_overlay("friends"),
            SteamOverlayDialog::Community => friends.activate_game_overlay("community"),
            SteamOverlayDialog::Players => friends.activate_game_overlay("players"),
            SteamOverlayDialog::Settings => friends.activate_game_overlay("settings"),
            SteamOverlayDialog::Achievements => friends.activate_game_overlay("achievements"),
            SteamOverlayDialog::Store { app_id } => {
                friends.activate_game_overlay_to_store(
                    steamworks::AppId(app_id),
                    steamworks::OverlayToStoreFlag::None,
                );
            }
            SteamOverlayDialog::InviteDialog { lobby_id } => {
                friends.activate_invite_dialog(steamworks::LobbyId::from_raw(lobby_id));
            }
        }
        Ok(())
    }

    fn set_lobby_data(
        &mut self,
        lobby_id: SteamLobbyId,
        key: &str,
        value: &str,
    ) -> Result<(), SteamBackendError> {
        let ok = self.client.matchmaking().set_lobby_data(
            steamworks::LobbyId::from_raw(lobby_id.0),
            key,
            value,
        );
        if !ok {
            return Err(SteamBackendError::BackendFailure(
                "ISteamMatchmaking::SetLobbyData returned false".into(),
            ));
        }
        if let Some(state) = self.lobbies.get_mut(&lobby_id) {
            state.metadata.insert(key.to_owned(), value.to_owned());
        }
        Ok(())
    }

    fn lobby_state(&self, lobby_id: SteamLobbyId) -> Option<SteamLobbyState> {
        self.lobbies.get(&lobby_id).cloned()
    }

    fn poll_lobby_invites(&mut self) -> Vec<SteamLobbyInvite> {
        self.invites
            .lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default()
    }
}

/// Wire `DesktopSteamHost` in your native launcher's startup path.
pub fn init_desktop_steam(app_dir: &Path) -> Result<DesktopSteamHost<SteamworksRsBackend>, String> {
    match SteamLaunchConfig::detect(app_dir)? {
        Some(launch) => {
            let backend = SteamworksRsBackend::init(launch.app_id)?;
            DesktopSteamHost::from_launch_config(Some(launch), backend)
        }
        None => Ok(DesktopSteamHost::offline_noop()),
    }
}
```

Note: `steamworks-rs` lobby creation (`Matchmaking::create_lobby`) and joining
(`Matchmaking::join_lobby`) complete asynchronously via Steam callbacks; cache
the resulting `SteamLobbyState` inside your wrapper (mirroring `SteamLobbyType`
to `steamworks::LobbyType`) and invoke `DesktopSteamHost::poll()` once per frame
on the host main thread.

## Deterministic testing without `steam_api64`

Use `MockSteamBackend` with `SteamPlatformProvider`, `SteamSessionDriver`, and
`DesktopSteamHost` to verify Steam integration deterministically in unit tests
and CI:

```sh
cargo test -p engine_platform_host --test steam_adapter --locked -j2
cargo test -p engine_platform_host --lib steam --locked -j2
cargo test -p engine_desktop --lib steam_host --locked -j2
```

Coverage includes:

- Validated `SteamAppConfig` bounds, `SteamLaunchConfig::detect`, and
  uninitialized / non-Steam offline fallback.
- Rich Presence byte length limits (`64`-byte keys, `256`-byte values), NUL
  rejection, and the `20`-key Steamworks cap (`MAX_RICH_PRESENCE_KEYS`).
- `SteamOverlayDialog` validation, `MockSteamBackend` overlay history,
  `SteamSessionDriver` open/close edge transitions, and `DesktopSteamHost`
  gameplay auto-pause that restores prior pause state cleanly.
- Full lobby create/join/metadata/invite/leave lifecycle, `kiln_room` /
  `kiln_relay` co-op handoff, and one-shot failure injection (`MockSteamFailureOp`).
- Logical-to-Steam achievement name mapping, idempotent unlocks, and
  `SteamCloudBridge` quota & path-traversal enforcement.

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
  pause menu wired through `DesktopSteamHost::set_gameplay_paused` and full
  controller navigation (see [controller input](../reference/controller-input.md)
  and [UI visuals](../reference/ui-visuals.md)) for Steam Deck Verified/Playable
  readiness.
- **Save slots & Steam Cloud**: Configure Steam Cloud Auto-Cloud or
  `SteamCloudBridge` slot mirroring, and verify restore after relaunch.
- **End-to-end Steam desktop export & verification (`--steam-appid`)**:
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
- **Scope reminder**: Kiln provides the `engine_platform_host::steam` and
  `engine_desktop::steam_host` adapter boundaries and `MockSteamBackend`, not
  bundled Valve binaries, SteamPipe upload scripts, Steam Networking Sockets/NAT
  punch-through, or Valve certification.
