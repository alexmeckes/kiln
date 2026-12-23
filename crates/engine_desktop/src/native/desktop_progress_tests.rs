//! Launches of the `native_progress` fixture game against one save directory, in process.
use super::*;
use crate::native::{
    CoopJoinConfig, DesktopHostStats, HostRequestSink, admission, count_events_at_tick,
    dispatch_desktop_host_requests, parse_args,
};
use engine_core::InputState;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[path = "../../examples/support/native_progress.rs"]
mod fixture;
use fixture::{Record, Run};

/// The application factory is installed once per thread, so every test runs on its own.
fn isolated(test: impl FnOnce() + Send + 'static) {
    let run = || {
        engine_runtime::install_application(fixture::application).unwrap();
        test();
    };
    if let Err(panic) = std::thread::spawn(run).join() {
        std::panic::resume_unwind(panic);
    }
}

struct Game {
    _temp: tempfile::TempDir,
    root: PathBuf,
}
impl Game {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        Self { _temp: temp, root }
    }
    fn data(&self) -> PathBuf {
        self.root.join("data")
    }
    fn package(&self, release: u32, world: bool) -> VerifiedPackage {
        fixture::set_schema(release);
        let path = self.root.join(format!("package-{release}-{world}"));
        if !path.exists() {
            fixture::write_package(&path, world).unwrap();
        }
        crate::verify_native_package(&path.join("desktop.json"), &path.join("player")).unwrap()
    }
    /// The launch of `main_entry` up to the device hosts.
    fn launch(&self, package: &VerifiedPackage, flags: &[&str]) -> Launch {
        self.launch_admitting(package, flags, &|_| Ok(()))
    }
    fn launch_admitting(
        &self,
        package: &VerifiedPackage,
        flags: &[&str],
        extra: &dyn Fn(&PlayerRuntime) -> Result<()>,
    ) -> Launch {
        let data = self.data();
        let mut args = vec!["--data-dir", data.to_str().unwrap()];
        args.extend(flags);
        let options = options(&args).unwrap();
        let mut fresh = PlayerRuntime::from_package(package).unwrap();
        fresh.apply_build_validation_policy().unwrap();
        let audio = admission::verify_content(package, &fresh).unwrap();
        let (runtime, progress) = DesktopProgress::launch(package, fresh, &options, &|candidate| {
            admission::admit_restored(candidate, &audio)?;
            extra(candidate)
        })
        .unwrap();
        Launch {
            runtime,
            progress,
            store: SaveStore::open(&data, fixture::APP).unwrap(),
            stats: DesktopHostStats::default(),
        }
    }
    fn play(&self, release: u32) -> Launch {
        self.launch(&self.package(release, false), &[])
    }
    fn slot(&self, slot: &str) -> PathBuf {
        let id = progress_slot_id(fixture::APP, fixture::GAME, slot);
        self.data()
            .join(format!("{}.json", crate::digest(id.as_bytes())))
    }
    fn kept(&self) -> Vec<Vec<u8>> {
        let mut files: Vec<_> = fs::read_dir(self.data().join("progress-kept").join(fixture::APP))
            .map(|entries| entries.map(|entry| entry.unwrap().path()).collect())
            .unwrap_or_default();
        files.sort();
        files.iter().map(|path| fs::read(path).unwrap()).collect()
    }
}
fn options(args: &[&str]) -> Result<Options> {
    parse_args(args.iter().map(|arg| (*arg).to_owned()))
}
/// The domain data in one slot file.
fn data_of(path: &Path) -> Value {
    let item: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let save: Value = serde_json::from_str(item["json"].as_str().unwrap()).unwrap();
    save["data"].clone()
}

struct Launch {
    runtime: PlayerRuntime,
    progress: DesktopProgress,
    store: SaveStore,
    stats: DesktopHostStats,
}
impl Launch {
    fn step(&mut self, action: &str) {
        self.try_step(action, false).unwrap();
    }
    fn try_step(&mut self, action: &str, fail_fast: bool) -> Result<()> {
        let tick = self.runtime.engine().tick();
        let events = count_events_at_tick(&self.runtime, tick);
        let mut input = InputState::default();
        if !action.is_empty() {
            input.actions.insert(action.into(), 1.);
        }
        self.runtime.step(input)?;
        dispatch_desktop_host_requests(
            &mut self.runtime,
            tick,
            events,
            HostRequestSink {
                store: &self.store,
                app_id: fixture::APP,
                stats: &mut self.stats,
                progress: &mut self.progress,
                fail_fast,
            },
        )
    }
    fn finish_run(&mut self, score: u32) {
        for _ in 0..score {
            self.step("score");
        }
        self.step("finish");
    }
    fn record(&self) -> Record {
        self.runtime
            .engine()
            .world()
            .resource::<Record>()
            .unwrap()
            .clone()
    }
    fn report(&self) -> Value {
        self.progress.report()
    }
    fn load_quick(&mut self) {
        self.runtime = self.runtime.read_slot(&self.store, fixture::APP).unwrap();
        self.progress.runtime_replaced(&self.runtime, &self.store);
    }
}
fn record(runs: u32, best: u32) -> Record {
    Record { runs, best }
}

#[test]
fn the_second_launch_starts_with_the_record_of_the_first() {
    isolated(|| {
        let game = Game::new();
        let mut first = game.play(2);
        assert_eq!(first.report()["start"], "empty");
        first.finish_run(4);
        assert_eq!((first.stats.progress_saves, first.stats.failed), (1, 0));
        assert!(!game.slot(PREVIOUS).exists());

        let mut second = game.play(2);
        assert_eq!(second.record(), record(1, 4));
        // A fresh entry: tick 0, a new run, and startup already saw the record.
        assert_eq!(second.runtime.engine().tick(), 0);
        assert_eq!(
            second.runtime.engine().world().resource::<Run>(),
            Some(&Run {
                score: 0,
                runs_at_startup: 1
            })
        );
        let report = second.report();
        assert_eq!(report["start"], "restored");
        assert_eq!(report["restored_from"], "auto");
        assert_eq!(report["preparation_hash"].as_str().unwrap().len(), 64);
        assert_eq!(report["fallbacks"], json!([]));
        assert_eq!(
            second.runtime.engine().validation_policy(),
            engine_core::ValidationPolicy::for_build()
        );
        second.finish_run(2);
        assert_eq!(data_of(&game.slot(AUTO)), json!({"runs":2,"best":4}));
        assert_eq!(data_of(&game.slot(PREVIOUS)), json!({"runs":1,"best":4}));
        assert!(game.kept().is_empty());
    });
}

#[test]
fn requests_of_one_tick_save_once_and_an_unchanged_record_is_not_written() {
    isolated(|| {
        let game = Game::new();
        let mut run = game.play(2);
        run.finish_run(1);
        run.finish_run(1);
        let auto = fs::read(game.slot(AUTO)).unwrap();
        let previous = fs::read(game.slot(PREVIOUS)).unwrap();
        run.step("save");
        let report = run.report();
        assert_eq!(report["requests"], 4);
        assert_eq!(
            (&report["writes"], &report["unchanged"]),
            (&json!(2), &json!(1))
        );
        assert_eq!((run.stats.executed, run.stats.progress_saves), (3, 2));
        assert_eq!(fs::read(game.slot(AUTO)).unwrap(), auto);
        assert_eq!(fs::read(game.slot(PREVIOUS)).unwrap(), previous);
        // Nor after a relaunch.
        let mut again = game.play(2);
        again.step("save");
        assert_eq!(again.report()["unchanged"], 1);
        assert_eq!(fs::read(game.slot(PREVIOUS)).unwrap(), previous);
    });
}

#[test]
fn a_game_without_a_contract_reads_nothing_and_its_request_fails_clearly() {
    isolated(|| {
        fixture::set_contract(false);
        let game = Game::new();
        let package = game.package(2, false);
        // A save directory that cannot be opened: only a game with a contract looks at it.
        fs::write(game.data(), b"not a directory").unwrap();
        let args = ["--data-dir", game.data().to_str().unwrap()].map(str::to_owned);
        let options = parse_args(args).unwrap();
        let fresh = PlayerRuntime::from_package(&package).unwrap();
        let before = fresh.observation().unwrap();
        let (runtime, progress) =
            DesktopProgress::launch(&package, fresh, &options, &|_| unreachable!()).unwrap();
        assert_eq!(runtime.observation().unwrap(), before);
        assert_eq!(progress.report(), Value::Null);

        fs::remove_file(game.data()).unwrap();
        let mut run = game.launch(&package, &[]);
        run.finish_run(0);
        assert_eq!((run.stats.failed, run.stats.executed), (1, 0));
        let error = run.stats.last_error.clone().unwrap();
        assert!(
            error.contains("has not registered durable progress"),
            "{error}"
        );
        assert!(run.try_step("finish", true).is_err());
        assert!(!game.slot(AUTO).exists());
    });
}

#[test]
fn a_corrupt_auto_falls_to_previous_and_its_bytes_are_kept() {
    isolated(|| {
        let game = Game::new();
        let mut run = game.play(2);
        run.finish_run(3);
        run.finish_run(5);
        fs::write(game.slot(AUTO), b"torn write").unwrap();

        let mut next = game.play(2);
        assert_eq!(next.record(), record(1, 3));
        let report = next.report();
        assert_eq!(report["restored_from"], "previous");
        assert_eq!(report["fallbacks"][0]["slot"], "auto");
        assert_eq!(report["kept"], 1);
        assert_eq!(game.kept(), [b"torn write"]);
        // The rest of the store works again, and the good record is not rotated away.
        next.runtime.write_slot(&next.store, fixture::APP).unwrap();
        next.finish_run(9);
        assert_eq!(data_of(&game.slot(AUTO)), json!({"runs":2,"best":9}));
        assert_eq!(data_of(&game.slot(PREVIOUS)), json!({"runs":1,"best":3}));
        assert_eq!(game.kept().len(), 1);
    });
}

#[test]
fn two_unreadable_slots_start_fresh_with_both_kept() {
    isolated(|| {
        let game = Game::new();
        let mut run = game.play(2);
        run.finish_run(1);
        run.finish_run(1);
        // One torn file, and one record of another game under this game's slot name.
        fs::write(game.slot(AUTO), b"torn").unwrap();
        let foreign = fs::read_to_string(game.slot(PREVIOUS))
            .unwrap()
            .replace(fixture::GAME, "games.another-game");
        fs::write(game.slot(PREVIOUS), &foreign).unwrap();

        let mut next = game.play(2);
        assert_eq!(next.record(), record(0, 0));
        let report = next.report();
        assert_eq!(report["start"], "rejected");
        assert_eq!(report["fallbacks"].as_array().unwrap().len(), 2);
        assert_eq!(game.kept(), [b"torn".to_vec(), foreign.into_bytes()]);
        next.finish_run(2);
        assert_eq!(data_of(&game.slot(AUTO)), json!({"runs":1,"best":2}));
        assert_eq!(game.play(2).record(), record(1, 2));
    });
}

#[test]
fn a_newer_release_keeps_its_record_through_a_downgrade() {
    isolated(|| {
        let game = Game::new();
        game.play(2).finish_run(3);
        game.play(3).finish_run(7);
        let newer = fs::read(game.slot(AUTO)).unwrap();

        let older = game.play(2);
        let report = older.report();
        assert_eq!(report["restored_from"], "previous");
        assert!(
            report["fallbacks"][0]["reason"]
                .as_str()
                .unwrap()
                .starts_with("progress_future_version: ")
        );
        assert_eq!(older.record(), record(1, 3));
        // Until the older release saves, going forward again loses nothing.
        assert_eq!(fs::read(game.slot(AUTO)).unwrap(), newer);
        assert_eq!(game.play(3).record(), record(2, 7));

        let mut older = game.play(2);
        older.finish_run(4);
        assert_eq!(game.kept(), [newer]);
        assert_eq!(data_of(&game.slot(AUTO)), json!({"runs":2,"best":4}));
        assert_eq!(data_of(&game.slot(PREVIOUS)), json!({"runs":1,"best":3}));
    });
}

#[test]
fn a_record_migrates_at_launch_and_a_failed_migration_is_kept() {
    isolated(|| {
        let game = Game::new();
        game.play(1).finish_run(3);
        assert_eq!(data_of(&game.slot(AUTO)), json!({"runs":1}));
        let mut upgraded = game.play(2);
        let report = upgraded.report();
        assert_eq!(report["source_schema_version"], 1);
        assert_eq!(report["target_schema_version"], 2);
        assert_eq!(upgraded.record(), record(1, 0));
        // The launch wrote nothing; the first save keeps the old record as `previous`.
        assert_eq!(data_of(&game.slot(AUTO)), json!({"runs":1}));
        upgraded.finish_run(6);
        assert_eq!(data_of(&game.slot(AUTO)), json!({"runs":2,"best":6}));
        assert_eq!(data_of(&game.slot(PREVIOUS)), json!({"runs":1}));

        let game = Game::new();
        let mut old = game.play(1);
        for _ in 0..13 {
            old.finish_run(0);
        }
        fs::remove_file(game.slot(PREVIOUS)).unwrap();
        let unlucky = fs::read(game.slot(AUTO)).unwrap();
        let mut upgraded = game.play(2);
        let report = upgraded.report();
        assert_eq!(report["start"], "rejected");
        assert!(
            report["fallbacks"][0]["reason"]
                .as_str()
                .unwrap()
                .contains("13 cannot be migrated")
        );
        assert_eq!(fs::read(game.slot(AUTO)).unwrap(), unlucky);
        upgraded.finish_run(1);
        assert_eq!(game.kept(), [unlucky]);
    });
}

#[test]
fn a_rejected_candidate_and_a_wrong_checksum_fall_back() {
    isolated(|| {
        let game = Game::new();
        let mut run = game.play(2);
        run.finish_run(1);
        run.finish_run(2);
        let package = game.package(2, false);
        let next = game.launch_admitting(&package, &[], &|candidate| {
            let record = candidate.engine().world().resource::<Record>().unwrap();
            if record.runs == 2 {
                Err("the scene refuses this record".into())
            } else {
                Ok(())
            }
        });
        assert_eq!(next.record(), record(1, 1));
        assert_eq!(
            next.report()["fallbacks"],
            json!([{"slot":"auto","reason":"the scene refuses this record"}])
        );

        // The store checks revisions, the runtime checksums: such a record stays until replaced.
        let mut item: Value = serde_json::from_slice(&fs::read(game.slot(AUTO)).unwrap()).unwrap();
        let mut save: Value = serde_json::from_str(item["json"].as_str().unwrap()).unwrap();
        save["data"]["best"] = json!(999);
        let text = save.to_string();
        item["revision"] = json!(crate::digest(text.as_bytes()));
        item["json"] = json!(text);
        let edited = serde_json::to_vec(&item).unwrap();
        fs::write(game.slot(AUTO), &edited).unwrap();
        let mut next = game.play(2);
        assert_eq!(next.record(), record(1, 1));
        assert!(game.kept().is_empty());
        next.finish_run(3);
        assert_eq!(game.kept(), [edited]);
    });
}

#[test]
fn a_restored_run_uses_the_seed_of_the_run_that_saved() {
    isolated(|| {
        let game = Game::new();
        let mut run = game.play(2);
        assert_eq!(run.runtime.engine().seed(), 1);
        run.finish_run(1);
        // Every desktop launch uses seed 1, so a restored one changes nothing.
        let next = game.play(2);
        assert_eq!(
            (next.runtime.engine().seed(), &next.report()["seed"]),
            (1, &json!(1))
        );

        // An envelope written under another seed brings that seed.
        let read = read_progress(
            &next.store,
            &progress_slot_id(fixture::APP, fixture::GAME, AUTO),
        );
        let Some(Revision::Known(revision)) = read.revision else {
            panic!("a readable auto slot");
        };
        let mut save = read.save.unwrap().1;
        save.seed = 41;
        save.checksum = save.digest().unwrap();
        let json = serde_json::to_string(&save).unwrap();
        next.store
            .execute(crate::StorageRequest::Put {
                item: progress_item(fixture::APP, AUTO, &save, &json, "test".into()),
                expected_revision: crate::SlotRevisionGuard::Expected(revision),
            })
            .unwrap();
        let mut next = game.play(2);
        assert_eq!(next.runtime.engine().seed(), 41);
        assert_eq!(next.report()["seed"], 41);
        next.finish_run(1);
        assert_eq!(game.play(2).runtime.engine().seed(), 41);
    });
}

#[test]
fn a_world_restores_into_its_entry_scene_and_a_save_waits_for_a_transition() {
    isolated(|| {
        let game = Game::new();
        let package = game.package(2, true);
        let mut run = game.launch(&package, &[]);
        run.finish_run(2);
        assert_eq!(run.stats.progress_saves, 1);
        // The game finishes a run and leaves the scene in the same tick.
        let tick = run.runtime.engine().tick();
        let input = InputState {
            actions: [("finish".to_owned(), 1.), ("travel".to_owned(), 1.)].into(),
            messages: Vec::new(),
        };
        run.runtime.step(input).unwrap();
        let sink = |run: &mut Launch, tick| {
            dispatch_desktop_host_requests(
                &mut run.runtime,
                tick,
                0,
                HostRequestSink {
                    store: &run.store,
                    app_id: fixture::APP,
                    stats: &mut run.stats,
                    progress: &mut run.progress,
                    fail_fast: true,
                },
            )
            .unwrap();
        };
        sink(&mut run, tick);
        assert_eq!((run.stats.progress_saves, run.stats.failed), (1, 0));
        // An exit now cannot save it, and says so.
        let error = run.progress.finish(&run.runtime, &run.store).unwrap_err();
        assert!(error.contains("transition was still pending"));
        assert_eq!(run.report()["waiting"], true);

        let PlayerRuntime::World(world) = &mut run.runtime else {
            panic!("a world package");
        };
        world.activate_pending().unwrap();
        let level = world.active_scene().to_owned();
        run.step("");
        assert_eq!(run.stats.progress_saves, 2);
        assert_eq!(data_of(&game.slot(AUTO)), json!({"runs":2,"best":2}));
        assert!(!run.progress.finish(&run.runtime, &run.store).unwrap());

        let next = game.launch(&package, &[]);
        assert_eq!(next.record(), record(2, 2));
        let PlayerRuntime::World(world) = &next.runtime else {
            panic!("a world package");
        };
        assert_ne!(world.active_scene(), level);
        assert_eq!(next.report()["restored_from"], "auto");
    });
}

#[test]
fn a_scripted_run_restores_only_when_asked() {
    isolated(|| {
        let game = Game::new();
        game.play(2).finish_run(5);
        let player_record = fs::read(game.slot(AUTO)).unwrap();
        let package = game.package(2, false);
        let script = ["--script", "tape.json", "--report", "report.json"];

        let mut fresh = game.launch(&package, &script);
        assert_eq!(fresh.report()["start"], "not_requested");
        assert_eq!(fresh.record(), record(0, 0));
        let repeat = game.launch(&package, &script);
        assert_eq!(
            fresh.runtime.observation().unwrap(),
            repeat.runtime.observation().unwrap()
        );
        // Its save keeps the record it did not read.
        fresh.finish_run(1);
        assert_eq!(game.kept(), [player_record]);

        let asked = [&script[..], &["--restore-progress"]].concat();
        assert_eq!(game.launch(&package, &asked).record(), record(1, 1));

        // An interactive launch may start fresh too.
        let skipped = game.launch(&package, &["--fresh-progress"]);
        assert_eq!(skipped.record(), record(0, 0));
        assert_eq!(skipped.report()["start"], "not_requested");
    });
}

#[test]
fn a_run_without_its_own_save_directory_or_in_coop_touches_no_slot() {
    isolated(|| {
        let script = ["--script", "tape.json", "--report", "report.json"];
        let access = |args: &[&str]| Access::of(&options(args).unwrap());
        assert_eq!(access(&[]), Access::Restore);
        assert_eq!(access(&["--fresh-progress"]), Access::Fresh);
        assert_eq!(access(&["--restore-progress"]), Access::Restore);
        assert_eq!(access(&script), Access::Detached);
        assert_eq!(
            access(&[&script[..], &["--data-dir", "saves"]].concat()),
            Access::Fresh
        );
        let coop = Options {
            coop: Some(
                CoopJoinConfig::new(
                    "127.0.0.1:45100".parse().unwrap(),
                    "alice".into(),
                    "progress-coop-secret-alice-000000000000000".into(),
                    2,
                )
                .unwrap(),
            ),
            ..Options::default()
        };
        assert_eq!(Access::of(&coop), Access::Detached);

        let game = Game::new();
        let package = game.package(2, false);
        let fresh = PlayerRuntime::from_package(&package).unwrap();
        let (runtime, progress) =
            DesktopProgress::launch(&package, fresh, &coop, &|_| unreachable!()).unwrap();
        let mut run = Launch {
            runtime,
            progress,
            store: SaveStore::open(&game.data(), fixture::APP).unwrap(),
            stats: DesktopHostStats::default(),
        };
        run.finish_run(1);
        assert_eq!(run.report()["not_stored"], 1);
        assert_eq!(run.report()["stores"], false);
        assert_eq!((run.stats.failed, run.stats.progress_saves), (0, 0));
        assert!(!game.slot(AUTO).exists());
    });
}

#[test]
fn an_exact_load_of_an_older_record_keeps_the_newer_one() {
    isolated(|| {
        let game = Game::new();
        let mut run = game.play(2);
        run.finish_run(1);
        run.runtime.write_slot(&run.store, fixture::APP).unwrap();
        // The quick save holds the record on disk: loading it changes no ownership.
        run.load_quick();
        run.finish_run(8);
        assert!(game.kept().is_empty());
        let newer = fs::read(game.slot(AUTO)).unwrap();
        let previous = fs::read(game.slot(PREVIOUS)).unwrap();

        run.load_quick();
        assert_eq!(run.record(), record(1, 1));
        // The load itself writes nothing.
        assert_eq!(fs::read(game.slot(AUTO)).unwrap(), newer);
        run.finish_run(2);
        assert_eq!(data_of(&game.slot(AUTO)), json!({"runs":2,"best":2}));
        assert_eq!(game.kept(), [newer]);
        assert_eq!(fs::read(game.slot(PREVIOUS)).unwrap(), previous);
        // From here on the run owns the slot again.
        run.finish_run(3);
        assert_eq!(game.kept().len(), 1);
        assert_eq!(data_of(&game.slot(PREVIOUS)), json!({"runs":2,"best":2}));
    });
}

#[test]
fn a_scene_hot_reload_enters_with_the_saved_record() {
    isolated(|| {
        let game = Game::new();
        game.play(2).finish_run(6);
        let mut run = game.play(2);
        run.step("score");
        let candidate = run
            .runtime
            .hot_reload_candidate(fixture::scene(), run.progress.record())
            .unwrap();
        run.runtime = candidate;
        run.progress.runtime_replaced(&run.runtime, &run.store);
        assert_eq!(run.record(), record(1, 6));
        assert_eq!(run.runtime.engine().tick(), 0);
        run.finish_run(1);
        assert_eq!(data_of(&game.slot(AUTO)), json!({"runs":2,"best":6}));
        assert!(game.kept().is_empty());
    });
}

#[test]
fn contradictory_progress_flags_are_refused() {
    let script = ["--script", "tape.json", "--report", "report.json"];
    assert!(options(&["--restore-progress", "--fresh-progress"]).is_err());
    assert!(options(&["--restore-progress", "--verify"]).is_err());
    assert!(options(&["--fresh-progress", "--verify"]).is_err());
    let restore = [&script[..], &["--restore-progress"]].concat();
    assert!(options(&restore).unwrap_err().contains("--data-dir"));
    for flags in [
        [&restore[..], &["--data-dir", "saves"]].concat(),
        [&restore[..], &["--data-dir", "saves", "--offscreen"]].concat(),
        [&script[..], &["--fresh-progress"]].concat(),
    ] {
        options(&flags).unwrap();
    }
    let temp = tempfile::tempdir().unwrap();
    let ticket = temp.path().join("alice.ticket");
    fs::write(&ticket, "desktop-progress-secret-alice-0000000000000000\n").unwrap();
    for (join, address) in [
        ("--coop-join", "127.0.0.1:1"),
        ("--udp-join", "127.0.0.1:1"),
    ] {
        for flag in ["--restore-progress", "--fresh-progress"] {
            let error = options(&[
                join,
                address,
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket.to_str().unwrap(),
                flag,
            ])
            .unwrap_err();
            assert!(error.contains("co-op"), "{error}");
        }
    }
}
