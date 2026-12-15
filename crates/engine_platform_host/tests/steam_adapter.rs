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
    LobbyJoinRequest, MAX_CLOUD_SLOT_LEN, MockSteamBackend, SteamAppConfig, SteamPlatformProvider,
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
