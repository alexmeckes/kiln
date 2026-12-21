use super::report::r3;
use super::*;
use engine_core::{TickProfile, ValidationPolicy};
use serde_json::{Value, json};

pub(super) fn request(extra: Value) -> Vec<u8> {
    let mut value =
        json!({"format": REQUEST_FORMAT, "run_id": "r-1", "mode": "soak", "duration_s": 600});
    for (key, field) in extra.as_object().unwrap() {
        value[key] = field.clone();
    }
    serde_json::to_vec(&value).unwrap()
}
pub(super) fn builder() -> ReportBuilder {
    let request = LabRequest::parse(&request(json!({}))).unwrap();
    let info = ReportInfo {
        app_id: "com.engine.mobilefixture".into(),
        version: "0.1.0".into(),
        thermal_api: "athermal",
        memory_kind: "pss",
        page_size: 4096,
        ..ReportInfo::default()
    };
    ReportBuilder::new(&request, info)
}
/// spikes.md §3.3 and §3.6: every `interval_us` is the start-to-start time to the previous
/// record (nothing is subtracted from it), and only flag bits 0 to 3 exist.
pub(super) fn assert_start_to_start(frames: &[u8]) {
    let records: Vec<_> = frames
        .as_chunks::<FRAME_RECORD_BYTES>()
        .0
        .iter()
        .map(FrameRecord::from_le_bytes)
        .collect();
    for pair in records.windows(2) {
        if pair[1].interval_us > 0 {
            assert_eq!(
                pair[1].interval_us as u64,
                (pair[1].start_ns - pair[0].start_ns) / 1000,
                "interval_us at {} ns",
                pair[1].start_ns
            );
        }
    }
    assert!(records.iter().all(|record| record.flags & !0b1111 == 0));
}
/// Sixty-hertz frame records after a warm-up of `WARMUP_S`.
pub(super) fn after_warmup(builder: &mut ReportBuilder, intervals_us: &[u32]) {
    builder.add_lifecycle(0, Lifecycle::Interactive, 0);
    builder.interactive_ns = Some(0);
    let mut start = WARMUP_S * 1_000_000_000;
    for interval in intervals_us {
        builder.add_frame(&FrameRecord {
            start_ns: start,
            interval_us: *interval,
            ..FrameRecord::default()
        });
        start += *interval as u64 * 1000;
    }
}

#[test]
fn presentation_faults_field() {
    let parse = |extra: Value| LabRequest::parse(&request(extra));
    let ok = parse(json!({"mode": "play", "presentation_faults": ["mesh", "audio"]})).unwrap();
    assert_eq!(
        ok.presentation_faults,
        Some(vec!["mesh".to_owned(), "audio".to_owned()])
    );
    assert!(
        parse(json!({"presentation_faults": ["instance_table"]})).is_ok(),
        "soak"
    );
    assert!(
        LabRequest::parse(&request(json!({})))
            .unwrap()
            .presentation_faults
            .is_none()
    );
    for bad in [
        json!(["font"]),
        json!(["mesh", "mesh"]),
        json!([]),
        json!([
            "mesh",
            "texture",
            "audio",
            "material_program",
            "instance_table",
            "mesh"
        ]),
    ] {
        assert!(parse(json!({"presentation_faults": bad})).is_err());
    }
    assert!(
        parse(
            json!({"mode": "fault", "fault": {"panic_after_s": 5}, "presentation_faults": ["mesh"]})
        )
        .is_err()
    );
    let scenario = json!({"path": "scenarios/s.json", "sha256": "a".repeat(64)});
    assert!(
        parse(json!({"mode": "headless_profile", "scenario": scenario, "presentation_faults": ["mesh"]}))
            .is_err()
    );
}

#[test]
fn headless_validation_field() {
    let scenario = json!({"path": "scenarios/s.json", "sha256": "a".repeat(64)});
    let headless = |validation: Option<Value>| {
        let mut extra = json!({"mode": "headless_profile", "scenario": scenario});
        if let Some(validation) = validation {
            extra["validation"] = validation;
        }
        LabRequest::parse(&request(extra))
    };
    assert_eq!(
        headless(None).unwrap().validation,
        ValidationPolicy::Full,
        "absent is Full"
    );
    assert_eq!(
        headless(Some(json!("full"))).unwrap().validation,
        ValidationPolicy::Full
    );
    assert_eq!(
        headless(Some(json!({"periodic": 300}))).unwrap().validation,
        ValidationPolicy::Periodic { every: 300 }
    );
    assert!(headless(Some(json!({"periodic": 0}))).is_err());
    assert!(headless(Some(json!({"periodic": 601}))).is_err());
    assert!(headless(Some(json!({"periodic": 5, "extra": 1}))).is_err());
    assert!(
        LabRequest::parse(&request(json!({"validation": {"periodic": 300}}))).is_err(),
        "refused in play and every other mode"
    );
    let full = headless(Some(json!({"periodic": 300}))).unwrap();
    assert_eq!(
        serde_json::to_value(&full).unwrap()["validation"],
        json!({"periodic": 300})
    );
    assert!(
        serde_json::to_value(headless(None).unwrap())
            .unwrap()
            .get("validation")
            .is_none()
    );
}

#[test]
fn request_bounds_and_unknown_fields() {
    let good = LabRequest::parse(&request(json!({
        "report_interval_ms": 2000, "host": {"render_scale": 0.5},
        "trace": {"tape": "a".repeat(64), "path": "tapes/w64-soak.json"}
    })))
    .unwrap();
    assert_eq!(good.render_scale(), 0.5);
    assert_eq!(good.report_interval_ms, 2000);
    assert_eq!(
        LabRequest::parse(&request(json!({})))
            .unwrap()
            .report_interval_ms,
        1000
    );
    let bad = |extra: Value| LabRequest::parse(&request(extra)).is_err();
    assert!(bad(json!({"surprise": 1})), "unknown top-level field");
    assert!(
        bad(json!({"host": {"render_scale": 0.5, "extra": 1}})),
        "unknown nested field"
    );
    assert!(bad(json!({"format": "engine.lab-request@2"})));
    assert!(
        bad(json!({"run_id": ""}))
            && bad(json!({"run_id": "x".repeat(65)}))
            && bad(json!({"run_id": "a b"}))
    );
    assert!(bad(json!({"mode": "idle"})));
    assert!(bad(json!({"duration_s": 0})) && bad(json!({"duration_s": 7201})));
    assert!(bad(json!({"report_interval_ms": 999})) && bad(json!({"report_interval_ms": 60001})));
    assert!(bad(json!({"host": {"render_scale": 0.75}})));
    assert!(
        bad(json!({"trace": {"tape": "A".repeat(64), "path": "tapes/a.json"}})),
        "sha256 is lowercase hex"
    );
    assert!(bad(
        json!({"trace": {"tape": "a".repeat(64), "path": "tapes/../a.json"}})
    ));
    assert!(
        bad(json!({"scenario": {"sha256": "a".repeat(64), "path": "scenarios/a.json"}})),
        "scenario outside headless_profile"
    );
    assert!(
        bad(json!({"fault": {"panic_after_s": 5}})),
        "fault outside fault mode"
    );
    assert!(bad(json!({"mode": "fault"})), "fault mode needs a fault");
    assert!(bad(
        json!({"mode": "fault", "fault": {"panic_after_s": 5, "abort_after_s": 5}})
    ));
    assert!(
        bad(json!({"mode": "fault", "fault": {"panic_after_s": 0}}))
            && bad(json!({"mode": "fault", "fault": {"abort_after_s": 3601}}))
    );
    assert!(
        bad(json!({"mode": "headless_profile"})),
        "headless_profile needs a scenario"
    );
    let fault = LabRequest::parse(&request(
        json!({"mode": "fault", "fault": {"abort_after_s": 7}}),
    ))
    .unwrap();
    assert_eq!(fault.fault_plan(), Some((FaultKind::Abort, 7)));
    let oversize = vec![b' '; MAX_REQUEST_BYTES + 1];
    assert!(LabRequest::parse(&oversize).is_err());
    // Transport: unpadded base64url of the JSON bytes.
    let bytes = request(json!({}));
    let encoded = encode_base64url(&bytes);
    assert_eq!(LabRequest::from_base64url(&encoded).unwrap().run_id, "r-1");
    assert!(LabRequest::from_base64url(&format!("{encoded}=")).is_err());
    assert!(LabRequest::from_base64url("not base64!").is_err());
}
fn encode_base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

#[test]
fn frame_record_layout() {
    let record = FrameRecord {
        start_ns: 0x0102_0304_0506_0708,
        interval_us: 16_700,
        ticks: 2,
        flags: flag::OVERLOAD_DISCARD | flag::LIFECYCLE,
        phase_us: [10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20],
        gpu_us: 99,
    };
    let bytes = record.to_le_bytes();
    assert_eq!(bytes.len(), 64);
    assert_eq!(&bytes[0..8], &[8, 7, 6, 5, 4, 3, 2, 1]);
    assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 16_700);
    assert_eq!(u16::from_le_bytes(bytes[12..14].try_into().unwrap()), 2);
    assert_eq!(
        u16::from_le_bytes(bytes[14..16].try_into().unwrap()),
        0b0110
    );
    assert_eq!(
        u32::from_le_bytes(bytes[16..20].try_into().unwrap()),
        10,
        "input sampling"
    );
    assert_eq!(
        u32::from_le_bytes(bytes[56..60].try_into().unwrap()),
        20,
        "present"
    );
    assert_eq!(
        u32::from_le_bytes(bytes[60..64].try_into().unwrap()),
        99,
        "GPU"
    );
    assert_eq!(FrameRecord::from_le_bytes(&bytes), record);
    // The ring keeps the newest records, oldest first.
    let mut ring = FrameRing::new();
    for i in 0..(RING_FRAMES as u64 + 5) {
        ring.push(FrameRecord {
            start_ns: i,
            ..FrameRecord::default()
        });
    }
    let dump = ring.to_bytes();
    assert_eq!(dump.len(), RING_FRAMES * 64);
    assert_eq!(u64::from_le_bytes(dump[0..8].try_into().unwrap()), 5);
    assert_eq!(
        u64::from_le_bytes(dump[dump.len() - 64..dump.len() - 56].try_into().unwrap()),
        RING_FRAMES as u64 + 4
    );
}

#[test]
fn histogram_and_nearest_rank_on_a_fixed_series() {
    let mut b = builder();
    // 1 ms .. 100 ms in 1 ms steps.
    after_warmup(&mut b, &(1..=100).map(|ms| ms * 1000).collect::<Vec<u32>>());
    let report = b.build(false);
    let frames = &report["frames"];
    assert_eq!(frames["count"], 100);
    assert_eq!(
        frames["interval_ms"],
        json!({"p50": 50.0, "p95": 95.0, "p99": 99.0, "max": 100.0})
    );
    assert_eq!(
        frames["histogram_ms"]["edges"],
        json!([
            0.0, 8.0, 12.0, 16.0, 17.0, 20.0, 25.0, 33.4, 50.0, 66.7, 100.0, 250.0
        ])
    );
    assert_eq!(
        frames["histogram_ms"]["counts"],
        json!([7, 4, 4, 1, 3, 5, 9, 16, 17, 33, 1, 0])
    );
    // The CLI definitions on an even count: median is the middle pair's mean.
    let mut d = Distribution::default();
    for ms in [1.0, 2.0, 3.0, 4.0] {
        d.record_ms(ms);
    }
    assert_eq!(
        d.stats_json(),
        json!({"count": 4, "total_ms": 10.0, "min_ms": 1.0, "median_ms": 2.5, "p95_ms": 4.0, "max_ms": 4.0})
    );
}

#[test]
fn stalls_share_and_warmup() {
    let mut b = builder();
    b.add_lifecycle(0, Lifecycle::Interactive, 0);
    b.interactive_ns = Some(0);
    // Inside the warm-up: a 500 ms frame that must not count anywhere.
    b.add_frame(&FrameRecord {
        start_ns: 9_000_000_000,
        interval_us: 500_000,
        ..FrameRecord::default()
    });
    // After it: 2 stalls (101 ms, 250 ms), 1 interval at exactly 100 ms (not a stall), 33.4 ms (not over 2x), 34 ms (over), 16.7 ms x 5.
    let mut intervals = vec![101_000, 250_000, 100_000, 33_400, 34_000];
    intervals.extend([16_700; 5]);
    let mut start = WARMUP_S * 1_000_000_000;
    for interval in intervals {
        b.add_frame(&FrameRecord {
            start_ns: start,
            interval_us: interval,
            ..FrameRecord::default()
        });
        start += 1_000_000;
    }
    // A frame with no previous frame has no interval.
    b.add_frame(&FrameRecord {
        start_ns: start,
        interval_us: 0,
        ..FrameRecord::default()
    });
    let report = b.build(false);
    assert_eq!(report["frames"]["count"], 10);
    assert_eq!(report["frames"]["stalls_over_100ms"], 2);
    assert_eq!(
        report["frames"]["share_over_2x_target"], 0.4,
        "101, 250, 100 and 34 ms of 10"
    );
    assert_eq!(report["frames"]["interval_ms"]["max"], 250.0);
    assert_eq!(report["frames"]["warmup_excluded_s"], 10);
    assert_eq!(
        report["frames"]["histogram_ms"]["counts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c.as_u64().unwrap())
            .sum::<u64>(),
        10
    );
}

pub(super) fn profile(total_ms: f64, world_ms: f64) -> TickProfile {
    TickProfile {
        tick_before: 0,
        tick_after: 1,
        total_ms,
        phases: vec![
            engine_core::ProfileSample {
                name: "world_validation".into(),
                duration_ms: world_ms,
            },
            engine_core::ProfileSample {
                name: "restore_validation".into(),
                duration_ms: world_ms / 2.,
            },
        ],
        systems: vec![engine_core::ProfileSample {
            name: "arena.move".into(),
            duration_ms: 0.25,
        }],
        fault: None,
        failed_phase: None,
        clock_valid: true,
        world_validation_stages: Vec::new(),
        restore_validators: Vec::new(),
    }
}

#[test]
fn tick_accounting_expected_ticks_and_discards() {
    let mut b = builder();
    let ns = |s: f64| (s * 1e9) as u64;
    let mut t = 0.;
    // The first frame is not admitted: no accumulation, no tick.
    b.frame_begin(ns(t), DT, 0.);
    b.frame_end(ns(t + 0.001), 0.);
    // 120 admitted frames at exactly one tick each.
    for _ in 0..120 {
        t += DT;
        b.frame_begin(ns(t), DT, 0.);
        let start = ns(t) + 10;
        b.add_profile(&profile(0.4, 0.1));
        b.tick_done(start, start + 400_000, false, true);
        b.frame_end(ns(t) + 1_000_000, 0.);
    }
    // A frame that accumulates less than one tick: active time, no tick, no discard.
    t += 0.005;
    b.frame_begin(ns(t), 0.005, 0.);
    b.frame_end(ns(t) + 1_000, 0.005);
    // A 100 ms stall: the accumulator is clamped at 4 ticks and the rest is discarded.
    t += 0.1;
    b.frame_begin(ns(t), 0.1, 0.005);
    for _ in 0..4 {
        b.add_profile(&profile(0.4, 0.1));
        b.tick_done(ns(t), ns(t) + 400_000, false, true);
    }
    b.frame_end(ns(t) + 2_000_000, 0.);
    let report = b.build(false);
    let ticks = &report["ticks"];
    assert_eq!(ticks["completed"], 124);
    assert_eq!(ticks["overload_discards"], 1);
    let discarded = 0.005 + 0.1 - 4. * DT;
    assert_eq!(ticks["discarded_ms"], r3(discarded * 1000.));
    let active = 120. * DT + 0.005 + 0.1;
    assert_eq!(report["clock"]["active_s"], r3(active));
    assert_eq!(ticks["expected"], (60. * r3(active)).round() as u64);
    assert_eq!(report["phases_ms"]["tick.total"]["count"], 124);
    assert_eq!(
        report["phases_ms"]["phase.world_validation"]["total_ms"],
        12.4
    );
    let share = report["world_validation_share"].as_f64().unwrap();
    assert!((share - 0.375).abs() < 1e-9, "(0.1 + 0.05) / 0.4 = {share}");
    let frames = b.frames_bin();
    assert_start_to_start(&frames);
    let last = FrameRecord::from_le_bytes(frames[frames.len() - 64..].try_into().unwrap());
    assert_eq!(last.ticks, 4);
    assert_ne!(last.flags & flag::OVERLOAD_DISCARD, 0);
    assert_eq!(last.phase_us[slot::TICKS], 1600);
    assert_eq!(last.phase_us[slot::SYSTEMS], 1000);
}

/// EI-535: a callback the host skips (inactive, obscured) calls `frame_begin` and never
/// `frame_end`; the next record's interval still runs from the previous record's start.
#[test]
fn skipped_callback_keeps_intervals_start_to_start() {
    let mut b = builder();
    b.frame_begin(1_000_000, DT, 0.);
    b.frame_end(1_500_000, 0.);
    b.frame_begin(60_000_000, DT, 0.); // skipped: no frame_end
    b.frame_begin(72_000_000, DT, 0.);
    b.frame_end(72_500_000, 0.);
    b.frame_begin(88_000_000, DT, 0.);
    b.frame_end(88_500_000, 0.);
    let frames = b.frames_bin();
    assert_start_to_start(&frames);
    let records: Vec<_> = frames
        .as_chunks::<FRAME_RECORD_BYTES>()
        .0
        .iter()
        .map(FrameRecord::from_le_bytes)
        .collect();
    let intervals: Vec<_> = records.iter().map(|r| r.interval_us).collect();
    assert_eq!(intervals, [0, 71_000, 16_000]);
}

/// L3: INACTIVE renders one frame, then skips callbacks until focus returns. The first record
/// after the spell starts a new interval chain instead of counting the gap as a stall.
#[test]
fn inactive_spell_is_not_a_counted_interval() {
    let mut b = builder();
    b.interactive_ns = Some(0);
    let ms = |ms: f64| (ms * 1e6) as u64;
    let w = WARMUP_S * 1_000_000_000;
    for start in [w, w + ms(16.)] {
        b.frame_begin(start, DT, 0.);
        b.frame_end(start + ms(1.), 0.);
    }
    b.add_lifecycle(w + ms(20.), Lifecycle::Unfocused, 0);
    b.frame_begin(w + ms(32.), DT, 0.); // INACTIVE: the one frame
    b.frame_end(w + ms(33.), 0.);
    b.frame_begin(w + ms(48.), DT, 0.); // skipped: no frame_end
    b.add_lifecycle(w + ms(5000.), Lifecycle::Focused, 0);
    for start in [w + ms(5010.), w + ms(5026.)] {
        b.frame_begin(start, DT, 0.);
        b.frame_end(start + ms(1.), 0.);
    }
    let frames = b.frames_bin();
    assert_start_to_start(&frames);
    let intervals: Vec<_> = frames
        .as_chunks::<FRAME_RECORD_BYTES>()
        .0
        .iter()
        .map(|r| FrameRecord::from_le_bytes(r).interval_us)
        .collect();
    assert_eq!(intervals, [0, 16_000, 0, 0, 16_000]);
    assert_eq!((b.frames_counted(), b.stalls, b.over_2x), (2, 0, 0));
}

/// EI-836: a callback the pacer skips (MH-08's every-callback model runs H15 on it) is no
/// frame. Here every second 60 Hz callback is skipped, as at Idle 30 on a 60 Hz panel: the
/// records and intervals are the presented frames', while time, ticks and a discard made by a
/// skipped callback still count.
#[test]
fn ei836_a_paced_skip_is_not_a_frame() {
    let mut b = builder();
    b.interactive_ns = Some(0);
    let w = WARMUP_S * 1_000_000_000;
    let overloaded = 41;
    for i in 0..120u64 {
        let start = w + i * 16_667_000;
        let acc_before = if i == overloaded { 3.5 * DT } else { 0. };
        b.frame_begin(start, DT, acc_before);
        b.add_profile(&profile(0.4, 0.1));
        b.tick_done(start + 10, start + 400_000, false, true);
        if i % 2 == 0 {
            b.add_host_time(HostPhase::Render, 2_000_000);
            b.frame_end(start + 3_000_000, 0.);
        } else {
            b.frame_skipped(start + 1_000_000, 0.);
        }
    }
    let frames = b.frames_bin();
    assert_eq!(frames.len(), 60 * FRAME_RECORD_BYTES);
    assert_start_to_start(&frames);
    let records: Vec<_> = frames
        .as_chunks::<FRAME_RECORD_BYTES>()
        .0
        .iter()
        .map(FrameRecord::from_le_bytes)
        .collect();
    for record in &records[1..] {
        assert!(
            matches!(record.interval_us, 33_333 | 33_334),
            "interval {} at {} ns",
            record.interval_us,
            record.start_ns
        );
    }
    assert!(records.iter().all(|r| r.phase_us[slot::RENDER] > 0));
    let report = b.build(false);
    let f = &report["frames"];
    assert_eq!(
        (f["count"].as_u64(), f["skipped"].as_u64()),
        (Some(59), Some(60))
    );
    assert_eq!(f["share_over_2x_target"], 0.);
    let ticks = &report["ticks"];
    assert_eq!(ticks["completed"], 120);
    let active_s = report["clock"]["active_s"].as_f64().unwrap();
    assert_eq!(active_s, r3(120. * DT));
    assert_eq!(ticks["expected"], (60. * active_s).round() as u64);
    assert_eq!(ticks["overload_discards"], 1);
    let flagged: Vec<_> = records
        .iter()
        .map(|r| r.flags & flag::OVERLOAD_DISCARD != 0)
        .collect();
    assert_eq!(flagged.iter().filter(|f| **f).count(), 1);
    // The overloaded skip is callback 41; the next record, the 22nd, is callback 42's.
    assert!(flagged[21]);
}

/// EI-836 part 3: H7 clamps at the pacer's tick cap (5 ticks at 20 fps), so the lab tests for
/// a discard against the cap the frame reported, and 4 ticks without one.
#[test]
fn ei836_discards_use_the_frames_tick_cap() {
    let mut b = builder();
    let ms = |ms: u64| ms * 1_000_000;
    let frame = |b: &mut ReportBuilder, start: u64, elapsed: f64, cap: Option<f64>, ticks| {
        b.frame_begin(start, elapsed, 0.5 * DT);
        if let Some(cap) = cap {
            b.set_tick_cap(cap);
        }
        for _ in 0..ticks {
            b.add_profile(&profile(0.4, 0.1));
            b.tick_done(start, start + 400_000, false, true);
        }
        b.frame_end(start + ms(2), 0.);
    };
    // 4.5 ticks under a 5-tick cap: 4 ticks, nothing discarded.
    frame(&mut b, ms(100), 4. * DT, Some(5. * DT), 4);
    assert_eq!(b.overload_discards, 0);
    // 5.5 ticks under a 5-tick cap: half a tick discarded.
    frame(&mut b, ms(200), 5. * DT, Some(5. * DT), 5);
    assert_eq!(b.overload_discards, 1);
    assert!(
        (b.discarded_ms - 0.5 * DT * 1000.).abs() < 1e-9,
        "{}",
        b.discarded_ms
    );
    assert_eq!(b.build(false)["ticks"]["discarded_ms"], 8.333);
    // 4.5 ticks without a reported cap: the 4-tick cap, half a tick discarded.
    frame(&mut b, ms(300), 4. * DT, None, 4);
    assert_eq!(b.overload_discards, 2);
    let flags: Vec<_> = b
        .frames_bin()
        .as_chunks::<FRAME_RECORD_BYTES>()
        .0
        .iter()
        .map(|r| FrameRecord::from_le_bytes(r).flags & flag::OVERLOAD_DISCARD != 0)
        .collect();
    assert_eq!(flags, [false, true, true]);
}
