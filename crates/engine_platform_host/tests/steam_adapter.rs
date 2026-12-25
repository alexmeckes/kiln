//! Integration tests for `PlatformHost` + `SteamPlatformProvider<MockSteamBackend>` (Issue #159).
use engine_core::progress::{ProgressContract, ProgressResources};
use engine_core::{Engine, EngineBuilder, EngineWorld, InputState};
use engine_model::{EntityDef, Scene};
use engine_platform::manifest::PlatformManifest;
use engine_platform::wire::{
    ClockSample, DeviceClass, HostEnvironment, Platform, PreviousExit, Service, Trust,
    UnsupportedReason,
};
use engine_platform_host::bindings::{Bindings, Channel, Profile};
use engine_platform_host::steam::{
    LobbyJoinRequest, MAX_CLOUD_SLOT_LEN, MAX_LOBBY_MEMBERS, MAX_RICH_PRESENCE_KEY_LEN,
    MAX_RICH_PRESENCE_KEYS, MAX_RICH_PRESENCE_VALUE_LEN, MockSteamBackend, MockSteamFailureOp,
    SteamAppConfig, SteamBackend, SteamBackendError, SteamLobbyId, SteamLobbyInvite,
    SteamLobbyState, SteamLobbyType, SteamOverlayDialog, SteamPlatformProvider, SteamSessionDriver,
};
use engine_platform_host::{
    AppInfo, HostConfig, HostFact, HostMode, LaunchInfo, PlatformHost, PlatformProvider,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const SCENE_ID: &str = "cb100000-0000-4000-8000-0000000000ff";
const OWNER_ID: &str = "cb100000-0000-4000-8000-000000000001";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveProgress {
    level: u32,
}

fn minimal_desktop_engine() -> Engine {
    let mut builder = EngineBuilder::new();
    builder
        .register_resource("steam_test.progress@1", SaveProgress::default(), |_| Ok(()))
        .unwrap();
    builder
        .register_progress(
            ProgressContract::new::<SaveProgress>(
                "games.steam-adapter-fixture",
                1,
                json!({"type": "object", "version": 1}),
                |_| Ok(()),
                |world: &EngineWorld| {
                    world
                        .resource::<SaveProgress>()
                        .cloned()
                        .ok_or_else(|| "missing progress".to_owned())
                },
                |value: &SaveProgress| {
                    let mut res = ProgressResources::new();
                    res.insert("steam_test.progress@1", value.clone())?;
                    Ok(res)
                },
            )
            .unwrap(),
        )
        .unwrap();
    engine_platform::install(&mut builder, PlatformManifest::default()).unwrap();
    let scene = Scene {
        schema_version: 1,
        id: SCENE_ID.to_owned(),
        label: "Steam adapter fixture".to_owned(),
        entities: BTreeMap::from([(
            OWNER_ID.to_owned(),
            EntityDef {
                label: "Owner".to_owned(),
                parent: None,
                components: BTreeMap::new(),
            },
        )]),
    };
    builder.build(scene, 7).unwrap()
}

fn desktop_host_config() -> HostConfig {
    HostConfig {
        mode: HostMode::Live,
        platform: Platform::Desktop,
        channel: Channel::Store,
        profile: Profile::Dev,
        budget_messages: 8,
        bindings: Bindings::default(),
        app: AppInfo {
            app_version: "1.0.0".to_owned(),
            build: 1,
            os: "Windows".to_owned(),
            device_class: DeviceClass::Desktop,
            locale: "en-US".to_owned(),
            test_mode: false,
        },
        entropy: [42; 16],
    }
}

fn launch_info() -> LaunchInfo {
    LaunchInfo {
        cold: true,
        from_notification: None,
        previous_exit: PreviousExit::Clean,
        adopted_cloud: false,
    }
}

fn steam_config(cloud_quota_bytes: usize, enable_overlay_pause: bool) -> SteamAppConfig {
    SteamAppConfig {
        app_id: 480,
        achievements: BTreeMap::from([
            ("first_win".to_owned(), "ACH_FIRST_WIN".to_owned()),
            ("boss_clear".to_owned(), "ACH_BOSS_CLEAR".to_owned()),
        ]),
        cloud_quota_bytes,
        enable_rich_presence: true,
        enable_overlay_pause,
    }
}

fn attach_steam_host(
    config: SteamAppConfig,
    backend: MockSteamBackend,
) -> (
    Engine,
    PlatformHost,
    Arc<Mutex<SteamPlatformProvider<MockSteamBackend>>>,
) {
    let engine = minimal_desktop_engine();
    let provider = SteamPlatformProvider::new(config, backend)
        .unwrap()
        .into_shared();
    let mut host =
        PlatformHost::new(desktop_host_config(), None, Box::new(Arc::clone(&provider))).unwrap();
    host.host_fact(HostFact::Clock(ClockSample {
        utc_ms: 1_790_000_000_000,
        utc_offset_min: 0,
        monotonic_ms: 1_000,
        boot: None,
        trust: Trust::Device,
    }));
    host.host_fact(HostFact::Environment(HostEnvironment {
        reduce_motion: false,
        text_scale_percent: 100,
        low_power: false,
    }));
    host.attach(engine.world(), launch_info()).unwrap();
    (engine, host, provider)
}

fn step_host(engine: &mut Engine, host: &mut PlatformHost, ms: u64) {
    let mut input = InputState::default();
    host.before_step(engine.world(), &mut input, ms).unwrap();
    engine.step(input).unwrap();
    host.after_step(engine.world(), ms).unwrap();
}

#[test]
fn initialization_and_offline_fallback_are_graceful_and_honest() {
    let (mut engine, mut host, provider) =
        attach_steam_host(steam_config(4096, true), MockSteamBackend::uninitialized());

    // Offline / uninitialized backend reports Cloud unavailable with NoHost and never panics.
    {
        let p = provider.lock().unwrap();
        assert!(!p.is_initialized());
        assert!(!p.is_online());
        let caps = p.capabilities();
        let cloud = caps.services.get(&Service::Cloud).expect("cloud cap");
        assert!(!cloud.available);
        assert_eq!(cloud.reason, Some(UnsupportedReason::NoHost));
        assert!(!caps.services.contains_key(&Service::Ads));
    }

    host.pump(engine.world(), 1_016).unwrap();
    step_host(&mut engine, &mut host, 1_032);

    // Explicit Steam actions fail cleanly without panicking or mutating unlocked state.
    {
        let mut p = provider.lock().unwrap();
        assert!(p.unlock_achievement("first_win").is_err());
        assert!(p.unlocked_achievements().is_empty());
        assert!(p.set_rich_presence("status", "In Menu").is_err());
        assert!(p.save_cloud_slot("slot_0", b"hello").is_err());
        assert!(p.load_cloud_slot("slot_0").is_err());
        assert!(p.delete_cloud_slot("slot_0").is_err());
        p.clear_rich_presence(); // graceful no-op
    }

    // Initialized backend connects cleanly and reports Cloud available + steam_id.
    let (mut engine_ok, mut host_ok, provider_ok) =
        attach_steam_host(steam_config(4096, true), MockSteamBackend::new());
    host_ok.pump(engine_ok.world(), 1_016).unwrap();
    step_host(&mut engine_ok, &mut host_ok, 1_032);
    let p = provider_ok.lock().unwrap();
    assert!(p.is_initialized());
    assert!(p.is_online());
    assert_eq!(p.steam_id(), Some("76561198000000001"));
    assert!(p.capabilities().services[&Service::Cloud].available);
}

#[test]
fn overlay_toggle_tracks_active_and_respects_pause_setting() {
    let (engine, mut host, provider) =
        attach_steam_host(steam_config(4096, true), MockSteamBackend::new());

    provider.lock().unwrap().backend_mut().trigger_overlay(true);
    host.pump(engine.world(), 1_016).unwrap();
    {
        let p = provider.lock().unwrap();
        assert!(p.overlay_active());
        assert!(p.should_pause_for_overlay());
    }

    provider
        .lock()
        .unwrap()
        .backend_mut()
        .trigger_overlay(false);
    host.pump(engine.world(), 1_032).unwrap();
    {
        let p = provider.lock().unwrap();
        assert!(!p.overlay_active());
        assert!(!p.should_pause_for_overlay());
    }

    // With enable_overlay_pause = false, overlay_active tracks state without requesting pause.
    let (engine2, mut host2, provider2) =
        attach_steam_host(steam_config(4096, false), MockSteamBackend::new());
    provider2
        .lock()
        .unwrap()
        .backend_mut()
        .trigger_overlay(true);
    host2.pump(engine2.world(), 1_016).unwrap();
    let p2 = provider2.lock().unwrap();
    assert!(p2.overlay_active());
    assert!(!p2.should_pause_for_overlay());
}

#[test]
fn achievements_map_logical_ids_and_unlock_idempotently() {
    let (engine, mut host, provider) =
        attach_steam_host(steam_config(4096, true), MockSteamBackend::new());

    {
        let mut p = provider.lock().unwrap();
        assert!(p.unlock_achievement("unknown_ach").is_err());
        assert!(p.unlock_achievement("first_win").unwrap());
        // Second call is idempotent and does not call the backend again.
        assert!(!p.unlock_achievement("first_win").unwrap());
        assert_eq!(p.backend().unlock_calls(), &["ACH_FIRST_WIN".to_owned()]);
    }

    host.pump(engine.world(), 1_016).unwrap();
    let p = provider.lock().unwrap();
    assert!(p.unlocked_achievements().contains("first_win"));
    assert!(p.stored_achievements().contains("ACH_FIRST_WIN"));
}

#[test]
fn cloud_bridge_handles_round_trip_quota_delete_and_path_traversal() {
    let (engine, mut host, provider) =
        attach_steam_host(steam_config(16, true), MockSteamBackend::new());

    {
        let mut p = provider.lock().unwrap();
        p.save_cloud_slot("slot_0", b"12345678").unwrap();
        assert_eq!(p.cloud_used_bytes(), 8);
        assert_eq!(
            p.load_cloud_slot("slot_0").unwrap(),
            Some(b"12345678".to_vec())
        );

        // Overwrite existing slot adjusts used bytes accurately.
        p.save_cloud_slot("slot_0", b"1234567890").unwrap();
        assert_eq!(p.cloud_used_bytes(), 10);

        // Second slot fits within 16-byte quota.
        p.save_cloud_slot("slot_1", b"abcdef").unwrap();
        assert_eq!(p.cloud_used_bytes(), 16);

        // Exceeding quota fails before touching backend storage.
        let err = p.save_cloud_slot("slot_2", b"x").unwrap_err();
        assert!(err.contains("quota"), "{err}");
        assert_eq!(p.load_cloud_slot("slot_2").unwrap(), None);

        // Path traversal, separators, NULs, leading dots, and oversized names are rejected.
        for bad in [
            "../secret",
            "dir/slot",
            "dir\\slot",
            "slot\0name",
            ".dotfile",
            &"x".repeat(MAX_CLOUD_SLOT_LEN + 1),
        ] {
            assert!(p.save_cloud_slot(bad, b"a").is_err(), "save {bad:?}");
            assert!(p.load_cloud_slot(bad).is_err(), "load {bad:?}");
            assert!(p.delete_cloud_slot(bad).is_err(), "delete {bad:?}");
        }

        // Delete frees quota cleanly and allows a new write.
        p.delete_cloud_slot("slot_1").unwrap();
        assert_eq!(p.cloud_used_bytes(), 10);
        assert_eq!(p.load_cloud_slot("slot_1").unwrap(), None);
        p.save_cloud_slot("slot_2", b"ok").unwrap();
        assert_eq!(p.cloud_used_bytes(), 12);
    }

    host.pump(engine.world(), 1_016).unwrap();
    let events = provider.lock().unwrap().drain_cloud_sync_events();
    assert!(events.len() >= 4);
    assert!(events.iter().all(|e| e.ok));
}

#[test]
fn rich_presence_and_lobby_join_requests_flow_through_host_pump() {
    let (engine, mut host, provider) =
        attach_steam_host(steam_config(4096, true), MockSteamBackend::new());

    {
        let mut p = provider.lock().unwrap();
        p.set_rich_presence("status", "Co-op Wave 12").unwrap();
        assert_eq!(
            p.backend()
                .rich_presence()
                .get("status")
                .map(String::as_str),
            Some("Co-op Wave 12")
        );
        assert!(p.set_rich_presence("bad key", "ok").is_err());
        assert!(p.set_rich_presence("status", "line1\nline2").is_err());

        p.backend_mut()
            .trigger_lobby_join("109775241000000001", Some("76561198000000002".into()));
    }

    host.pump(engine.world(), 1_016).unwrap();
    {
        let mut p = provider.lock().unwrap();
        assert_eq!(p.rich_presence_ok(), Some(true));
        let joins = p.drain_lobby_joins();
        assert_eq!(
            joins,
            vec![LobbyJoinRequest {
                lobby_id: "109775241000000001".to_owned(),
                friend_steam_id: Some("76561198000000002".to_owned()),
            }]
        );
        assert!(p.pending_lobby_joins().is_empty());

        p.clear_rich_presence();
        assert!(p.rich_presence().is_empty());
        assert!(p.backend().rich_presence().is_empty());
    }
}

#[test]
fn rich_presence_enforces_steam_byte_nul_and_active_key_limits() {
    let mut driver = SteamSessionDriver::new(steam_config(4096, true), MockSteamBackend::new())
        .expect("driver init");

    // Boundary lengths (64-byte key, 256-byte value) are accepted.
    let max_key = "k".repeat(MAX_RICH_PRESENCE_KEY_LEN);
    let max_val = "v".repeat(MAX_RICH_PRESENCE_VALUE_LEN);
    driver.set_rich_presence(&max_key, &max_val).unwrap();
    assert_eq!(driver.rich_presence().get(&max_key), Some(&max_val));

    // Over-length key/value and NUL bytes are rejected with InvalidInput.
    let over_key = "k".repeat(MAX_RICH_PRESENCE_KEY_LEN + 1);
    let over_val = "v".repeat(MAX_RICH_PRESENCE_VALUE_LEN + 1);
    assert!(matches!(
        driver.set_rich_presence(&over_key, "ok"),
        Err(SteamBackendError::InvalidInput(_))
    ));
    assert!(matches!(
        driver.set_rich_presence("status", &over_val),
        Err(SteamBackendError::InvalidInput(_))
    ));
    assert!(matches!(
        driver.set_rich_presence("key\0nul", "ok"),
        Err(SteamBackendError::InvalidInput(_))
    ));
    assert!(matches!(
        driver.set_rich_presence("status", "val\0nul"),
        Err(SteamBackendError::InvalidInput(_))
    ));

    // Clear and fill up to MAX_RICH_PRESENCE_KEYS (20) distinct keys.
    driver.clear_rich_presence().unwrap();
    for idx in 0..MAX_RICH_PRESENCE_KEYS {
        driver
            .set_rich_presence(&format!("rp_key_{idx}"), &format!("value_{idx}"))
            .unwrap();
    }
    assert_eq!(driver.rich_presence().len(), MAX_RICH_PRESENCE_KEYS);

    // Updating an existing key at the 20-key cap succeeds.
    driver
        .set_rich_presence("rp_key_0", "updated_value_0")
        .unwrap();
    assert_eq!(
        driver.rich_presence().get("rp_key_0").map(String::as_str),
        Some("updated_value_0")
    );

    // Adding a 21st distinct key fails with LimitExceeded.
    assert!(matches!(
        driver.set_rich_presence("rp_key_overflow", "nope"),
        Err(SteamBackendError::LimitExceeded(_))
    ));

    // Clearing resets the active key budget cleanly.
    driver.clear_rich_presence().unwrap();
    assert!(driver.rich_presence().is_empty());
    driver.set_rich_presence("status", "Lobby").unwrap();
    assert_eq!(driver.rich_presence().len(), 1);
}

#[test]
fn overlay_dialogs_and_session_driver_edge_transitions() {
    let mut driver = SteamSessionDriver::new(steam_config(4096, true), MockSteamBackend::new())
        .expect("driver init");

    // Initial poll sees connection state and no overlay transition.
    let initial = driver.poll();
    assert!(!initial.overlay_active);
    assert!(!initial.overlay_just_opened);
    assert!(!initial.overlay_just_closed);
    assert!(driver.is_online());

    // Invalid Store / InviteDialog zero IDs are rejected before reaching the backend.
    assert!(matches!(
        driver.activate_overlay(SteamOverlayDialog::Store { app_id: 0 }),
        Err(SteamBackendError::InvalidInput(_))
    ));
    assert!(matches!(
        driver.activate_overlay(SteamOverlayDialog::InviteDialog { lobby_id: 0 }),
        Err(SteamBackendError::InvalidInput(_))
    ));
    assert!(driver.backend().overlay_history().is_empty());

    // Activating overlay opens it and records history; next poll reports overlay_just_opened once.
    driver
        .activate_overlay(SteamOverlayDialog::Achievements)
        .unwrap();
    driver
        .activate_overlay(SteamOverlayDialog::Store { app_id: 480 })
        .unwrap();
    assert_eq!(
        driver.backend().overlay_history(),
        &[
            SteamOverlayDialog::Achievements,
            SteamOverlayDialog::Store { app_id: 480 },
        ]
    );

    let opened = driver.poll();
    assert!(opened.overlay_active);
    assert!(opened.overlay_just_opened);
    assert!(!opened.overlay_just_closed);
    assert!(driver.overlay_just_opened());
    assert!(driver.should_pause_for_overlay());

    // Subsequent poll while overlay stays open clears the edge flag.
    let held = driver.poll();
    assert!(held.overlay_active);
    assert!(!held.overlay_just_opened);
    assert!(!held.overlay_just_closed);
    assert!(!driver.overlay_just_opened());
    assert!(driver.should_pause_for_overlay());

    // Closing overlay emits overlay_just_closed on exactly one frame.
    driver.backend_mut().trigger_overlay(false);
    let closed = driver.poll();
    assert!(!closed.overlay_active);
    assert!(!closed.overlay_just_opened);
    assert!(closed.overlay_just_closed);
    assert!(driver.overlay_just_closed());
    assert!(!driver.should_pause_for_overlay());

    let idle = driver.poll();
    assert!(!idle.overlay_active);
    assert!(!idle.overlay_just_closed);
    assert!(!driver.overlay_just_closed());
}

#[test]
fn lobby_create_metadata_invite_join_and_leave_lifecycle() {
    let mut driver = SteamSessionDriver::new(steam_config(4096, true), MockSteamBackend::new())
        .expect("driver init");

    // Invalid max_members bounds are rejected.
    assert!(matches!(
        driver.create_lobby(SteamLobbyType::FriendsOnly, 0),
        Err(SteamBackendError::InvalidInput(_))
    ));
    assert!(matches!(
        driver.create_lobby(SteamLobbyType::Public, MAX_LOBBY_MEMBERS + 1),
        Err(SteamBackendError::InvalidInput(_))
    ));

    // Create a lobby and set metadata.
    let lobby_id = driver
        .create_lobby(SteamLobbyType::FriendsOnly, 4)
        .expect("create lobby");
    assert_eq!(driver.active_lobby(), Some(lobby_id));
    driver
        .set_lobby_data(lobby_id, "kiln_room", "ROOM-7A2C")
        .unwrap();
    driver
        .set_lobby_data(lobby_id, "mode", "coop_wave")
        .unwrap();
    assert!(matches!(
        driver.set_lobby_data(lobby_id, "bad\0key", "x"),
        Err(SteamBackendError::InvalidInput(_))
    ));

    let state = driver.lobby_state(lobby_id).expect("lobby state");
    assert_eq!(state.id, lobby_id);
    assert_eq!(state.lobby_type, SteamLobbyType::FriendsOnly);
    assert_eq!(state.max_members, 4);
    assert_eq!(state.members, vec!["76561198000000001".to_owned()]);
    assert_eq!(
        state.metadata.get("kiln_room").map(String::as_str),
        Some("ROOM-7A2C")
    );

    // Leave lobby cleans up active lobby and drops empty mock lobby.
    driver.leave_lobby(lobby_id).unwrap();
    assert_eq!(driver.active_lobby(), None);
    assert_eq!(driver.lobby_state(lobby_id), None);
    assert_eq!(
        driver.leave_lobby(lobby_id),
        Err(SteamBackendError::LobbyNotFound(lobby_id))
    );

    // Seed a remote friend lobby and deliver both an invite and a duplicate callback event.
    let remote_id = SteamLobbyId(200_000_000_001);
    driver.backend_mut().seed_remote_lobby(SteamLobbyState {
        id: remote_id,
        lobby_type: SteamLobbyType::Private,
        max_members: 2,
        members: vec!["76561198000000077".into()],
        metadata: BTreeMap::from([("kiln_room".into(), "COOP-55".into())]),
    });
    driver.backend_mut().queue_lobby_invite(SteamLobbyInvite {
        lobby_id: remote_id,
        sender_id: "76561198000000077".into(),
        connect_hint: Some("COOP-55".into()),
    });
    // Same lobby + sender via SteamEvent::LobbyJoinRequested should deduplicate cleanly.
    driver
        .backend_mut()
        .trigger_lobby_join(remote_id.0.to_string(), Some("76561198000000077".into()));

    let frame = driver.poll();
    assert_eq!(frame.lobby_invites.len(), 1);
    assert_eq!(frame.lobby_invites[0].lobby_id, remote_id);
    assert_eq!(
        frame.lobby_invites[0].connect_hint.as_deref(),
        Some("COOP-55")
    );
    assert_eq!(driver.drain_lobby_invites().len(), 1);
    assert!(driver.pending_lobby_invites().is_empty());

    let joined = driver.join_lobby(remote_id).expect("join remote lobby");
    assert_eq!(joined.members.len(), 2);
    assert_eq!(driver.active_lobby(), Some(remote_id));

    // Full remote lobby rejects new joiner cleanly with LimitExceeded.
    let full_id = SteamLobbyId(200_000_000_002);
    driver.backend_mut().seed_remote_lobby(SteamLobbyState {
        id: full_id,
        lobby_type: SteamLobbyType::Public,
        max_members: 1,
        members: vec!["76561198000000088".into()],
        metadata: BTreeMap::new(),
    });
    assert!(matches!(
        driver.join_lobby(full_id),
        Err(SteamBackendError::LimitExceeded(_))
    ));
}

#[test]
fn session_driver_bridges_cloud_achievements_and_mock_failure_injection() {
    let mut driver = SteamSessionDriver::new(steam_config(1024, true), MockSteamBackend::new())
        .expect("driver init");

    // Cloud and achievement happy paths through SteamSessionDriver.
    assert!(driver.unlock_achievement("first_win").unwrap());
    assert!(!driver.unlock_achievement("first_win").unwrap());
    driver.save_cloud_slot("slot_0", b"payload").unwrap();
    assert_eq!(
        driver.load_cloud_slot("slot_0").unwrap(),
        Some(b"payload".to_vec())
    );
    let frame = driver.poll();
    assert_eq!(frame.cloud_sync_events.len(), 1);
    assert!(frame.cloud_sync_events[0].ok);

    // Deterministic one-shot failure injection across operations.
    driver
        .backend_mut()
        .inject_failure(MockSteamFailureOp::Overlay, "overlay unavailable");
    assert_eq!(
        driver.activate_overlay(SteamOverlayDialog::Friends),
        Err(SteamBackendError::BackendFailure(
            "overlay unavailable".into()
        ))
    );
    // Next call succeeds after one-shot failure is consumed.
    assert!(driver.activate_overlay(SteamOverlayDialog::Friends).is_ok());

    driver
        .backend_mut()
        .inject_failure(MockSteamFailureOp::LobbyCreate, "matchmaking offline");
    assert_eq!(
        driver.create_lobby(SteamLobbyType::Public, 4),
        Err(SteamBackendError::BackendFailure(
            "matchmaking offline".into()
        ))
    );

    driver
        .backend_mut()
        .inject_failure(MockSteamFailureOp::RichPresence, "rate limited");
    assert!(matches!(
        driver.set_rich_presence("status", "Retrying"),
        Err(SteamBackendError::BackendFailure(_))
    ));
    assert!(driver.set_rich_presence("status", "Retrying").is_ok());

    driver
        .backend_mut()
        .inject_failure(MockSteamFailureOp::Cloud, "cloud write timeout");
    assert!(matches!(
        driver.save_cloud_slot("slot_1", b"data"),
        Err(SteamBackendError::BackendFailure(_))
    ));
    assert!(driver.save_cloud_slot("slot_1", b"data").is_ok());
    driver.delete_cloud_slot("slot_1").unwrap();

    // Uninitialized backend yields NotInitialized cleanly on driver helpers.
    driver.backend_mut().set_initialized(false);
    assert_eq!(
        driver.activate_overlay(SteamOverlayDialog::Friends),
        Err(SteamBackendError::NotInitialized)
    );
    assert_eq!(
        driver.create_lobby(SteamLobbyType::FriendsOnly, 4),
        Err(SteamBackendError::NotInitialized)
    );
    assert_eq!(
        driver.set_rich_presence("status", "Offline"),
        Err(SteamBackendError::NotInitialized)
    );
    assert_eq!(
        driver.clear_rich_presence(),
        Err(SteamBackendError::NotInitialized)
    );
    assert_eq!(
        driver.unlock_achievement("boss_clear"),
        Err(SteamBackendError::NotInitialized)
    );
    assert_eq!(
        driver.save_cloud_slot("slot_0", b"x"),
        Err(SteamBackendError::NotInitialized)
    );
    assert!(!driver.backend().overlay_active());
}
