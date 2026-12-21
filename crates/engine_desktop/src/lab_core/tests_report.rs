use super::tests::{assert_start_to_start, builder, profile, request};
use super::*;
use engine_core::{InputState, ValidationPolicy};
use engine_runtime::Simulation;
use serde_json::{Value, json};
use std::{fs, path::Path};

/// EN-34's request field. Names no new item, so it compiles on main, where it fails: main
/// refuses the unknown `pacing` field.
#[test]
fn ei836_request_pacing_field() {
    let parse = |extra: Value| LabRequest::parse(&request(extra));
    for mode in ["soak", "play"] {
        let parsed = parse(json!({"mode": mode, "pacing": "active"})).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap()["pacing"], "active");
    }
    for extra in [json!({"pacing": "auto"}), json!({})] {
        let parsed = parse(extra).unwrap();
        assert!(
            serde_json::to_value(&parsed)
                .unwrap()
                .get("pacing")
                .is_none()
        );
    }
    let scenario = json!({"path": "scenarios/s.json", "sha256": "a".repeat(64)});
    for bad in [
        json!({"mode": "headless_profile", "scenario": scenario, "pacing": "active"}),
        json!({"mode": "fault", "fault": {"panic_after_s": 5}, "pacing": "active"}),
        json!({"pacing": "idle"}),
    ] {
        assert!(parse(bad.clone()).is_err(), "{bad}");
    }
    let active = parse(json!({"pacing": "active"})).unwrap();
    let report = ReportBuilder::new(&active, ReportInfo::default()).build(false);
    assert_eq!(
        (&report["host"]["pacing"], &report["frames"]["skipped"]),
        (&json!("active"), &json!(0))
    );
    let auto = parse(json!({})).unwrap();
    let report = ReportBuilder::new(&auto, ReportInfo::default()).build(false);
    assert_eq!(report["host"]["pacing"], "auto");
}

#[test]
fn touch_latency_overlay_and_lifecycle() {
    let mut b = builder();
    b.frame_begin(1_000_000, DT, 0.);
    b.add_touch(1_100_000);
    // A tick that started before the touch arrived does not complete it.
    b.tick_done(1_000_000, 1_300_000, true, true);
    // The next tick reflects it: latency is touch arrival to tick end.
    b.tick_done(1_400_000, 1_900_000, true, true);
    b.frame_end(2_000_000, 0.);
    b.add_overlay(3_000_000, OverlayEvent::Shown);
    b.add_overlay(3_100_000, OverlayEvent::Reward);
    b.add_overlay(3_200_000, OverlayEvent::Dismissed);
    b.frame_begin(4_000_000, DT, 0.);
    b.frame_end(4_100_000, 0.);
    b.add_lifecycle(5_000_000, Lifecycle::Suspended, 7);
    b.add_lifecycle(6_000_000, Lifecycle::Resumed, 7);
    // A fault message longer than the schema allows is cut at a character boundary.
    b.set_error("\u{e9}".repeat(MAX_ERROR_CHARS + 500));
    let report = b.build(true);
    assert_eq!(
        report["error"].as_str().unwrap().chars().count(),
        MAX_ERROR_CHARS
    );
    assert_eq!(report["touch_to_tick_ms"]["count"], 1);
    assert_eq!(report["touch_to_tick_ms"]["p95"], 0.8);
    assert_eq!(
        report["overlay"],
        json!([{"show": 1, "t_ms": 3.0, "dismissed_t_ms": 3.2, "reward_callbacks": 1, "frames_after_dismiss": 1}])
    );
    let events: Vec<_> = report["lifecycle"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["event"].as_str().unwrap(), e["tick"].as_u64().unwrap()))
        .collect();
    assert_eq!(
        events,
        [
            ("first_frame", 0),
            ("interactive", 0),
            ("suspended", 7),
            ("resumed", 7)
        ]
    );
    assert_eq!(report["complete"], true);
}

#[test]
fn report_stays_under_4_mib_with_every_series_full() {
    let mut b = builder();
    for i in 0..MAX_SERIES + 10 {
        b.add_sample(
            i as f64,
            Some(123.456 + i as f64 / 7.),
            Some("moderate"),
            Some(88.5),
        );
    }
    for i in 0..MAX_LIFECYCLE + 10 {
        b.add_lifecycle(i as u64 * 1_000_000, Lifecycle::Focused, i as u64);
    }
    for i in 0..MAX_SAVES + 10 {
        b.add_save(i as u64, "suspend", Some(1 << 20), 12.345, true);
    }
    for i in 0..MAX_CHECKPOINTS + 10 {
        b.add_checkpoint(i as u64 * 600, "f".repeat(64));
    }
    for i in 0..MAX_OVERLAYS + 10 {
        b.add_overlay(i as u64, OverlayEvent::Shown);
    }
    for i in 0..2 * MAX_TOUCH_SAMPLES as u64 {
        b.record_touch(1_000_000 + i * 977);
    }
    let report = b.build(true);
    let bytes = serde_json::to_vec(&report).unwrap();
    assert!(bytes.len() < MAX_REPORT_BYTES, "{} bytes", bytes.len());
    assert_eq!(
        report["series"]["t_s"].as_array().unwrap().len(),
        MAX_SERIES
    );
    assert_eq!(
        report["series"]["thermal"].as_array().unwrap().len(),
        MAX_SERIES
    );
    assert_eq!(
        report["lifecycle"].as_array().unwrap().len(),
        MAX_LIFECYCLE - 1,
        "one slot stays free"
    );
    assert_eq!(
        report["touch_to_tick_ms"]["samples"]
            .as_array()
            .unwrap()
            .len(),
        MAX_TOUCH_SAMPLES
    );
    assert_eq!(
        report["touch_to_tick_ms"]["count"],
        2 * MAX_TOUCH_SAMPLES as u64
    );
    b.add_lifecycle(1, Lifecycle::RunComplete, 0);
    assert_eq!(
        b.build(true)["lifecycle"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["event"],
        "run_complete"
    );
}

#[test]
fn atomic_writer_leaves_no_temporary_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut b = builder();
    for round in 0..3 {
        b.add_sample(round as f64, Some(100.), Some("none"), None);
        write_atomic(dir.path(), &b.build(round == 2)).unwrap();
        let report: Value =
            serde_json::from_slice(&fs::read(dir.path().join("report.json")).unwrap()).unwrap();
        assert_eq!(report["series"]["t_s"].as_array().unwrap().len(), round + 1);
    }
    write_atomic_bytes(dir.path(), "frames.bin", &b.frames_bin()).unwrap();
    let mut names: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["frames.bin", "report.json"]);
    // A failed write cleans up after itself.
    assert!(write_atomic_bytes(&dir.path().join("missing"), "report.json", b"{}").is_err());
    // The 4 MiB bound is enforced before anything is written.
    assert!(write_atomic(dir.path(), &json!({"pad": "x".repeat(MAX_REPORT_BYTES)})).is_err());
}

#[test]
fn a_completed_headless_run_leaves_the_files_the_checker_requires() {
    // check-lab-report.py wants frames.bin and full-report.json next to every complete report.
    let dir = tempfile::tempdir().unwrap();
    let mut b = builder();
    let headless = json!({"ticks": 600, "runs": 3, "passed": true});
    b.set_headless(headless.clone());
    write_headless_full_report(dir.path(), &headless).unwrap();
    write_atomic_bytes(dir.path(), "frames.bin", &b.frames_bin()).unwrap();
    write_atomic(dir.path(), &b.build(true)).unwrap();
    let mut names: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["frames.bin", "full-report.json", "report.json"]);
    let full: Value =
        serde_json::from_slice(&fs::read(dir.path().join("full-report.json")).unwrap()).unwrap();
    assert_eq!(full["headless"], headless);
    let report: Value =
        serde_json::from_slice(&fs::read(dir.path().join("report.json")).unwrap()).unwrap();
    assert_eq!(report["headless"], headless);
}

#[test]
fn pushed_input_files_are_checked_before_use() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("tapes")).unwrap();
    fs::write(dir.path().join("tapes/a.json"), b"{}").unwrap();
    let good = crate::digest(b"{}");
    assert_eq!(
        verify_input_file(dir.path(), "tapes/a.json", &good, "tape").unwrap(),
        b"{}"
    );
    assert_eq!(
        verify_input_file(dir.path(), "tapes/a.json", &"0".repeat(64), "tape"),
        Err("tape_sha256_mismatch".into())
    );
    assert_eq!(
        verify_input_file(dir.path(), "tapes/b.json", &good, "tape"),
        Err("tape_missing".into())
    );
    // Streaming and whole-buffer hashes agree, across more than one chunk.
    let big = vec![7u8; 200_000];
    fs::write(dir.path().join("big.bin"), &big).unwrap();
    assert_eq!(
        sha256_file(&dir.path().join("big.bin")).unwrap(),
        crate::digest(&big)
    );
}

#[test]
fn platform_parsers() {
    assert_eq!(
        parse_pss_kb("Rss:  100 kB\nPss:            2048 kB\nPss_Anon:       1 kB\n"),
        Some(2048)
    );
    assert_eq!(parse_pss_kb("Rss: 1 kB\n"), None);
    // Field 22 is the 20th after the command name, which may contain ") (".
    let stat = "123 (app (x) y) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 5000 0 0";
    assert_eq!(process_age_ms(stat, 100.5, 100), Some(50_500.));
    assert_eq!(
        process_age_ms(stat, 10.0, 100),
        None,
        "started after the boot clock's reading"
    );
    assert_eq!(android_thermal_name(3), Some("severe"));
    assert_eq!(android_thermal_name(-1), None);
    assert_eq!(ios_thermal_name(2), Some("serious"));
    assert_eq!(
        simulation_identity(
            &json!({"application_build": {"identities": {"simulation": "s"}}, "game_module_bindings": {"catalog_revision": "c"}})
        ),
        "s"
    );
    assert_eq!(
        simulation_identity(&json!({"game_module_bindings": {"catalog_revision": "c"}})),
        "c"
    );
    assert_eq!(simulation_identity(&json!({})), "unknown");
}

/// The sampler's schedule (the loop of `native/mobile/lab.rs`'s `Sampler`, with a simulated
/// clock): 1 Hz while running; after an 8 s freeze (the app backgrounded and suspended) one
/// sample on waking, then whole seconds again, and the report's `t_s` strictly increases.
#[test]
fn sampler_takes_one_sample_after_a_freeze() {
    let (mut slot, mut done, mut t) = (0u64, 0.0f64, Vec::new());
    while t.len() < 8 {
        // The thread wakes 0.4 ms after its slot, except that the process is frozen while it
        // waits for slot 3 and only runs again at 10.341 s.
        let wake = if slot == 3 {
            10.341
        } else {
            (slot as f64).max(done) + 0.0004
        };
        t.push(wake);
        done = wake + 0.0002; // the memory read
        slot = next_sample_slot(slot, done);
    }
    let t_ms: Vec<i64> = t.iter().map(|s| (s * 1000.).round() as i64).collect();
    assert_eq!(t_ms, [0, 1000, 2000, 10341, 11000, 12000, 13000, 14000]);
    // A wake-up just before a whole second does not sample twice in the same millisecond.
    assert_eq!(next_sample_slot(10, 10.9996), 12);
    assert_eq!(next_sample_slot(4, 4.0004), 5, "on time: the next second");

    let mut b = builder();
    for s in &t {
        b.add_sample(*s, Some(100.), Some("nominal"), None);
    }
    let series = b.build(true)["series"]["t_s"].clone();
    let series: Vec<f64> = series
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    assert!(series.windows(2).all(|w| w[0] < w[1]), "{series:?}");
}

/// The lab never changes simulation: stepping the Arena scene with `step_profiled` (what
/// `lab.step` calls) and with `step` (what the host calls without a request) on the same
/// seeded inputs gives equal checkpoint hashes at every checkpoint and at the end.
#[test]
fn checkpoint_hashes_are_identical_with_and_without_the_profiler() {
    let scene = include_str!("../../../../examples/arena.scene.json");
    let mut plain = Simulation::from_json(scene, 1, false).unwrap();
    let mut profiled = Simulation::from_json(scene, 1, false).unwrap();
    let mut report = builder();
    let started = std::time::Instant::now();
    let mut seed = 0x1234_5678_9ABC_DEF0u64;
    let mut next = move || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as u32
    };
    let hash = |engine: &engine_core::Engine| {
        engine_core::canonical_hash(&engine.checkpoint().unwrap()).unwrap()
    };
    let mut moved = false;
    for tick in 1..=600u64 {
        let mut input = InputState::default();
        let axis = |n: u32| (n % 3) as f32 - 1.;
        input.actions.insert("move_x".into(), axis(next()));
        input.actions.insert("move_z".into(), axis(next()));
        if next() % 11 == 0 {
            input.actions.insert("dash".into(), 1.);
        }
        moved |= input.actions.values().any(|v| *v != 0.);
        plain.engine_mut().step(input.clone()).unwrap();
        let mut clock = || started.elapsed().as_secs_f64() * 1000.;
        let (result, tick_profile) = profiled.engine_mut().step_profiled(input, &mut clock);
        result.unwrap();
        report.add_profile(&tick_profile);
        report.tick_done(0, 1, false, true);
        if tick.is_multiple_of(CHECKPOINT_EVERY_TICKS) || tick == 100 {
            assert_eq!(
                hash(plain.engine()),
                hash(profiled.engine()),
                "checkpoint at tick {tick}"
            );
        }
    }
    assert!(moved);
    assert_eq!(plain.engine().tick(), 600);
    assert_eq!(hash(plain.engine()), hash(profiled.engine()));
    assert_eq!(
        plain.engine().snapshot().unwrap(),
        profiled.engine().snapshot().unwrap()
    );
    let built = report.build(true);
    assert_eq!(built["ticks"]["completed"], 600);
    // The four phases every tick runs; the others only run when their feature is installed.
    for name in [
        "input_admission",
        "world_validation",
        "restore_validation",
        "presentation",
    ] {
        assert_eq!(
            built["phases_ms"][format!("phase.{name}")]["count"],
            600,
            "{name}"
        );
    }
}

/// The request scripts/device-lab/lab_request.py builds for `build --mode play --duration-s 45
/// --run-id spk2-emu-play` is read by this parser (the transport string is shared by both).
#[test]
fn python_built_request_parses() {
    let request = LabRequest::from_base64url(
        "eyJmb3JtYXQiOiJlbmdpbmUubGFiLXJlcXVlc3RAMSIsInJ1bl9pZCI6InNwazItZW11LXBsYXkiLCJtb2RlIjoicGxheSIsImR1cmF0aW9uX3MiOjQ1fQ",
    )
    .unwrap();
    assert_eq!(
        (request.run_id.as_str(), request.mode, request.duration_s),
        ("spk2-emu-play", LabMode::Play, 45)
    );
    let fault = LabRequest::from_base64url(
        "eyJmb3JtYXQiOiJlbmdpbmUubGFiLXJlcXVlc3RAMSIsInJ1bl9pZCI6InNwazItZW11LWZhdWx0IiwibW9kZSI6ImZhdWx0IiwiZHVyYXRpb25fcyI6NjAsImZhdWx0Ijp7InBhbmljX2FmdGVyX3MiOjV9fQ",
    )
    .unwrap();
    assert_eq!(fault.fault_plan(), Some((FaultKind::Panic, 5)));
    // `lab_request.py build --mode headless_profile --scenario headless-60-1.json --validation periodic:300`.
    let periodic = LabRequest::from_base64url(
        "eyJmb3JtYXQiOiJlbmdpbmUubGFiLXJlcXVlc3RAMSIsInJ1bl9pZCI6InB4MThjLXBlcmlvZGljIiwibW9kZSI6ImhlYWRsZXNzX3Byb2ZpbGUiLCJkdXJhdGlvbl9zIjo2MCwic2NlbmFyaW8iOnsic2hhMjU2IjoiY2EzZDE2M2JhYjA1NTM4MTgyNzIyNjE0MDU2OGYzYmVmN2VhYWMxODdjZWJkNzY4NzhlMGI2M2U5ZTQ0MjM1NiIsInBhdGgiOiJzY2VuYXJpb3MvaGVhZGxlc3MtNjAtMS5qc29uIn0sInZhbGlkYXRpb24iOnsicGVyaW9kaWMiOjMwMH19",
    )
    .unwrap();
    assert_eq!(
        (periodic.mode, periodic.validation),
        (
            LabMode::HeadlessProfile,
            ValidationPolicy::Periodic { every: 300 }
        )
    );
}

/// A synthetic 12 s run with every section filled, fully deterministic. The report and
/// `frames.bin` it produces are the fixtures the Python tests validate against
/// schemas/lab-report-1.json and scripts/check-lab-report.py, so the writer and the checkers
/// cannot drift apart. `LAB_UPDATE_FIXTURES=1 cargo test ... golden` rewrites them.
#[test]
fn golden_report_and_frames_match_the_fixtures() {
    let ms = |ms: f64| (ms * 1e6) as u64;
    let request = LabRequest::parse(&request(json!({"report_interval_ms": 1000}))).unwrap();
    let info = ReportInfo {
        app_id: "com.engine.mobilefixture".into(),
        version: "0.1.0".into(),
        build: None,
        simulation_identity: "ab".repeat(32),
        binary_sha256: Some("cd".repeat(32)),
        model: "Synthetic".into(),
        os: "Android 16 (API 36)".into(),
        gpu: Some("Synthetic GPU".into()),
        page_size: 4096,
        thermal_api: "athermal",
        memory_kind: "pss",
        render_scale_applied: true,
        process_age_ms: Some(412.3),
    };
    let refused = refusal_report(
        &LabRequest::refused(Some("r-1")),
        // A refusal comes before the renderer exists and before the binary hash is known.
        ReportInfo {
            gpu: None,
            binary_sha256: None,
            ..info.clone()
        },
        "tape_sha256_mismatch",
    );
    let mut b = ReportBuilder::new(&request, info);
    b.add_lifecycle(0, Lifecycle::Launched, 0);
    let mut start = 0u64;
    let mut tick = 0u64;
    for frame in 0..720u64 {
        // 16.7 ms frames; every 97th is 40 ms and frame 650 is a 120 ms stall.
        let interval = match frame {
            650 => 120.,
            f if f % 97 == 96 => 40.,
            _ => 16.7,
        };
        start += ms(interval);
        b.frame_begin(start, DT, 0.);
        if frame == 2 {
            b.add_lifecycle(start, Lifecycle::Focused, tick);
        }
        if frame == 640 {
            b.add_lifecycle(start, Lifecycle::Suspended, tick);
            b.add_save(start, "suspend", Some(48_211), 3.25, true);
            b.add_lifecycle(start + ms(500.), Lifecycle::Resumed, tick);
            b.frame_begin(start + ms(520.), DT, 0.);
            start += ms(520.);
        }
        if frame >= 3 {
            let step = start + ms(0.1);
            let work = 3.0 + (frame % 5) as f64 * 0.25;
            b.add_profile(&profile(work, work * 0.3));
            let touched = frame == 450;
            if touched {
                b.add_touch(step - ms(0.05));
            }
            b.tick_done(step, step + ms(work), touched, true);
            tick += 1;
            b.set_tick(tick);
            if tick == 600 {
                b.add_checkpoint(600, "ef".repeat(32));
            }
        }
        b.add_host_time(HostPhase::Ui, ms(0.4));
        b.add_host_time(HostPhase::Upload, ms(0.2));
        b.add_host_time(HostPhase::Render, ms(2.0 + (frame % 7) as f64 * 0.3));
        if frame == 600 {
            b.add_overlay(start, OverlayEvent::Shown);
        }
        if frame == 610 {
            b.add_overlay(start, OverlayEvent::Reward);
            b.add_overlay(start, OverlayEvent::Dismissed);
        }
        b.frame_end(start + ms(6.0), 0.);
    }
    for second in 0..=12 {
        b.add_sample(
            second as f64,
            Some(180. + second as f64 * 0.5),
            Some("none"),
            None,
        );
    }
    b.add_lifecycle(start + ms(7.), Lifecycle::RunComplete, tick);
    let report = b.build(true);
    let frames = b.frames_bin();
    assert_start_to_start(&frames);
    let directory =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/device-lab/tests/fixtures");
    if std::env::var_os("LAB_UPDATE_FIXTURES").is_some() {
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join("report-sample.json"),
            serde_json::to_string_pretty(&report).unwrap() + "\n",
        )
        .unwrap();
        fs::write(directory.join("frames-sample.bin"), &frames).unwrap();
        fs::write(
            directory.join("report-refused.json"),
            serde_json::to_string_pretty(&refused).unwrap() + "\n",
        )
        .unwrap();
    }
    let stored: Value =
        serde_json::from_slice(&fs::read(directory.join("report-sample.json")).unwrap()).unwrap();
    assert_eq!(
        report, stored,
        "report-sample.json is stale: rerun with LAB_UPDATE_FIXTURES=1"
    );
    assert_eq!(
        frames,
        fs::read(directory.join("frames-sample.bin")).unwrap(),
        "frames-sample.bin is stale"
    );
    let stored: Value =
        serde_json::from_slice(&fs::read(directory.join("report-refused.json")).unwrap()).unwrap();
    assert_eq!(
        refused, stored,
        "report-refused.json is stale: rerun with LAB_UPDATE_FIXTURES=1"
    );
}

#[test]
fn distribution_single_pass_quantiles_match_exact_order_statistics() {
    let cases: &[&[u32]] = &[
        &[],
        &[16_667],
        &[10_000, 20_000],
        &[45_000, 60_000, 120_000],
        &[0, 1, 16_666, 16_667, 39_999, 40_000, 75_000, 250_000],
        &[15_000, 16_000, 16_500, 16_667, 17_000, 18_000, 33_333],
    ];
    for &samples in cases {
        let mut dist = Distribution::default();
        for &value in samples {
            dist.record_us(value);
        }
        let mut sorted = samples.to_vec();
        sorted.sort_unstable();
        let stats = dist.stats_json();
        if sorted.is_empty() {
            assert_eq!(dist.nearest_ranks_us([50, 95, 99]), [0, 0, 0]);
            assert_eq!(stats["median_ms"], 0.);
            assert_eq!(stats["p95_ms"], 0.);
            continue;
        }
        let n = sorted.len();
        let expect_rank = |pct: usize| sorted[(n * pct).div_ceil(100).max(1) - 1];
        assert_eq!(
            dist.nearest_ranks_us([50, 95, 99]),
            [expect_rank(50), expect_rank(95), expect_rank(99)]
        );
        assert_eq!(dist.nearest_rank_us(50), expect_rank(50));
        assert_eq!(dist.nearest_rank_us(95), expect_rank(95));
        assert_eq!(dist.nearest_rank_us(99), expect_rank(99));
        let expect_median_ms = if n.is_multiple_of(2) {
            (sorted[n / 2 - 1] as f64 + sorted[n / 2] as f64) / 2000.
        } else {
            sorted[n / 2] as f64 / 1000.
        };
        assert_eq!(dist.median_ms(), expect_median_ms);
        assert_eq!(stats["median_ms"].as_f64().unwrap(), expect_median_ms);
        assert_eq!(
            stats["p95_ms"].as_f64().unwrap(),
            expect_rank(95) as f64 / 1000.
        );
    }
}
