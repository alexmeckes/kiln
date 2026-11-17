//! PS-5: the scenario `platform` section. An in-process application installs
//! `engine_platform` with one rewarded placement, one consumable product, two analytics
//! events and a `ProgressContract` over a coin counter; every tick the game takes the
//! inbox and credits coins. `watch_ad` (on its rising edge) shows the rewarded ad, `buy`
//! buys the consumable, `boom` fails the step.
//!
//! The Wasm half of I1 is the `engine verify` step on `examples/platform-fixture/`
//! (`tests/platform-session.scenario.json`): consent, clock, lifecycle and analytics traffic
//! on a resolved tape. Grant parity in Wasm (rewarded and purchase) is not proven here or
//! there; it moves to PS-9's conformance fixture.
use engine_cli::{project::Project, scenario::ScenarioRequest};
use engine_core::progress::{ProgressContract, ProgressResources};
use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor};
use engine_platform::PLATFORM_CHANNEL;
use engine_platform::api;
use engine_platform::manifest::{
    AnalyticsEvent, AnalyticsParam, ConsentPolicy, ParamType, Placement, PlatformManifest, Product,
    ProductKind,
};
use engine_platform::state::{Grant, InboxItem, RequestId};
use engine_platform::wire::{AdFormat, PlatformRequest};
use engine_platform_host::LaunchInfo;
use engine_platform_host::bindings::{Bindings, Channel};
use engine_platform_host::mock::{MockHost, MockPolicy, drive};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const COINS: &str = "fixture.coins@1";
const STATE: &str = "fixture.game@1";
const COINS_PATH: &str = "/resources/fixture.coins@1/coins";
const AWAY_8H: u64 = 28_800_000;
const ENTITY: &str = "cb000000-0000-4000-8000-000000000001";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Coins {
    coins: u64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Game {
    /// Requests asked and not yet resolved.
    asked: Vec<u64>,
    watching: bool,
    buying: bool,
    /// What the game took from the inbox, in order.
    log: Vec<String>,
}

fn validate_coins(value: &Coins) -> Result<(), String> {
    if value.coins <= 1_000_000_000 {
        Ok(())
    } else {
        Err("coins out of range".into())
    }
}

fn manifest() -> PlatformManifest {
    PlatformManifest {
        products: vec![Product {
            key: "coin_pack".into(),
            kind: ProductKind::Consumable,
            max_quantity: 10,
        }],
        placements: vec![Placement {
            key: "feast".into(),
            format: AdFormat::Rewarded,
        }],
        analytics: vec![
            AnalyticsEvent {
                name: "level_up".into(),
                params: vec![AnalyticsParam {
                    name: "level".into(),
                    ty: ParamType::Int,
                }],
            },
            AnalyticsEvent {
                name: "session_start".into(),
                params: vec![],
            },
        ],
        consent: ConsentPolicy {
            gather_on_launch: false,
        },
        ..PlatformManifest::default()
    }
}

fn game_system(world: &mut EngineWorld, input: &InputState) -> Result<(), String> {
    if input.action("boom") > 0. {
        return Err("boom".into());
    }
    let mut game = world.resource::<Game>().cloned().ok_or("game")?;
    let watch = input.action("watch_ad") > 0.;
    if watch && !game.watching {
        let request = PlatformRequest::AdsShow {
            format: AdFormat::Rewarded,
            placement: "feast".into(),
        };
        if let Ok(id) = api::request(world, request, None) {
            game.asked.push(id.0);
        }
    }
    game.watching = watch;
    let buy = input.action("buy") > 0.;
    if buy && !game.buying {
        let request = PlatformRequest::PurchasesBuy {
            product: "coin_pack".into(),
            quantity: 1,
        };
        if let Ok(id) = api::request(world, request, None) {
            game.asked.push(id.0);
        }
    }
    game.buying = buy;
    game.asked
        .retain(|id| api::take_result(world, RequestId(*id)).is_none());
    let mut coins = 0;
    for item in api::take_inbox(world) {
        match item {
            InboxItem::Grant(Grant::AdReward { placement, .. }) => {
                coins += 10;
                game.log.push(format!("reward:{placement}"));
            }
            InboxItem::Grant(Grant::Purchase {
                product,
                product_kind,
                quantity,
                ..
            }) => {
                if product_kind == ProductKind::Consumable {
                    coins += 100 * u64::from(quantity);
                }
                game.log.push(format!("purchase:{product}x{quantity}"));
            }
            _ => {}
        }
    }
    *world.resource_mut::<Game>().ok_or("game")? = game;
    if coins > 0 {
        world.resource_mut::<Coins>().ok_or("coins")?.coins += coins;
    }
    Ok(())
}

fn application() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    for action in ["watch_ad", "buy", "boom"] {
        builder.register_action(action, "Platform fixture action", 0., 1.)?;
    }
    builder.register_resource(STATE, Game::default(), |_| Ok(()))?;
    builder.register_resource(COINS, Coins::default(), validate_coins)?;
    builder.register_progress(ProgressContract::new::<Coins>(
        "games.platform-scenarios",
        1,
        json!({"type": "object", "version": 1}),
        validate_coins,
        |world| {
            world
                .resource::<Coins>()
                .cloned()
                .ok_or_else(|| "coins are not registered".into())
        },
        |value| {
            let mut resources = ProgressResources::new();
            resources.insert(COINS, value.clone())?;
            Ok(resources)
        },
    )?)?;
    engine_platform::install(&mut builder, manifest())?;
    builder.add_system(
        SystemDescriptor::new("fixture.platform_game"),
        |world, tick| game_system(world, &tick.input),
    )?;
    Ok(builder)
}

/// An application that never installs `engine_platform`.
fn plain_application() -> Result<EngineBuilder, String> {
    Ok(EngineBuilder::new())
}

fn with_application(factory: fn() -> Result<EngineBuilder, String>, test: fn(&Project)) {
    // Application installation is thread-local; leave other test registries alone.
    std::thread::spawn(move || {
        engine_runtime::install_application(factory).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        project.create_scene("main.scene.json", "empty").unwrap();
        test(&project);
    })
    .join()
    .unwrap();
}

fn run(project: &Project, request: Value) -> Result<Value, engine_cli::CliError> {
    project.scenario(serde_json::from_value::<ScenarioRequest>(request).unwrap())
}

fn passes(assertions: &[(&str, Value)]) -> Value {
    json!(
        assertions
            .iter()
            .map(|(path, value)| json!({"path":path,"op":"eq","value":value}))
            .collect::<Vec<_>>()
    )
}

/// A request that watches an ad at frame 20 and buys at frame 70.
fn request(ticks: u32, policy: Value, assertions: Value) -> Value {
    json!({"path":"main.scene.json","ticks":ticks,"seed":3,
        "actions":[{"actions":{},"hold":20},{"actions":{"watch_ad":1.0}},{"actions":{},"hold":49},
            {"actions":{"buy":1.0}},{"actions":{}}],
        "assertions":assertions,
        "platform":{"policy":policy}})
}

/// A request with no authored input, for tests about admission and the mock alone.
fn quiet(ticks: u32, policy: Value, assertions: Value) -> Value {
    json!({"path":"main.scene.json","ticks":ticks,"seed":3,"actions":[],
        "assertions":assertions,"platform":{"policy":policy}})
}

fn rewarded(outcome: &str) -> Value {
    json!({"ads":{"rewarded":{"outcome":outcome,"latency_ticks":10}}})
}

fn admitted(request: &Value) -> ScenarioRequest {
    serde_json::from_value(request.clone()).unwrap()
}

fn without_platform(mut request: Value) -> Value {
    request.as_object_mut().unwrap().remove("platform");
    request
}

fn platform_messages(request: &ScenarioRequest) -> usize {
    request
        .actions
        .iter()
        .flat_map(|frame| &frame.messages)
        .filter(|message| message.channel == PLATFORM_CHANNEL)
        .count()
}

/// I1, native half (the Wasm half is the fixture's `platform-session` scenario under
/// `engine verify`; Wasm grant parity moves to PS-9). A rewarded show, a purchase and an
/// 8-hour away jump: the scenario passes with no `platform_mock_divergence`, the tape carries
/// every message `prepare` injected, running the tape alone gives the independent
/// `mock::drive` oracle's final state, and the tape re-admits and replays identically.
#[test]
fn resolved_tape_matches_mock_run_native_and_wasm() {
    with_application(application, |project| {
        let mut policy = rewarded("reward");
        policy["lifecycle"] = json!([{"at":600,"away_ms":AWAY_8H}]);
        policy["clock"] = json!({"sample_every_ticks":300});
        let authored = request(900, policy.clone(), passes(&[(COINS_PATH, json!(110))]));
        let result = run(project, authored.clone()).unwrap();
        assert_eq!(result["passed"], true, "{result}");
        assert!(result["fault"].is_null(), "{}", result["fault"]);
        assert!(result["platform"]["divergence"].is_null());
        assert_eq!(result["platform_summary"]["divergence"], false);

        // The tape: no platform section, every injected message, re-admits within bounds.
        let resolved = result["resolved_request"].clone();
        assert!(resolved.get("platform").is_none());
        let tape = admitted(&resolved);
        assert!(tape.actions.len() as u32 <= tape.ticks);
        let injected = result["platform"]["injected_messages"].as_u64().unwrap() as usize;
        assert!(injected > 0);
        assert_eq!(platform_messages(&tape), injected);
        assert_eq!(
            tape.actions
                .iter()
                .map(|frame| frame.messages.len())
                .sum::<usize>(),
            injected,
            "the authored frames carry no messages of their own"
        );
        assert!(
            !tape.actions[600].messages.is_empty(),
            "the away jump delivers its facts at frame 600"
        );
        let bytes = serde_json::to_vec(&resolved).unwrap();
        assert_eq!(
            result["resolved_request_sha256"].as_str().unwrap().len(),
            64
        );
        assert_eq!(
            result["resolved_request_sha256"],
            format!("{:x}", sha2_digest(&bytes))
        );

        // The resolved tape alone, twice, gives the same final state.
        let alone = run(project, resolved.clone()).unwrap();
        let again = run(project, resolved).unwrap();
        assert_eq!(alone["passed"], true, "{alone}");
        assert_eq!(alone["state_hash"], again["state_hash"]);
        assert_eq!(alone["state_hash"], result["state_hash"]);
        assert_eq!(alone["snapshot"], result["snapshot"]);

        // An independent oracle: `mock::drive` on its own simulation with the same policy
        // and the authored frames.
        let frames = admitted(&without_platform(authored)).actions;
        let source = std::fs::read_to_string(project.root().join("main.scene.json")).unwrap();
        let mut simulation =
            engine_runtime::Simulation::new(engine_runtime::parse_scene(&source).unwrap(), 3)
                .unwrap();
        let mut host = MockHost::new(
            MockPolicy::from_json(policy.to_string().as_bytes()).unwrap(),
            Bindings::default(),
            Channel::Lab,
        )
        .unwrap();
        host.attach(
            simulation.engine(),
            LaunchInfo {
                cold: true,
                from_notification: None,
                previous_exit: engine_platform::wire::PreviousExit::Clean,
                adopted_cloud: false,
            },
        )
        .unwrap();
        let report = drive(simulation.engine_mut(), &mut host, 900, &frames).unwrap();
        let oracle: usize = report
            .injected
            .iter()
            .map(|(_, messages)| messages.len())
            .sum();
        assert_eq!(oracle, injected);
        let snapshot = simulation.engine().snapshot().unwrap();
        assert_eq!(snapshot.state_hash, alone["state_hash"]);
        let snapshot =
            serde_json::from_slice::<Value>(&serde_json::to_vec(&snapshot).unwrap()).unwrap();
        assert_eq!(snapshot, alone["snapshot"]);
    });
}

fn sha2_digest(bytes: &[u8]) -> impl std::fmt::LowerHex {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
}

#[test]
fn rewarded_grant_and_dismiss() {
    with_application(application, |project| {
        // A reward grants once: 10 coins from the ad, 100 from the pack.
        let result = run(
            project,
            request(300, rewarded("reward"), passes(&[(COINS_PATH, json!(110))])),
        )
        .unwrap();
        assert_eq!(result["passed"], true, "{result}");
        assert_eq!(result["platform_summary"]["grants"], 2);
        // Both requests are visible with their outcomes, though the game took its results.
        assert_eq!(result["platform_summary"]["requests"], 2);
        let requests = result["platform"]["requests"]["items"].as_array().unwrap();
        let show = requests.iter().find(|r| r["kind"] == "ads.show").unwrap();
        assert_eq!(show["placement"], "feast");
        assert_eq!(show["outcome"]["status"], "closed", "{show}");
        assert_eq!(show["outcome"]["rewarded"], true);
        let buy = requests
            .iter()
            .find(|r| r["kind"] == "purchases.buy")
            .unwrap();
        assert!(buy["outcome"]["status"].is_string(), "{buy}");
        let history = result["platform"]["inbox_history"]["items"]
            .as_array()
            .unwrap();
        assert_eq!(
            history
                .iter()
                .map(|row| row["admitted"].as_u64().unwrap())
                .sum::<u64>(),
            2
        );
        let dispatched: Vec<_> = result["platform"]["dispatched"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["kind"].as_str().unwrap().to_owned())
            .collect();
        assert!(
            dispatched.iter().any(|kind| kind == "ads.show"),
            "{dispatched:?}"
        );
        assert_eq!(
            result["snapshot"]["resources"][STATE]["log"],
            json!(["reward:feast", "purchase:coin_packx1"])
        );

        // A dismissal grants nothing; the purchase still lands.
        let result = run(
            project,
            request(
                300,
                rewarded("dismiss"),
                passes(&[(COINS_PATH, json!(100))]),
            ),
        )
        .unwrap();
        assert_eq!(result["passed"], true, "{result}");
        assert_eq!(result["platform_summary"]["grants"], 1);
        assert_eq!(result["platform_summary"]["requests"], 2);
        let show = result["platform"]["requests"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["kind"] == "ads.show")
            .unwrap()
            .clone();
        assert_eq!(show["outcome"]["rewarded"], false, "{show}");
        assert_eq!(
            result["snapshot"]["resources"][STATE]["log"],
            json!(["purchase:coin_packx1"])
        );
        assert!(
            result["platform"]["dispatched"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["kind"] == "ads.show")
        );
        // The accepted limit: no save cadence, so the purchase is never finished.
        assert_eq!(
            result["platform"]["ledger"]["finish_queue"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    });
}

#[test]
fn away_jump_produces_clock_and_resume() {
    with_application(application, |project| {
        // `facts.last_away` is not asserted: the mock queues the jump's `clock.sample` before
        // `lifecycle.resumed` (EI-683), so the world measures the time away as 0.
        let mut policy = json!({"lifecycle":[{"at":600,"away_ms":AWAY_8H}]});
        policy["clock"] = json!({"start_utc_ms":1_793_000_000_000u64,"sample_every_ticks":100});
        let authored = request(
            700,
            policy,
            json!([
                {"path":"/resources/engine.platform@1/facts/lifecycle/resumes","op":"eq","value":1},
                {"path":"/resources/engine.platform@1/facts/clock/sample/utc_ms","op":"gte",
                    "value":1_793_000_000_000u64 + AWAY_8H}
            ]),
        );
        let result = run(project, authored).unwrap();
        assert_eq!(result["passed"], true, "{result}");
        let tape = admitted(&result["resolved_request"]);
        let kinds: Vec<_> = tape.actions[600]
            .messages
            .iter()
            .map(|message| message.payload["kind"].clone())
            .collect();
        assert!(
            tape.actions[600].messages.len() >= 2,
            "clock.sample and lifecycle.resumed arrive at frame 600: {kinds:?}"
        );
        // Frame 599 has no jump facts.
        assert!(tape.actions[599].messages.len() < tape.actions[600].messages.len());
    });
}

#[test]
fn checkpoint_continuation_runs_resolved_tape() {
    with_application(application, |project| {
        let mut policy = rewarded("reward");
        policy["lifecycle"] = json!([{"at":600,"away_ms":AWAY_8H}]);
        let mut authored = request(900, policy, passes(&[(COINS_PATH, json!(110))]));
        authored["checkpoint_at"] = json!(300);
        let result = run(project, authored).unwrap();
        assert_eq!(result["passed"], true, "{result}");
        assert_eq!(
            result["continuation"]["passed"], true,
            "{}",
            result["continuation"]
        );
        assert_eq!(result["continuation"]["checkpoint_at"], 300);
        assert_eq!(result["continuation"]["continued_input_frames"], 600);
        assert_eq!(
            result["continuation"]["restored_snapshot"],
            result["snapshot"]
        );
        // The continuation crossed the away jump and still matches the mock pass.
        assert!(result["platform"]["divergence"].is_null());
    });
}

#[test]
fn refusals() {
    with_application(application, |project| {
        let base = quiet(10, json!({}), passes(&[("/tick", json!(10))]));
        let code = |request: Value| run(project, request).unwrap_err().code;

        let mut playtest = base.clone();
        playtest["playtest"] = json!({});
        assert_eq!(code(playtest), "invalid_platform_scenario");

        let mut device = base.clone();
        device["device_inputs"] = json!([{"sample":{}}]);
        assert_eq!(code(device), "invalid_platform_scenario");

        let mut session = base.clone();
        session["mode"] = json!("session");
        assert_eq!(code(session), "invalid_platform_scenario");

        let mut bad_policy = base.clone();
        bad_policy["platform"]["policy"] = json!({"nonsense":1});
        assert_eq!(code(bad_policy), "invalid_platform_scenario");

        // A lifecycle that takes the clock past MAX_CLOCK_MS is refused at admission.
        let mut far = base.clone();
        far["platform"]["policy"] = json!({"lifecycle":[{"at":1,"away_ms":u64::MAX / 4}]});
        assert_eq!(code(far), "invalid_platform_scenario");

        let mut store = base.clone();
        store["platform"]["channel"] = json!("store");
        assert_eq!(code(store), "invalid_platform_scenario");

        let mut bindings = base.clone();
        bindings["platform"]["bindings"] = json!({"unknown":1});
        assert_eq!(code(bindings), "invalid_platform_scenario");

        // The mock owns the platform channel when `platform` is set ...
        let message = json!({"channel":PLATFORM_CHANNEL,"entity":ENTITY,"payload":{}});
        let mut authored = base.clone();
        authored["actions"] = json!([{"actions":{},"messages":[message]}]);
        assert_eq!(code(authored.clone()), "invalid_platform_scenario");
        // ... and a request without `platform` still carries such a message (tapes do).
        let plain = without_platform(authored);
        let admitted = run(project, plain);
        assert!(
            admitted
                .as_ref()
                .map_or_else(|e| e.code != "invalid_platform_scenario", |_| true),
            "{admitted:?}"
        );
    });
    with_application(plain_application, |project| {
        let base = quiet(10, json!({}), passes(&[("/tick", json!(10))]));
        assert_eq!(
            run(project, base).unwrap_err().code,
            "platform_unregistered"
        );
    });
}

#[test]
fn compact_output_bounded() {
    with_application(application, |project| {
        let compact = |mut request: Value| {
            request["response"] = json!({"mode":"compact","paths":["/tick","/fault"]});
            run(project, request).unwrap()
        };
        let mut policy = rewarded("reward");
        policy["lifecycle"] = json!([{"at":200,"away_ms":AWAY_8H}]);
        let ok = compact(request(
            300,
            policy.clone(),
            passes(&[(COINS_PATH, json!(110))]),
        ));
        assert!(serde_json::to_vec(&ok).unwrap().len() <= 64 * 1024);
        assert_eq!(ok["passed"], true);
        assert_eq!(ok["platform_summary"]["grants"], 2);
        assert_eq!(ok["resolved_request_sha256"].as_str().unwrap().len(), 64);
        assert!(ok.get("resolved_request").is_none() && ok.get("platform").is_none());
        // The compact hash names the tape a full run returns (the tape carries the request's
        // `response`, so compare with the compact selection put back).
        let full = run(
            project,
            request(300, policy.clone(), passes(&[(COINS_PATH, json!(110))])),
        )
        .unwrap();
        let mut tape = full["resolved_request"].clone();
        tape["response"] = json!({"mode":"compact","paths":["/tick","/fault"]});
        assert_eq!(
            ok["resolved_request_sha256"],
            format!("{:x}", sha2_digest(&serde_json::to_vec(&tape).unwrap()))
        );

        // A failed assertion is not hidden.
        let failed = compact(request(300, policy, passes(&[(COINS_PATH, json!(999))])));
        assert_eq!(failed["passed"], false);
        assert_eq!(failed["assertion_summary"]["failed"], 1);

        // A failed step in the mock pass: a fault, the assertion rows, no tape.
        let mut boom = request(300, json!({}), passes(&[("/tick", json!(300))]));
        boom["actions"] = json!([{"actions":{},"hold":5},{"actions":{"boom":1.0}}]);
        let fault = compact(boom);
        assert_eq!(fault["passed"], false);
        assert!(!fault["fault"].is_null());
        assert_eq!(fault["assertion_summary"]["failed"], 1);
        assert!(fault.get("resolved_request_sha256").is_none());
        assert!(fault.get("platform_summary").is_some());
    });
}

#[test]
fn lane_never_overflows() {
    with_application(application, |project| {
        // 23 authored UI messages every frame, and the driver's full batches on top: the
        // composed frames validate, so the run neither faults nor overflows (I11).
        let ui: Vec<_> = (0..23)
            .map(|x| json!({"channel":"game.ui_drag@1","entity":ENTITY,"payload":{"x":x}}))
            .collect();
        let frames: Vec<_> = (0..40)
            .map(|_| json!({"actions":{},"messages":ui}))
            .collect();
        // Twelve scripted port events at one tick: the driver fills its whole reservation of
        // 8 messages in that frame and carries the rest to the next.
        let script: Vec<_> = (0..12)
            .map(|n| {
                json!({"at":10,"event":{"kind":"ads.loaded",
                "data":{"format":"rewarded","unit_id":format!("mock/unit{n}")}}})
            })
            .collect();
        let mut authored = request(
            40,
            json!({"script":script}),
            passes(&[("/tick", json!(40))]),
        );
        authored["actions"] = json!(frames);
        let result = run(project, authored).unwrap();
        assert_eq!(result["passed"], true, "{result}");
        let tape = admitted(&result["resolved_request"]);
        assert!(tape.actions.iter().all(|frame| frame.validate().is_ok()));
        let per_frame: Vec<usize> = tape
            .actions
            .iter()
            .map(|frame| {
                frame
                    .messages
                    .iter()
                    .filter(|message| message.channel == PLATFORM_CHANNEL)
                    .count()
            })
            .collect();
        assert_eq!(per_frame.iter().max(), Some(&8), "{per_frame:?}");
        assert_eq!(
            tape.actions.iter().map(|frame| frame.messages.len()).max(),
            Some(31)
        );
    });
}

/// A policy-less run still attaches the driver: the session starts on the tape.
#[test]
fn an_empty_policy_still_starts_a_session() {
    with_application(application, |project| {
        let result = run(project, quiet(5, json!({}), passes(&[("/tick", json!(5))]))).unwrap();
        assert_eq!(result["passed"], true, "{result}");
        assert!(result["platform"]["injected_messages"].as_u64().unwrap() > 0);
    });
}

/// A browser recording captures whole frames, platform messages included. The tape a mock
/// run returns, laid out as a recording with one hash per boundary, replays exactly (and is
/// admitted: a request without `platform` keeps `engine.platform@1` messages).
#[test]
fn recorded_platform_messages_replay_exactly() {
    with_application(application, |project| {
        let ticks = 120u32;
        let mut policy = rewarded("reward");
        policy["clock"] = json!({"sample_every_ticks":40});
        let mut authored = request(ticks, policy, passes(&[(COINS_PATH, json!(10))]));
        authored["actions"] =
            json!([{"actions":{},"hold":20},{"actions":{"watch_ad":1.0}},{"actions":{}}]);
        let result = run(project, authored).unwrap();
        assert_eq!(result["passed"], true, "{result}");
        let tape = admitted(&result["resolved_request"]);
        assert!(platform_messages(&tape) > 0);
        let mut frames = tape.actions.clone();
        frames.resize(ticks as usize, InputState::default());

        let source = std::fs::read_to_string(project.root().join("main.scene.json")).unwrap();
        let mut simulation =
            engine_runtime::Simulation::new(engine_runtime::parse_scene(&source).unwrap(), 3)
                .unwrap();
        let mut hashes = vec![simulation.try_snapshot().unwrap().state_hash];
        for frame in &frames {
            simulation.engine_mut().step(frame.clone()).unwrap();
            hashes.push(simulation.try_snapshot().unwrap().state_hash);
        }
        let recording = json!({"path":"main.scene.json","ticks":ticks,"seed":3,
            "actions":frames,
            "assertions":[{"path":COINS_PATH,"op":"eq","value":10}],
            "playtest":{"hashes":hashes}});
        let replay = run(project, recording.clone()).unwrap();
        assert_eq!(replay["passed"], true, "{replay}");
        assert!(replay["fault"].is_null());
        assert_eq!(replay["state_hash"], result["state_hash"]);

        // One altered boundary hash is a divergence at that boundary.
        let mut altered = recording;
        altered["playtest"]["hashes"][60] = json!("0".repeat(64));
        let failure = run(project, altered).unwrap();
        assert_eq!(failure["passed"], false);
        assert_eq!(failure["fault"]["code"], "playtest_divergence");
        assert_eq!(failure["fault"]["input_boundary"], 60);
    });
}
