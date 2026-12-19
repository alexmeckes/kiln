//! Engine-side Steamworks desktop platform adapter boundary (Issue #159).
//!
//! Keeps Valve's proprietary `steam_api64`/SDK completely outside the deterministic engine
//! crates. Game-owned desktop launchers implement [`SteamBackend`] over `steamworks-rs` or
//! the C ABI and attach [`SteamPlatformProvider`] to [`crate::PlatformHost`]. Deterministic
//! CI and Steam Deck offline verification use [`MockSteamBackend`].
use crate::host::provider::{Capabilities, PlatformProvider};
use crate::port::{self, ProviderEvent, ResultEvent};
use engine_platform::wire::{Outcome, Service, UnsupportedReason};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Standard Steamworks AppID filename expected beside desktop executables during
/// Steam-targeted launches and verified by `kiln verify-package --require-steam`.
pub const STEAM_APPID_FILENAME: &str = "steam_appid.txt";

/// Hard upper bound on Steam Cloud quota managed by [`SteamCloudBridge`] (64 MiB).
pub const MAX_CLOUD_QUOTA_BYTES: usize = 64 * 1024 * 1024;
/// Maximum logical-to-Steam achievement mappings in [`SteamAppConfig`].
pub const MAX_ACHIEVEMENT_MAPPINGS: usize = 256;
/// Maximum byte length of a logical or Steam API achievement identifier.
pub const MAX_ACHIEVEMENT_ID_LEN: usize = 64;
/// Maximum byte length of a validated cloud slot name.
pub const MAX_CLOUD_SLOT_LEN: usize = 64;
/// Maximum byte length of a Steam rich-presence key.
pub const MAX_RICH_PRESENCE_KEY_LEN: usize = 64;
/// Maximum byte length of a Steam rich-presence value.
pub const MAX_RICH_PRESENCE_VALUE_LEN: usize = 256;
/// Maximum queued lobby join requests retained before dropping the oldest entry.
pub const MAX_PENDING_LOBBY_JOINS: usize = 16;
/// Maximum queued cloud sync event notifications retained before dropping the oldest entry.
pub const MAX_CLOUD_SYNC_EVENTS: usize = 64;
/// Maximum callback events drained in a single `poll_steam_events` call.
const MAX_CALLBACK_BATCH: usize = 256;

/// Validate a Steam AppID (must be strictly positive and non-zero).
pub fn validate_steam_appid(app_id: u32) -> Result<u32, String> {
    if app_id == 0 {
        return Err("Steam AppID must be a positive non-zero integer".into());
    }
    Ok(app_id)
}

/// Parse and validate the text contents of a `steam_appid.txt` file.
pub fn parse_steam_appid(text: &str) -> Result<u32, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err("steam_appid.txt must contain a single positive numeric Steam AppID".into());
    }
    let parsed = trimmed
        .parse::<u32>()
        .map_err(|_| "steam_appid.txt AppID overflows u32".to_owned())?;
    validate_steam_appid(parsed)
}

/// Write a clean, LF-terminated `steam_appid.txt` file inside `dir`.
pub fn write_steam_appid_file(dir: &Path, app_id: u32) -> Result<PathBuf, String> {
    let app_id = validate_steam_appid(app_id)?;
    if !dir.is_dir() {
        return Err(format!(
            "Steam AppID target directory does not exist: {}",
            dir.display()
        ));
    }
    let path = dir.join(STEAM_APPID_FILENAME);
    std::fs::write(&path, format!("{app_id}\n"))
        .map_err(|err| format!("Failed to write {}: {err}", path.display()))?;
    Ok(path)
}

/// Shipping manifest metadata for a Steam-targeted desktop package (Issue #159).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SteamAppManifest {
    pub app_id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depot_id: Option<u32>,
    pub app_name: String,
    pub executable: String,
    pub cloud_quota_bytes: usize,
    pub enable_overlay_pause: bool,
    pub enable_rich_presence: bool,
}

impl SteamAppManifest {
    pub fn validate(&self) -> Result<(), String> {
        validate_steam_appid(self.app_id)?;
        if let Some(depot_id) = self.depot_id
            && depot_id == 0
        {
            return Err("Steam depot_id must be positive when specified".into());
        }
        let name = self.app_name.trim();
        if name.is_empty() || name.len() > 128 || name.chars().any(|c| c.is_control()) {
            return Err("Steam app_name must be 1..=128 printable characters".into());
        }
        let exe = self.executable.trim();
        if exe.is_empty()
            || exe.len() > 256
            || exe.contains("..")
            || exe.starts_with('/')
            || exe.starts_with('\\')
            || exe.chars().any(|c| c.is_control())
        {
            return Err(
                "Steam executable must be a safe relative path without '..' or control characters"
                    .into(),
            );
        }
        if self.cloud_quota_bytes > MAX_CLOUD_QUOTA_BYTES {
            return Err(format!(
                "Steam cloud_quota_bytes ({}) exceeds {} byte maximum",
                self.cloud_quota_bytes, MAX_CLOUD_QUOTA_BYTES
            ));
        }
        Ok(())
    }

    /// Canonical LF-only `steam_appid.txt` contents for this manifest.
    pub fn appid_file_contents(&self) -> Result<String, String> {
        self.validate()?;
        Ok(format!("{}\n", self.app_id))
    }
}

/// Concise native launcher hookup checklist for games opting into `steamworks-rs`
/// while keeping proprietary Valve SDK binaries outside Kiln's deterministic core.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteamworksRuntimePlan {
    pub app_id: u32,
    pub sdk_boundary: &'static str,
    pub appid_filename: &'static str,
    pub required_callbacks: Vec<&'static str>,
    pub host_steps: Vec<&'static str>,
    pub shipping_notes: Vec<&'static str>,
}

impl SteamworksRuntimePlan {
    pub fn for_app(app_id: u32) -> Result<Self, String> {
        let app_id = validate_steam_appid(app_id)?;
        Ok(Self {
            app_id,
            sdk_boundary: "Game-owned native desktop launcher implements engine_platform_host::steam::SteamBackend over steamworks-rs",
            appid_filename: STEAM_APPID_FILENAME,
            required_callbacks: vec![
                "GameOverlayActivated -> SteamEvent::OverlayToggled",
                "UserStatsStored -> SteamEvent::AchievementStored",
                "GameLobbyJoinRequested -> SteamEvent::LobbyJoinRequested",
            ],
            host_steps: vec![
                "Add steamworks-rs only in your game's native desktop launcher crate (never in game simulation or engine_core)",
                "Initialize Steamworks client at startup (checking restart_app_if_necessary for release SteamPipe builds)",
                "Wrap your SteamBackend in SteamPlatformProvider::new(config, backend)?.into_shared() and register with PlatformHost",
                "Pump poll_steam_events() once per frame on the host main thread and forward pause when should_pause_for_overlay() is true",
            ],
            shipping_notes: vec![
                "Include steam_appid.txt for Steam dev/staging verification and validate with kiln verify-package --require-steam --steam-appid <ID>",
                "Ship Valve's redistributable steam_api64 library beside the executable per Steamworks partner license terms",
            ],
        })
    }

    pub fn for_manifest(manifest: &SteamAppManifest) -> Result<Self, String> {
        manifest.validate()?;
        Self::for_app(manifest.app_id)
    }
}

/// Validated Steam application configuration owned by the desktop host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SteamAppConfig {
    pub app_id: u32,
    #[serde(default)]
    pub achievements: BTreeMap<String, String>,
    pub cloud_quota_bytes: usize,
    pub enable_rich_presence: bool,
    pub enable_overlay_pause: bool,
}

impl SteamAppConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.app_id == 0 {
            return Err("Steam app_id must be nonzero".into());
        }
        if self.cloud_quota_bytes > MAX_CLOUD_QUOTA_BYTES {
            return Err(format!(
                "Steam cloud_quota_bytes ({}) exceeds {} byte maximum",
                self.cloud_quota_bytes, MAX_CLOUD_QUOTA_BYTES
            ));
        }
        if self.achievements.len() > MAX_ACHIEVEMENT_MAPPINGS {
            return Err(format!(
                "Steam achievement map exceeds {MAX_ACHIEVEMENT_MAPPINGS} entries"
            ));
        }
        for (logical, api_name) in &self.achievements {
            if !valid_ascii_id(logical, MAX_ACHIEVEMENT_ID_LEN) {
                return Err(format!(
                    "Invalid logical achievement id (expected 1..={MAX_ACHIEVEMENT_ID_LEN} graphic ASCII bytes)"
                ));
            }
            if !valid_ascii_id(api_name, MAX_ACHIEVEMENT_ID_LEN) {
                return Err(format!(
                    "Invalid Steam achievement api_name for '{logical}' (expected 1..={MAX_ACHIEVEMENT_ID_LEN} graphic ASCII bytes)"
                ));
            }
        }
        Ok(())
    }
}

fn valid_ascii_id(value: &str, max_len: usize) -> bool {
    !value.is_empty() && value.len() <= max_len && value.bytes().all(|b| b.is_ascii_graphic())
}

fn sanitize_bounded(mut value: String, max_len: usize) -> String {
    value.retain(|c| !c.is_control());
    if value.len() > max_len {
        let mut end = max_len;
        while !value.is_char_boundary(end) {
            end -= 1;
        }
        value.truncate(end);
    }
    value
}

/// Asynchronous Steam callback event delivered during [`SteamBackend::run_callbacks`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SteamEvent {
    OverlayToggled {
        active: bool,
    },
    AchievementStored {
        api_name: String,
        unlocked: bool,
    },
    CloudSyncCompleted {
        slot: String,
        ok: bool,
        detail: Option<String>,
    },
    LobbyJoinRequested {
        lobby_id: String,
        friend_steam_id: Option<String>,
    },
    RichPresenceUpdated {
        ok: bool,
    },
    ConnectionState {
        online: bool,
        steam_id: Option<String>,
    },
}

/// Captured Steam lobby join invitation queued for the desktop host to act on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LobbyJoinRequest {
    pub lobby_id: String,
    pub friend_steam_id: Option<String>,
}

/// Recorded result of a Steam Cloud synchronization event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloudSyncStatus {
    pub slot: String,
    pub ok: bool,
    pub detail: Option<String>,
}

/// Non-blocking, engine-thread Steamworks SDK boundary implemented by a game launcher.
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

/// Safe, quota-enforced slot bridge mirroring desktop save slots onto [`SteamBackend`].
#[derive(Clone, Debug)]
pub struct SteamCloudBridge {
    quota_bytes: usize,
    slot_sizes: BTreeMap<String, usize>,
}

impl SteamCloudBridge {
    pub fn new(quota_bytes: usize) -> Result<Self, String> {
        if quota_bytes > MAX_CLOUD_QUOTA_BYTES {
            return Err(format!(
                "Steam cloud quota ({quota_bytes} bytes) exceeds {MAX_CLOUD_QUOTA_BYTES} byte maximum"
            ));
        }
        Ok(Self {
            quota_bytes,
            slot_sizes: BTreeMap::new(),
        })
    }

    /// Validate a cloud save slot name, rejecting path traversal, separators, NULs, and oversized names.
    pub fn validate_slot_name(slot: &str) -> Result<(), String> {
        if slot.is_empty() || slot.len() > MAX_CLOUD_SLOT_LEN {
            return Err(format!(
                "Cloud slot name must be 1..={MAX_CLOUD_SLOT_LEN} bytes"
            ));
        }
        if slot.contains("..")
            || slot.starts_with('.')
            || slot.contains('/')
            || slot.contains('\\')
            || slot.contains('\0')
            || !slot
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        {
            return Err(
                "Cloud slot name must use safe ASCII [A-Za-z0-9_.-] without path traversal or leading '.'"
                    .into(),
            );
        }
        Ok(())
    }

    pub fn quota_bytes(&self) -> usize {
        self.quota_bytes
    }

    pub fn used_bytes(&self) -> usize {
        self.slot_sizes.values().copied().sum()
    }

    pub fn save_slot<B: SteamBackend>(
        &mut self,
        backend: &mut B,
        slot: &str,
        bytes: &[u8],
    ) -> Result<(), String> {
        Self::validate_slot_name(slot)?;
        if !backend.is_initialized() {
            return Err("Steam backend is not initialized".into());
        }
        if self.quota_bytes == 0 {
            return Err("Steam cloud storage is disabled (quota is 0 bytes)".into());
        }
        let previous = self.slot_sizes.get(slot).copied().unwrap_or(0);
        let projected = self
            .used_bytes()
            .saturating_sub(previous)
            .saturating_add(bytes.len());
        if projected > self.quota_bytes {
            return Err(format!(
                "Cloud save for slot '{slot}' ({projected} total bytes) exceeds {} byte quota",
                self.quota_bytes
            ));
        }
        backend.write_cloud_file(slot, bytes)?;
        self.slot_sizes.insert(slot.to_owned(), bytes.len());
        Ok(())
    }

    pub fn load_slot<B: SteamBackend>(
        &mut self,
        backend: &mut B,
        slot: &str,
    ) -> Result<Option<Vec<u8>>, String> {
        Self::validate_slot_name(slot)?;
        if !backend.is_initialized() {
            return Err("Steam backend is not initialized".into());
        }
        if self.quota_bytes == 0 {
            return Err("Steam cloud storage is disabled (quota is 0 bytes)".into());
        }
        let loaded = backend.read_cloud_file(slot, self.quota_bytes)?;
        if let Some(ref data) = loaded {
            if data.len() > self.quota_bytes {
                return Err(format!(
                    "Cloud slot '{slot}' ({} bytes) exceeds {} byte quota",
                    data.len(),
                    self.quota_bytes
                ));
            }
            self.slot_sizes.insert(slot.to_owned(), data.len());
        } else {
            self.slot_sizes.remove(slot);
        }
        Ok(loaded)
    }

    pub fn delete_slot<B: SteamBackend>(
        &mut self,
        backend: &mut B,
        slot: &str,
    ) -> Result<(), String> {
        Self::validate_slot_name(slot)?;
        if !backend.is_initialized() {
            return Err("Steam backend is not initialized".into());
        }
        backend.delete_cloud_file(slot)?;
        self.slot_sizes.remove(slot);
        Ok(())
    }
}

/// Steam desktop [`PlatformProvider`] backed by any [`SteamBackend`].
pub struct SteamPlatformProvider<B: SteamBackend> {
    config: SteamAppConfig,
    backend: B,
    cloud: SteamCloudBridge,
    overlay_active: bool,
    online: bool,
    steam_id: Option<String>,
    last_reported_initialized: bool,
    unlocked_achievements: BTreeSet<String>,
    stored_achievements: BTreeSet<String>,
    pending_lobby_joins: Vec<LobbyJoinRequest>,
    cloud_sync_events: Vec<CloudSyncStatus>,
    rich_presence: BTreeMap<String, String>,
    rich_presence_ok: Option<bool>,
    queued_events: Vec<ProviderEvent>,
    callback_scratch: Vec<SteamEvent>,
}

impl<B: SteamBackend> SteamPlatformProvider<B> {
    pub fn new(config: SteamAppConfig, backend: B) -> Result<Self, String> {
        config.validate()?;
        let cloud = SteamCloudBridge::new(config.cloud_quota_bytes)?;
        let initialized = backend.is_initialized();
        Ok(Self {
            config,
            backend,
            cloud,
            overlay_active: false,
            online: initialized,
            steam_id: None,
            last_reported_initialized: initialized,
            unlocked_achievements: BTreeSet::new(),
            stored_achievements: BTreeSet::new(),
            pending_lobby_joins: Vec::new(),
            cloud_sync_events: Vec::new(),
            rich_presence: BTreeMap::new(),
            rich_presence_ok: None,
            queued_events: Vec::new(),
            callback_scratch: Vec::new(),
        })
    }

    /// Wrap in a shared handle that also implements [`PlatformProvider`], allowing a host
    /// to pass a clone into [`crate::PlatformHost::new`] while retaining typed Steam access.
    pub fn into_shared(self) -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(self))
    }

    pub fn config(&self) -> &SteamAppConfig {
        &self.config
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    pub fn is_initialized(&self) -> bool {
        self.backend.is_initialized()
    }

    pub fn overlay_active(&self) -> bool {
        self.overlay_active
    }

    pub fn should_pause_for_overlay(&self) -> bool {
        self.config.enable_overlay_pause && self.overlay_active
    }

    pub fn is_online(&self) -> bool {
        self.backend.is_initialized() && self.online
    }

    pub fn steam_id(&self) -> Option<&str> {
        self.steam_id.as_deref()
    }

    pub fn unlocked_achievements(&self) -> &BTreeSet<String> {
        &self.unlocked_achievements
    }

    pub fn stored_achievements(&self) -> &BTreeSet<String> {
        &self.stored_achievements
    }

    pub fn pending_lobby_joins(&self) -> &[LobbyJoinRequest] {
        &self.pending_lobby_joins
    }

    pub fn drain_lobby_joins(&mut self) -> Vec<LobbyJoinRequest> {
        std::mem::take(&mut self.pending_lobby_joins)
    }

    pub fn cloud_sync_events(&self) -> &[CloudSyncStatus] {
        &self.cloud_sync_events
    }

    pub fn drain_cloud_sync_events(&mut self) -> Vec<CloudSyncStatus> {
        std::mem::take(&mut self.cloud_sync_events)
    }

    pub fn rich_presence(&self) -> &BTreeMap<String, String> {
        &self.rich_presence
    }

    pub fn rich_presence_ok(&self) -> Option<bool> {
        self.rich_presence_ok
    }

    pub fn cloud_used_bytes(&self) -> usize {
        self.cloud.used_bytes()
    }

    pub fn cloud_quota_bytes(&self) -> usize {
        self.cloud.quota_bytes()
    }

    /// Pump pending Steam callbacks from the underlying backend without blocking.
    /// Returns the number of processed [`SteamEvent`] items.
    pub fn poll_steam_events(&mut self) -> usize {
        self.callback_scratch.clear();
        if !self.backend.is_initialized() {
            self.online = false;
            self.overlay_active = false;
            return 0;
        }
        self.backend.run_callbacks(&mut self.callback_scratch);
        let count = self.callback_scratch.len().min(MAX_CALLBACK_BATCH);
        for event in self.callback_scratch.drain(..count) {
            match event {
                SteamEvent::OverlayToggled { active } => {
                    self.overlay_active = active;
                }
                SteamEvent::AchievementStored { api_name, unlocked } => {
                    let api_name = sanitize_bounded(api_name, MAX_ACHIEVEMENT_ID_LEN);
                    if unlocked && !api_name.is_empty() {
                        self.stored_achievements.insert(api_name);
                    }
                }
                SteamEvent::CloudSyncCompleted { slot, ok, detail } => {
                    if self.cloud_sync_events.len() >= MAX_CLOUD_SYNC_EVENTS {
                        self.cloud_sync_events.remove(0);
                    }
                    self.cloud_sync_events.push(CloudSyncStatus {
                        slot: sanitize_bounded(slot, MAX_CLOUD_SLOT_LEN),
                        ok,
                        detail: detail.map(|d| sanitize_bounded(d, 256)),
                    });
                }
                SteamEvent::LobbyJoinRequested {
                    lobby_id,
                    friend_steam_id,
                } => {
                    let lobby_id = sanitize_bounded(lobby_id, 64);
                    if !lobby_id.is_empty() {
                        if self.pending_lobby_joins.len() >= MAX_PENDING_LOBBY_JOINS {
                            self.pending_lobby_joins.remove(0);
                        }
                        self.pending_lobby_joins.push(LobbyJoinRequest {
                            lobby_id,
                            friend_steam_id: friend_steam_id
                                .map(|id| sanitize_bounded(id, 64))
                                .filter(|id| !id.is_empty()),
                        });
                    }
                }
                SteamEvent::RichPresenceUpdated { ok } => {
                    self.rich_presence_ok = Some(ok);
                }
                SteamEvent::ConnectionState { online, steam_id } => {
                    self.online = online;
                    self.steam_id = steam_id
                        .map(|id| sanitize_bounded(id, 64))
                        .filter(|id| !id.is_empty());
                }
            }
        }
        self.callback_scratch.clear();
        count
    }

    /// Idempotently unlock a logical achievement by mapping it through [`SteamAppConfig::achievements`].
    ///
    /// Returns `Ok(true)` if the unlock was sent to Steam, `Ok(false)` if it was already unlocked,
    /// or `Err` if the logical ID is unmapped or the Steam backend is uninitialized/failed.
    pub fn unlock_achievement(&mut self, logical_id: &str) -> Result<bool, String> {
        let api_name = self
            .config
            .achievements
            .get(logical_id)
            .ok_or_else(|| format!("Unmapped logical achievement '{logical_id}'"))?
            .clone();
        if self.unlocked_achievements.contains(logical_id) {
            return Ok(false);
        }
        if !self.backend.is_initialized() {
            return Err("Steam backend is not initialized".into());
        }
        self.backend.unlock_achievement(&api_name)?;
        self.unlocked_achievements.insert(logical_id.to_owned());
        Ok(true)
    }

    pub fn set_rich_presence(&mut self, key: &str, value: &str) -> Result<(), String> {
        if !self.config.enable_rich_presence {
            return Err("Steam rich presence is disabled by configuration".into());
        }
        if !valid_ascii_id(key, MAX_RICH_PRESENCE_KEY_LEN) {
            return Err(format!(
                "Invalid rich presence key (expected 1..={MAX_RICH_PRESENCE_KEY_LEN} graphic ASCII bytes)"
            ));
        }
        if value.len() > MAX_RICH_PRESENCE_VALUE_LEN || value.chars().any(char::is_control) {
            return Err(format!(
                "Invalid rich presence value (expected <= {MAX_RICH_PRESENCE_VALUE_LEN} control-free UTF-8 bytes)"
            ));
        }
        if !self.backend.is_initialized() {
            return Err("Steam backend is not initialized".into());
        }
        self.backend.set_rich_presence(key, value)?;
        self.rich_presence.insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    pub fn clear_rich_presence(&mut self) {
        self.rich_presence.clear();
        if self.backend.is_initialized() {
            self.backend.clear_rich_presence();
        }
    }

    pub fn save_cloud_slot(&mut self, slot: &str, bytes: &[u8]) -> Result<(), String> {
        self.cloud.save_slot(&mut self.backend, slot, bytes)
    }

    pub fn load_cloud_slot(&mut self, slot: &str) -> Result<Option<Vec<u8>>, String> {
        self.cloud.load_slot(&mut self.backend, slot)
    }

    pub fn delete_cloud_slot(&mut self, slot: &str) -> Result<(), String> {
        self.cloud.delete_slot(&mut self.backend, slot)
    }
}

impl<B: SteamBackend> PlatformProvider for SteamPlatformProvider<B> {
    fn capabilities(&self) -> Capabilities {
        if self.config.cloud_quota_bytes == 0 {
            return Capabilities::none();
        }
        if self.backend.is_initialized() {
            Capabilities::default().with(Service::Cloud, true, None)
        } else {
            Capabilities::default().with(Service::Cloud, false, Some(UnsupportedReason::NoHost))
        }
    }

    fn begin_session(&mut self, _s: &port::BeginSession) {
        self.poll_steam_events();
        let initialized = self.backend.is_initialized();
        self.last_reported_initialized = initialized;
        self.queued_events
            .push(ProviderEvent::Capabilities(self.capabilities()));
    }

    fn dispatch(&mut self, r: &port::OutboundRequest) {
        let outcome = if r.kind.starts_with("cloud.") {
            if !self.backend.is_initialized() {
                Outcome::unsupported(UnsupportedReason::NoHost)
            } else if self.config.cloud_quota_bytes == 0 {
                Outcome::unsupported(UnsupportedReason::NotConfigured)
            } else {
                Outcome::completed()
            }
        } else {
            Outcome::unsupported(UnsupportedReason::Platform)
        };
        self.queued_events
            .push(ProviderEvent::Result(ResultEvent { id: r.id, outcome }));
    }

    fn reconcile(&mut self, _d: &port::Desired) {}

    fn effect(&mut self, _e: &port::Effect) {}

    fn refresh(&mut self, _r: &port::Refresh) {}

    fn finish(&mut self, _f: &port::Finish) {}

    fn poll(&mut self, sink: &mut Vec<ProviderEvent>) {
        self.poll_steam_events();
        let initialized = self.backend.is_initialized();
        if initialized != self.last_reported_initialized {
            self.last_reported_initialized = initialized;
            self.queued_events
                .push(ProviderEvent::Capabilities(self.capabilities()));
        }
        sink.append(&mut self.queued_events);
    }
}

impl<B: SteamBackend> PlatformProvider for Arc<Mutex<SteamPlatformProvider<B>>> {
    fn capabilities(&self) -> Capabilities {
        match self.lock() {
            Ok(guard) => guard.capabilities(),
            Err(_) => Capabilities::none(),
        }
    }

    fn begin_session(&mut self, s: &port::BeginSession) {
        if let Ok(mut guard) = self.lock() {
            guard.begin_session(s);
        }
    }

    fn dispatch(&mut self, r: &port::OutboundRequest) {
        if let Ok(mut guard) = self.lock() {
            guard.dispatch(r);
        }
    }

    fn reconcile(&mut self, d: &port::Desired) {
        if let Ok(mut guard) = self.lock() {
            guard.reconcile(d);
        }
    }

    fn effect(&mut self, e: &port::Effect) {
        if let Ok(mut guard) = self.lock() {
            guard.effect(e);
        }
    }

    fn refresh(&mut self, r: &port::Refresh) {
        if let Ok(mut guard) = self.lock() {
            guard.refresh(r);
        }
    }

    fn finish(&mut self, f: &port::Finish) {
        if let Ok(mut guard) = self.lock() {
            guard.finish(f);
        }
    }

    fn poll(&mut self, sink: &mut Vec<ProviderEvent>) {
        if let Ok(mut guard) = self.lock() {
            guard.poll(sink);
        }
    }
}

/// Deterministic in-memory [`SteamBackend`] for CI, unit tests, and Steam Deck offline checks.
#[derive(Clone, Debug)]
pub struct MockSteamBackend {
    initialized: bool,
    pending_events: Vec<SteamEvent>,
    unlock_calls: Vec<String>,
    unlocked_api_names: BTreeSet<String>,
    rich_presence: BTreeMap<String, String>,
    cloud_files: BTreeMap<String, Vec<u8>>,
    callback_polls: u64,
}

impl Default for MockSteamBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MockSteamBackend {
    pub fn new() -> Self {
        Self {
            initialized: true,
            pending_events: vec![SteamEvent::ConnectionState {
                online: true,
                steam_id: Some("76561198000000001".into()),
            }],
            unlock_calls: Vec::new(),
            unlocked_api_names: BTreeSet::new(),
            rich_presence: BTreeMap::new(),
            cloud_files: BTreeMap::new(),
            callback_polls: 0,
        }
    }

    pub fn uninitialized() -> Self {
        Self {
            initialized: false,
            pending_events: Vec::new(),
            unlock_calls: Vec::new(),
            unlocked_api_names: BTreeSet::new(),
            rich_presence: BTreeMap::new(),
            cloud_files: BTreeMap::new(),
            callback_polls: 0,
        }
    }

    pub fn set_initialized(&mut self, initialized: bool) {
        self.initialized = initialized;
    }

    pub fn push_event(&mut self, event: SteamEvent) {
        self.pending_events.push(event);
    }

    pub fn trigger_overlay(&mut self, active: bool) {
        self.push_event(SteamEvent::OverlayToggled { active });
    }

    pub fn trigger_lobby_join(
        &mut self,
        lobby_id: impl Into<String>,
        friend_steam_id: Option<String>,
    ) {
        self.push_event(SteamEvent::LobbyJoinRequested {
            lobby_id: lobby_id.into(),
            friend_steam_id,
        });
    }

    pub fn set_connection_state(&mut self, online: bool, steam_id: Option<String>) {
        self.push_event(SteamEvent::ConnectionState { online, steam_id });
    }

    pub fn unlock_calls(&self) -> &[String] {
        &self.unlock_calls
    }

    pub fn unlocked_api_names(&self) -> &BTreeSet<String> {
        &self.unlocked_api_names
    }

    pub fn rich_presence(&self) -> &BTreeMap<String, String> {
        &self.rich_presence
    }

    pub fn cloud_files(&self) -> &BTreeMap<String, Vec<u8>> {
        &self.cloud_files
    }

    pub fn callback_polls(&self) -> u64 {
        self.callback_polls
    }
}

impl SteamBackend for MockSteamBackend {
    fn is_initialized(&self) -> bool {
        self.initialized
    }

    fn run_callbacks(&mut self, out: &mut Vec<SteamEvent>) {
        self.callback_polls = self.callback_polls.saturating_add(1);
        out.append(&mut self.pending_events);
    }

    fn unlock_achievement(&mut self, api_name: &str) -> Result<(), String> {
        if !self.initialized {
            return Err("Mock Steam backend is not initialized".into());
        }
        self.unlock_calls.push(api_name.to_owned());
        self.unlocked_api_names.insert(api_name.to_owned());
        self.pending_events.push(SteamEvent::AchievementStored {
            api_name: api_name.to_owned(),
            unlocked: true,
        });
        Ok(())
    }

    fn set_rich_presence(&mut self, key: &str, value: &str) -> Result<(), String> {
        if !self.initialized {
            return Err("Mock Steam backend is not initialized".into());
        }
        self.rich_presence.insert(key.to_owned(), value.to_owned());
        self.pending_events
            .push(SteamEvent::RichPresenceUpdated { ok: true });
        Ok(())
    }

    fn clear_rich_presence(&mut self) {
        self.rich_presence.clear();
    }

    fn write_cloud_file(&mut self, name: &str, bytes: &[u8]) -> Result<(), String> {
        if !self.initialized {
            return Err("Mock Steam backend is not initialized".into());
        }
        self.cloud_files.insert(name.to_owned(), bytes.to_vec());
        self.pending_events.push(SteamEvent::CloudSyncCompleted {
            slot: name.to_owned(),
            ok: true,
            detail: None,
        });
        Ok(())
    }

    fn read_cloud_file(&mut self, name: &str, max_bytes: usize) -> Result<Option<Vec<u8>>, String> {
        if !self.initialized {
            return Err("Mock Steam backend is not initialized".into());
        }
        match self.cloud_files.get(name) {
            Some(bytes) if bytes.len() > max_bytes => Err(format!(
                "Cloud file '{name}' ({} bytes) exceeds {max_bytes} byte read bound",
                bytes.len()
            )),
            Some(bytes) => Ok(Some(bytes.clone())),
            None => Ok(None),
        }
    }

    fn delete_cloud_file(&mut self, name: &str) -> Result<(), String> {
        if !self.initialized {
            return Err("Mock Steam backend is not initialized".into());
        }
        self.cloud_files.remove(name);
        self.pending_events.push(SteamEvent::CloudSyncCompleted {
            slot: name.to_owned(),
            ok: true,
            detail: Some("deleted".into()),
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_config_validation_enforces_bounds() {
        let mut cfg = SteamAppConfig {
            app_id: 0,
            achievements: BTreeMap::new(),
            cloud_quota_bytes: 1024,
            enable_rich_presence: true,
            enable_overlay_pause: true,
        };
        assert!(cfg.validate().is_err());

        cfg.app_id = 480;
        cfg.cloud_quota_bytes = MAX_CLOUD_QUOTA_BYTES + 1;
        assert!(cfg.validate().is_err());

        cfg.cloud_quota_bytes = 1024;
        cfg.achievements.insert("bad space".into(), "ACH_OK".into());
        assert!(cfg.validate().is_err());

        cfg.achievements.clear();
        cfg.achievements
            .insert("first_win".into(), "ACH_FIRST_WIN".into());
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn cloud_slot_validation_rejects_traversal_and_unsafe_names() {
        for bad in [
            "",
            "..",
            "../save",
            "a/b",
            "a\\b",
            ".hidden",
            "slot\0zero",
            "bad slot",
            &"a".repeat(MAX_CLOUD_SLOT_LEN + 1),
        ] {
            assert!(
                SteamCloudBridge::validate_slot_name(bad).is_err(),
                "expected rejection for {bad:?}"
            );
        }
        for good in ["slot_0", "autosave-1.sav", "profile.v2"] {
            assert!(
                SteamCloudBridge::validate_slot_name(good).is_ok(),
                "expected acceptance for {good:?}"
            );
        }
    }

    #[test]
    fn steam_appid_manifest_file_writer_and_runtime_plan() {
        assert!(validate_steam_appid(0).is_err());
        assert_eq!(validate_steam_appid(480).unwrap(), 480);

        for bad in ["", "   ", "0", "-1", "480a", "480 481", "999999999999"] {
            assert!(
                parse_steam_appid(bad).is_err(),
                "expected parse_steam_appid rejection for {bad:?}"
            );
        }
        assert_eq!(parse_steam_appid("480\n").unwrap(), 480);
        assert_eq!(parse_steam_appid("  294100 \r\n").unwrap(), 294_100);

        let manifest = SteamAppManifest {
            app_id: 480,
            depot_id: Some(481),
            app_name: "Spacewar Fixture".into(),
            executable: "engine-game.exe".into(),
            cloud_quota_bytes: 1024 * 1024,
            enable_overlay_pause: true,
            enable_rich_presence: true,
        };
        assert!(manifest.validate().is_ok());
        assert_eq!(manifest.appid_file_contents().unwrap(), "480\n");

        let mut bad_manifest = manifest.clone();
        bad_manifest.executable = "../escape.exe".into();
        assert!(bad_manifest.validate().is_err());

        let mut bad_depot = manifest.clone();
        bad_depot.depot_id = Some(0);
        assert!(bad_depot.validate().is_err());

        let dir =
            std::env::temp_dir().join(format!("kiln-steam-appid-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let written = write_steam_appid_file(&dir, 480).unwrap();
        assert_eq!(written, dir.join(STEAM_APPID_FILENAME));
        let raw = std::fs::read(&written).unwrap();
        assert_eq!(raw, b"480\n");
        assert_eq!(
            parse_steam_appid(std::str::from_utf8(&raw).unwrap()).unwrap(),
            480
        );
        let _ = std::fs::remove_dir_all(&dir);

        let plan = SteamworksRuntimePlan::for_manifest(&manifest).unwrap();
        assert_eq!(plan.app_id, 480);
        assert_eq!(plan.appid_filename, STEAM_APPID_FILENAME);
        assert!(!plan.required_callbacks.is_empty());
        assert!(!plan.host_steps.is_empty());
        assert!(!plan.shipping_notes.is_empty());
    }
}
