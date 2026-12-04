//! The slice against the real driver and a small platform game: the sheet's encoding per
//! regime, the consent gate on analytics effects and the lane reservation.
use super::*;
use engine_core::{Engine, EngineBuilder, SystemDescriptor};
use engine_model::{EntityDef, Scene};
use engine_platform::api;
use engine_platform::manifest::{
    AnalyticsEvent, AnalyticsParam, ConsentPolicy, ParamType, PlatformManifest,
};
use engine_platform::wire::{Effect, PlatformRequest, Regime};
use engine_platform_host::consent::us_opt_outs;
use std::collections::BTreeMap;

const SCENE: &str = "cb000000-0000-4000-8000-0000000000ff";
const OWNER: &str = "cb000000-0000-4000-8000-000000000001";
const ENTROPY: &str = "07070707070707070707070707070707";
const ENDPOINT: &str = "https://stats.example.com/ingest";

fn bindings(regime: &str) -> String {
    json!({
        "profile": "dev",
        "channel": "lab",
        "analytics": {"provider": "first_party", "consent_mode": "basic", "endpoint": ENDPOINT},
        "consent": {"sheet_regime": regime, "sheet_text": "We count anonymous sessions."},
    })
    .to_string()
}

fn host_json(consent: Option<Answer>) -> String {
    json!({
        "app_version": "1.2.3",
        "build": 7,
        "os": "unknown",
        "locale": "en-US",
        "device_class": "browser",
        "entropy": ENTROPY,
        "consent": consent.map(|answer| json!({"answer": answer})),
    })
    .to_string()
}

fn engine(gather_on_launch: bool) -> Engine {
    let mut builder = EngineBuilder::new();
    for action in ["emit", "gather", "options"] {
        builder
            .register_action(action, "Platform fixture action", 0., 1.)
            .expect("action");
    }
    engine_platform::install(
        &mut builder,
        PlatformManifest {
            analytics: vec![AnalyticsEvent {
                name: "heartbeat".into(),
                params: vec![AnalyticsParam {
                    name: "n".into(),
                    ty: ParamType::Int,
                }],
            }],
            consent: ConsentPolicy { gather_on_launch },
            ..PlatformManifest::default()
        },
    )
    .expect("install");
    builder
        .add_system(SystemDescriptor::new("fixture.emit"), |world, tick| {
            if tick.input.action("emit") > 0. {
                let effect = Effect::AnalyticsEvent {
                    name: "heartbeat".into(),
                    params: BTreeMap::from([("n".into(), json!(tick.tick))]),
                };
                api::emit(world, effect).map_err(|e| format!("{e:?}"))?;
            }
            if tick.input.action("gather") > 0. {
                let _ = api::request(world, PlatformRequest::ConsentGather {}, None);
            }
            if tick.input.action("options") > 0. {
                let _ = api::request(world, PlatformRequest::ConsentPrivacyOptions {}, None);
            }
            Ok(())
        })
        .expect("system");
    builder
        .build(
            Scene {
                schema_version: 1,
                id: SCENE.into(),
                label: "Slice fixture".into(),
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

/// The engine, the slice around it and the messages JavaScript received.
struct Rig {
    engine: Engine,
    core: Core,
    ms: u64,
    out: Vec<Value>,
}

impl Rig {
    fn new(regime: &str, stored: Option<Answer>, gather_on_launch: bool) -> Rig {
        let mut rig = Rig {
            engine: engine(gather_on_launch),
            core: Core::new(&bindings(regime), &host_json(stored), None).expect("core"),
            ms: 1_000,
            out: Vec::new(),
        };
        rig.core
            .host_fact(r#"{"kind":"clock","utc_ms":1790000000000,"utc_offset_min":0,"monotonic_ms":5000,"boot":"00000000-0000-4000-8000-00000000b007","trust":"device"}"#)
            .expect("clock");
        rig.core
            .host_fact(r#"{"kind":"environment","reduce_motion":false,"text_scale_percent":100,"low_power":false}"#)
            .expect("environment");
        rig.core
            .attach(rig.engine.world(), r#"{"cold":true}"#)
            .expect("attach");
        rig
    }

    fn step(&mut self, actions: &[&str]) -> Vec<Value> {
        self.ms += 16;
        let lead = json!({"actions": actions.iter().map(|a| ((*a).to_owned(), 1.0)).collect::<BTreeMap<_, _>>()});
        let framed = self
            .core
            .before_step(self.engine.world(), &lead.to_string(), self.ms)
            .expect("before_step");
        let input: InputState = serde_json::from_str(&framed).expect("input");
        input.validate().expect("the lane stays valid");
        self.engine.step(input).expect("step");
        let out: Vec<Value> = serde_json::from_str(
            &self
                .core
                .after_step(self.engine.world(), self.ms)
                .expect("after_step"),
        )
        .expect("json");
        self.out.extend(out.clone());
        out
    }

    fn steps(&mut self, count: usize, actions: &[&str]) {
        for _ in 0..count {
            self.step(actions);
        }
    }

    fn effects(&self) -> Vec<&Value> {
        self.out.iter().filter(|m| m["type"] == "effect").collect()
    }
    fn sheets(&self) -> Vec<&Value> {
        self.out.iter().filter(|m| m["type"] == "sheet").collect()
    }
}

// --------------------------------------------------------------------- encoding

fn info_of(regime: &str, answer: Option<Answer>) -> ConsentInfo {
    let core = Core::new(&bindings(regime), &host_json(answer), None).expect("core");
    let stored = answer.map(|answer| StoredAnswer {
        answer,
        utc_ms: None,
    });
    core.config.info(stored, ConsentTrigger::Update)
}

fn analytics_of(regime: &str, answer: Option<Answer>) -> AllowDeny {
    let info = info_of(regime, answer);
    consent::derive(
        Some(&info),
        AttStatus::Unsupported,
        &AdsPolicy {
            max_ad_content_rating: engine_platform::wire::Rating::Ma,
            age_treatment: engine_platform::wire::AgeTreatment::Unspecified,
        },
        &ConsentInputs::default(),
    )
    .0
    .analytics
}

#[test]
fn the_sheet_encodes_each_regime_to_the_documented_values() {
    // gdpr: purposes 1, 8, 9 and 10 by default.
    let accept = info_of("gdpr", Some(Answer::Accept));
    assert_eq!(accept.status, ConsentState::Obtained);
    assert_eq!(accept.tcf.gdpr_applies, Some(1));
    assert_eq!(accept.tcf.purpose_consents.as_deref(), Some("1000000111"));
    assert_eq!(accept.gpp, Gpp::default());
    let decline = info_of("gdpr", Some(Answer::Decline));
    assert_eq!(decline.status, ConsentState::Obtained);
    assert_eq!(decline.tcf.purpose_consents.as_deref(), Some("0000000000"));
    let none = info_of("gdpr", None);
    assert_eq!(none.status, ConsentState::Required);
    assert_eq!(none.tcf.gdpr_applies, Some(1));
    assert_eq!(none.tcf.purpose_consents, None);

    // us_state: the usnat section, DBABL for the header.
    assert_eq!(gpp_header(), "DBABL");
    let accept = info_of("us_state", Some(Answer::Accept));
    assert_eq!(accept.gpp.sid.as_deref(), Some("7"));
    assert_eq!(accept.gpp.string.as_deref(), Some(USNAT_ACCEPT));
    assert_eq!(accept.tcf, Tcf::default());
    let decline = info_of("us_state", Some(Answer::Decline));
    assert_eq!(decline.gpp.string.as_deref(), Some(USNAT_DECLINE));
    let none = info_of("us_state", None);
    assert_eq!(none.status, ConsentState::Required);
    assert_eq!(none.gpp.sid.as_deref(), Some("7"));
    assert_eq!(none.gpp.string, None);

    // none: no sheet state at all.
    for answer in [None, Some(Answer::Accept), Some(Answer::Decline)] {
        let info = info_of("none", answer);
        assert_eq!(info.status, ConsentState::NotRequired);
        assert!(!info.privacy_options_required && !info.form_available);
        assert_eq!((info.tcf, info.gpp), (Tcf::default(), Gpp::default()));
    }
}

/// The documented strings, so the table in `docs/web-shipping.md` cannot drift.
const USNAT_ACCEPT: &str = "DBABL~BVVqAAAAAq";
const USNAT_DECLINE: &str = "DBABL~BVVVAAAAAq";

#[test]
fn the_us_strings_decode_to_their_opt_outs() {
    let accept = us_opt_outs(Some("7"), Some(&gpp_string(Answer::Accept))).expect("listed");
    assert_eq!(
        (accept.sale, accept.sharing, accept.targeted_advertising),
        (false, false, false)
    );
    let decline = us_opt_outs(Some("7"), Some(&gpp_string(Answer::Decline))).expect("listed");
    assert_eq!(
        (decline.sale, decline.sharing, decline.targeted_advertising),
        (true, true, true)
    );
    // A listed section without a string counts as every opt-out.
    let none = us_opt_outs(Some("7"), None).expect("listed");
    assert!(none.sale && none.sharing && none.targeted_advertising);
}

#[test]
fn only_a_gdpr_accept_allows_analytics() {
    use AllowDeny::{Allowed, Denied};
    assert_eq!(analytics_of("gdpr", None), Denied);
    assert_eq!(analytics_of("gdpr", Some(Answer::Decline)), Denied);
    assert_eq!(analytics_of("gdpr", Some(Answer::Accept)), Allowed);
    for regime in ["us_state", "none"] {
        for answer in [None, Some(Answer::Accept), Some(Answer::Decline)] {
            assert_eq!(analytics_of(regime, answer), Allowed, "{regime} {answer:?}");
        }
    }
    let status = |regime: &str, answer| {
        let info = info_of(regime, answer);
        consent::derive(
            Some(&info),
            AttStatus::Unsupported,
            &AdsPolicy {
                max_ad_content_rating: engine_platform::wire::Rating::Ma,
                age_treatment: engine_platform::wire::AgeTreatment::Unspecified,
            },
            &ConsentInputs::default(),
        )
        .0
    };
    assert_eq!(status("gdpr", Some(Answer::Accept)).regime, Regime::Gdpr);
    assert_eq!(status("us_state", None).regime, Regime::UsState);
    assert_eq!(status("none", None).regime, Regime::None);
}

#[test]
fn a_longer_purpose_list_widens_the_string() {
    assert_eq!(purpose_consents(Answer::Accept, &[1, 11]), "10000000001");
    assert_eq!(purpose_consents(Answer::Decline, &[1, 11]), "00000000000");
}

#[test]
fn profile_and_channel_default_to_the_strictest() {
    let web = parse_bindings(&json!({"analytics": {"provider": "first_party"}}).to_string())
        .expect("bindings");
    assert_eq!(
        (web.profile, web.channel),
        (Profile::Release, Channel::Store)
    );
    let web = parse_bindings(&bindings("gdpr")).expect("bindings");
    assert_eq!((web.profile, web.channel), (Profile::Dev, Channel::Lab));
    assert!(parse_bindings(&json!({"channel": "beta"}).to_string()).is_err());
}

// ---------------------------------------------------------------------- the gate

#[test]
fn nothing_is_forwarded_while_consent_is_denied() {
    let mut rig = Rig::new("gdpr", None, false);
    rig.steps(40, &["emit"]);
    assert!(
        rig.effects().is_empty(),
        "no answer: nothing leaves the driver"
    );
    // A decline records an answer and leaves analytics denied.
    rig.steps(1, &["gather"]);
    assert_eq!(rig.sheets().len(), 1);
    assert_eq!(rig.sheets()[0]["mode"], "gather");
    rig.core.sheet_answer("decline").expect("answer");
    rig.steps(40, &["emit"]);
    assert!(rig.effects().is_empty(), "a decline forwards nothing");
    assert!(!rig.core.analytics_allowed());
}

#[test]
fn an_accept_opens_the_gate_and_a_later_decline_closes_it() {
    let mut rig = Rig::new("gdpr", None, false);
    rig.steps(2, &["gather"]);
    rig.core.sheet_answer("accept").expect("answer");
    assert_eq!(
        rig.core.take_consent_write().as_deref(),
        Some(r#"{"answer":"accept","utc_ms":1790000000000}"#)
    );
    assert_eq!(rig.core.take_consent_write(), None, "once per change");
    rig.steps(5, &[]);
    let before = rig.effects().len();
    rig.steps(10, &["emit"]);
    let forwarded = rig.effects().len() - before;
    assert_eq!(forwarded, 10);
    let first = rig.effects()[before];
    assert_eq!(first["type"], "effect");
    assert_eq!(first["effect"]["effect"], "analytics.event");
    assert_eq!(first["effect"]["name"], "heartbeat");
    assert!(first["session"].is_string());
    // Serials are the world's: strictly increasing.
    let serials: Vec<u64> = rig
        .effects()
        .iter()
        .map(|m| m["serial"].as_u64().expect("serial"))
        .collect();
    assert!(serials.windows(2).all(|pair| pair[0] < pair[1]));

    // The privacy options sheet shows the stored answer; declining closes the gate.
    rig.steps(1, &["options"]);
    let sheet = rig.sheets().last().copied().expect("sheet").clone();
    assert_eq!(
        (sheet["mode"].as_str(), sheet["answer"].as_str()),
        (Some("privacy_options"), Some("accept"))
    );
    rig.core.sheet_answer("decline").expect("answer");
    rig.steps(5, &[]);
    let count = rig.effects().len();
    rig.steps(10, &["emit"]);
    assert_eq!(rig.effects().len(), count);
    assert!(!rig.core.analytics_allowed());
}

#[test]
fn the_launch_gather_shows_the_sheet_and_the_answer_ends_it() {
    let mut rig = Rig::new("gdpr", None, true);
    rig.steps(3, &[]);
    let sheets = rig.sheets();
    assert_eq!(sheets.len(), 1, "one launch sheet: {:?}", rig.out);
    assert_eq!(sheets[0]["regime"], "gdpr");
    assert_eq!(sheets[0]["text"], "We count anonymous sessions.");
    assert!(sheets[0]["answer"].is_null());
    rig.core.sheet_answer("accept").expect("answer");
    rig.steps(5, &["emit"]);
    assert!(!rig.effects().is_empty());
    assert_eq!(rig.sheets().len(), 1, "the gather does not repeat");
    assert!(
        rig.core.sheet_answer("accept").is_err(),
        "nothing is waiting"
    );
}

#[test]
fn a_stored_answer_is_reported_at_attach_without_a_sheet() {
    let mut rig = Rig::new("gdpr", Some(Answer::Accept), true);
    rig.steps(3, &["emit"]);
    assert!(rig.sheets().is_empty(), "an answered launch shows no sheet");
    assert!(
        !rig.effects().is_empty(),
        "the stored accept opens the gate"
    );
    let mut declined = Rig::new("gdpr", Some(Answer::Decline), true);
    declined.steps(3, &["emit"]);
    assert!(declined.sheets().is_empty());
    assert!(declined.effects().is_empty());
}

#[test]
fn the_first_attach_with_no_answer_reports_required() {
    let mut rig = Rig::new("us_state", None, false);
    rig.steps(3, &["emit"]);
    // An opt-out regime allows analytics before any answer (the mapping).
    assert!(!rig.effects().is_empty());
    assert!(rig.sheets().is_empty(), "no launch gather: no sheet");
    let mut none = Rig::new("none", None, true);
    none.steps(3, &["emit"]);
    assert!(none.sheets().is_empty(), "nothing to ask under `none`");
    assert!(!none.effects().is_empty());
}

#[test]
fn privacy_options_are_unavailable_when_no_regime_asks() {
    let mut rig = Rig::new("none", None, false);
    rig.steps(3, &["options"]);
    assert!(rig.sheets().is_empty());
}

// ---------------------------------------------------------------- the reservation

#[test]
fn before_step_never_exceeds_the_reservation() {
    let mut rig = Rig::new("gdpr", Some(Answer::Accept), false);
    // Queue far more facts than one step can carry.
    for n in 0..40 {
        rig.core
            .host_fact(&format!(
                r#"{{"kind":"clock","utc_ms":{},"utc_offset_min":0,"monotonic_ms":{},"boot":"00000000-0000-4000-8000-00000000b007","trust":"device"}}"#,
                1_790_000_000_000u64 + n * 60_000,
                5_000 + n * 60_000
            ))
            .expect("clock");
    }
    let mut carried = 0;
    for _ in 0..30 {
        // A lead that already holds a kernel message and the worst UI frame's worth of
        // messages after it is the host's job; here the lead holds a kernel message only.
        let lead = json!({
            "actions": {},
            "messages": [{"channel": "engine.input_capture_reset@1", "entity": "00000000-0000-0000-0000-000000000000", "payload": {}}],
        });
        rig.ms += 16;
        let framed = rig
            .core
            .before_step(rig.engine.world(), &lead.to_string(), rig.ms)
            .expect("before_step");
        let input: InputState = serde_json::from_str(&framed).expect("input");
        input.validate().expect("valid");
        let added = &input.messages[1..];
        assert!(added.len() <= 8, "{} platform messages", added.len());
        let bytes: usize = added
            .iter()
            .map(|m| serde_json::to_vec(&m.payload).expect("payload").len())
            .sum();
        assert!(bytes <= 16 * 1024);
        assert_eq!(
            input.messages[0].channel, "engine.input_capture_reset@1",
            "the kernel message stays first"
        );
        carried += added.len();
        rig.engine.step(input).expect("step");
        rig.core
            .after_step(rig.engine.world(), rig.ms)
            .expect("after_step");
    }
    assert!(carried >= 40, "the queue drained across steps: {carried}");
}

// ----------------------------------------------------------------------- PS-8

#[test]
fn persistence_flush_dispatches_and_resolves_committed_and_failed() {
    let mut builder = EngineBuilder::new();
    for action in ["flush_ok", "flush_busy", "flush_io"] {
        builder
            .register_action(action, "Flush fixture action", 0., 1.)
            .expect("action");
    }
    engine_platform::install(
        &mut builder,
        PlatformManifest {
            consent: ConsentPolicy {
                gather_on_launch: false,
            },
            ..PlatformManifest::default()
        },
    )
    .expect("install");
    builder
        .add_system(SystemDescriptor::new("fixture.flush"), |world, tick| {
            let reason = if tick.input.action("flush_ok") > 0. {
                Some("autosave")
            } else if tick.input.action("flush_busy") > 0. {
                Some("busy_case")
            } else if tick.input.action("flush_io") > 0. {
                Some("io_case")
            } else {
                None
            };
            if let Some(reason) = reason {
                let _ = api::request(
                    world,
                    PlatformRequest::PersistenceFlush {
                        reason: reason.into(),
                    },
                    None,
                );
            }
            Ok(())
        })
        .expect("system");
    let mut engine = builder
        .build(
            Scene {
                schema_version: 1,
                id: SCENE.into(),
                label: "Flush fixture".into(),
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
        .expect("engine");
    let mut core = Core::new(&bindings("none"), &host_json(None), None).expect("core");
    core.host_fact(r#"{"kind":"clock","utc_ms":1790000000000,"utc_offset_min":0,"monotonic_ms":5000,"boot":"00000000-0000-4000-8000-00000000b007","trust":"device"}"#)
        .expect("clock");
    core.attach(engine.world(), r#"{"cold":true}"#)
        .expect("attach");
    let mut ms = 1_000u64;
    let step = |engine: &mut Engine, core: &mut Core, ms: &mut u64, action: Option<&str>| {
        *ms += 16;
        let actions = action
            .map(|a| json!({ a: 1.0 }))
            .unwrap_or_else(|| json!({}));
        let lead = json!({ "actions": actions }).to_string();
        let framed = core
            .before_step(engine.world(), &lead, *ms)
            .expect("before");
        let input: InputState = serde_json::from_str(&framed).expect("input");
        engine.step(input).expect("step");
        let out: Vec<Value> =
            serde_json::from_str(&core.after_step(engine.world(), *ms).expect("after"))
                .expect("json");
        out
    };

    // Committed flush.
    step(&mut engine, &mut core, &mut ms, None);
    let out = step(&mut engine, &mut core, &mut ms, Some("flush_ok"));
    let flush = out
        .iter()
        .find(|m| m["type"] == "persistence_flush")
        .expect("flush message");
    let id = flush["id"].as_u64().expect("id");
    assert_eq!(flush["reason"], "autosave");
    let committed_tick = engine.tick();
    core.persistence_flush_result(id, Some(committed_tick), None)
        .expect("result");
    step(&mut engine, &mut core, &mut ms, None);
    let state_of = |engine: &Engine, id: u64| {
        api::request_state(engine.world(), engine_platform::state::RequestId(id))
            .map(|r| r.state.clone())
    };
    assert_eq!(
        state_of(&engine, id),
        Some(engine_platform::state::RequestState::Done {
            outcome: Outcome::Committed {
                tick: Some(committed_tick),
                remote_revision: None,
            },
        })
    );

    // Busy failure.
    let out = step(&mut engine, &mut core, &mut ms, Some("flush_busy"));
    let id_busy = out
        .iter()
        .find(|m| m["type"] == "persistence_flush")
        .expect("busy flush")["id"]
        .as_u64()
        .expect("id");
    core.persistence_flush_result(id_busy, None, Some("busy"))
        .expect("busy result");
    step(&mut engine, &mut core, &mut ms, None);
    assert_eq!(
        state_of(&engine, id_busy),
        Some(engine_platform::state::RequestState::Done {
            outcome: Outcome::Failed {
                reason: FailReason::Busy,
            },
        })
    );

    // IO failure and stale-session result ignored cleanly.
    let out = step(&mut engine, &mut core, &mut ms, Some("flush_io"));
    let id_io = out
        .iter()
        .find(|m| m["type"] == "persistence_flush")
        .expect("io flush")["id"]
        .as_u64()
        .expect("id");
    core.persistence_flush_result(id_io, None, Some("io"))
        .expect("io result");
    step(&mut engine, &mut core, &mut ms, None);
    assert_eq!(
        state_of(&engine, id_io),
        Some(engine_platform::state::RequestState::Done {
            outcome: Outcome::Failed {
                reason: FailReason::Io,
            },
        })
    );
    // A late settlement for an already-settled or previous-session id does not error.
    core.persistence_flush_result(id_io, Some(99), None)
        .expect("stale ignored");
}

#[test]
fn ei438_restorable_slots_committed_and_slot_retired_decode_v2_progress() {
    let mut builder = EngineBuilder::new();
    builder
        .register_progress(
            engine_core::progress::ProgressContract::new::<Value>(
                "games.ps8.fixture",
                1,
                json!({"type": "object"}),
                |data| {
                    if data.is_object() {
                        Ok(())
                    } else {
                        Err("object required".into())
                    }
                },
                |_world| Ok(json!({"score": 1})),
                |_data| Ok(engine_core::progress::ProgressResources::default()),
            )
            .expect("contract"),
        )
        .expect("progress");
    engine_platform::install(&mut builder, PlatformManifest::default()).expect("install");
    let engine = builder
        .build(
            Scene {
                schema_version: 1,
                id: SCENE.into(),
                label: "Commit barrier fixture".into(),
                entities: BTreeMap::new(),
            },
            1,
        )
        .expect("engine");
    let save = engine.capture_progress("Autosave").expect("v2 progress");
    let save_json = serde_json::to_string(&save).expect("json");
    assert_eq!(save.version, 2);

    let mut core = Core::new(&bindings("none"), &host_json(None), None).expect("core");
    core.attach(engine.world(), r#"{"cold":true}"#)
        .expect("attach");
    // Corrupt/unreadable entries are skipped while valid v2 envelopes report their durable views.
    let payload = json!([
        {"slot": 0, "json": save_json},
        {"slot": 1, "json": "not valid json"},
    ])
    .to_string();
    core.restorable_slots(&payload).expect("restorable_slots");
    core.committed(&json!([{"slot": 0, "json": save_json}]).to_string())
        .expect("committed");
    core.slot_retired(0);

    // Bounds & duplicate rejection stay enforced by the driver.
    assert!(
        core.restorable_slots(
            &json!([
                {"slot": 0, "json": save_json},
                {"slot": 0, "json": save_json},
            ])
            .to_string()
        )
        .is_err(),
        "duplicate slot id rejected"
    );
    assert!(
        core.restorable_slots(
            &json!([
                {"slot": 0, "json": save_json},
                {"slot": 1, "json": save_json},
                {"slot": 2, "json": save_json},
                {"slot": 3, "json": save_json},
                {"slot": 4, "json": save_json},
            ])
            .to_string()
        )
        .is_err(),
        "more than MAX_SLOTS rejected"
    );
}

#[test]
fn neutral_step_due_delivers_platform_facts_while_paused_without_advancing_tick() {
    let mut builder = EngineBuilder::new();
    builder
        .enable_player_controls("pause")
        .expect("player controls");
    engine_platform::install(
        &mut builder,
        PlatformManifest {
            consent: ConsentPolicy {
                gather_on_launch: true,
            },
            ..PlatformManifest::default()
        },
    )
    .expect("install");
    let mut engine = builder
        .build(
            Scene {
                schema_version: 1,
                id: SCENE.into(),
                label: "Paused neutral step".into(),
                entities: BTreeMap::new(),
            },
            1,
        )
        .expect("engine");
    engine.set_player_paused(true).expect("pause");
    let mut core = Core::new(&bindings("gdpr"), &host_json(None), None).expect("core");
    core.host_fact(r#"{"kind":"clock","utc_ms":1790000000000,"utc_offset_min":0,"monotonic_ms":5000,"boot":"00000000-0000-4000-8000-00000000b007","trust":"device"}"#)
        .expect("clock");
    core.attach(engine.world(), r#"{"cold":true}"#)
        .expect("attach");
    assert!(
        core.neutral_step_due(1_016),
        "launch facts request a neutral step"
    );

    // Step neutrally while paused until the launch consent sheet is dispatched.
    let mut ms = 1_016u64;
    let mut saw_sheet = false;
    for _ in 0..4 {
        if !core.neutral_step_due(ms) {
            break;
        }
        let framed = core
            .before_step(engine.world(), r#"{"actions":{},"messages":[]}"#, ms)
            .expect("before");
        let input: InputState = serde_json::from_str(&framed).expect("input");
        engine.step(input).expect("paused step");
        let out: Vec<Value> =
            serde_json::from_str(&core.after_step(engine.world(), ms).expect("after"))
                .expect("json");
        if out.iter().any(|m| m["type"] == "sheet") {
            saw_sheet = true;
        }
        ms += 16;
    }
    assert!(saw_sheet, "launch sheet dispatched while paused");
    assert_eq!(
        engine.tick(),
        0,
        "neutral paused steps never advance gameplay tick"
    );

    // Answering the sheet while still paused triggers another neutral step to admit consent.
    core.sheet_answer("accept").expect("accept");
    let _ = core.pump(engine.world(), ms).expect("pump");
    assert!(
        core.neutral_step_due(ms),
        "consent answer while paused makes neutral_step_due true"
    );
    let framed = core
        .before_step(engine.world(), r#"{"actions":{},"messages":[]}"#, ms)
        .expect("before");
    let input: InputState = serde_json::from_str(&framed).expect("input");
    engine.step(input).expect("paused step");
    let _ = core.after_step(engine.world(), ms).expect("after");
    assert_eq!(engine.tick(), 0, "gameplay tick remains frozen");
    assert!(core.analytics_allowed());
}
