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
use fixture::{Record, Run, Startup};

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
    fn kept_names(&self) -> Vec<String> {
        let directory = self.data().join("progress-kept").join(fixture::APP);
        let mut names: Vec<_> = fs::read_dir(directory)
            .map(|entries| {
                entries
                    .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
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
        self.progress.before_step(&self.store);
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
        let loaded = self.runtime.read_slot(&self.store, fixture::APP).unwrap();
        self.replace(loaded);
    }
    /// `Player::replace_runtime`.
    fn replace(&mut self, runtime: PlayerRuntime) {
        let outcome = self.progress.before_replace(&self.runtime, &self.store);
        self.settle(outcome);
        self.runtime = runtime;
        self.progress.runtime_replaced(&self.runtime, &self.store);
    }
    fn finish(&mut self) -> Option<Result<bool>> {
        self.progress.finish(&self.runtime, &self.store, false)
    }
    fn settle(&mut self, outcome: Option<Result<bool>>) {
        HostRequestSink {
            store: &self.store,
            app_id: fixture::APP,
            stats: &mut self.stats,
            progress: &mut self.progress,
            fail_fast: false,
        }
        .settle(outcome)
        .unwrap();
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
        // An end now cannot save it, and says so.
        let error = run.progress.flush(&run.runtime, &run.store);
        let error = error.unwrap().unwrap_err();
        assert!(error.contains("transition was still pending"));

        let PlayerRuntime::World(world) = &mut run.runtime else {
            panic!("a world package");
        };
        world.activate_pending().unwrap();
        let level = world.active_scene().to_owned();
        run.step("");
        assert_eq!(run.stats.progress_saves, 2);
        assert_eq!(data_of(&game.slot(AUTO)), json!({"runs":2,"best":2}));
        assert!(run.finish().is_none());
        assert_eq!(run.report()["waiting"], false);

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
            .hot_reload_candidate_with(fixture::scene(), run.progress.record())
            .unwrap();
        run.replace(candidate);
        assert_eq!(run.record(), record(1, 6));
        assert_eq!(run.runtime.engine().tick(), 0);
        run.finish_run(1);
        assert_eq!(data_of(&game.slot(AUTO)), json!({"runs":2,"best":6}));
        assert!(game.kept().is_empty());
    });
}

#[test]
fn slots_the_launch_refused_are_both_kept_when_the_run_replaces_them() {
    isolated(|| {
        let game = Game::new();
        let mut run = game.play(2);
        run.finish_run(1);
        run.finish_run(2);
        let auto = fs::read(game.slot(AUTO)).unwrap();
        let previous = fs::read(game.slot(PREVIOUS)).unwrap();
        // Both pass `progress::prepare`; the new release refuses what it builds from them.
        let package = game.package(2, false);
        let mut next = game.launch_admitting(&package, &[], &|_| {
            Err("the scene refuses any record".into())
        });
        assert_eq!(next.report()["start"], "rejected");
        next.finish_run(3);
        assert_eq!(game.kept(), std::slice::from_ref(&auto));
        next.finish_run(4);
        assert_eq!(game.kept(), [auto, previous]);
        assert_eq!(
            game.kept_names(),
            [
                "000001-auto-unrestorable.json",
                "000002-previous-unrestorable.json"
            ]
        );
        next.finish_run(5);
        assert_eq!(game.kept().len(), 2);
    });
}

#[test]
fn a_panic_while_a_record_is_admitted_rejects_the_slot() {
    isolated(|| {
        let game = Game::new();
        game.play(2).finish_run(1);
        let auto = fs::read(game.slot(AUTO)).unwrap();
        fixture::set_startup(Startup::Panic);
        let mut next = game.play(2);
        assert_eq!(next.record(), record(0, 0));
        let reason = next.report()["fallbacks"][0]["reason"].clone();
        assert_eq!(reason, "the game panicked: startup cannot take a record");
        next.finish_run(2);
        assert_eq!(game.kept(), [auto]);
    });
}

#[test]
fn a_record_that_ends_two_launches_in_their_first_ticks_is_skipped() {
    isolated(|| {
        let game = Game::new();
        let mut run = game.play(2);
        for _ in 0..fixture::CRASHING_RUNS {
            run.finish_run(0);
        }
        let crash = |mut launch: Launch| {
            assert_eq!(launch.record().runs, fixture::CRASHING_RUNS);
            let step = catch_unwind(AssertUnwindSafe(|| launch.step("")));
            assert!(step.is_err());
        };
        let package = game.package(2, false);
        // A scripted run neither writes nor reads the mark: it is the same every time.
        let script = [
            "--script",
            "t.json",
            "--report",
            "r.json",
            "--restore-progress",
        ];
        for _ in 0..3 {
            crash(game.launch(&package, &script));
        }
        crash(game.play(2));
        crash(game.play(2));
        let mut third = game.play(2);
        assert_eq!(third.record().runs, fixture::CRASHING_RUNS - 1);
        let reason = third.report()["fallbacks"][0]["reason"].clone();
        assert!(reason.as_str().unwrap().contains("the last 2 launches"));
        // The skip outlives a good launch that saved nothing, and the flag overrides it.
        for _ in 0..TRIAL_STEPS {
            third.step("");
        }
        assert_eq!(game.play(2).report()["restored_from"], "previous");
        assert_eq!(
            game.launch(&package, &["--restore-progress"]).report()["restored_from"],
            "auto"
        );
        // Another release tries it again.
        assert_eq!(game.play(3).report()["restored_from"], "auto");
        let unlucky = fs::read(game.slot(AUTO)).unwrap();
        let mut run = game.play(2);
        run.finish_run(1);
        assert_eq!(game.kept(), [unlucky]);
    });
}

#[test]
fn a_launch_that_ran_or_closed_leaves_no_mark() {
    isolated(|| {
        let game = Game::new();
        game.play(2).finish_run(1);
        let marks = || {
            fs::read_dir(game.data())
                .unwrap()
                .filter(|entry| {
                    let name = entry.as_ref().unwrap().file_name();
                    name.to_string_lossy().ends_with(".launches")
                })
                .count()
        };
        assert_eq!(marks(), 0);
        let mut run = game.play(2);
        assert_eq!(marks(), 0);
        run.step("");
        assert_eq!(marks(), 1);
        for _ in 1..TRIAL_STEPS {
            run.step("");
        }
        assert_eq!(marks(), 0);
        for _ in 0..4 {
            let mut closed = game.play(2);
            closed.step("");
            assert!(closed.finish().is_none());
        }
        assert_eq!(marks(), 0);
        assert_eq!(game.play(2).report()["restored_from"], "auto");
    });
}

#[test]
fn a_startup_that_resets_the_record_cannot_wipe_it_unseen() {
    isolated(|| {
        let game = Game::new();
        let mut run = game.play(2);
        run.finish_run(7);
        assert_eq!(run.report()["changed_at_startup"], false);
        let good = fs::read(game.slot(AUTO)).unwrap();
        fixture::set_startup(Startup::Reset);
        let mut next = game.play(2);
        let report = next.report();
        assert_eq!(report["start"], "restored");
        assert_eq!(report["changed_at_startup"], true);
        for _ in 0..3 {
            next.finish_run(0);
        }
        assert_eq!(game.kept(), [good]);
        assert_eq!(game.kept_names(), ["000001-auto-startup.json"]);
        // The same from `previous`, which a second save would rotate away.
        let game = Game::new();
        fixture::set_startup(Startup::Keep);
        let mut run = game.play(2);
        run.finish_run(7);
        run.finish_run(8);
        fs::remove_file(game.slot(AUTO)).unwrap();
        let good = fs::read(game.slot(PREVIOUS)).unwrap();
        fixture::set_startup(Startup::Reset);
        let mut next = game.play(2);
        next.finish_run(0);
        next.finish_run(0);
        assert_eq!(game.kept(), [good]);
    });
}

#[test]
fn a_save_the_disk_refused_is_tried_again_and_at_the_end() {
    isolated(|| {
        let game = Game::new();
        let mut run = game.play(2);
        // A directory in place of the lock file: nothing can be locked or written.
        let lock = game.data().join(".lock");
        let block = || {
            fs::remove_file(&lock).ok();
            fs::create_dir(&lock).unwrap();
        };
        block();
        run.finish_run(1);
        assert_eq!((run.stats.failed, run.stats.progress_saves), (1, 0));
        for _ in 0..RETRY_STEPS {
            run.step("");
        }
        let report = run.report();
        // Reported once, tried twice.
        assert_eq!(
            (&report["failed_attempts"], run.stats.failed),
            (&json!(2), 1)
        );
        fs::remove_dir(&lock).unwrap();
        for _ in 0..RETRY_STEPS {
            run.step("");
        }
        assert_eq!(run.stats.progress_saves, 1);
        assert_eq!(data_of(&game.slot(AUTO)), json!({"runs":1,"best":1}));

        // The newest state wins, and an exit does not wait for the interval.
        block();
        run.finish_run(2);
        run.finish_run(3);
        fs::remove_dir(&lock).unwrap();
        let outcome = run.finish();
        assert_eq!(outcome, Some(Ok(true)));
        assert_eq!(data_of(&game.slot(AUTO)), json!({"runs":3,"best":3}));
        assert_eq!(run.report()["waiting"], false);
        assert!(run.finish().is_none());

        let mut run = game.play(2);
        block();
        run.finish_run(9);
        assert!(run.finish().unwrap().is_err());
        assert_eq!(run.report()["waiting"], true);
    });
}

#[test]
fn a_save_that_waits_is_made_before_a_load_replaces_its_run() {
    isolated(|| {
        let game = Game::new();
        let mut run = game.play(2);
        run.runtime.write_slot(&run.store, fixture::APP).unwrap();
        let lock = game.data().join(".lock");
        fs::remove_file(&lock).unwrap();
        fs::create_dir(&lock).unwrap();
        run.finish_run(6);
        assert_eq!(run.stats.progress_saves, 0);
        fs::remove_dir(&lock).unwrap();
        run.load_quick();
        assert_eq!(run.stats.progress_saves, 1);
        assert_eq!(run.record(), record(0, 0));
        assert_eq!(data_of(&game.slot(AUTO)), json!({"runs":1,"best":6}));

        // One that cannot be made is counted, not dropped.
        let package = game.package(2, true);
        let mut world = game.launch(&package, &["--fresh-progress"]);
        world
            .runtime
            .write_slot(&world.store, fixture::APP)
            .unwrap();
        let input = InputState {
            actions: [("travel".to_owned(), 1.)].into(),
            messages: Vec::new(),
        };
        world.runtime.step(input).unwrap();
        world.progress.request("Run".into());
        world.load_quick();
        assert_eq!(world.stats.failed, 1);
        let error = world.stats.last_error.clone().unwrap();
        assert!(error.contains("transition was still pending"), "{error}");
    });
}

#[cfg(unix)]
#[test]
fn an_intact_record_that_cannot_be_opened_stays_in_its_slot() {
    use std::os::unix::fs::PermissionsExt;
    isolated(|| {
        let game = Game::new();
        let mut run = game.play(2);
        run.finish_run(1);
        run.finish_run(2);
        let auto = game.slot(AUTO);
        let intact = fs::read(&auto).unwrap();
        let mode = |mode| fs::set_permissions(&auto, fs::Permissions::from_mode(mode)).unwrap();
        mode(0o000);
        if fs::read(&auto).is_ok() {
            return; // A superuser opens it anyway.
        }
        let mut next = game.play(2);
        assert_eq!(next.report()["restored_from"], "previous");
        assert!(auto.exists() && game.kept().is_empty());
        // The cause passed: the next launch has it back.
        mode(0o600);
        assert_eq!(game.play(2).record(), record(2, 2));
        // It did not: the save waits once, then moves the file aside rather than never saving.
        mode(0o000);
        next.finish_run(5);
        assert_eq!((next.stats.failed, next.stats.progress_saves), (1, 0));
        assert_eq!(next.finish(), Some(Ok(true)));
        assert_eq!(data_of(&auto), json!({"runs":2,"best":5}));
        let kept = game.data().join("progress-kept").join(fixture::APP);
        let kept = kept.join(&game.kept_names()[0]);
        fs::set_permissions(&kept, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(fs::read(kept).unwrap(), intact);
    });
}

#[test]
fn a_newer_envelope_stays_for_the_build_that_wrote_it() {
    isolated(|| {
        let game = Game::new();
        let mut run = game.play(2);
        run.finish_run(1);
        run.finish_run(2);
        let mut item: Value = serde_json::from_slice(&fs::read(game.slot(AUTO)).unwrap()).unwrap();
        let mut save: Value = serde_json::from_str(item["json"].as_str().unwrap()).unwrap();
        save["version"] = json!(3);
        save["later"] = json!({"unknown":true});
        let text = save.to_string();
        item["revision"] = json!(crate::digest(text.as_bytes()));
        item["json"] = json!(text);
        let newer = serde_json::to_vec(&item).unwrap();
        fs::write(game.slot(AUTO), &newer).unwrap();

        let mut next = game.play(2);
        let report = next.report();
        assert_eq!(report["restored_from"], "previous");
        assert_eq!(
            report["fallbacks"][0]["reason"],
            "Written by a newer engine: progress envelope version 3"
        );
        assert_eq!(fs::read(game.slot(AUTO)).unwrap(), newer);
        // It blocks no other save, and is kept when this run replaces it.
        next.runtime.write_slot(&next.store, fixture::APP).unwrap();
        next.finish_run(3);
        assert_eq!(game.kept(), [newer]);
    });
}

#[test]
fn a_kept_record_comes_back_by_name() {
    isolated(|| {
        let game = Game::new();
        let mut run = game.play(2);
        run.finish_run(1);
        run.runtime.write_slot(&run.store, fixture::APP).unwrap();
        run.finish_run(8);
        run.load_quick();
        run.finish_run(2);
        assert_eq!(game.kept_names(), ["000001-auto-quick-load.json"]);
        let rolled_back = fs::read(game.slot(AUTO)).unwrap();

        let package = game.package(2, false);
        let flags = ["--restore-kept", "000001-auto-quick-load.json"];
        let mut back = game.launch(&package, &flags);
        assert_eq!(back.record(), record(2, 8));
        assert_eq!(back.report()["restored_from"], "kept");
        back.step("");
        assert_eq!(back.stats.progress_saves, 1);
        assert_eq!(game.kept()[1], rolled_back);
        assert_eq!(game.kept_names()[1], "000002-auto-replaced.json");
        assert_eq!(game.play(2).record(), record(2, 8));

        // Asked for by name, a record that cannot be restored ends the launch.
        let mut args = vec!["--data-dir".to_owned(), game.data().display().to_string()];
        args.extend(["--restore-kept", "000009-auto-startup.json"].map(str::to_owned));
        let options = parse_args(args).unwrap();
        let fresh = PlayerRuntime::from_package(&package).unwrap();
        let error = DesktopProgress::launch(&package, fresh, &options, &|_| Ok(()))
            .err()
            .unwrap();
        assert!(error.starts_with("--restore-kept 000009-auto-startup.json: "));
    });
}

#[test]
fn a_game_that_saves_every_tick_is_told_once() {
    isolated(|| {
        let game = Game::new();
        let mut run = game.play(2);
        for _ in 1..FREQUENT_WRITES {
            run.finish_run(0);
        }
        assert_eq!(run.report()["too_frequent"], false);
        run.finish_run(0);
        assert_eq!(run.report()["too_frequent"], true);
        let mut run = game.play(2);
        for _ in 0..FREQUENT_WRITES {
            run.finish_run(0);
            for _ in 0..FREQUENT_STEPS {
                run.step("");
            }
        }
        assert_eq!(run.report()["too_frequent"], false);
    });
}

#[test]
fn contradictory_progress_flags_are_refused() {
    let script = ["--script", "tape.json", "--report", "report.json"];
    assert!(options(&["--restore-progress", "--fresh-progress"]).is_err());
    assert!(options(&["--restore-progress", "--verify"]).is_err());
    assert!(options(&["--fresh-progress", "--verify"]).is_err());
    let name = "000001-auto-quick-load.json";
    assert!(options(&["--restore-kept", name, "--verify"]).is_err());
    assert!(options(&["--restore-kept", name, "--fresh-progress"]).is_err());
    assert!(options(&[&script[..], &["--restore-kept", name]].concat()).is_err());
    assert_eq!(
        options(&["--restore-kept", name]).unwrap().restore_kept,
        Some(name.into())
    );
    for bad in [
        "../000001-auto-quick-load.json",
        "000001-auto-../x.json",
        "000001-quick-quick-load.json",
        "auto-quick-load.json",
        "000001-auto.json",
    ] {
        assert!(options(&["--restore-kept", bad]).is_err(), "{bad}");
    }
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
