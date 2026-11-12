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
