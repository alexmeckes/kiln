//! Desktop Steamworks host bridge (`DesktopSteamHost`) with zero proprietary SDK dependencies.
//!
//! Connects [`engine_platform_host::steam`] (`SteamSessionDriver`, `SteamPlatformProvider`,
//! `SteamworksRuntimePlan`) to native desktop game loops:
//! - Automatic Steam launch discovery (`SteamAppId` env var or `<app_dir>/steam_appid.txt`)
//! - Overlay-triggered gameplay auto-pause that cleanly restores the prior pause state on close
//! - Bounded Rich Presence status formatting
//! - Co-op lobby room-code (`kiln_room`) and relay (`kiln_relay`) metadata handoff
//! - Graceful offline/non-Steam no-op fallback when Steam is absent
use engine_platform_host::steam::{
    CloudSyncStatus, MAX_LOBBY_MEMBERS, STEAM_APPID_FILENAME, SteamAppConfig, SteamBackend,
    SteamBackendError, SteamLobbyId, SteamLobbyInvite, SteamLobbyType, SteamOverlayDialog,
    SteamPlatformProvider, SteamSessionDriver, SteamworksRuntimePlan, parse_steam_appid,
};
use std::path::{Path, PathBuf};

/// Lobby metadata key storing the Kiln co-op room code for invited Steam friends.
pub const KILN_LOBBY_ROOM_KEY: &str = "kiln_room";
/// Optional lobby metadata key storing a Kiln relay endpoint hint (`host:port` or URL).
pub const KILN_LOBBY_RELAY_KEY: &str = "kiln_relay";
/// Primary Rich Presence status key formatted by [`DesktopSteamHost::set_status`].
pub const KILN_RICH_PRESENCE_STATUS_KEY: &str = "status";
/// Secondary Rich Presence detail key formatted by [`DesktopSteamHost::set_status`].
pub const KILN_RICH_PRESENCE_DETAIL_KEY: &str = "detail";
/// Steam Rich Presence connect key used by Steam's "Join Game" button.
pub const STEAM_RICH_PRESENCE_CONNECT_KEY: &str = "connect";
/// Default cloud save quota configured by [`SteamLaunchConfig::default_app_config`] (16 MiB).
pub const DEFAULT_STEAM_CLOUD_QUOTA_BYTES: usize = 16 * 1024 * 1024;
/// Maximum byte length of a Kiln co-op room code bound to a Steam lobby.
pub const MAX_COOP_ROOM_CODE_LEN: usize = 64;
/// Maximum byte length of a Kiln co-op relay hint bound to a Steam lobby.
pub const MAX_COOP_RELAY_HINT_LEN: usize = 256;

/// Where a detected Steam AppID came from during desktop launch discovery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SteamLaunchSource {
    /// Detected from the `SteamAppId` environment variable set by the Steam client.
    Environment,
    /// Detected from `<app_dir>/steam_appid.txt`.
    AppIdFile(PathBuf),
}

/// Detected Steam launch configuration for a desktop application directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SteamLaunchConfig {
    pub app_id: u32,
    pub source: SteamLaunchSource,
    pub runtime_plan: SteamworksRuntimePlan,
}

impl SteamLaunchConfig {
    /// Detect Steam launch configuration from the `SteamAppId` environment variable or
    /// `<app_dir>/steam_appid.txt`.
    ///
    /// Returns:
    /// - `Ok(Some(config))` when a valid Steam AppID is found.
    /// - `Ok(None)` when neither `SteamAppId` nor `steam_appid.txt` is present (non-Steam launch).
    /// - `Err(msg)` when an AppID source exists but contains an invalid or unreadable AppID.
    pub fn detect(app_dir: &Path) -> Result<Option<Self>, String> {
        let env_app_id = std::env::var("SteamAppId").ok();
        Self::detect_with_env(app_dir, env_app_id.as_deref())
    }

    /// Deterministic variant of [`Self::detect`] accepting an explicit `SteamAppId` env value
    /// so tests and harnesses do not mutate process-global environment variables.
    pub fn detect_with_env(
        app_dir: &Path,
        env_app_id: Option<&str>,
    ) -> Result<Option<Self>, String> {
        if let Some(raw) = env_app_id {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let app_id = parse_steam_appid(trimmed)
                    .map_err(|err| format!("Invalid SteamAppId environment variable: {err}"))?;
                let runtime_plan = SteamworksRuntimePlan::for_app(app_id)?;
                return Ok(Some(Self {
                    app_id,
                    source: SteamLaunchSource::Environment,
                    runtime_plan,
                }));
            }
        }

        let appid_path = app_dir.join(STEAM_APPID_FILENAME);
        if !appid_path.exists() {
            return Ok(None);
        }
        let text = std::fs::read_to_string(&appid_path)
            .map_err(|err| format!("Failed to read {}: {err}", appid_path.display()))?;
        let app_id = parse_steam_appid(&text)
            .map_err(|err| format!("Invalid {}: {err}", appid_path.display()))?;
        let runtime_plan = SteamworksRuntimePlan::for_app(app_id)?;
        Ok(Some(Self {
            app_id,
            source: SteamLaunchSource::AppIdFile(appid_path),
            runtime_plan,
        }))
    }

    /// Build a validated default [`SteamAppConfig`] for this detected Steam launch.
    pub fn default_app_config(&self) -> SteamAppConfig {
        SteamAppConfig {
            app_id: self.app_id,
            achievements: std::collections::BTreeMap::new(),
            cloud_quota_bytes: DEFAULT_STEAM_CLOUD_QUOTA_BYTES,
            enable_rich_presence: true,
            enable_overlay_pause: true,
        }
    }
}

/// Active co-op Steam lobby hosted by [`DesktopSteamHost`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostedCoopLobby {
    pub lobby_id: SteamLobbyId,
    pub lobby_type: SteamLobbyType,
    pub room_code: String,
    pub relay_hint: Option<String>,
    pub max_players: u16,
}

/// Kiln co-op session coordinates extracted when accepting a Steam lobby invite.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoopLobbyHandoff {
    pub lobby_id: SteamLobbyId,
    pub room_code: String,
    pub relay_hint: Option<String>,
    pub members: Vec<String>,
}

/// Per-frame output returned by [`DesktopSteamHost::poll`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DesktopSteamTick {
    pub callbacks_processed: usize,
    pub overlay_active: bool,
    pub overlay_just_opened: bool,
    pub overlay_just_closed: bool,
    /// `true` while the Steam Overlay requires gameplay to stay paused.
    pub should_auto_pause: bool,
    /// Recommended effective gameplay pause state after applying overlay auto-pause/restore.
    pub effective_paused: bool,
    /// Explicit pause state edge emitted when the overlay auto-pauses (`Some(true)`) or
    /// restores an unpaused session (`Some(false)`). Remains `None` when the player was
    /// already paused before opening the overlay.
    pub pause_transition: Option<bool>,
    pub lobby_invites: Vec<SteamLobbyInvite>,
    pub cloud_sync_events: Vec<CloudSyncStatus>,
}

/// Desktop host bridge combining [`SteamSessionDriver`], [`SteamPlatformProvider`],
/// overlay auto-pause state restoration, Rich Presence formatting, and co-op lobby handoff.
///
/// When launched without Steam (`steam_appid.txt` and `SteamAppId` both absent), construct
/// via [`Self::offline_noop`] or [`Self::from_app_dir`] for clean, zero-error no-op behavior.
pub struct DesktopSteamHost<B: SteamBackend> {
    launch: Option<SteamLaunchConfig>,
    driver: Option<SteamSessionDriver<B>>,
    gameplay_paused: bool,
    prior_pause_before_overlay: Option<bool>,
    overlay_auto_paused: bool,
    hosted_lobby: Option<HostedCoopLobby>,
}

impl<B: SteamBackend> DesktopSteamHost<B> {
    /// Construct a graceful offline / non-Steam no-op host.
    pub fn offline_noop() -> Self {
        Self {
            launch: None,
            driver: None,
            gameplay_paused: false,
            prior_pause_before_overlay: None,
            overlay_auto_paused: false,
            hosted_lobby: None,
        }
    }

    /// Detect Steam launch metadata in `app_dir`; if absent, enter graceful offline no-op mode.
    /// If present, invoke `make_backend` to build the game-owned [`SteamBackend`].
    pub fn from_app_dir<F>(app_dir: &Path, make_backend: F) -> Result<Self, String>
    where
        F: FnOnce(&SteamLaunchConfig) -> B,
    {
        match SteamLaunchConfig::detect(app_dir)? {
            Some(launch) => {
                let config = launch.default_app_config();
                let backend = make_backend(&launch);
                Self::with_config(launch, config, backend)
            }
            None => Ok(Self::offline_noop()),
        }
    }

    /// Construct from an optional pre-detected [`SteamLaunchConfig`] using default app config.
    pub fn from_launch_config(
        launch: Option<SteamLaunchConfig>,
        backend: B,
    ) -> Result<Self, String> {
        match launch {
            Some(launch) => {
                let config = launch.default_app_config();
                Self::with_config(launch, config, backend)
            }
            None => Ok(Self::offline_noop()),
        }
    }

    /// Construct an active Steam host with explicit [`SteamLaunchConfig`] and [`SteamAppConfig`].
    pub fn with_config(
        launch: SteamLaunchConfig,
        config: SteamAppConfig,
        backend: B,
    ) -> Result<Self, String> {
        if launch.app_id != config.app_id {
            return Err(format!(
                "SteamLaunchConfig app_id ({}) does not match SteamAppConfig app_id ({})",
                launch.app_id, config.app_id
            ));
        }
        let driver = SteamSessionDriver::new(config, backend)?;
        Ok(Self::from_driver(launch, driver))
    }

    /// Construct an active Steam host directly from a pre-built [`SteamSessionDriver`].
    pub fn from_driver(launch: SteamLaunchConfig, driver: SteamSessionDriver<B>) -> Self {
        Self {
            launch: Some(launch),
            driver: Some(driver),
            gameplay_paused: false,
            prior_pause_before_overlay: None,
            overlay_auto_paused: false,
            hosted_lobby: None,
        }
    }

    /// Returns `true` when Steam launch config was detected and a driver is attached.
    pub fn is_steam_enabled(&self) -> bool {
        self.driver.is_some()
    }

    /// Returns `true` when Steam is enabled and the underlying backend reports initialized.
    pub fn is_steam_initialized(&self) -> bool {
        self.driver
            .as_ref()
            .is_some_and(SteamSessionDriver::is_initialized)
    }

    pub fn launch_config(&self) -> Option<&SteamLaunchConfig> {
        self.launch.as_ref()
    }

    pub fn runtime_plan(&self) -> Option<&SteamworksRuntimePlan> {
        self.launch.as_ref().map(|l| &l.runtime_plan)
    }

    pub fn driver(&self) -> Option<&SteamSessionDriver<B>> {
        self.driver.as_ref()
    }

    pub fn driver_mut(&mut self) -> Option<&mut SteamSessionDriver<B>> {
        self.driver.as_mut()
    }

    pub fn provider(&self) -> Option<&SteamPlatformProvider<B>> {
        self.driver.as_ref().map(SteamSessionDriver::provider)
    }

    pub fn provider_mut(&mut self) -> Option<&mut SteamPlatformProvider<B>> {
        self.driver.as_mut().map(SteamSessionDriver::provider_mut)
    }

    pub fn hosted_lobby(&self) -> Option<&HostedCoopLobby> {
        self.hosted_lobby.as_ref()
    }

    /// Returns `true` while Steam Overlay auto-pause is actively holding gameplay paused.
    pub fn should_auto_pause(&self) -> bool {
        self.overlay_auto_paused
    }

    /// Current effective gameplay pause state (including any active overlay auto-pause).
    pub fn effective_paused(&self) -> bool {
        self.gameplay_paused
    }

    /// Inform the host of player-initiated pause changes (for example, the Escape pause menu).
    ///
    /// If the Steam Overlay is currently holding the game auto-paused, this updates the saved
    /// prior pause state so closing the overlay restores the player's latest choice cleanly.
    pub fn set_gameplay_paused(&mut self, paused: bool) {
        if self.overlay_auto_paused {
            self.prior_pause_before_overlay = Some(paused);
        } else {
            self.gameplay_paused = paused;
        }
    }

    /// Pump Steam callbacks once per frame, track overlay auto-pause/resume transitions,
    /// and collect drained lobby invites and cloud sync events.
    pub fn poll(&mut self) -> DesktopSteamTick {
        let Some(driver) = self.driver.as_mut() else {
            return DesktopSteamTick {
                effective_paused: self.gameplay_paused,
                ..DesktopSteamTick::default()
            };
        };

        let frame = driver.poll();
        let enable_pause = driver.config().enable_overlay_pause;
        let mut pause_transition = None;

        if enable_pause {
            if frame.overlay_just_opened {
                let was_paused = self.gameplay_paused;
                self.prior_pause_before_overlay = Some(was_paused);
                self.overlay_auto_paused = true;
                self.gameplay_paused = true;
                if !was_paused {
                    pause_transition = Some(true);
                }
            } else if frame.overlay_just_closed
                || (!frame.overlay_active && self.overlay_auto_paused)
            {
                self.overlay_auto_paused = false;
                if let Some(prior) = self.prior_pause_before_overlay.take() {
                    let was_paused = self.gameplay_paused;
                    self.gameplay_paused = prior;
                    if was_paused != prior {
                        pause_transition = Some(prior);
                    }
                }
            }
        } else {
            self.overlay_auto_paused = false;
            self.prior_pause_before_overlay = None;
        }

        DesktopSteamTick {
            callbacks_processed: frame.callbacks_processed,
            overlay_active: frame.overlay_active,
            overlay_just_opened: frame.overlay_just_opened,
            overlay_just_closed: frame.overlay_just_closed,
            should_auto_pause: self.overlay_auto_paused,
            effective_paused: self.gameplay_paused,
            pause_transition,
            lobby_invites: frame.lobby_invites,
            cloud_sync_events: frame.cloud_sync_events,
        }
    }

    /// Format and publish Rich Presence status and optional detail text.
    ///
    /// Gracefully no-ops in offline/non-Steam mode (when `steam_appid.txt` is absent).
    pub fn set_status(
        &mut self,
        status: &str,
        detail: Option<&str>,
    ) -> Result<(), SteamBackendError> {
        let Some(driver) = self.driver.as_mut() else {
            return Ok(());
        };
        if !driver.is_initialized() {
            return Ok(());
        }
        let status_trimmed = status.trim();
        if status_trimmed.is_empty() {
            return Err(SteamBackendError::InvalidInput(
                "Rich presence status must not be empty".into(),
            ));
        }
        if let Some(detail_raw) = detail {
            let detail_trimmed = detail_raw.trim();
            if !detail_trimmed.is_empty() {
                let formatted = format!("{status_trimmed} - {detail_trimmed}");
                driver.set_rich_presence(KILN_RICH_PRESENCE_STATUS_KEY, &formatted)?;
                driver.set_rich_presence(KILN_RICH_PRESENCE_DETAIL_KEY, detail_trimmed)?;
                return Ok(());
            }
        }
        driver.set_rich_presence(KILN_RICH_PRESENCE_STATUS_KEY, status_trimmed)?;
        driver.set_rich_presence(KILN_RICH_PRESENCE_DETAIL_KEY, "")?;
        Ok(())
    }

    /// Clear published Steam Rich Presence keys. No-ops gracefully in offline/non-Steam mode.
    pub fn clear_status(&mut self) -> Result<(), SteamBackendError> {
        let Some(driver) = self.driver.as_mut() else {
            return Ok(());
        };
        if !driver.is_initialized() {
            return Ok(());
        }
        driver.clear_rich_presence()
    }

    /// Create a friends-only Steam co-op lobby and bind `kiln_room` lobby metadata so
    /// invited Steam friends can auto-join the Kiln co-op session.
    ///
    /// Returns `Ok(None)` in offline/non-Steam mode.
    pub fn host_coop_lobby(
        &mut self,
        room_code: &str,
        max_players: u16,
    ) -> Result<Option<HostedCoopLobby>, SteamBackendError> {
        self.host_coop_lobby_with_relay(SteamLobbyType::FriendsOnly, room_code, None, max_players)
    }

    /// Create a Steam co-op lobby with explicit visibility and optional `kiln_relay` metadata.
    ///
    /// Returns `Ok(None)` in offline/non-Steam mode.
    pub fn host_coop_lobby_with_relay(
        &mut self,
        lobby_type: SteamLobbyType,
        room_code: &str,
        relay_hint: Option<&str>,
        max_players: u16,
    ) -> Result<Option<HostedCoopLobby>, SteamBackendError> {
        validate_coop_room_code(room_code)?;
        if let Some(relay) = relay_hint {
            validate_coop_relay_hint(relay)?;
        }
        if max_players == 0 || max_players > MAX_LOBBY_MEMBERS {
            return Err(SteamBackendError::InvalidInput(format!(
                "Co-op lobby max_players must be in 1..={MAX_LOBBY_MEMBERS}"
            )));
        }
        let Some(driver) = self.driver.as_mut() else {
            return Ok(None);
        };
        if !driver.is_initialized() {
            return Ok(None);
        }

        let lobby_id = driver.create_lobby(lobby_type, max_players)?;
        if let Err(err) = driver.set_lobby_data(lobby_id, KILN_LOBBY_ROOM_KEY, room_code) {
            let _ = driver.leave_lobby(lobby_id);
            return Err(err);
        }
        if let Some(relay) = relay_hint
            && let Err(err) = driver.set_lobby_data(lobby_id, KILN_LOBBY_RELAY_KEY, relay)
        {
            let _ = driver.leave_lobby(lobby_id);
            return Err(err);
        }
        if driver.config().enable_rich_presence {
            let connect_value = format!("+connect_lobby {}", lobby_id.0);
            let _ = driver.set_rich_presence(STEAM_RICH_PRESENCE_CONNECT_KEY, &connect_value);
        }

        let hosted = HostedCoopLobby {
            lobby_id,
            lobby_type,
            room_code: room_code.to_owned(),
            relay_hint: relay_hint.map(str::to_owned),
            max_players,
        };
        self.hosted_lobby = Some(hosted.clone());
        Ok(Some(hosted))
    }

    /// Join a friend's Steam lobby from an incoming invite and resolve its Kiln co-op
    /// `kiln_room` (and optional `kiln_relay`) metadata.
    ///
    /// Returns `Ok(None)` in offline/non-Steam mode.
    pub fn accept_coop_invite(
        &mut self,
        invite: &SteamLobbyInvite,
    ) -> Result<Option<CoopLobbyHandoff>, SteamBackendError> {
        let Some(driver) = self.driver.as_mut() else {
            return Ok(None);
        };
        if !driver.is_initialized() {
            return Ok(None);
        }
        let state = driver.join_lobby(invite.lobby_id)?;
        let room_code = state
            .metadata
            .get(KILN_LOBBY_ROOM_KEY)
            .cloned()
            .or_else(|| invite.connect_hint.clone())
            .ok_or_else(|| {
                SteamBackendError::InvalidInput(format!(
                    "Steam lobby {} is missing '{KILN_LOBBY_ROOM_KEY}' metadata",
                    invite.lobby_id.0
                ))
            })?;
        validate_coop_room_code(&room_code)?;
        let relay_hint = state.metadata.get(KILN_LOBBY_RELAY_KEY).cloned();
        if let Some(ref relay) = relay_hint {
            validate_coop_relay_hint(relay)?;
        }
        Ok(Some(CoopLobbyHandoff {
            lobby_id: state.id,
            room_code,
            relay_hint,
            members: state.members,
        }))
    }

    /// Open the Steam Overlay friend-invite dialog for the currently hosted or active lobby.
    pub fn open_invite_dialog(&mut self) -> Result<(), SteamBackendError> {
        let Some(driver) = self.driver.as_mut() else {
            return Ok(());
        };
        if !driver.is_initialized() {
            return Ok(());
        }
        let lobby_id = self
            .hosted_lobby
            .as_ref()
            .map(|h| h.lobby_id)
            .or_else(|| driver.active_lobby())
            .ok_or_else(|| {
                SteamBackendError::InvalidInput("No active Steam lobby to invite friends to".into())
            })?;
        driver.activate_overlay(SteamOverlayDialog::InviteDialog {
            lobby_id: lobby_id.0,
        })
    }

    /// Leave the active or hosted Steam co-op lobby cleanly.
    pub fn leave_coop_lobby(&mut self) -> Result<(), SteamBackendError> {
        let hosted = self.hosted_lobby.take();
        let Some(driver) = self.driver.as_mut() else {
            return Ok(());
        };
        if !driver.is_initialized() {
            return Ok(());
        }
        let lobby_id = hosted.map(|h| h.lobby_id).or_else(|| driver.active_lobby());
        if let Some(id) = lobby_id {
            driver.leave_lobby(id)?;
        }
        Ok(())
    }

    /// Open an arbitrary Steam Overlay dialog (no-ops gracefully in non-Steam mode).
    pub fn activate_overlay(
        &mut self,
        dialog: SteamOverlayDialog,
    ) -> Result<(), SteamBackendError> {
        let Some(driver) = self.driver.as_mut() else {
            return Ok(());
        };
        if !driver.is_initialized() {
            return Ok(());
        }
        driver.activate_overlay(dialog)
    }

    /// Unlock a mapped logical achievement (returns `Ok(false)` in non-Steam mode).
    pub fn unlock_achievement(&mut self, logical_id: &str) -> Result<bool, SteamBackendError> {
        let Some(driver) = self.driver.as_mut() else {
            return Ok(false);
        };
        if !driver.is_initialized() {
            return Ok(false);
        }
        driver.unlock_achievement(logical_id)
    }

    /// Mirror a desktop save slot to Steam Cloud (returns `Ok(false)` in non-Steam mode).
    pub fn save_cloud_slot(&mut self, slot: &str, bytes: &[u8]) -> Result<bool, SteamBackendError> {
        let Some(driver) = self.driver.as_mut() else {
            return Ok(false);
        };
        if !driver.is_initialized() {
            return Ok(false);
        }
        driver.save_cloud_slot(slot, bytes)?;
        Ok(true)
    }

    /// Load a save slot from Steam Cloud (returns `Ok(None)` in non-Steam mode).
    pub fn load_cloud_slot(&mut self, slot: &str) -> Result<Option<Vec<u8>>, SteamBackendError> {
        let Some(driver) = self.driver.as_mut() else {
            return Ok(None);
        };
        if !driver.is_initialized() {
            return Ok(None);
        }
        driver.load_cloud_slot(slot)
    }

    /// Delete a save slot from Steam Cloud (returns `Ok(false)` in non-Steam mode).
    pub fn delete_cloud_slot(&mut self, slot: &str) -> Result<bool, SteamBackendError> {
        let Some(driver) = self.driver.as_mut() else {
            return Ok(false);
        };
        if !driver.is_initialized() {
            return Ok(false);
        }
        driver.delete_cloud_slot(slot)?;
        Ok(true)
    }
}

fn validate_coop_room_code(room_code: &str) -> Result<(), SteamBackendError> {
    if room_code.is_empty()
        || room_code.len() > MAX_COOP_ROOM_CODE_LEN
        || !room_code.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(SteamBackendError::InvalidInput(format!(
            "Co-op room_code must be 1..={MAX_COOP_ROOM_CODE_LEN} graphic ASCII bytes"
        )));
    }
    Ok(())
}

fn validate_coop_relay_hint(relay: &str) -> Result<(), SteamBackendError> {
    if relay.is_empty()
        || relay.len() > MAX_COOP_RELAY_HINT_LEN
        || relay.contains('\0')
        || relay.chars().any(char::is_control)
    {
        return Err(SteamBackendError::InvalidInput(format!(
            "Co-op relay_hint must be 1..={MAX_COOP_RELAY_HINT_LEN} control-free UTF-8 bytes"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_platform_host::steam::{MockSteamBackend, SteamLobbyState, write_steam_appid_file};
    use std::collections::BTreeMap;

    #[test]
    fn launch_config_detects_env_file_and_absent_non_steam_mode() {
        let dir = tempfile::tempdir().unwrap();

        // Neither env var nor steam_appid.txt -> graceful None (non-Steam mode).
        assert_eq!(
            SteamLaunchConfig::detect_with_env(dir.path(), None).unwrap(),
            None
        );

        // steam_appid.txt present -> detected with runtime plan.
        let appid_file = write_steam_appid_file(dir.path(), 480).unwrap();
        let from_file = SteamLaunchConfig::detect_with_env(dir.path(), None)
            .unwrap()
            .expect("expected file detection");
        assert_eq!(from_file.app_id, 480);
        assert_eq!(from_file.source, SteamLaunchSource::AppIdFile(appid_file));
        assert_eq!(from_file.runtime_plan.app_id, 480);

        // SteamAppId environment variable takes precedence over steam_appid.txt.
        let from_env = SteamLaunchConfig::detect_with_env(dir.path(), Some("294100"))
            .unwrap()
            .expect("expected env detection");
        assert_eq!(from_env.app_id, 294_100);
        assert_eq!(from_env.source, SteamLaunchSource::Environment);
        assert_eq!(from_env.runtime_plan.app_id, 294_100);

        // Invalid AppID values are rejected cleanly.
        assert!(SteamLaunchConfig::detect_with_env(dir.path(), Some("0")).is_err());
        assert!(SteamLaunchConfig::detect_with_env(dir.path(), Some("not-a-number")).is_err());
        std::fs::write(dir.path().join(STEAM_APPID_FILENAME), "bad-id\n").unwrap();
        assert!(SteamLaunchConfig::detect_with_env(dir.path(), None).is_err());
    }

    #[test]
    fn overlay_auto_pause_pauses_running_game_and_restores_prior_pause_state() {
        let dir = tempfile::tempdir().unwrap();
        write_steam_appid_file(dir.path(), 480).unwrap();
        let launch = SteamLaunchConfig::detect_with_env(dir.path(), None)
            .unwrap()
            .unwrap();
        let mut host =
            DesktopSteamHost::from_launch_config(Some(launch), MockSteamBackend::new()).unwrap();

        // 1. Running gameplay (unpaused): overlay opens -> auto-pauses; overlay closes -> resumes.
        assert!(!host.effective_paused());
        assert!(!host.should_auto_pause());

        host.driver_mut()
            .unwrap()
            .backend_mut()
            .trigger_overlay(true);
        let open_tick = host.poll();
        assert!(open_tick.overlay_active);
        assert!(open_tick.overlay_just_opened);
        assert!(!open_tick.overlay_just_closed);
        assert!(open_tick.should_auto_pause);
        assert!(open_tick.effective_paused);
        assert_eq!(open_tick.pause_transition, Some(true));
        assert!(host.should_auto_pause());
        assert!(host.effective_paused());

        // Steady frame while overlay remains open emits no spurious edge transitions.
        let steady_tick = host.poll();
        assert!(steady_tick.overlay_active);
        assert!(!steady_tick.overlay_just_opened);
        assert!(!steady_tick.overlay_just_closed);
        assert!(steady_tick.should_auto_pause);
        assert!(steady_tick.effective_paused);
        assert_eq!(steady_tick.pause_transition, None);

        // Closing overlay restores unpaused state cleanly.
        host.driver_mut()
            .unwrap()
            .backend_mut()
            .trigger_overlay(false);
        let close_tick = host.poll();
        assert!(!close_tick.overlay_active);
        assert!(close_tick.overlay_just_closed);
        assert!(!close_tick.should_auto_pause);
        assert!(!close_tick.effective_paused);
        assert_eq!(close_tick.pause_transition, Some(false));
        assert!(!host.should_auto_pause());
        assert!(!host.effective_paused());

        // 2. Already paused gameplay (e.g. Escape pause menu open): overlay open+close preserves pause!
        host.set_gameplay_paused(true);
        assert!(host.effective_paused());

        host.driver_mut()
            .unwrap()
            .backend_mut()
            .trigger_overlay(true);
        let open_while_paused = host.poll();
        assert!(open_while_paused.should_auto_pause);
        assert!(open_while_paused.effective_paused);
        assert_eq!(open_while_paused.pause_transition, None);

        host.driver_mut()
            .unwrap()
            .backend_mut()
            .trigger_overlay(false);
        let close_while_paused = host.poll();
        assert!(!close_while_paused.should_auto_pause);
        assert!(close_while_paused.effective_paused);
        assert_eq!(close_while_paused.pause_transition, None);
        assert!(host.effective_paused());
    }

    #[test]
    fn coop_lobby_metadata_handoff_and_rich_presence_formatting() {
        let dir = tempfile::tempdir().unwrap();
        write_steam_appid_file(dir.path(), 480).unwrap();
        let launch = SteamLaunchConfig::detect_with_env(dir.path(), None)
            .unwrap()
            .unwrap();
        let mut host =
            DesktopSteamHost::from_launch_config(Some(launch), MockSteamBackend::new()).unwrap();

        // Rich presence formatting sets status + detail cleanly.
        host.set_status("Co-op Arena", Some("Wave 7")).unwrap();
        let rp = host.driver().unwrap().rich_presence();
        assert_eq!(
            rp.get(KILN_RICH_PRESENCE_STATUS_KEY).map(String::as_str),
            Some("Co-op Arena - Wave 7")
        );
        assert_eq!(
            rp.get(KILN_RICH_PRESENCE_DETAIL_KEY).map(String::as_str),
            Some("Wave 7")
        );

        // Hosting a co-op lobby binds `kiln_room` and `kiln_relay` metadata + Rich Presence connect.
        let hosted = host
            .host_coop_lobby_with_relay(
                SteamLobbyType::FriendsOnly,
                "KILN-7F4A",
                Some("relay.example.invalid:7777"),
                4,
            )
            .unwrap()
            .expect("hosted lobby");
        assert_eq!(hosted.room_code, "KILN-7F4A");
        assert_eq!(hosted.max_players, 4);

        let lobby_state = host
            .driver()
            .unwrap()
            .lobby_state(hosted.lobby_id)
            .expect("lobby snapshot");
        assert_eq!(
            lobby_state
                .metadata
                .get(KILN_LOBBY_ROOM_KEY)
                .map(String::as_str),
            Some("KILN-7F4A")
        );
        assert_eq!(
            lobby_state
                .metadata
                .get(KILN_LOBBY_RELAY_KEY)
                .map(String::as_str),
            Some("relay.example.invalid:7777")
        );
        assert_eq!(
            host.driver()
                .unwrap()
                .rich_presence()
                .get(STEAM_RICH_PRESENCE_CONNECT_KEY)
                .map(String::as_str),
            Some(format!("+connect_lobby {}", hosted.lobby_id.0).as_str())
        );

        // Open Steam Overlay invite dialog for the hosted lobby.
        host.open_invite_dialog().unwrap();
        assert_eq!(
            host.driver().unwrap().backend().overlay_history(),
            &[SteamOverlayDialog::InviteDialog {
                lobby_id: hosted.lobby_id.0,
            }]
        );

        // Leave hosted lobby cleanly.
        host.leave_coop_lobby().unwrap();
        assert!(host.hosted_lobby().is_none());

        // Accept an incoming friend lobby invite and resolve `kiln_room` metadata for co-op join.
        let friend_lobby = SteamLobbyId(999_001);
        host.driver_mut()
            .unwrap()
            .backend_mut()
            .seed_remote_lobby(SteamLobbyState {
                id: friend_lobby,
                lobby_type: SteamLobbyType::FriendsOnly,
                max_members: 4,
                members: vec!["76561198000000099".into()],
                metadata: BTreeMap::from([
                    (KILN_LOBBY_ROOM_KEY.into(), "JOIN-9911".into()),
                    (KILN_LOBBY_RELAY_KEY.into(), "127.0.0.1:4100".into()),
                ]),
            });
        host.driver_mut()
            .unwrap()
            .backend_mut()
            .queue_lobby_invite(SteamLobbyInvite {
                lobby_id: friend_lobby,
                sender_id: "76561198000000099".into(),
                connect_hint: None,
            });
        let tick = host.poll();
        assert_eq!(tick.lobby_invites.len(), 1);
        let handoff = host
            .accept_coop_invite(&tick.lobby_invites[0])
            .unwrap()
            .expect("handoff");
        assert_eq!(handoff.lobby_id, friend_lobby);
        assert_eq!(handoff.room_code, "JOIN-9911");
        assert_eq!(handoff.relay_hint.as_deref(), Some("127.0.0.1:4100"));
        assert_eq!(handoff.members.len(), 2);
    }

    #[test]
    fn graceful_non_steam_and_offline_fallback_no_ops_without_errors() {
        let dir = tempfile::tempdir().unwrap();
        let launch = SteamLaunchConfig::detect_with_env(dir.path(), None).unwrap();
        assert!(launch.is_none());

        let mut host =
            DesktopSteamHost::from_launch_config(launch, MockSteamBackend::new()).unwrap();
        assert!(!host.is_steam_enabled());
        assert!(!host.is_steam_initialized());
        assert!(host.launch_config().is_none());
        assert!(host.runtime_plan().is_none());

        // Polling, status updates, co-op lobby calls, overlay, achievements, and cloud all no-op cleanly.
        let tick = host.poll();
        assert!(!tick.overlay_active);
        assert!(!tick.should_auto_pause);
        assert!(tick.lobby_invites.is_empty());

        assert!(host.set_status("Singleplayer", Some("Level 1")).is_ok());
        assert!(host.clear_status().is_ok());
        assert_eq!(host.host_coop_lobby("ROOM-1", 4).unwrap(), None);
        assert!(host.open_invite_dialog().is_ok());
        assert!(host.leave_coop_lobby().is_ok());
        assert!(host.activate_overlay(SteamOverlayDialog::Friends).is_ok());
        assert!(!host.unlock_achievement("first_win").unwrap());
        assert!(!host.save_cloud_slot("slot_0", b"save").unwrap());
        assert_eq!(host.load_cloud_slot("slot_0").unwrap(), None);
        assert!(!host.delete_cloud_slot("slot_0").unwrap());

        // Active launch config paired with an uninitialized (offline) Steam client also degrades cleanly.
        write_steam_appid_file(dir.path(), 480).unwrap();
        let active_launch = SteamLaunchConfig::detect_with_env(dir.path(), None)
            .unwrap()
            .unwrap();
        let mut offline_host = DesktopSteamHost::from_launch_config(
            Some(active_launch),
            MockSteamBackend::uninitialized(),
        )
        .unwrap();
        assert!(offline_host.is_steam_enabled());
        assert!(!offline_host.is_steam_initialized());
        assert!(offline_host.set_status("Offline", None).is_ok());
        assert_eq!(offline_host.host_coop_lobby("ROOM-2", 4).unwrap(), None);
        assert!(!offline_host.save_cloud_slot("slot_0", b"save").unwrap());
    }
}
