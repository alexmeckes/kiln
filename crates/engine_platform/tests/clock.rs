//! The wall clock as recorded facts (answers HK-00 A-3): extrapolation, elapsed rules,
//! time away, trust and the local day.
mod support;
use engine_platform::api;
use engine_platform::clock::{Basis, WallStamp, elapsed};
use engine_platform::wire::*;
use support::*;
use uuid::Uuid;

const BOOT_A: Uuid = Uuid::from_u128(0xa);
const BOOT_B: Uuid = Uuid::from_u128(0xb);

fn sample(utc_ms: u64, monotonic_ms: u64, boot: Uuid, trust: Trust) -> HostMessage {
    HostMessage::ClockSample(ClockSample {
        utc_ms,
        utc_offset_min: -420,
        monotonic_ms,
        boot: Some(boot),
        trust,
    })
}
fn stamp(utc_ms: u64, monotonic_ms: u64, boot: Option<Uuid>, trust: Trust) -> WallStamp {
    WallStamp {
        utc_ms,
        monotonic_ms,
        boot,
        trust,
    }
}

#[test]
fn now_extrapolates_the_latest_sample_in_integer_math() {
    let mut engine = engine(fixture_manifest());
    assert!(api::now(engine.world()).is_none() && api::stamp(engine.world()).is_none());
    open_session(&mut engine);
    assert!(api::now(engine.world()).is_none(), "no sample yet");
    send(
        &mut engine,
        SESSION,
        &sample(1_000_000, 5_000, BOOT_A, Trust::Device),
    );
    // The sample was admitted at the previous tick; one tick (16 ms) has passed since.
    let at = engine.tick() - 1;
    let first = api::now(engine.world()).unwrap();
    assert_eq!(
        (first.utc_ms, first.monotonic_ms, first.utc_offset_min),
        (1_000_016, 5_016, -420)
    );
    for _ in 0..125 {
        step(&mut engine, vec![], &[]);
    }
    let later = api::now(engine.world()).unwrap();
    let ms = (engine.tick() - at) * 1000 / 60;
    assert_eq!(ms, 2_100);
    assert_eq!(
        (later.utc_ms, later.monotonic_ms),
        (1_000_000 + ms, 5_000 + ms)
    );
    assert_eq!(later.boot, Some(BOOT_A));
    assert_eq!(api::stamp(engine.world()), Some(later.stamp()));
    assert_eq!(later.local_day(), api::local_day(later.utc_ms, -420));
}

#[test]
fn elapsed_uses_the_monotonic_delta_within_one_boot_and_the_wall_otherwise() {
    let from = stamp(1_000, 100, Some(BOOT_A), Trust::Network);
    let same_boot = stamp(9_999_000, 700, Some(BOOT_A), Trust::Device);
    let result = elapsed(0, &from, &same_boot);
    assert_eq!(
        (result.ms, result.basis, result.backwards_ms),
        (600, Basis::Monotonic, 0)
    );
    assert_eq!(
        result.trust,
        Trust::Device,
        "the lesser trust of the two stamps"
    );

    let other_boot = stamp(61_000, 5, Some(BOOT_B), Trust::Network);
    let result = elapsed(0, &from, &other_boot);
    assert_eq!(
        (result.ms, result.basis, result.backwards_ms),
        (60_000, Basis::Wall, 0)
    );
    // No boot id on either side falls back to wall time too.
    assert_eq!(
        elapsed(
            0,
            &stamp(1_000, 1, None, Trust::Device),
            &stamp(2_000, 9, None, Trust::Device)
        )
        .basis,
        Basis::Wall
    );

    // A negative wall delta is zero elapsed and reports how far back the clock went.
    let result = elapsed(
        0,
        &stamp(100_000, 0, Some(BOOT_A), Trust::Device),
        &stamp(40_000, 0, Some(BOOT_B), Trust::Device),
    );
    assert_eq!((result.ms, result.backwards_ms), (0, 60_000));
    // More than 10 minutes below the trusted high-water mark is backwards; exactly 10 is not.
    let from = stamp(1_000, 0, Some(BOOT_A), Trust::Device);
    let now = stamp(5_000_000, 0, Some(BOOT_B), Trust::Device);
    assert_eq!(elapsed(5_600_000, &from, &now).backwards_ms, 0);
    assert_eq!(elapsed(5_600_001, &from, &now).backwards_ms, 600_001);
}

#[test]
fn time_away_and_the_trusted_high_water_mark() {
    let mut engine = engine(fixture_manifest());
    open_session(&mut engine);
    send(
        &mut engine,
        SESSION,
        &sample(1_000_000, 5_000, BOOT_A, Trust::Device),
    );
    let seen_at = engine.tick() - 1;
    assert!(
        platform(&engine).facts.last_away.is_none(),
        "first launch has no time away"
    );
    for _ in 0..120 {
        step(&mut engine, vec![], &[]);
    }
    // A resume then a sample 10 minutes later in the same boot: the monotonic delta from
    // the extrapolated last-seen stamp.
    let resume = |engine: &mut engine_core::Engine, sample: HostMessage| {
        step(
            engine,
            vec![
                message(
                    &HostMessage::Resumed(LifecycleResumed {
                        from_notification: None,
                    }),
                    SESSION,
                    None,
                ),
                message(&sample, SESSION, None),
            ],
            &[],
        );
    };
    resume(
        &mut engine,
        sample(1_602_000, 605_000, BOOT_A, Trust::Device),
    );
    let last_seen_ms = (engine.tick() - 1 - seen_at) * 1000 / 60;
    let away = platform(&engine).facts.last_away.unwrap();
    assert_eq!((away.basis, away.backwards_ms), (Basis::Monotonic, 0));
    assert_eq!(away.ms, 605_000 - (5_000 + last_seen_ms));
    assert_eq!(platform(&engine).facts.lifecycle.resumes, 1);
    assert_eq!(
        platform(&engine).facts.trusted_high_water_utc_ms,
        0,
        "device samples never raise it"
    );

    // A network sample raises the mark; a later device sample far below it in a new boot
    // is reported as backwards.
    send(
        &mut engine,
        SESSION,
        &sample(9_000_000, 700_000, BOOT_A, Trust::Network),
    );
    assert_eq!(platform(&engine).facts.trusted_high_water_utc_ms, 9_000_000);
    resume(&mut engine, sample(2_000_000, 10, BOOT_B, Trust::Device));
    let away = platform(&engine).facts.last_away.unwrap();
    assert_eq!(away.basis, Basis::Wall);
    assert_eq!(away.ms, 0);
    assert!(away.backwards_ms >= 7_000_000, "{away:?}");
    assert_eq!(platform(&engine).facts.lifecycle.resumes, 2);
    assert_eq!(platform(&engine).facts.trusted_high_water_utc_ms, 9_000_000);
}

#[test]
fn elapsed_since_a_stored_stamp_and_the_local_day() {
    let mut engine = engine(fixture_manifest());
    open_session(&mut engine);
    send(
        &mut engine,
        SESSION,
        &sample(2_000_000, 50_000, BOOT_A, Trust::Device),
    );
    let stored = api::stamp(engine.world()).unwrap();
    for _ in 0..180 {
        step(&mut engine, vec![], &[]);
    }
    let away = api::elapsed_since(engine.world(), &stored).unwrap();
    assert_eq!(
        (away.basis, away.ms, away.backwards_ms),
        (Basis::Monotonic, 3_000, 0)
    );

    let day = 86_400_000u64;
    assert_eq!(api::local_day(10 * day - 1, 0), 9);
    assert_eq!(api::local_day(10 * day - 1, 1), 10);
    assert_eq!(api::local_day(0, -840), -1);
    assert_eq!(api::local_day(0, 840), 0);
    assert_eq!(api::local_day(day, -1), 0);
}

#[test]
fn extreme_utc_offsets_are_receipts_never_faults() {
    // EI-319: `abs()` overflowed for i32::MIN inside decode.
    let mut engine = engine(fixture_manifest());
    open_session(&mut engine);
    for utc_offset_min in [i32::MIN, i32::MAX, -841, 841] {
        let before = platform(&engine).receipts.ring.len();
        send(
            &mut engine,
            SESSION,
            &HostMessage::ClockSample(ClockSample {
                utc_ms: 1_000,
                utc_offset_min,
                monotonic_ms: 1_000,
                boot: Some(BOOT_A),
                trust: Trust::Device,
            }),
        );
        assert!(
            platform(&engine).facts.clock.sample.is_none(),
            "{utc_offset_min}"
        );
        assert!(
            platform(&engine).receipts.ring.len() > before,
            "{utc_offset_min}"
        );
        assert_eq!(last_receipt(&engine).unwrap().kind, "clock.sample");
    }
}

#[test]
fn a_sample_at_the_integer_limit_never_extrapolates_past_it() {
    // EI-320: ticks after a 2^53-1 sample, then a resume and a new session, must keep now,
    // stamps and the away baseline within 2^53-1 instead of faulting the validator.
    let mut engine = engine(fixture_manifest());
    open_session(&mut engine);
    send(
        &mut engine,
        SESSION,
        &sample(MAX_INT, MAX_INT, BOOT_A, Trust::Network),
    );
    for _ in 0..30 {
        step(&mut engine, vec![], &[]);
    }
    let now = api::now(engine.world()).unwrap();
    assert_eq!((now.utc_ms, now.monotonic_ms), (MAX_INT, MAX_INT));
    send(
        &mut engine,
        SESSION,
        &HostMessage::Resumed(LifecycleResumed {
            from_notification: None,
        }),
    );
    let baseline = platform(&engine).facts.clock.baseline.unwrap();
    assert_eq!((baseline.utc_ms, baseline.monotonic_ms), (MAX_INT, MAX_INT));
    send(
        &mut engine,
        SESSION,
        &sample(MAX_INT, MAX_INT, BOOT_A, Trust::Network),
    );
    for _ in 0..30 {
        step(&mut engine, vec![], &[]);
    }
    send(
        &mut engine,
        Uuid::from_u128(0x5e55_1014),
        &HostMessage::Session(session_info(INSTANCE, &[])),
    );
    let baseline = platform(&engine).facts.clock.baseline.unwrap();
    assert!(baseline.utc_ms <= MAX_INT && baseline.monotonic_ms <= MAX_INT);
    for _ in 0..30 {
        step(&mut engine, vec![], &[]);
    }
}

/// EI-352: `local_day` neither panics nor wraps for any caller input.
#[test]
fn local_day_holds_at_the_edges_of_the_domain() {
    assert_eq!(api::local_day(u64::MAX, 840), 213_503_982_335);
    assert_eq!(api::local_day(u64::MAX, -840), 213_503_982_334);
    assert_eq!(api::local_day(0, -840), -1);
    assert_eq!(api::local_day(0, 0), 0);
    assert_eq!(api::local_day(86_399_999 - 420 * 60_000, 420), 0);
    assert_eq!(api::local_day(86_400_000 - 420 * 60_000, 420), 1);
}
