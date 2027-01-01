//! `engine platform` over the library, HTTP and MCP. An in-process application installs
//! `engine_platform` with one rewarded placement, one consumable, one analytics event and one
//! notification channel, plus a `ProgressContract` over a coin counter. `watch_ad` shows the
//! rewarded ad on its rising edge and `buy` buys the consumable; the game takes the inbox every
//! tick. It registers no `drain` or other stand-in action, so `simulate` runs the real case.
use engine_cli::{
    doctor::DoctorRequest, platform::PlatformRequest, project::Project, service::ProjectService,
};
use engine_core::progress::{ProgressContract, ProgressResources};
use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor};
use engine_platform::api;
use engine_platform::manifest::{
    AnalyticsEvent, AnalyticsParam, Channel as NotificationChannel, ConsentPolicy, Importance,
    ParamType, Placement, PlatformManifest, Product, ProductKind,
};
use engine_platform::state::{Grant, InboxItem, RequestId};
use engine_platform::wire::{AdFormat, PlatformRequest as Wire};
use engine_platform_host::mock::{DeviceLife, LifeEvent, MockPolicy};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    sync::mpsc,
    time::Duration,
};

const COINS: &str = "fixture.coins@1";
const STATE: &str = "fixture.game@1";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Coins {
    coins: u64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Game {
    asked: Vec<u64>,
    watching: bool,
    buying: bool,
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
        analytics: vec![AnalyticsEvent {
            name: "level_up".into(),
            params: vec![AnalyticsParam {
                name: "level".into(),
                ty: ParamType::Int,
            }],
        }],
        notification_channels: vec![NotificationChannel {
            key: "reminders".into(),
            importance: Importance::Default,
        }],
        consent: ConsentPolicy {
            gather_on_launch: false,
        },
        ..PlatformManifest::default()
    }
}

fn game_system(world: &mut EngineWorld, input: &InputState) -> Result<(), String> {
    let mut game = world.resource::<Game>().cloned().ok_or("game")?;
    let watch = input.action("watch_ad") > 0.;
    if watch && !game.watching {
        let request = Wire::AdsShow {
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
        let request = Wire::PurchasesBuy {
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
            InboxItem::Grant(Grant::AdReward { .. }) => coins += 10,
            InboxItem::Grant(Grant::Purchase {
                product_kind: ProductKind::Consumable,
                quantity,
                ..
            }) => coins += 100 * u64::from(quantity),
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
    for action in ["watch_ad", "buy"] {
        builder.register_action(action, "Platform fixture action", 0., 1.)?;
    }
    builder.register_resource(STATE, Game::default(), |_| Ok(()))?;
    builder.register_resource(COINS, Coins::default(), validate_coins)?;
    builder.register_progress(ProgressContract::new::<Coins>(
        "games.platform-cli",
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

fn life_build() -> EngineBuilder {
    application().unwrap()
}

/// An application that never installs `engine_platform`.
fn plain_application() -> Result<EngineBuilder, String> {
    Ok(EngineBuilder::new())
}

/// Application installation is thread-local: each test runs on its own thread.
fn with_application(factory: fn() -> Result<EngineBuilder, String>, test: fn(&Project)) {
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

fn ask(project: &Project, request: Value) -> Result<Value, engine_cli::CliError> {
    project.platform(serde_json::from_value::<PlatformRequest>(request).unwrap())
}

fn ok(project: &Project, request: Value) -> Value {
    ask(project, request).unwrap()
}

fn refused(project: &Project, request: Value) -> engine_cli::CliError {
    ask(project, request).unwrap_err()
}

fn policy() -> Value {
    json!({"ads":{"rewarded":{"fill":"always","outcome":"reward","latency_ticks":30}}})
}

fn scene_of(project: &Project) -> engine_model::Scene {
    let text = fs::read_to_string(project.root().join("main.scene.json")).unwrap();
    engine_runtime::parse_scene(&text).unwrap()
}

/// A device run of the test application: one rewarded show and a durable progress save.
fn life_run(project: &Project) -> DeviceLife {
    let mut life = DeviceLife::new(
        vec![life_build],
        scene_of(project),
        MockPolicy::from_json(policy().to_string().as_bytes()).unwrap(),
    )
    .unwrap();
    let report = life
        .run(
            &[
                (10, LifeEvent::Press("watch_ad".into())),
                (100, LifeEvent::ProgressSave),
            ],
            200,
        )
        .unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
    life
}

fn schedule() -> Value {
    json!([{"at":10,"event":"press","action":"watch_ad"},{"at":80,"event":"progress_save"},
        {"at":81,"event":"kill"},{"at":120,"event":"press","action":"watch_ad"},
        {"at":160,"event":"redeliver"},{"at":240,"event":"progress_save"},{"at":300,"event":"kill"}])
}

#[test]
fn catalog_lists_contract_manifest_bindings_and_requirements() {
    with_application(application, |project| {
        let catalog = ok(project, json!({"action":"catalog"}));
        assert!(catalog["contract"].is_object());
        assert_eq!(catalog["manifest"]["placements"][0]["key"], "feast");
        assert_eq!(catalog["bindings"]["present"], false);
        assert!(
            !catalog["bindings"]["per_target"]["android"]["errors"]
                .as_array()
                .unwrap()
                .is_empty(),
            "an unmapped placement and product are Android errors"
        );
        let android: Vec<&str> = catalog["packaging_requirements"]["android"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|row| row["key"].as_str())
            .collect();
        assert_eq!(
            android,
            [
                "com.google.android.gms.ads.APPLICATION_ID",
                "POST_NOTIFICATIONS"
            ]
        );
        let ios = catalog["packaging_requirements"]["ios"].to_string();
        assert!(
            ios.contains("NSUserTrackingUsageDescription")
                && ios.contains("GADApplicationIdentifier")
        );
        let mut examples: Vec<&str> = catalog["examples"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        examples.sort();
        assert_eq!(
            examples,
            [
                "bindings_template",
                "catalog",
                "inspect",
                "journal",
                "schema",
                "simulate",
                "validate_event"
            ]
        );
        // Web and desktop list the same three services as unsupported that the doctor reports:
        // products and placements as errors, notification channels as a warning.
        for target in ["web", "macos"] {
            let report = project
                .doctor(serde_json::from_value::<DoctorRequest>(json!({"target":target})).unwrap())
                .unwrap();
            let mut reported: Vec<&str> = report["findings"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|finding| finding["code"] == "platform_service_unsupported")
                .map(|finding| finding["details"]["kind"].as_str().unwrap())
                .collect();
            reported.sort();
            assert_eq!(
                reported,
                ["notification_channels", "placements", "products"],
                "{target}"
            );
            let key = if target == "web" { "web" } else { "desktop" };
            for service in ["ads", "purchases", "notifications"] {
                assert_eq!(catalog["support"][key][service], "unsupported");
                assert_eq!(catalog["support"]["android"][service], "supported");
            }
        }
    });
}

#[test]
fn schema_pages_one_kind() {
    with_application(application, |project| {
        let catalog = ok(project, json!({"action":"catalog"}));
        let kinds = catalog["schema_kinds"].as_array().unwrap();
        assert!(kinds.contains(&json!("outcome")) && kinds.contains(&json!("request:ads.show")));
        for kind in kinds {
            let mut request = json!({"action":"schema","kind":kind});
            let mut text = String::new();
            let sha256 = loop {
                let page = ok(project, request.clone());
                assert!(page["text"].as_str().unwrap().len() <= 64 * 1024);
                assert_eq!(page["offset"], text.len());
                text.push_str(page["text"].as_str().unwrap());
                match page["next_cursor"].as_str() {
                    Some(cursor) => request["cursor"] = json!(cursor),
                    None => break page["sha256"].as_str().unwrap().to_owned(),
                }
            };
            assert_eq!(
                format!(
                    "{:x}",
                    <sha2::Sha256 as sha2::Digest>::digest(text.as_bytes())
                ),
                sha256
            );
            serde_json::from_str::<Value>(&text).unwrap();
        }
        let error = refused(project, json!({"action":"schema","kind":"nope"}));
        assert_eq!(error.code, "invalid_platform_request");
        assert!(error.details["valid_kinds"].as_array().unwrap().len() > 10);
        let error = refused(
            project,
            json!({"action":"schema","kind":"outcome","cursor":"x:1"}),
        );
        assert_eq!(error.details["field"], "cursor");
    });
}

#[test]
fn inspect_decodes_checkpoint_after_mock_grant() {
    with_application(application, |project| {
        let life = life_run(project);
        let checkpoint =
            serde_json::to_value(life.engine().unwrap().checkpoint().unwrap()).unwrap();
        let view = ok(
            project,
            json!({"action":"inspect","scene":"main.scene.json","checkpoint":checkpoint}),
        );
        assert!(
            view["ledger"]["admission_serial"].as_u64().unwrap() >= 1,
            "{view}"
        );
        assert!(
            !view["requests"]["records"].as_array().unwrap().is_empty()
                || view["requests"]["serial"].as_u64().unwrap() >= 1
        );
        assert!(
            view["inbox"].is_object() && view["effects"].is_object() && view["desired"].is_object()
        );
        let error = refused(
            project,
            json!({"action":"inspect","scene":"main.scene.json"}),
        );
        assert_eq!(error.code, "invalid_platform_request");
        let error = refused(
            project,
            json!({"action":"inspect","scene":"main.scene.json","checkpoint":{},"snapshot":{}}),
        );
        assert_eq!(error.code, "invalid_platform_request");
    });
}

#[test]
fn inspect_reads_progress_save_snapshot_and_mobile_report() {
    with_application(application, |project| {
        let life = life_run(project);
        let checkpoint = life.engine().unwrap().checkpoint().unwrap();
        // A progress save: as an object and as its JSON text.
        let save =
            serde_json::to_value(&life.storage().slots.iter().flatten().next().unwrap().save)
                .unwrap();
        for value in [save.clone(), json!(save.to_string())] {
            let view = ok(
                project,
                json!({"action":"inspect","scene":"main.scene.json","progress_save":value}),
            );
            assert!(view["durable_view"].is_object(), "{view}");
            assert!(view["ledger"].is_object());
        }
        // A snapshot: checked as `saved_candidate` checks it.
        let simulation =
            engine_runtime::Simulation::from_checkpoint(scene_of(project), checkpoint.clone())
                .unwrap();
        let mut snapshot = serde_json::to_value(simulation.save_game("Probe").unwrap()).unwrap();
        let view = ok(
            project,
            json!({"action":"inspect","scene":"main.scene.json","snapshot":snapshot}),
        );
        assert!(view["ledger"]["admission_serial"].as_u64().unwrap() >= 1);
        snapshot["label"] = json!("Changed");
        let error = refused(
            project,
            json!({"action":"inspect","scene":"main.scene.json","snapshot":snapshot}),
        );
        assert_eq!(
            (error.code.as_str(), error.details["field"].as_str()),
            ("invalid_platform_request", Some("snapshot"))
        );
        // A mobile report restores its launch state and echoes the host block.
        let report = json!({"initial_checkpoint":checkpoint,"checkpoint_hash":"abc","trace_truncated":false,
            "platform":{"requests":1},"input_frames":[]});
        let view = ok(
            project,
            json!({"action":"inspect","scene":"main.scene.json","mobile_report":report}),
        );
        assert_eq!(view["world_at"], "launch");
        assert_eq!(view["host"]["checkpoint_hash"], "abc");
        assert_eq!(view["host"]["platform"]["requests"], 1);
        let error = refused(
            project,
            json!({"action":"inspect","scene":"main.scene.json","mobile_report":{}}),
        );
        assert_eq!(error.details["field"], "mobile_report");
        // A report over the request bound names initial_checkpoint as the way out.
        let huge = json!({"initial_checkpoint":checkpoint,"filler":"x".repeat(8 * 1024 * 1024)});
        let error = refused(
            project,
            json!({"action":"inspect","scene":"main.scene.json","mobile_report":huge}),
        );
        assert_eq!(
            (error.code.as_str(), error.details["field"].as_str()),
            ("invalid_platform_request", Some("mobile_report"))
        );
        assert!(error.message.contains("initial_checkpoint"));
    });
}

#[test]
fn oversize_request_file_is_a_platform_refusal_with_the_checkpoint_hint() {
    with_application(application, |project| {
        let file = project.root().join("big-request.json");
        fs::write(&file, vec![b' '; 9 * 1024 * 1024]).unwrap();
        let cli = <engine_cli::Cli as clap::Parser>::try_parse_from([
            "engine",
            "platform",
            "--project",
            project.root().to_str().unwrap(),
            "--request",
            file.to_str().unwrap(),
        ])
        .unwrap();
        let error = engine_cli::execute(cli).unwrap_err();
        assert_eq!(
            (error.code.as_str(), error.details["field"].as_str()),
            ("invalid_platform_request", Some("/"))
        );
        assert!(error.message.contains("initial_checkpoint"));
    });
}

#[test]
fn validate_event_normalizes_and_rejects() {
    with_application(application, |project| {
        let good = json!({"port":1,"type":"event","kind":"notifications.status","data":{"authorization":"authorized"}});
        let answer = ok(project, json!({"action":"validate_event","event":good}));
        assert_eq!(answer["valid"], true);
        assert_eq!(answer["normalized"]["kind"], "notifications.status");
        let as_text = ok(
            project,
            json!({"action":"validate_event","event":good.to_string()}),
        );
        assert_eq!(as_text["normalized"], answer["normalized"]);
        let bad = json!({"port":1,"type":"event","kind":"notifications.status","data":{"authorization":"maybe"}});
        let answer = ok(project, json!({"action":"validate_event","event":bad}));
        assert_eq!(answer["valid"], false);
        assert_eq!(answer["error"]["code"], "data");
        let answer = ok(project, json!({"action":"validate_event","event":"{"}));
        assert_eq!(
            (answer["valid"].clone(), answer["error"]["code"].clone()),
            (json!(false), json!("json"))
        );
    });
}

#[test]
fn bindings_template_round_trips() {
    with_application(application, |project| {
        let template = ok(project, json!({"action":"bindings_template"}));
        let placeholders: Vec<&str> = template["placeholders"]
            .as_array()
            .unwrap()
            .iter()
            .map(|path| path.as_str().unwrap())
            .collect();
        for path in [
            "products.coin_pack.android",
            "notifications.channels.reminders",
            "att.usage",
        ] {
            assert!(placeholders.contains(&path), "{path}");
        }
        // The template is a platform.toml: the catalog reads it, and every error on any target
        // is at a placeholder.
        fs::write(
            project.root().join("platform.toml"),
            template["toml"].as_str().unwrap(),
        )
        .unwrap();
        let catalog = ok(project, json!({"action":"catalog"}));
        assert_eq!(catalog["bindings"]["present"], true);
        assert!(catalog["bindings"]["sha256"].is_string());
        for (target, row) in catalog["bindings"]["per_target"].as_object().unwrap() {
            for error in row["errors"].as_array().unwrap() {
                assert!(
                    placeholders.contains(&error["path"].as_str().unwrap()),
                    "{target}: {error}"
                );
            }
        }
        assert!(
            catalog["bindings"]["per_target"]["android"]["errors"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let toml = template["toml"].as_str().unwrap();
        for unit in ["dev", "lab", "panel"] {
            let line = toml
                .lines()
                .find(|line| line.starts_with(&format!("{unit} = ")))
                .unwrap();
            assert!(line.contains("ca-app-pub-3940256099942544/"), "{line}");
        }
    });
}

#[test]
fn journal_matches_save_marks() {
    with_application(application, |project| {
        let life = life_run(project);
        let journal = String::from_utf8(life.storage().journal.clone().unwrap()).unwrap();
        let saved = life.storage().slots.iter().flatten().next().unwrap();
        let save = serde_json::to_value(&saved.save).unwrap();
        let answer = ok(
            project,
            json!({"action":"journal","journal":journal,"save":save}),
        );
        assert!(answer["instance"].is_string() && answer["next_seq"].as_u64().unwrap() >= 2);
        // A committed reward is compacted away; one granted since the last save is retained.
        let pending = {
            let mut pending = DeviceLife::new(
                vec![life_build],
                scene_of(project),
                MockPolicy::from_json(policy().to_string().as_bytes()).unwrap(),
            )
            .unwrap();
            pending
                .advance(&[(10, LifeEvent::Press("watch_ad".into()))], 100)
                .unwrap();
            String::from_utf8(pending.storage().journal.clone().unwrap()).unwrap()
        };
        let answer_pending = ok(project, json!({"action":"journal","journal":pending}));
        assert_eq!(
            answer_pending["entries"][0]["kind"], "ad_reward",
            "{answer_pending}"
        );
        assert_eq!(answer_pending["entries"][0]["committed"], false);
        assert!(answer_pending.get("comparison").is_none());
        assert!(!answer["slots"].as_object().unwrap().is_empty());
        assert_eq!(
            answer["comparison"]["matches"], true,
            "{}",
            answer["comparison"]
        );
        // A save from another install carries another instance's mark.
        let other = {
            let mut other = DeviceLife::new(
                vec![life_build],
                scene_of(project),
                MockPolicy::from_json(policy().to_string().as_bytes()).unwrap(),
            )
            .unwrap();
            other.run(&[(100, LifeEvent::ProgressSave)], 200).unwrap();
            serde_json::to_value(&other.storage().slots.iter().flatten().next().unwrap().save)
                .unwrap()
        };
        let answer = ok(
            project,
            json!({"action":"journal","journal":journal,"save":other}),
        );
        assert_eq!(answer["comparison"]["matches"], false);
        assert_eq!(
            answer["comparison"]["mark_differences"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let error = refused(
            project,
            json!({"action":"journal","journal":"not a journal"}),
        );
        assert_eq!(error.code, "platform_journal_unreadable");
    });
}

#[test]
fn simulate_reports_grants_without_duplicates() {
    with_application(application, |project| {
        let request = json!({"action":"simulate","scene":"main.scene.json","policy":policy(),
            "ticks":600,"schedule":schedule()});
        let first = ok(project, request.clone());
        assert_eq!(first["violations"], json!([]), "{first}");
        assert!(first["rewards_granted"].as_u64().unwrap() >= 1);
        assert!(
            first["grants_per_transaction"]
                .as_object()
                .unwrap()
                .values()
                .all(|count| count.as_u64() <= Some(1))
        );
        assert_eq!(first["bindings_source"], "default");
        assert_eq!(first["schedule_events"], 7);
        assert!(first["launches"].as_u64().unwrap() >= 3);
        let second = ok(project, request);
        assert_eq!(first["final_hash"], second["final_hash"]);
        // Nothing was written to the project.
        let names: Vec<_> = fs::read_dir(project.root())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|name| name != ".engine")
            .collect();
        assert_eq!(names, ["main.scene.json"]);
        // The seeded schedule drops the stand-in game's presses this game does not declare.
        let seeded = ok(
            project,
            json!({"action":"simulate","scene":"main.scene.json","policy":policy(),"ticks":1500,"seed":5}),
        );
        assert_eq!(seeded["violations"], json!([]), "{seeded}");
        assert!(seeded["dropped_presses"].as_u64().unwrap() > 0);
    });
}

#[test]
fn simulate_bounds_and_refusals() {
    with_application(application, |project| {
        let base = |extra: Value| {
            let mut request = json!({"action":"simulate","scene":"main.scene.json","policy":policy(),"ticks":100});
            for (key, value) in extra.as_object().unwrap() {
                request[key] = value.clone();
            }
            request
        };
        let field = |request: Value| {
            let error = refused(project, request);
            (
                error.code,
                error.details["field"].as_str().map(str::to_owned),
            )
        };
        let invalid = |field: &str| {
            (
                "invalid_platform_request".to_owned(),
                Some(field.to_owned()),
            )
        };
        assert_eq!(field(base(json!({"ticks":0}))), invalid("ticks"));
        assert_eq!(field(base(json!({"ticks":100_001}))), invalid("ticks"));
        let many: Vec<Value> = (0..257).map(|_| json!({"at":1,"event":"kill"})).collect();
        assert_eq!(field(base(json!({"schedule":many}))), invalid("schedule"));
        assert_eq!(
            field(base(json!({"schedule":[{"at":5,"event":"app_update"}]}))),
            invalid("schedule[0].event")
        );
        assert_eq!(
            field(base(json!({"schedule":[{"at":100,"event":"kill"}]}))),
            invalid("schedule[0].at")
        );
        assert_eq!(
            field(base(
                json!({"schedule":[{"at":1,"event":"kill"},{"at":2,"event":"press","action":"drain"}]})
            )),
            invalid("schedule[1].action")
        );
        assert_eq!(
            field(base(
                json!({"schedule":[{"at":1,"event":"retire_slot","slot":4}]})
            )),
            invalid("schedule[0].slot")
        );
        let error = refused(project, base(json!({"channel":"store"})));
        assert_eq!(error.code, "invalid_platform_scenario");
        let error = refused(project, base(json!({"policy":{"ads":"nope"}})));
        assert_eq!(error.code, "invalid_platform_scenario");
    });
}

#[test]
fn platform_requires_the_platform_plugin() {
    with_application(plain_application, |project| {
        for request in [
            json!({"action":"catalog"}),
            json!({"action":"bindings_template"}),
        ] {
            assert_eq!(refused(project, request).code, "platform_unregistered");
        }
    });
    // No installed application: the bundled registry is never consulted.
    std::thread::spawn(|| {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        assert_eq!(
            refused(&project, json!({"action":"catalog"})).code,
            "platform_unregistered"
        );
    })
    .join()
    .unwrap();
}

fn discover(project: &Project, request: Value) -> Value {
    project
        .discover(
            engine_cli::discovery::DiscoveryRequest::from_json(
                &serde_json::to_vec(&request).unwrap(),
            )
            .unwrap(),
        )
        .unwrap()
}

fn names(listed: &Value) -> Vec<String> {
    listed["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["name"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn discover_lists_platform_resources_channels_and_extensions() {
    with_application(application, |project| {
        let channels = discover(project, json!({"operation":"list","kind":"host_channel"}));
        assert!(
            names(&channels).contains(&"engine.platform@1".to_owned()),
            "{channels}"
        );
        let row = &channels["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == "engine.platform@1")
            .unwrap();
        assert_eq!(row["kind"], "host_channel");
        let extensions = discover(project, json!({"operation":"list","kind":"extension"}));
        let listed = names(&extensions);
        for name in [
            "engine.platform_manifest@1",
            "engine.platform_services_contract@1",
        ] {
            assert!(listed.contains(&name.to_owned()), "{listed:?}");
        }
        let resources = discover(
            project,
            json!({"operation":"list","kind":"resource","search":"engine.platform"}),
        );
        let listed = names(&resources);
        assert!(
            listed.contains(&"engine.platform@1".to_owned())
                && listed.contains(&"engine.platform_owners@1".to_owned())
        );
    });
    // A bare application lists neither kind.
    with_application(plain_application, |project| {
        for kind in ["host_channel", "extension"] {
            let listed = discover(project, json!({"operation":"list","kind":kind}));
            assert_eq!(listed["matched_count"], 0, "{kind}");
        }
    });
}

fn http_post(root: &std::path::Path, request: &Value) -> Value {
    let root = root.to_owned();
    let body = serde_json::to_vec(request).unwrap();
    let (sender, receiver) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        engine_runtime::install_application(application).unwrap();
        let server = ProjectService::bind(&root, &root, 0).unwrap();
        sender.send(server.address()).unwrap();
        server.serve_one(Duration::from_secs(30)).unwrap()
    });
    let address = receiver.recv_timeout(Duration::from_secs(20)).unwrap();
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    write!(stream, "POST /api/platform HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
    stream.write_all(&body).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(thread.join().unwrap());
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    let body = if headers
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        let mut rest = body;
        let mut output = String::new();
        loop {
            let (size, data) = rest.split_once("\r\n").unwrap();
            let count = usize::from_str_radix(size.split(';').next().unwrap(), 16).unwrap();
            if count == 0 {
                break;
            }
            output.push_str(&data[..count]);
            rest = &data[count + 2..];
        }
        output
    } else {
        body.into()
    };
    serde_json::from_str(&body).unwrap()
}

fn mcp(root: &std::path::Path, method: Value) -> Value {
    let mut adapter =
        engine_cli::mcp::McpAdapter::new_with_surface(root, root, true, true).unwrap();
    adapter.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    adapter.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    adapter
        .handle(json!({"jsonrpc":"2.0","id":2,"method":method["method"],"params":method["params"]}))
        .unwrap()["result"]
        .clone()
}

/// The server thread installs the platform application before binding, so an answer that is
/// `ok` with a manifest and a contract cannot be a shared `platform_unregistered`.
#[test]
fn platform_catalog_over_http_and_mcp() {
    std::thread::spawn(|| {
        engine_runtime::install_application(application).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        project.create_scene("main.scene.json", "empty").unwrap();
        let direct = ok(&project, json!({"action":"catalog"}));
        assert!(direct["manifest"].is_object() && direct["contract"].is_object());

        let request = json!({"action":"catalog"});
        let over_http = http_post(project.root(), &request);
        assert_eq!(over_http["ok"], true, "{over_http}");
        assert_eq!(over_http["result"], direct);

        let called = mcp(
            project.root(),
            json!({"method":"tools/call","params":{"name":"engine_platform","arguments":{"request":request}}}),
        );
        // The MCP adapter runs on this thread, where the application is installed.
        assert_eq!(called["structuredContent"]["ok"], true);
        assert_eq!(called["structuredContent"]["result"], direct);
        let listed = mcp(project.root(), json!({"method":"tools/list","params":{}}));
        let tool = listed["tools"].as_array().unwrap().iter().find(|tool| tool["name"] == "kiln_platform").unwrap();
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
    })
    .join()
    .unwrap();
}
