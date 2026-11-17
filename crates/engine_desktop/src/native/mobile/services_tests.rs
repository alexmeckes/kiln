//! The no-module platform host against a real world (MH-09a1).
use super::*;
use crate::native::mobile::ffi::EhCallbacks;
use engine_core::progress::{ProgressContract, ProgressResources, ProgressSave};
use engine_core::{Engine, EngineBuilder, SystemDescriptor};
use engine_model::{EntityDef, Scene};
use engine_platform::api;
use engine_platform::clock::Basis;
use engine_platform::manifest::{Placement, PlatformManifest};
use engine_platform::state::{Grant, InboxItem, PlatformState};
use engine_platform::wire::{AdFormat, PlatformRequest, ReceiptCode};
use engine_platform_host::bindings::{PlacementBinding, PlatformUnits};
use engine_platform_host::mock::{MockHandle, MockPolicy, MockProvider};
use engine_platform_host::port::{self, ProviderEvent};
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

fn scene() -> Scene {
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
    }
}

fn engine(platform: bool) -> Engine {
    let mut builder = EngineBuilder::new();
    if platform {
        engine_platform::install(&mut builder, PlatformManifest::default()).expect("install");
    }
    builder.build(scene(), 1).expect("engine")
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
        platform_json: None,
        previous_exit: None,
        entropy: None,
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

// ------------------------------------------- MH-07b: the journal is written in the same call (B5)

const PLACEMENT: &str = "ei790_reward";
const REWARD_UNIT: &str = "ca-app-pub-3940256099942544/5224354917";
const LEVEL: &str = "ei790.level@1";

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Level {
    level: u32,
}

/// A monetized game: one rewarded placement, its progress contract, an `ask` action that
/// requests a show and a `boom` action that fails the step.
fn rewarded_builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    for action in ["ask", "boom"] {
        builder
            .register_action(action, "MH-07b fixture action", 0., 1.)
            .expect("action");
    }
    builder
        .register_resource(LEVEL, Level::default(), |_| Ok(()))
        .expect("resource");
    builder
        .register_progress(
            ProgressContract::new::<Level>(
                "games.ei790",
                1,
                json!({"type": "object", "version": 1}),
                |_| Ok(()),
                |world| {
                    world
                        .resource::<Level>()
                        .cloned()
                        .ok_or_else(|| "missing level".into())
                },
                |value| {
                    let mut resources = ProgressResources::new();
                    resources.insert(LEVEL, value.clone())?;
                    Ok(resources)
                },
            )
            .expect("contract"),
        )
        .expect("progress");
    let mut manifest = PlatformManifest::default();
    manifest.placements.push(Placement {
        key: PLACEMENT.into(),
        format: AdFormat::Rewarded,
    });
    engine_platform::install(&mut builder, manifest).expect("install");
    builder
        .add_system(SystemDescriptor::new("ei790.game"), |world, tick| {
            if tick.input.action("boom") > 0. {
                return Err("boom".into());
            }
            if tick.input.action("ask") > 0. {
                api::request(
                    world,
                    PlatformRequest::AdsShow {
                        format: AdFormat::Rewarded,
                        placement: PLACEMENT.into(),
                    },
                    None,
                )
                .map_err(|e| format!("ads.show: {e:?}"))?;
            }
            Ok(())
        })
        .expect("system");
    builder
}

fn rewarded_bindings() -> Bindings {
    let unit = Some(REWARD_UNIT.to_owned());
    let units = PlatformUnits {
        dev: unit.clone(),
        lab: unit.clone(),
        panel: unit.clone(),
        internal: unit.clone(),
        store: unit,
    };
    let mut bindings = Bindings::default();
    bindings.placements.insert(
        PLACEMENT.into(),
        PlacementBinding {
            ios: units.clone(),
            android: units,
        },
    );
    bindings
}

thread_local! {
    /// The injected monotonic clock of the retry throttle.
    static NOW: Cell<Option<Instant>> = const { Cell::new(None) };
}
fn test_now() -> Instant {
    NOW.with(Cell::get).expect("the test clock is set")
}
fn advance(ms: u64) {
    NOW.with(|now| now.set(Some(test_now() + Duration::from_millis(ms))));
}

/// MobileCore's calls around one world, in core.rs's order: H3's `pump` in every frame and every
/// `engine_host_poll`, then `before_step`, the step and `after_step` (or `step_failed`).
struct Run {
    services: Services,
    engine: Engine,
    cb: Callbacks,
    ms: u64,
    mock: MockHandle,
    dir: PathBuf,
}

impl Run {
    /// A first launch on `dir` with a mock provider: no slots, a fresh world, the session
    /// admitted in ACTIVE, and the journal settled on disk.
    fn launch(dir: &Path) -> Run {
        let (provider, mock) = MockProvider::new(MockPolicy::default()).expect("mock");
        let mut services =
            Services::with_provider(dir, &info(), rewarded_bindings(), Box::new(provider))
                .expect("services");
        services.restorable_slots(&[]).expect("restorable_slots");
        let engine = rewarded_builder().build(scene(), 1).expect("engine");
        let mut cb = callbacks(Some(sample(1_790_000_000_000, 5_000, "b1")));
        services.attach(engine.world(), &mut cb).expect("attach");
        assert!(services.attached, "{:?}", services.error);
        services.lifecycle(Effective::Active);
        let mut run = Run {
            services,
            engine,
            cb,
            ms: 0,
            mock,
            dir: dir.to_owned(),
        };
        // The mock's clock runs only while launching, so it answers the consent update; then it
        // stops, and a show's own scripted callbacks never fire: each test delivers them.
        for tick in 1..=8 {
            run.mock.set_clock(tick, 1_790_000_000_000 + tick * 16);
            run.frame(&[]).expect("frame");
        }
        assert!(api::session_ready(run.engine.world()), "session admitted");
        assert!(run.journal_path().is_file());
        run
    }
    fn journal_path(&self) -> PathBuf {
        self.dir.join("saves").join(JOURNAL_FILE)
    }
    /// H3 (or `engine_host_poll`): the driver's `pump`.
    fn pump(&mut self) {
        self.ms += 16;
        self.services
            .pump(self.engine.world(), self.ms, &mut self.cb)
            .expect("pump");
    }
    /// One step as core.rs runs it; returns the platform messages it carried.
    fn step(&mut self, actions: &[&str]) -> std::result::Result<Vec<String>, String> {
        let mut input = InputState {
            actions: actions.iter().map(|a| ((*a).to_owned(), 1.)).collect(),
            messages: Vec::new(),
        };
        self.services
            .before_step(self.engine.world(), &mut input, self.ms)
            .expect("before_step");
        let carried = input
            .messages
            .iter()
            .map(|m| serde_json::to_string(m).expect("json"))
            .collect();
        match self.engine.step(input) {
            Ok(()) => {
                self.services
                    .after_step(self.engine.world(), self.ms, &mut self.cb)
                    .expect("after_step");
                Ok(carried)
            }
            Err(error) => {
                self.services.step_failed();
                Err(error)
            }
        }
    }
    /// One frame: H3's `pump`, then the step.
    fn frame(&mut self, actions: &[&str]) -> std::result::Result<Vec<String>, String> {
        self.pump();
        self.step(actions)
    }
    /// The game asks for a show and the driver dispatches it to the mock: the show's id and unit.
    fn show(&mut self) -> (u64, String) {
        self.frame(&["ask"]).expect("ask");
        let show = self
            .mock
            .dispatches()
            .into_iter()
            .rev()
            .find(|r| r.kind == "ads.show")
            .expect("ads.show dispatched");
        let unit = show.params["unit_id"].as_str().expect("unit").to_owned();
        (show.id, unit)
    }
    /// The SDK's callbacks for one rewarded show, delivered at the provider's next poll.
    fn queue_reward(&self, (id, unit): &(u64, String)) {
        let id = *id;
        self.mock
            .queue(ProviderEvent::AdsPresented(port::ShowId { id }));
        self.mock
            .queue(ProviderEvent::AdsReward(port::AdsRewardEvent {
                id,
                unit_id: unit.clone(),
            }));
        self.mock
            .queue(ProviderEvent::AdsDismissed(port::ShowId { id }));
    }
    /// A progress save of the running world (session admitted, before any reward) and the
    /// commit basis of its bytes.
    fn save(&self) -> (ProgressSave, CommitBasis) {
        let save = self.engine.capture_progress("ei790").expect("capture");
        let basis = self.services.basis_of_progress(&save).expect("basis");
        assert_eq!(
            basis
                .instance_marks
                .get(&self.services.host.instance())
                .copied(),
            Some(0),
            "the saved world carries mark 0 for this instance"
        );
        (save, basis)
    }
    fn writes(&self) -> u64 {
        self.services.report()["journal_writes"]
            .as_u64()
            .expect("journal_writes")
    }
    /// The process dies the moment the call under test returned: the journal bytes on disk
    /// then, and no further call (no `write_journal`, no `committed`, no save).
    fn kill(self) -> Vec<u8> {
        let path = self.journal_path();
        let bytes = std::fs::read(&path).expect("journal on disk");
        drop(self);
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "drop writes nothing");
        bytes
    }
}

/// The seq of the one reward the journal bytes hold.
fn reward_seq(bytes: &[u8]) -> u64 {
    let journal = Journal::load(bytes).expect("journal decodes");
    let rewards: Vec<u64> = journal
        .entries
        .iter()
        .filter(|e| e.is_reward())
        .filter_map(|e| e.seq)
        .collect();
    assert_eq!(rewards.len(), 1, "the disk holds the reward: {rewards:?}");
    rewards[0]
}

/// The next process: a fresh handle on the same directory reports the saved slot, attaches the
/// world restored from it and steps until quiet. The reward is granted exactly once.
fn relaunch_grants_once(dir: &Path, (save, basis): (ProgressSave, CommitBasis), seq: u64) {
    let mut services = Services::new(dir, &info()).expect("services");
    let instance = services.host.instance();
    services
        .restorable_slots(&[(0, basis)])
        .expect("restorable_slots");
    let builder = rewarded_builder();
    let prepared = builder.prepare_progress(&save).expect("prepare progress");
    let mut engine = builder
        .build_with_resources(scene(), u64::from(save.seed), prepared.resource_seeds)
        .expect("restore from progress");
    let mut cb = callbacks(Some(sample(
        1_790_000_000_000 + MIN,
        5_000 + MIN as u64,
        "b1",
    )));
    services.attach(engine.world(), &mut cb).expect("attach");
    assert!(services.attached, "{:?}", services.error);
    services.lifecycle(Effective::Active);
    let mut ms = 0;
    for _ in 0..16 {
        services.pump(engine.world(), ms, &mut cb).expect("pump");
        step(&mut services, &mut engine, &mut cb, &mut ms);
    }
    let state = engine
        .world()
        .resource::<PlatformState>()
        .expect("platform state");
    let granted = state
        .inbox
        .items
        .iter()
        .filter(|entry| {
            matches!(&entry.item, InboxItem::Grant(Grant::AdReward { placement, .. }) if placement == PLACEMENT)
        })
        .count();
    assert_eq!(granted, 1, "granted exactly once (inbox)");
    let mark = state.ledger.hwm.get(&instance.to_string()).map(|m| m.seq);
    assert_eq!(mark, Some(seq), "granted exactly once (ledger)");
    let floors: Vec<&str> = state
        .receipts
        .ring
        .iter()
        .filter(|r| r.code == ReceiptCode::FloorRaised)
        .map(|r| r.detail.as_str())
        .collect();
    let prefix = format!("{instance} seq ");
    assert!(
        floors.iter().all(|detail| detail
            .strip_prefix(&prefix)
            .and_then(|n| n.parse::<u64>().ok())
            .is_none_or(|floor| floor < seq)),
        "no floor at or above the reward: {floors:?}"
    );
}

/// A reward the provider delivers to H3's `pump` in `state` is on disk when that `pump` returns,
/// and the next launch grants it once.
fn kill_after_reward_in_pump(state: Effective) {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Run::launch(dir.path());
    let show = run.show();
    let saved = run.save();
    if state != Effective::Active {
        run.services.lifecycle(state);
    }
    run.queue_reward(&show);
    run.pump();
    let seq = reward_seq(&run.kill());
    relaunch_grants_once(dir.path(), saved, seq);
}

#[test]
fn ei790_kill_after_reward_active() {
    kill_after_reward_in_pump(Effective::Active);
}

#[test]
fn ei790_kill_after_reward_inactive() {
    kill_after_reward_in_pump(Effective::Inactive);
}

#[test]
fn ei790_kill_after_reward_obscured() {
    kill_after_reward_in_pump(Effective::Obscured);
}

#[test]
fn ei790_kill_after_reward_background() {
    kill_after_reward_in_pump(Effective::Background);
}

#[test]
fn ei790_kill_after_reward_mid_step() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Run::launch(dir.path());
    let show = run.show();
    let saved = run.save();
    // The reward arrives after H3's `pump`: `before_step` polls it.
    run.pump();
    run.queue_reward(&show);
    let carried = run.step(&[]).expect("step");
    assert!(!carried.iter().any(|m| m.contains("ads.reward")));
    let seq = reward_seq(&run.kill());
    relaunch_grants_once(dir.path(), saved, seq);
}

#[test]
fn ei790_kill_after_reward_in_failed_step() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Run::launch(dir.path());
    let show = run.show();
    let saved = run.save();
    run.pump();
    run.queue_reward(&show);
    let failed = run.step(&["boom"]).expect_err("the step fails");
    assert!(failed.contains("boom"), "{failed}");
    let seq = reward_seq(&run.kill());
    relaunch_grants_once(dir.path(), saved, seq);
}

#[test]
fn ei790_active_reward_injectable_in_the_same_frame() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Run::launch(dir.path());
    let show = run.show();
    run.queue_reward(&show);
    // H3's `pump` journals and writes the reward; the same frame's `before_step` carries it.
    let carried = run.frame(&[]).expect("frame");
    assert!(
        carried.iter().any(|m| m.contains("ads.reward")),
        "carried in the frame that journaled it: {carried:?}"
    );
}

#[test]
fn ei790_clean_frames_never_touch_disk() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Run::launch(dir.path());
    let show = run.show();
    for _ in 0..4 {
        run.frame(&[]).expect("frame");
    }
    // Clean: no write and no seed on the frame or poll paths.
    std::fs::remove_file(run.journal_path()).unwrap();
    let writes = run.writes();
    for _ in 0..10_000 {
        run.frame(&[]).expect("frame");
    }
    for _ in 0..1_000 {
        run.pump();
    }
    assert_eq!(run.writes(), writes, "clean frames and polls write nothing");
    assert!(!run.journal_path().exists(), "the journal is not recreated");

    // Dirty: one show's presented, reward and dismissed in one `pump` cost exactly one write.
    run.queue_reward(&show);
    let started = Instant::now();
    run.pump();
    eprintln!(
        "ei790: journal write took {:?} (one pump that journals a reward)",
        started.elapsed()
    );
    assert_eq!(run.writes(), writes + 1);
    reward_seq(&std::fs::read(run.journal_path()).unwrap());
}

#[test]
fn ei790_failed_write_retry_is_throttled() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Run::launch(dir.path());
    NOW.with(|now| now.set(Some(Instant::now())));
    run.services.now = test_now;
    let show = run.show();
    let version = run.services.journal_version.expect("written");
    // A regular file where `saves/` was: every journal write fails.
    let saves = dir.path().join("saves");
    let parked = dir.path().join("saves.parked");
    std::fs::rename(&saves, &parked).unwrap();
    std::fs::write(&saves, b"not a directory").unwrap();
    run.services.write_journal();
    assert_eq!(run.services.journal_failures, 1);
    // A fresh image is attempted at once, inside the throttle window of that failure.
    run.queue_reward(&show);
    run.pump();
    assert_eq!(
        run.services.journal_failures, 2,
        "the fresh image is attempted"
    );
    // 600 calls 16 ms apart (10 s) retry it at most once per 1,000 ms.
    for _ in 0..600 {
        advance(16);
        run.pump();
    }
    let attempts = run.services.journal_failures;
    assert!((9..=11).contains(&attempts), "{attempts} attempts in 10 s");
    // Writable again: the next attempt succeeds.
    std::fs::remove_file(&saves).unwrap();
    std::fs::rename(&parked, &saves).unwrap();
    advance(1_000);
    run.pump();
    assert_eq!(run.services.journal_failures, attempts);
    assert!(run.services.unwritten.is_none());
    assert!(run.services.journal_version.expect("written") > version);
    reward_seq(&std::fs::read(run.journal_path()).unwrap());
}

// ------------------------------------------------- MH-09a: the service bridge (B1-B10, L2, E1)

use super::port_provider::{PortProvider, lock};
use engine_platform::state::{RequestId, RequestState};
use engine_platform::wire::{
    Effect as WireEffect, HapticPattern, Outcome, RequestKind, Service, UnsupportedReason,
};
use engine_platform_host::port::{Desired, EffectBody, RefreshWhat};
use std::cell::RefCell;

thread_local! {
    /// Every `service_request` the fake shell received: (service, message).
    static SENT: RefCell<Vec<(String, Value)>> = const { RefCell::new(Vec::new()) };
    /// `read_clock` calls of the counting clock.
    static READS: Cell<u32> = const { Cell::new(0) };
}
unsafe extern "C" fn record(_: *mut c_void, service: *const c_char, json: *const u8, len: usize) {
    // SAFETY: the callback's contract: a C string and `len` readable bytes.
    let (service, bytes) = unsafe {
        (
            std::ffi::CStr::from_ptr(service)
                .to_string_lossy()
                .into_owned(),
            std::slice::from_raw_parts(json, len),
        )
    };
    let message = serde_json::from_slice(bytes).expect("outbound JSON");
    SENT.with(|sent| sent.borrow_mut().push((service, message)));
}
unsafe extern "C" fn counting(user: *mut c_void, out: *mut EhClockSample) -> bool {
    READS.with(|reads| reads.set(reads.get() + 1));
    // SAFETY: forwarded.
    unsafe { fake(user, out) }
}
/// The callbacks of a shell whose modules record every `service_request`.
fn shell() -> Callbacks {
    SENT.with(|sent| sent.borrow_mut().clear());
    READS.with(|reads| reads.set(0));
    CLOCK.with(|c| c.set(Some(sample(1_790_000_000_000, 5_000, "b1"))));
    Callbacks::new(EhCallbacks {
        user: std::ptr::null_mut(),
        log: None,
        fault: None,
        host_state: None,
        set_frame_rate: None,
        service_request: Some(record),
        read_clock: Some(counting),
        wake: None,
    })
}
fn sent() -> Vec<(String, Value)> {
    SENT.with(|sent| sent.borrow().clone())
}
fn take_sent() -> Vec<(String, Value)> {
    SENT.with(|sent| std::mem::take(&mut *sent.borrow_mut()))
}
fn modules(services: &[&str]) -> String {
    json!({"modules": [{"id": "fixture", "version": "1", "services": services}]}).to_string()
}
/// `player/platform.json` of a `lab` build: the placement's bindings plus channel and profile.
fn lab_platform_json() -> Vec<u8> {
    let mut value = serde_json::to_value(rewarded_bindings()).expect("bindings");
    value["channel"] = json!("lab");
    value["profile"] = json!("release");
    serde_json::to_vec(&value).expect("json")
}
fn bridge_info(served: &[&str]) -> HostInfo {
    HostInfo {
        modules_json: modules(served),
        platform_json: Some(lab_platform_json()),
        ..info()
    }
}
/// A port event as the shell's router posts it.
fn port_event(kind: &str, data: Value) -> Vec<u8> {
    serde_json::to_vec(&json!({"port": 1, "type": "event", "kind": kind, "data": data}))
        .expect("json")
}
/// The MH-07b game plus a `flush` action that requests `persistence.flush`.
fn bridge_builder() -> EngineBuilder {
    let mut builder = rewarded_builder();
    builder
        .register_action("flush", "MH-09a fixture action", 0., 1.)
        .expect("action");
    builder
        .add_system(SystemDescriptor::new("mh09a.flush"), |world, tick| {
            if tick.input.action("flush") > 0. {
                api::request(
                    world,
                    PlatformRequest::PersistenceFlush {
                        reason: "test".into(),
                    },
                    None,
                )
                .map_err(|e| format!("persistence.flush: {e:?}"))?;
            }
            Ok(())
        })
        .expect("system");
    builder
}

/// MobileCore's calls around one world with the `PortProvider` and a recording shell.
struct Bridged {
    services: Services,
    engine: Engine,
    cb: Callbacks,
    ms: u64,
    dir: PathBuf,
}
impl Bridged {
    /// A first launch on `dir` serving `served`: the session admitted in ACTIVE.
    fn launch(dir: &Path, served: &[&str]) -> Bridged {
        let mut services = Services::new(dir, &bridge_info(served)).expect("services");
        services.restorable_slots(&[]).expect("restorable_slots");
        let engine = bridge_builder().build(scene(), 1).expect("engine");
        let mut cb = shell();
        services.attach(engine.world(), &mut cb).expect("attach");
        assert!(services.attached, "{:?}", services.error);
        services.lifecycle(Effective::Active);
        let mut run = Bridged {
            services,
            engine,
            cb,
            ms: 0,
            dir: dir.to_owned(),
        };
        for _ in 0..8 {
            run.frame(&[]).expect("frame");
        }
        assert!(api::session_ready(run.engine.world()), "session admitted");
        run
    }
    fn pump(&mut self) {
        self.ms += 16;
        self.services
            .pump(self.engine.world(), self.ms, &mut self.cb)
            .expect("pump");
    }
    fn step(&mut self, actions: &[&str]) -> std::result::Result<Vec<String>, String> {
        let mut input = InputState {
            actions: actions.iter().map(|a| ((*a).to_owned(), 1.)).collect(),
            messages: Vec::new(),
        };
        self.services
            .before_step(self.engine.world(), &mut input, self.ms)
            .expect("before_step");
        let carried = input
            .messages
            .iter()
            .map(|m| serde_json::to_string(m).expect("json"))
            .collect();
        self.engine.step(input)?;
        self.services
            .after_step(self.engine.world(), self.ms, &mut self.cb)
            .expect("after_step");
        Ok(carried)
    }
    fn frame(&mut self, actions: &[&str]) -> std::result::Result<Vec<String>, String> {
        self.pump();
        self.step(actions)
    }
    fn post(&mut self, kind: &str, data: Value) -> u32 {
        self.services
            .enqueue(&port_event(kind, data))
            .expect("enqueue")
    }
    /// The game asks for a show; the `ads` module receives it: the request id and unit.
    fn show(&mut self) -> (u64, String) {
        self.frame(&["ask"]).expect("ask");
        let (_, request) = sent()
            .into_iter()
            .rev()
            .find(|(service, m)| service == "ads" && m["kind"] == "ads.show")
            .expect("ads.show reached the ads module");
        let unit = request["params"]["unit_id"].as_str().expect("unit");
        (request["id"].as_u64().expect("id"), unit.to_owned())
    }
    /// The module's whole show: presented, reward, dismissed (the driver closes it, J7).
    fn rewarded(&mut self, (id, unit): &(u64, String)) {
        self.post("ads.presented", json!({"id": id}));
        self.post("ads.reward", json!({"id": id, "unit_id": unit}));
        self.post("ads.dismissed", json!({"id": id}));
    }
    fn journal(&self) -> Journal {
        let bytes = std::fs::read(self.dir.join("saves").join(JOURNAL_FILE)).expect("journal");
        Journal::load(&bytes).expect("journal decodes")
    }
    fn rewards_on_disk(&self) -> usize {
        self.journal()
            .entries
            .iter()
            .filter(|e| e.is_reward())
            .count()
    }
    fn state(&self) -> &PlatformState {
        self.engine
            .world()
            .resource::<PlatformState>()
            .expect("state")
    }
    /// The outcome of the game's latest request of `kind`, once resolved.
    fn outcome(&self, kind: RequestKind) -> Option<Outcome> {
        self.state()
            .requests
            .records
            .values()
            .rev()
            .find(|r| r.kind() == kind)
            .and_then(|r| match &r.state {
                RequestState::Done { outcome } => Some(outcome.clone()),
                RequestState::Pending => None,
            })
    }
    fn granted(&self) -> usize {
        self.state()
            .inbox
            .items
            .iter()
            .filter(|e| matches!(&e.item, InboxItem::Grant(Grant::AdReward { .. })))
            .count()
    }
}

/// A provider result that resolves an `ads.show` at once (`closed` is the driver's own, J7).
static NO_FILL: std::sync::LazyLock<Value> =
    std::sync::LazyLock::new(|| json!({"status": "failed", "reason": "no_fill"}));

/// B3, the closed table of version 1 by wire name.
const B3_REQUESTS: &[(&str, Option<Service>)] = &[
    ("ads.show", Some(Service::Ads)),
    ("purchases.buy", Some(Service::Purchases)),
    ("purchases.restore", Some(Service::Purchases)),
    ("purchases.refresh_catalog", Some(Service::Purchases)),
    ("consent.gather", Some(Service::Consent)),
    ("consent.privacy_options", Some(Service::Consent)),
    ("tracking.authorize", Some(Service::Tracking)),
    ("notifications.authorize", Some(Service::Notifications)),
    ("remote_config.fetch", Some(Service::RemoteConfig)),
    ("review.request", Some(Service::Review)),
    ("share.image", Some(Service::Share)),
    ("persistence.flush", None),
    ("system.open_store_page", Some(Service::StorePage)),
    ("cloud.upload", Some(Service::Cloud)),
    ("cloud.download", Some(Service::Cloud)),
    ("cloud.adopt", Some(Service::Cloud)),
];

#[test]
fn routing_table_covers_every_kind() {
    // Requests: every wire kind exactly once.
    assert_eq!(B3_REQUESTS.len(), RequestKind::ALL.len());
    for kind in RequestKind::ALL {
        let row = B3_REQUESTS
            .iter()
            .find(|(name, _)| *name == kind.name())
            .unwrap_or_else(|| panic!("{} has no B3 row", kind.name()));
        assert_eq!(route::request(*kind), row.1, "{}", kind.name());
    }
    // Effects, including the forwarded `ads.paid`.
    let paid = port::AdsPaidEffect {
        format: AdFormat::Rewarded,
        placement: PLACEMENT.into(),
        unit_id: REWARD_UNIT.into(),
        value_micros: 1,
        currency: "USD".into(),
        precision: engine_platform::wire::Precision::Estimated,
    };
    for (effect, service) in [
        (
            EffectBody::World(WireEffect::HapticsPlay {
                pattern: HapticPattern::Selection,
            }),
            Service::Haptics,
        ),
        (
            EffectBody::World(WireEffect::AnalyticsEvent {
                name: "level_up".into(),
                params: BTreeMap::new(),
            }),
            Service::Analytics,
        ),
        (
            EffectBody::World(WireEffect::SystemOpenUrl { url: "help".into() }),
            Service::OpenUrl,
        ),
        (
            EffectBody::World(WireEffect::PlatformReceipt {
                kind: "ads.show".into(),
                code: ReceiptCode::LateReward,
            }),
            Service::Analytics,
        ),
        (EffectBody::ads_paid(paid), Service::Analytics),
    ] {
        assert_eq!(route::effect(&effect), service, "{effect:?}");
    }
    // Refreshes and finish.
    for (what, service) in [
        (RefreshWhat::Catalog, Service::Purchases),
        (RefreshWhat::Entitlements, Service::Purchases),
        (RefreshWhat::Unfinished, Service::Purchases),
        (RefreshWhat::ConsentInfo, Service::Consent),
        (RefreshWhat::RemoteConfig, Service::RemoteConfig),
    ] {
        assert_eq!(route::refresh(what), service, "{what:?}");
    }
    assert_eq!(route::FINISH, Service::Purchases);
    // Every `Desired` field goes to exactly one service, with the same revision.
    let plan = serde_json::from_value(json!({"key": "daily", "fire": {"at": {"utc_ms": 5}},
        "window_min": 0, "channel": "reminders", "title": "t", "body": "b"}))
    .expect("plan entry");
    let full = Desired {
        revision: 9,
        notifications: Some(vec![plan]),
        user_properties: Some(BTreeMap::from([("tier".to_owned(), "gold".to_owned())])),
        ads_preload: Some(vec![AdFormat::Rewarded]),
        ads_request_configuration: Some(Bindings::default().ads_policy.policy()),
        consent_mode: Some(engine_platform_host::consent::ConsentMode::DENIED),
        crash_collection: Some(port::CrashCollection {
            enabled: true,
            delete_unsent: false,
        }),
    };
    let fields: BTreeMap<Service, Vec<String>> = route::reconcile(&full)
        .into_iter()
        .map(|(service, part)| {
            let value = serde_json::to_value(&part).expect("json");
            assert_eq!(value["revision"], 9);
            let keys = value
                .as_object()
                .expect("object")
                .keys()
                .filter(|k| *k != "revision")
                .cloned()
                .collect();
            (service, keys)
        })
        .collect();
    let expected: BTreeMap<Service, Vec<String>> = [
        (
            Service::Ads,
            vec!["ads_preload", "ads_request_configuration"],
        ),
        (Service::Analytics, vec!["consent_mode", "user_properties"]),
        (Service::Crash, vec!["crash_collection"]),
        (Service::Notifications, vec!["notifications"]),
    ]
    .into_iter()
    .map(|(s, keys)| (s, keys.into_iter().map(str::to_owned).collect()))
    .collect();
    assert_eq!(fields, expected);
    let count: usize = expected.values().map(Vec::len).sum();
    assert_eq!(count, 6, "every Desired field but the revision is routed");
}

#[test]
fn begin_session_and_reconcile_split_per_service() {
    let dir = tempfile::tempdir().unwrap();
    let run = Bridged::launch(dir.path(), &["ads", "analytics"]);
    let begins: Vec<(String, Value)> = sent()
        .into_iter()
        .filter(|(_, m)| m["type"] == "begin_session")
        .collect();
    assert_eq!(begins.len(), 2, "{begins:?}");
    for (service, message) in &begins {
        let keys: Vec<&String> = message["services"]
            .as_object()
            .expect("services")
            .keys()
            .collect();
        assert_eq!(keys, vec![service], "{service}: only its own entry");
    }
    let services: BTreeSet<&str> = begins.iter().map(|(s, _)| s.as_str()).collect();
    assert_eq!(services, BTreeSet::from(["ads", "analytics"]));

    // A reconcile with an ads and an analytics field: one message each, same revision.
    let mut provider = PortProvider(run.services.bridge.clone());
    lock(&run.services.bridge).outbox.clear();
    provider.reconcile(&Desired {
        revision: 4,
        notifications: None,
        user_properties: Some(BTreeMap::from([("tier".to_owned(), "gold".to_owned())])),
        ads_preload: Some(vec![AdFormat::Rewarded]),
        ads_request_configuration: None,
        consent_mode: None,
        crash_collection: None,
    });
    let out: Vec<(Service, Value)> = lock(&run.services.bridge)
        .outbox
        .iter()
        .map(|(s, b)| (*s, serde_json::from_slice(b).expect("json")))
        .collect();
    assert_eq!(out.len(), 2, "{out:?}");
    assert_eq!(out[0].0, Service::Ads);
    assert_eq!(out[0].1["ads_preload"], json!(["rewarded"]));
    assert!(out[0].1.get("user_properties").is_none());
    assert_eq!(out[1].0, Service::Analytics);
    assert_eq!(out[1].1["user_properties"], json!({"tier": "gold"}));
    assert!(out[1].1.get("ads_preload").is_none());
    assert!(
        out.iter()
            .all(|(_, m)| m["revision"] == 4 && m["type"] == "reconcile")
    );
}

#[test]
fn unserved_service_reports_unsupported_platform() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Bridged::launch(dir.path(), &["analytics", "cloud"]);
    run.frame(&["ask"]).expect("ask");
    for _ in 0..3 {
        run.frame(&[]).expect("frame");
    }
    assert_eq!(
        run.outcome(RequestKind::AdsShow),
        Some(Outcome::unsupported(UnsupportedReason::Platform))
    );
    assert!(
        sent()
            .iter()
            .all(|(service, _)| service != "ads" && service != "cloud"),
        "{:?}",
        sent()
    );
    for service in [Service::Ads, Service::Cloud] {
        let capability = api::capabilities(run.engine.world(), service);
        assert!(!capability.available, "{service:?}");
        assert_eq!(capability.reason, Some(UnsupportedReason::Platform));
    }
    // A module claiming `cloud` and `ads` changes nothing in the next session (START_NEW).
    run.post(
        "capabilities",
        json!({"services": {"cloud": {"available": true}, "ads": {"available": true}}}),
    );
    run.pump();
    let fresh = bridge_builder().build(scene(), 1).expect("engine");
    run.engine = fresh;
    run.services
        .attach(run.engine.world(), &mut run.cb)
        .expect("attach");
    for _ in 0..4 {
        run.frame(&[]).expect("frame");
    }
    for service in [Service::Ads, Service::Cloud] {
        let capability = api::capabilities(run.engine.world(), service);
        assert!(
            !capability.available,
            "{service:?} after the module's report"
        );
        assert_eq!(capability.reason, Some(UnsupportedReason::Platform));
    }
    assert!(api::capabilities(run.engine.world(), Service::Analytics).available);
}

/// EI-822: reports from different modules merge; the last one does not erase the first.
#[test]
fn module_capability_reports_merge() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Bridged::launch(dir.path(), &["ads", "analytics"]);
    run.post(
        "capabilities",
        json!({"services": {"ads": {"available": false, "reason": "platform"}}}),
    );
    run.post(
        "capabilities",
        json!({"services": {"analytics": {"available": true}}}),
    );
    run.pump();
    run.engine = bridge_builder().build(scene(), 1).expect("engine");
    run.services
        .attach(run.engine.world(), &mut run.cb)
        .expect("attach");
    for _ in 0..4 {
        run.frame(&[]).expect("frame");
    }
    let ads = api::capabilities(run.engine.world(), Service::Ads);
    assert!(!ads.available, "the ads report survives the analytics one");
    assert_eq!(ads.reason, Some(UnsupportedReason::Platform));
    assert!(api::capabilities(run.engine.world(), Service::Analytics).available);
}

#[test]
fn inbound_queue_bounds_return_busy() {
    let dir = tempfile::tempdir().unwrap();
    let mut services = Services::new(dir.path(), &bridge_info(&["ads"])).expect("services");
    let result = |id: u64| port_event("result", json!({"id": id, "outcome": NO_FILL.clone()}));
    for id in 1..=256 {
        assert_eq!(
            services.enqueue(&result(id)).unwrap(),
            EH_OK,
            "message {id}"
        );
    }
    assert_eq!(services.enqueue(&result(257)).unwrap(), EH_BUSY);
    // The driver receives them in enqueue order.
    let mut provider = PortProvider(services.bridge.clone());
    let mut sink = Vec::new();
    provider.poll(&mut sink);
    let ids: Vec<u64> = sink
        .iter()
        .map(|e| match e {
            ProviderEvent::Result(r) => r.id,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(ids, (1..=256).collect::<Vec<_>>());
    assert_eq!(
        services.enqueue(&result(258)).unwrap(),
        EH_OK,
        "accepts again"
    );
    // Bytes: 64 messages of 64 KiB fill 4 MiB exactly; one more byte is refused.
    let mut cb = shell();
    let engine = engine(false);
    services.pump(engine.world(), 0, &mut cb).expect("pump");
    let head = br#"{"pad":""#;
    let pad = "x".repeat(64 * 1024 - head.len() - 2);
    let big = format!(r#"{{"pad":"{pad}"}}"#).into_bytes();
    assert_eq!(big.len(), 64 * 1024);
    for n in 0..64 {
        assert_eq!(services.enqueue(&big).unwrap(), EH_OK, "big {n}");
    }
    assert_eq!(services.enqueue(b"1").unwrap(), EH_BUSY);
    services.pump(engine.world(), 16, &mut cb).expect("pump");
    assert_eq!(
        services.enqueue(b"1").unwrap(),
        EH_OK,
        "an unattached pump empties it"
    );
    assert_eq!(services.report()["inbound"]["busy"], 2);
    assert_eq!(services.report()["inbound"]["discarded"], 65);
}

#[test]
fn no_delivery_unless_active() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Bridged::launch(dir.path(), &["ads"]);
    for (n, state) in [
        Effective::Inactive,
        Effective::Obscured,
        Effective::Background,
    ]
    .into_iter()
    .enumerate()
    {
        let show = run.show();
        run.services.lifecycle(state);
        run.rewarded(&show);
        // H3 in that state: no step runs there (core.rs runs H7 only in ACTIVE).
        run.pump();
        assert_eq!(
            run.rewards_on_disk(),
            n + 1,
            "{state:?}: journaled by its pump"
        );
        assert_eq!(run.granted(), n, "{state:?}: nothing reached the world");
        run.services.lifecycle(Effective::Active);
        let first = run.step(&[]).expect("step");
        let carried = first.iter().filter(|m| m.contains("ads.reward")).count();
        assert_eq!(carried, 1, "{state:?}: the first ACTIVE step carries it");
        for _ in 0..3 {
            let later = run.frame(&[]).expect("frame");
            assert!(!later.iter().any(|m| m.contains("ads.reward")), "{state:?}");
        }
        assert_eq!(run.granted(), n + 1, "{state:?}: granted once");
    }
}

#[test]
fn overflow_carries_to_next_step() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Bridged::launch(dir.path(), &["ads"]);
    let mut shows = Vec::new();
    for _ in 0..20 {
        let show = run.show();
        run.post("result", json!({"id": show.0, "outcome": NO_FILL.clone()}));
        run.frame(&[]).expect("frame");
        shows.push(show);
    }
    // Twenty grants arrive in one poll: 8 per step (D9), in order, none lost.
    for (id, unit) in &shows {
        run.post("ads.reward", json!({"id": id, "unit_id": unit}));
    }
    run.pump();
    assert_eq!(run.rewards_on_disk(), 20);
    let mut per_step = Vec::new();
    let mut seqs = Vec::new();
    for _ in 0..4 {
        let carried = run.step(&[]).expect("step");
        assert!(carried.len() <= 8, "{carried:?}");
        let rewards: Vec<&String> = carried
            .iter()
            .filter(|m| m.contains("ads.reward"))
            .collect();
        per_step.push(rewards.len());
        for message in rewards {
            let value: Value = serde_json::from_str(message).expect("json");
            seqs.push(find_seq(&value).expect("a reward carries its seq"));
        }
    }
    assert_eq!(per_step, [8, 8, 4, 0]);
    assert!(seqs.windows(2).all(|w| w[0] < w[1]), "in order: {seqs:?}");
    assert_eq!(run.granted(), 20);
}
fn find_seq(value: &Value) -> Option<u64> {
    match value {
        Value::Object(map) => map
            .get("seq")
            .and_then(Value::as_u64)
            .or_else(|| map.values().find_map(find_seq)),
        Value::Array(items) => items.iter().find_map(find_seq),
        Value::String(text) => serde_json::from_str::<Value>(text)
            .ok()
            .filter(|v| v.is_object())
            .and_then(|v| find_seq(&v)),
        _ => None,
    }
}

#[test]
fn restore_baseline_from_journal() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Bridged::launch(dir.path(), &["ads", "remote_config"]);
    run.post(
        "remote_config.values",
        json!({"source": "network", "fetched_utc_ms": 9, "values": {"engine_min_build": 5}}),
    );
    run.pump();
    let show = run.show();
    let saved = {
        let save = run.engine.capture_progress("mh09a").expect("capture");
        let basis = run.services.basis_of_progress(&save).expect("basis");
        (save, basis)
    };
    run.rewarded(&show);
    run.pump();
    let instance = run.services.host.instance();
    let live_ops = run.services.host.live_ops().clone();
    assert_eq!(live_ops.min_build, Some(5));
    let seq = reward_seq(&std::fs::read(run.dir.join("saves").join(JOURNAL_FILE)).unwrap());
    drop(run);
    // The next handle restores live-ops (J12) and the instance whose marks the cursor uses (J9).
    let next = Services::new(dir.path(), &bridge_info(&["ads"])).expect("services");
    assert_eq!(next.host.instance(), instance);
    assert_eq!(next.host.live_ops(), &live_ops);
    drop(next);
    relaunch_grants_once(dir.path(), saved, seq);
}

#[test]
fn stale_generation_grants_journaled_before_reattach() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Bridged::launch(dir.path(), &["ads"]);
    let show = run.show();
    run.rewarded(&show);
    // RECOVERY polls before START_NEW's attach: the grant is on disk first.
    run.pump();
    assert_eq!(run.rewards_on_disk(), 1);
    run.engine = bridge_builder().build(scene(), 1).expect("engine");
    run.services
        .attach(run.engine.world(), &mut run.cb)
        .expect("attach");
    run.services.lifecycle(Effective::Active);
    let mut carried = Vec::new();
    for _ in 0..4 {
        carried.extend(run.frame(&[]).expect("frame"));
    }
    let session = carried
        .iter()
        .position(|m| m.contains("host.session"))
        .expect("the new world's session");
    assert!(
        carried[..session].iter().all(|m| !m.contains("ads.")),
        "nothing reaches the new world before its session: {carried:?}"
    );
    assert_eq!(run.rewards_on_disk(), 1, "journaled once");
}

#[test]
fn duplicate_reward_is_journaled_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Bridged::launch(dir.path(), &["ads"]);
    let (id, unit) = run.show();
    run.post("ads.presented", json!({"id": id}));
    run.post("ads.reward", json!({"id": id, "unit_id": unit}));
    run.post("ads.reward", json!({"id": id, "unit_id": unit}));
    run.post("ads.dismissed", json!({"id": id}));
    run.pump();
    assert_eq!(run.rewards_on_disk(), 1);
    for _ in 0..4 {
        run.frame(&[]).expect("frame");
    }
    assert_eq!(run.granted(), 1);
}

#[test]
fn reservation_never_exceeded() {
    use engine_core::InputMessage;
    // The lane of one step at its limits: the capture reset, a maximal native UI frame (the 23
    // messages and 40 KiB `take_input_capped` admits beside a host channel) and a full platform
    // batch (8 messages, inside 16 KiB) validate and step together.
    let dir = tempfile::tempdir().unwrap();
    let mut run = Bridged::launch(dir.path(), &["ads"]);
    let mut lane = vec![engine_core::input_contexts::capture_reset_message()];
    let pad = "u".repeat(40 * 1024 / 23 - 24);
    lane.extend((0..23).map(|n| InputMessage {
        channel: "fixture.ui@1".into(),
        entity: OWNER.into(),
        payload: json!({"pad": pad, "n": n}),
    }));
    let ui_bytes: usize = lane[1..]
        .iter()
        .map(|m| serde_json::to_vec(&m.payload).unwrap().len())
        .sum();
    assert!(ui_bytes <= 40 * 1024 && ui_bytes > 39 * 1024, "{ui_bytes}");
    let mut shows = Vec::new();
    for _ in 0..8 {
        let show = run.show();
        run.post("result", json!({"id": show.0, "outcome": NO_FILL.clone()}));
        run.frame(&[]).expect("frame");
        shows.push(show);
    }
    for (id, unit) in &shows {
        run.post("ads.reward", json!({"id": id, "unit_id": unit}));
    }
    run.pump();
    let mut input = InputState {
        actions: BTreeMap::new(),
        messages: lane,
    };
    run.services
        .before_step(run.engine.world(), &mut input, run.ms)
        .expect("before_step");
    assert_eq!(
        input.messages.len(),
        1 + 23 + 8,
        "the full platform batch rides along"
    );
    let platform_bytes: usize = input.messages[24..]
        .iter()
        .map(|m| serde_json::to_vec(&m.payload).unwrap().len())
        .sum();
    assert!(platform_bytes <= 16 * 1024, "{platform_bytes}");
    input.validate().expect("the lane validates");
    run.engine.step(input).expect("the step admits it");
    assert_eq!(run.granted(), 8);
}

#[test]
fn clock_sample_every_60s_of_active_stepping() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Bridged::launch(dir.path(), &["ads"]);
    let reads = || READS.with(Cell::get);
    let at = |run: &mut Bridged, ms: u64| {
        run.ms = ms;
        run.step(&[]).expect("step");
    };
    // A sample (`clock_changed`) restarts the count at the next step.
    run.services.clock_sample(run.cb.read_clock());
    let before = reads();
    at(&mut run, 1_000_000);
    at(&mut run, 1_059_999);
    assert_eq!(reads(), before, "59,999 ms of stepping reads no clock");
    at(&mut run, 1_060_000);
    assert_eq!(reads(), before + 1, "60,000 ms reads one");
    at(&mut run, 1_100_000);
    // BACKGROUND time between two steps never counts; the ACTIVE entry restarts the count.
    run.services.lifecycle(Effective::Background);
    run.services.lifecycle(Effective::Active);
    let before = reads();
    at(&mut run, 9_000_000);
    at(&mut run, 9_059_999);
    assert_eq!(reads(), before, "time away does not count");
    at(&mut run, 9_060_000);
    assert_eq!(reads(), before + 1);
}

#[test]
fn environment_fact_on_change_only() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Bridged::launch(dir.path(), &["ads"]);
    let env = |thermal: u32, flags: u32, scale: u32| EhEnvironment {
        thermal,
        flags,
        text_scale_percent: scale,
        reserved: 0,
    };
    let facts = |run: &mut Bridged, e: EhEnvironment| {
        run.services.environment(&e);
        run.frame(&[])
            .expect("frame")
            .iter()
            .filter(|m| m.contains("host.environment"))
            .count()
    };
    assert_eq!(facts(&mut run, env(0, 0, 100)), 1, "the first call sends");
    assert_eq!(facts(&mut run, env(0, 0, 100)), 0, "a repeat sends none");
    assert_eq!(
        facts(&mut run, env(2, 0, 100)),
        0,
        "thermal is never a fact"
    );
    assert_eq!(facts(&mut run, env(2, EH_ENV_LOW_POWER, 100)), 1);
    assert_eq!(
        facts(
            &mut run,
            env(2, EH_ENV_LOW_POWER | EH_ENV_REDUCE_MOTION, 100)
        ),
        1
    );
    assert_eq!(
        facts(
            &mut run,
            env(2, EH_ENV_LOW_POWER | EH_ENV_REDUCE_MOTION, 130)
        ),
        1
    );
}

#[test]
fn overlay_follows_l2() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Bridged::launch(dir.path(), &["ads"]);
    for closer in [
        "ads.dismissed",
        "ads.surface_cleared",
        "ads.show_failed",
        "result",
    ] {
        let (id, _) = run.show();
        assert!(!run.services.overlay_open(), "dispatched is not open");
        run.post("ads.presented", json!({"id": id}));
        run.pump();
        assert!(run.services.overlay_open(), "presented opens");
        let data = match closer {
            "ads.show_failed" => json!({"id": id, "code": "internal"}),
            "result" => json!({"id": id, "outcome": NO_FILL.clone()}),
            _ => json!({"id": id}),
        };
        run.post(closer, data);
        run.pump();
        assert!(!run.services.overlay_open(), "{closer} closes");
        run.post("result", json!({"id": id, "outcome": NO_FILL.clone()}));
        run.frame(&[]).expect("frame");
    }
    // INACTIVE while a show is dispatched and unresolved opens it; BACKGROUND too.
    for state in [Effective::Inactive, Effective::Background] {
        let (id, _) = run.show();
        run.services.lifecycle(state);
        assert!(
            run.services.overlay_open(),
            "{state:?} with a pending show opens"
        );
        run.post("result", json!({"id": id, "outcome": NO_FILL.clone()}));
        run.pump();
        assert!(!run.services.overlay_open());
        run.services.lifecycle(Effective::Active);
        run.frame(&[]).expect("frame");
    }
    // `ads.presented` for an id never dispatched opens nothing.
    run.post("ads.presented", json!({"id": 9_999}));
    run.pump();
    assert!(!run.services.overlay_open());
    // Every attach clears it.
    let (id, _) = run.show();
    run.post("ads.presented", json!({"id": id}));
    run.pump();
    assert!(run.services.overlay_open());
    run.services
        .attach(run.engine.world(), &mut run.cb)
        .expect("attach");
    assert!(!run.services.overlay_open(), "attach clears");
    // No show dispatched: INACTIVE is just INACTIVE.
    run.services.lifecycle(Effective::Inactive);
    assert!(!run.services.overlay_open());
}

/// EI-821: the driver's 120 s watchdog resolves a show without a provider event; a later
/// INACTIVE must not treat it as unresolved.
#[test]
fn overlay_ignores_a_show_the_watchdog_timed_out() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Bridged::launch(dir.path(), &["ads"]);
    let (id, _) = run.show();
    run.frame(&[]).expect("frame");
    run.ms += 121_000;
    for _ in 0..3 {
        run.frame(&[]).expect("frame");
    }
    assert!(
        matches!(
            api::request_state(run.engine.world(), RequestId(id)).map(|r| &r.state),
            Some(RequestState::Done { .. })
        ),
        "the watchdog resolved the show"
    );
    run.services.lifecycle(Effective::Inactive);
    assert!(
        !run.services.overlay_open(),
        "INACTIVE with no unresolved show"
    );
    run.services.lifecycle(Effective::Active);
    assert!(!run.services.overlay_open());
}

#[test]
fn outbox_leaves_at_suspend() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Bridged::launch(dir.path(), &["ads", "analytics"]);
    for _ in 0..4 {
        run.frame(&[]).expect("frame");
    }
    take_sent();
    run.services.lifecycle(Effective::Inactive);
    run.services
        .suspend(run.engine.world(), &mut run.cb)
        .expect("suspend");
    let reconciles: Vec<(String, Value)> = take_sent()
        .into_iter()
        .filter(|(_, m)| m["type"] == "reconcile")
        .collect();
    assert!(
        reconciles.iter().any(|(s, _)| s == "ads")
            && reconciles.iter().any(|(s, _)| s == "analytics"),
        "the forced full reconcile left before suspend returned: {reconciles:?}"
    );
}

#[test]
fn persistence_flush_is_served_by_saves() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Bridged::launch(dir.path(), &["ads", "analytics"]);
    let unrouted = run.services.report()["outbound"]["unrouted"].clone();
    take_sent();
    run.frame(&["flush"]).expect("flush");
    assert!(
        take_sent()
            .iter()
            .all(|(_, m)| m["kind"] != "persistence.flush"),
        "never routed to a module"
    );
    assert_eq!(run.services.report()["outbound"]["unrouted"], unrouted);
    let id = run
        .services
        .take_flush_request()
        .expect("the saves take it");
    assert_eq!(run.services.take_flush_request(), None, "once");
    let tick = run.engine.tick();
    run.services.flush_settled(id, Ok(tick));
    for _ in 0..2 {
        run.frame(&[]).expect("frame");
    }
    assert_eq!(
        run.outcome(RequestKind::PersistenceFlush),
        Some(Outcome::Committed {
            tick: Some(tick),
            remote_revision: None
        })
    );
    run.frame(&["flush"]).expect("flush");
    let id = run.services.take_flush_request().expect("second flush");
    run.services.flush_settled(id, Err(()));
    for _ in 0..2 {
        run.frame(&[]).expect("frame");
    }
    assert_eq!(
        run.outcome(RequestKind::PersistenceFlush),
        Some(Outcome::Failed {
            reason: engine_platform::wire::FailReason::Io
        })
    );
    assert_eq!(
        run.services.report()["flush"],
        json!({"requested": 2, "committed": 1, "failed": 1})
    );
}

#[test]
fn packaged_bindings_select_channel_and_test_mode() {
    // `lab`: test mode on, the placement resolves Google's test unit.
    let dir = tempfile::tempdir().unwrap();
    let mut services = Services::new(dir.path(), &bridge_info(&["ads"])).expect("services");
    let engine = bridge_builder().build(scene(), 1).expect("engine");
    let mut cb = shell();
    services.attach(engine.world(), &mut cb).expect("attach");
    let mut run = Bridged {
        services,
        engine,
        cb,
        ms: 0,
        dir: dir.path().to_owned(),
    };
    run.services.lifecycle(Effective::Active);
    let first = run.frame(&[]).expect("frame");
    let session = first
        .iter()
        .find(|m| m.contains("host.session"))
        .expect("session");
    assert!(
        session.contains(r#"\"test_mode\":true"#) || session.contains(r#""test_mode":true"#),
        "{session}"
    );
    for _ in 0..6 {
        run.frame(&[]).expect("frame");
    }
    run.show();
    let report = run.services.report();
    assert_eq!(report["channel"], "lab");
    assert_eq!(report["profile"], "release");
    let request = &report["requests"][0];
    assert_eq!(request["kind"], "ads.show");
    assert_eq!(request["unit_id"], REWARD_UNIT);
    assert_eq!(request["test_unit"], true);

    // No packaged file: MH-09a1's defaults.
    let dir = tempfile::tempdir().unwrap();
    let services = Services::new(dir.path(), &info()).expect("services");
    assert_eq!(services.report()["channel"], "internal");
    assert_eq!(
        services.report()["profile"],
        if cfg!(debug_assertions) {
            "dev"
        } else {
            "release"
        }
    );
    // A malformed file fails prepare (content admission is fail-closed).
    for bad in [
        &b"{\"channel\":\"lab\",\"bogus\":1}"[..],
        b"[]",
        b"{\"channel\":\"nope\"}",
        b"\xff",
    ] {
        let error = Services::new(
            dir.path(),
            &HostInfo {
                platform_json: Some(bad.to_vec()),
                ..info()
            },
        )
        .err()
        .expect("malformed");
        assert!(error.starts_with("invalid player/platform.json"), "{error}");
    }
}

#[test]
fn entropy_override_is_dev_only() {
    let hex = "00112233445566778899aabbccddeeff";
    let fixed = entropy_override(true, Some(hex)).expect("valid");
    assert_eq!(fixed.map(|b| b[15]), Some(0xff));
    assert_eq!(entropy_override(false, Some(hex)).expect("ignored"), None);
    assert_eq!(entropy_override(true, None).expect("unset"), None);
    assert!(entropy_override(true, Some("00112233")).is_err());
    assert!(entropy_override(true, Some(&"g".repeat(32))).is_err());
    let session = |entropy: Option<[u8; 16]>| {
        let dir = tempfile::tempdir().unwrap();
        let mut services = Services::new(
            dir.path(),
            &HostInfo {
                entropy,
                ..bridge_info(&["ads"])
            },
        )
        .expect("services");
        let engine = engine(true);
        let mut cb = shell();
        services.attach(engine.world(), &mut cb).expect("attach");
        let (_, begin) = sent()
            .into_iter()
            .find(|(_, m)| m["type"] == "begin_session")
            .expect("begin_session");
        (begin["session"].clone(), services.host.instance())
    };
    assert_eq!(
        session(fixed),
        session(fixed),
        "the same session id in two handles"
    );
    let dev_off = entropy_override(false, Some(hex)).unwrap();
    assert_ne!(
        session(dev_off),
        session(dev_off),
        "release builds stay random"
    );
}
