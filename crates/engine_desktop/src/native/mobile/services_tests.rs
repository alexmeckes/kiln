//! The no-module platform host against a real world (MH-09a1).
use super::*;
use crate::native::mobile::ffi::EhCallbacks;
use engine_core::{Engine, EngineBuilder};
use engine_model::{EntityDef, Scene};
use engine_platform::api;
use engine_platform::clock::Basis;
use engine_platform::manifest::PlatformManifest;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::{c_char, c_void};

const SCENE: &str = "cb000000-0000-4000-8000-0000000000ff";
const OWNER: &str = "cb000000-0000-4000-8000-000000000001";
const MIN: i64 = 60_000;
/// One engine tick (DT), the tolerance of every measured time.
const TICK_MS: u64 = 17;

thread_local! {
    static CLOCK: Cell<Option<EhClockSample>> = const { Cell::new(None) };
}

fn sample(utc_ms: i64, monotonic_ms: u64, boot: &str) -> EhClockSample {
    // SAFETY: an all-zero `EhClockSample` is valid.
    let mut s: EhClockSample = unsafe { std::mem::zeroed() };
    s.utc_ms = utc_ms;
    s.monotonic_ms = monotonic_ms;
    s.utc_offset_min = -420;
    for (slot, byte) in s.boot_id.iter_mut().zip(boot.bytes()) {
        *slot = byte as c_char;
    }
    s
}
unsafe extern "C" fn fake(_: *mut c_void, out: *mut EhClockSample) -> bool {
    match CLOCK.with(Cell::get) {
        Some(s) => {
            // SAFETY: `read_clock` passes a valid `EhClockSample`.
            unsafe { *out = s };
            true
        }
        None => false,
    }
}
fn callbacks(s: Option<EhClockSample>) -> Callbacks {
    CLOCK.with(|c| c.set(s));
    Callbacks::new(EhCallbacks {
        user: std::ptr::null_mut(),
        log: None,
        fault: None,
        host_state: None,
        set_frame_rate: None,
        service_request: None,
        read_clock: Some(fake),
        wake: None,
    })
}

fn engine(platform: bool) -> Engine {
    let mut builder = EngineBuilder::new();
    if platform {
        engine_platform::install(&mut builder, PlatformManifest::default()).expect("install");
    }
    builder
        .build(
            Scene {
                schema_version: 1,
                id: SCENE.into(),
                label: "Services fixture".into(),
                entities: BTreeMap::from([(
                    OWNER.into(),
                    EntityDef {
                        label: "Owner".into(),
                        parent: None,
                        components: BTreeMap::new(),
                    },
                )]),
            },
            1,
        )
        .expect("engine")
}

fn info() -> HostInfo {
    HostInfo {
        platform: EH_PLATFORM_ANDROID,
        device_class: 1,
        build: 7,
        app_version: "1.0.0".into(),
        os_version: "test".into(),
        device_model: "test".into(),
        locale: "en-US".into(),
        modules_json: String::new(),
    }
}

/// One host step: facts in, the engine ticks, the driver sees the result. Returns the platform
/// messages the step carried, as JSON text in lane order.
fn step(
    services: &mut Services,
    engine: &mut Engine,
    cb: &mut Callbacks,
    ms: &mut u64,
) -> Vec<String> {
    *ms += 16;
    let mut input = InputState::default();
    services
        .before_step(engine.world(), &mut input, *ms)
        .expect("before_step");
    let carried = input
        .messages
        .iter()
        .map(|m| serde_json::to_string(m).expect("json"))
        .collect();
    engine.step(input).expect("step");
    services
        .after_step(engine.world(), *ms, cb)
        .expect("after_step");
    carried
}

fn attached(dir: &Path, s: EhClockSample) -> (Services, Engine, Callbacks, u64) {
    let mut cb = callbacks(Some(s));
    let mut services = Services::new(dir, &info()).expect("services");
    let engine = engine(true);
    services.attach(engine.world(), &mut cb).expect("attach");
    (services, engine, cb, 0)
}

#[test]
fn attach_delivers_clock_before_ready() {
    let dir = tempfile::tempdir().unwrap();
    let s1 = sample(1_790_000_000_000, 5_000, "b1");
    let (mut services, mut engine, mut cb, mut ms) = attached(dir.path(), s1);
    assert!(services.attached);
    step(&mut services, &mut engine, &mut cb, &mut ms);
    let now = api::now(engine.world()).expect("a clock after the first step");
    let drift = now.utc_ms - 1_790_000_000_000;
    assert!(
        (0..=TICK_MS).contains(&drift),
        "one tick of extrapolation, got {drift} ms"
    );
    assert_eq!(now.utc_offset_min, -420);
    assert_eq!(now.trust, Trust::Device);
    assert_eq!(now.boot, services.last_clock.and_then(|c| c.boot));
    assert!(now.boot.is_some());
}

#[test]
fn empty_os_version_is_admitted() {
    // The winit dev route's `Config::new` leaves `os_version` empty.
    let dir = tempfile::tempdir().unwrap();
    let mut cb = callbacks(Some(sample(1_790_000_000_000, 5_000, "b1")));
    let mut services = Services::new(
        dir.path(),
        &HostInfo {
            os_version: String::new(),
            ..info()
        },
    )
    .expect("services");
    let mut engine = engine(true);
    services.attach(engine.world(), &mut cb).expect("attach");
    services.lifecycle(Effective::Active);
    let mut ms = 0;
    for _ in 0..3 {
        step(&mut services, &mut engine, &mut cb, &mut ms);
    }
    assert!(api::session_ready(engine.world()), "session admitted");
    assert!(api::facts(engine.world()).lifecycle.sessions >= 1);
    assert!(api::now(engine.world()).is_some());
}

#[test]
fn away_after_resume_is_measured() {
    for (second_boot, basis) in [("b1", Basis::Monotonic), ("b2", Basis::Wall)] {
        let dir = tempfile::tempdir().unwrap();
        let s1 = sample(1_790_000_000_000, 5_000, "b1");
        let (mut services, mut engine, mut cb, mut ms) = attached(dir.path(), s1);
        step(&mut services, &mut engine, &mut cb, &mut ms);
        let stamp = api::stamp(engine.world()).expect("stamp");
        services.lifecycle(Effective::Background);
        services.lifecycle(Effective::Active);
        CLOCK.with(|c| {
            c.set(Some(sample(
                1_790_000_000_000 + 21 * MIN,
                5_000 + 21 * MIN as u64,
                second_boot,
            )))
        });
        services.hold_clock(cb.read_clock());
        services.resumed();
        let carried = step(&mut services, &mut engine, &mut cb, &mut ms);
        let at = |kind: &str| carried.iter().position(|m| m.contains(kind));
        let (clock, resumed) = (at("clock.sample"), at("lifecycle.resumed"));
        assert!(clock.is_some() && resumed.is_some(), "{carried:?}");
        assert!(resumed < clock, "the sample follows lifecycle.resumed");
        let away = api::elapsed_since(engine.world(), &stamp).expect("elapsed");
        assert_eq!(away.basis, basis);
        assert!(away.ms.abs_diff(21 * MIN as u64) <= TICK_MS, "{away:?}");
    }
}

#[test]
fn cold_relaunch_keeps_the_time_away() {
    let dir = tempfile::tempdir().unwrap();
    let s0 = sample(1_790_000_000_000, 5_000, "b1");
    let (mut a, mut engine, mut cb, mut ms) = attached(dir.path(), s0);
    step(&mut a, &mut engine, &mut cb, &mut ms);
    let sessions = api::facts(engine.world()).lifecycle.sessions;
    // The process dies; the next launch binds the restored world, reads S0, then enters ACTIVE.
    drop(a);
    let mut cb = callbacks(Some(sample(
        1_790_000_000_000 + 21 * MIN,
        5_000 + 21 * MIN as u64,
        "b1",
    )));
    let mut b = Services::new(dir.path(), &info()).expect("services");
    b.attach(engine.world(), &mut cb).expect("attach");
    b.lifecycle(Effective::Active);
    CLOCK.with(|c| {
        c.set(Some(sample(
            1_790_000_000_000 + 21 * MIN + 300,
            5_000 + 21 * MIN as u64 + 300,
            "b1",
        )))
    });
    b.hold_clock(cb.read_clock());
    b.resumed();
    step(&mut b, &mut engine, &mut cb, &mut ms);
    let facts = api::facts(engine.world());
    let away = facts.last_away.expect("last_away");
    assert!(away.ms.abs_diff(21 * MIN as u64) <= TICK_MS, "{away:?}");
    assert!(facts.lifecycle.sessions > sessions);
}

#[test]
fn leaving_active_before_the_first_step_keeps_the_whole_away() {
    // EI-702: a cold relaunch enters ACTIVE, leaves it while still loading (no step has run),
    // and comes back 30 min later in the same process.
    let dir = tempfile::tempdir().unwrap();
    let s0 = sample(1_790_000_000_000, 5_000, "b1");
    let (mut a, mut engine, mut cb, mut ms) = attached(dir.path(), s0);
    step(&mut a, &mut engine, &mut cb, &mut ms);
    let sessions = api::facts(engine.world()).lifecycle.sessions;
    drop(a);
    let at = |min: i64| {
        sample(
            1_790_000_000_000 + min * MIN,
            5_000 + (min * MIN) as u64,
            "b1",
        )
    };
    let mut cb = callbacks(Some(at(21)));
    let mut b = Services::new(dir.path(), &info()).expect("services");
    b.attach(engine.world(), &mut cb).expect("attach");
    b.lifecycle(Effective::Active);
    b.hold_clock(cb.read_clock());
    b.resumed();
    b.lifecycle(Effective::Background);
    b.lifecycle(Effective::Active);
    CLOCK.with(|c| c.set(Some(at(51))));
    b.hold_clock(cb.read_clock());
    b.resumed();
    step(&mut b, &mut engine, &mut cb, &mut ms);
    let facts = api::facts(engine.world());
    let away = facts.last_away.expect("last_away");
    assert!(away.ms.abs_diff(51 * MIN as u64) <= TICK_MS, "{away:?}");
    assert_eq!(facts.lifecycle.sessions, sessions + 1);
}

#[test]
fn clock_fact_conversion() {
    let dir = tempfile::tempdir().unwrap();
    let mut services = Services::new(dir.path(), &info()).expect("services");
    services.clock_sample(Some(sample(1_790_000_000_000, 1, "boot-a")));
    let boot = services.last_clock.unwrap().boot.expect("boot");
    assert_eq!(boot.get_version_num(), 8);
    assert_eq!(boot.get_variant(), uuid::Variant::RFC4122);
    services.clock_sample(Some(sample(1_790_000_000_000, 1, "")));
    assert!(services.last_clock.unwrap().boot.is_none());
    assert_eq!(services.clock_samples, 2);
    services.clock_sample(Some(sample(-1, 1, "boot-a")));
    services.clock_sample(Some(sample(1, u64::MAX, "boot-a")));
    services.clock_sample(None);
    assert_eq!(services.clock_samples, 2);
}

#[test]
fn journal_lives_beside_the_slots_and_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("saves").join(JOURNAL_FILE);
    let (mut services, ..) = attached(dir.path(), sample(1_790_000_000_000, 5_000, "b1"));
    let instance = services.host.instance();
    services.write_journal();
    assert!(journal.is_file());
    assert!(!dir.path().join("platform").exists());
    assert_eq!(services.report()["journal_failures"], 0);
    assert!(services.report()["journal_version"].is_number());
    let again = Services::new(dir.path(), &info()).expect("services");
    assert_eq!(again.host.instance(), instance);

    // A write that cannot land keeps its image; the next call writes it.
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("saves").join(JOURNAL_FILE);
    std::fs::create_dir_all(&journal).unwrap();
    let (mut services, ..) = attached(dir.path(), sample(1_790_000_000_000, 5_000, "b1"));
    services.write_journal();
    assert_eq!(services.journal_failures, 1);
    assert!(services.unwritten.is_some());
    std::fs::remove_dir(&journal).unwrap();
    services.write_journal();
    assert!(journal.is_file());
    assert!(services.unwritten.is_none());
    assert!(services.report()["journal_version"].is_number());
}

#[test]
fn world_without_platform_plugin_is_inert() {
    let dir = tempfile::tempdir().unwrap();
    let mut cb = callbacks(Some(sample(1_790_000_000_000, 5_000, "b1")));
    let mut services = Services::new(dir.path(), &info()).expect("services");
    let mut engine = engine(false);
    services.attach(engine.world(), &mut cb).expect("attach");
    assert!(!services.attached);
    let mut ms = 0;
    assert!(step(&mut services, &mut engine, &mut cb, &mut ms).is_empty());
}
