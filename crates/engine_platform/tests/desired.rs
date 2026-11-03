//! Desired state: revisions, notification plan bounds and user property declarations.
#[path = "support/probe.rs"]
mod probe;
mod support;

use engine_platform::manifest::{PropertyDecl, PropertyType};
use engine_platform::wire::*;
use engine_platform::{PlatformError, api};
use probe::probe;
use std::collections::BTreeMap;
use support::*;

fn entry(key: &str, fire: Fire) -> PlanEntry {
    PlanEntry {
        key: key.into(),
        fire,
        window_min: 10,
        channel: "reminders".into(),
        title: "Come back".into(),
        body: "Your feast is ready".into(),
        thread: None,
    }
}
fn at(utc_ms: u64) -> Fire {
    Fire::At { utc_ms }
}
fn local(local_day: i64) -> Fire {
    Fire::Local {
        local_day,
        hour: 9,
        minute: 30,
    }
}

#[test]
fn equal_value_keeps_revision() {
    let mut engine = probe::engine(fixture_manifest());
    open_session(&mut engine);
    let revisions = probe(&mut engine, |world| {
        let revision = |world: &engine_core::EngineWorld| {
            world
                .resource::<engine_platform::state::PlatformState>()
                .unwrap()
                .desired
                .revision
        };
        let plan = vec![entry("daily", at(5_000)), entry("weekly", at(9_000))];
        let props = BTreeMap::from([("tier".to_string(), "paid".to_string())]);
        let mut seen = vec![revision(world)];
        let set = |world: &mut engine_core::EngineWorld, seen: &mut Vec<u64>, step: u8| {
            match step {
                0 => api::set_notification_plan(world, plan.clone()).unwrap(),
                1 => api::set_user_properties(world, props.clone()).unwrap(),
                2 => api::set_ad_preload(world, [AdFormat::Rewarded, AdFormat::Rewarded]).unwrap(),
                3 => api::set_ads_request_configuration(
                    world,
                    AdsRequestConfiguration {
                        max_ad_content_rating: Some(Rating::T),
                        age_treatment: None,
                    },
                )
                .unwrap(),
                _ => unreachable!(),
            }
            seen.push(revision(world));
        };
        // Each value changes the revision once, and setting it again changes nothing.
        for step in 0..4 {
            set(world, &mut seen, step);
            set(world, &mut seen, step);
        }
        // A reordered plan is a different value; an empty one clears it.
        api::set_notification_plan(
            world,
            vec![entry("weekly", at(9_000)), entry("daily", at(5_000))],
        )
        .unwrap();
        seen.push(revision(world));
        api::set_notification_plan(
            world,
            vec![entry("weekly", at(9_000)), entry("daily", at(5_000))],
        )
        .unwrap();
        api::set_notification_plan(world, vec![]).unwrap();
        seen.push(revision(world));
        api::set_notification_plan(world, vec![]).unwrap();
        api::set_user_properties(
            world,
            BTreeMap::from([("tier".to_string(), "paid".to_string())]),
        )
        .unwrap();
        seen.push(revision(world));
        seen
    });
    assert_eq!(revisions, [0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 6, 6]);
    assert!(platform(&engine).validate().is_ok());
}

#[test]
fn plan_rejects_past_30_days() {
    let mut engine = probe::engine(fixture_manifest());
    open_session(&mut engine);
    // Without a clock sample a relative plan has no meaning; an absolute one does.
    let without_clock = probe(&mut engine, |world| {
        (
            api::set_notification_plan(world, vec![entry("a", local(1))]),
            api::set_notification_plan(world, vec![entry("a", at(1_000))]),
        )
    });
    assert_eq!(without_clock, (Err(PlatformError::InvalidPlan), Ok(())));

    // Midday UTC of day 20_717; the fixture offset is UTC-7, so it is the same local day.
    let midday = 20_717 * 86_400_000 + 12 * 3_600_000;
    send(
        &mut engine,
        SESSION,
        &HostMessage::ClockSample(clock_sample(midday, 5_000, Trust::Device)),
    );
    let (today, revision, plan_len, results) = probe(&mut engine, |world| {
        let now = api::now(world).unwrap();
        let today = api::local_day(now.utc_ms, now.utc_offset_min);
        let state = |world: &engine_core::EngineWorld| {
            let desired = &world
                .resource::<engine_platform::state::PlatformState>()
                .unwrap()
                .desired;
            (desired.revision, desired.plan.len())
        };
        let before = state(world);
        let results = vec![
            api::set_notification_plan(world, vec![entry("a", local(today + 31))]),
            api::set_notification_plan(
                world,
                vec![entry("a", local(today + 30)), entry("b", at(1))],
            ),
            api::set_notification_plan(
                world,
                vec![entry("a", local(today + 30)), entry("b", local(today + 31))],
            ),
            api::set_notification_plan(world, vec![entry("a", local(today - 400))]),
            api::set_notification_plan(world, vec![entry("a", local(i64::MAX))]),
        ];
        (today, before.0, before.1, (results, state(world)))
    });
    let (results, after) = results;
    assert_eq!(today, 20_717);
    assert_eq!(
        results,
        [
            Err(PlatformError::InvalidPlan),
            Ok(()),
            Err(PlatformError::InvalidPlan),
            Ok(()),
            Err(PlatformError::InvalidPlan)
        ]
    );
    // The refused plans left the accepted ones in place: two accepted sets, one change each.
    assert_eq!(
        (revision, plan_len),
        (1, 1),
        "before: the `at` plan from the clockless call"
    );
    assert_eq!(after, (3, 1));

    // Bounds the foundation already holds: count, duplicates, channel, text sizes.
    let refusals = probe(&mut engine, |world| {
        let mut long = entry("a", at(1));
        long.title = "t".repeat(129);
        let mut body = entry("a", at(1));
        body.body = "b".repeat(385);
        let mut channel = entry("a", at(1));
        channel.channel = "nope".into();
        vec![
            api::set_notification_plan(
                world,
                (0..17).map(|n| entry(&format!("k{n}"), at(1))).collect(),
            ),
            api::set_notification_plan(world, vec![entry("a", at(1)), entry("a", at(2))]),
            api::set_notification_plan(world, vec![long]),
            api::set_notification_plan(world, vec![body]),
            api::set_notification_plan(world, vec![channel]),
            api::set_notification_plan(
                world,
                (0..16).map(|n| entry(&format!("k{n}"), at(1))).collect(),
            ),
        ]
    });
    assert_eq!(
        refusals,
        [
            Err(PlatformError::InvalidPlan),
            Err(PlatformError::InvalidPlan),
            Err(PlatformError::InvalidPlan),
            Err(PlatformError::InvalidPlan),
            Err(PlatformError::UnknownKey),
            Ok(())
        ]
    );
}

#[test]
fn user_properties_follow_their_declarations() {
    let mut manifest = fixture_manifest();
    manifest.user_properties.push(PropertyDecl {
        name: "nick".into(),
        ty: PropertyType::Text { max: 5 },
    });
    let mut engine = probe::engine(manifest);
    open_session(&mut engine);
    let set = |name: &str, value: String| {
        let values = BTreeMap::from([(name.to_string(), value)]);
        move |world: &mut engine_core::EngineWorld| api::set_user_properties(world, values)
    };
    let results = probe(&mut engine, move |world| {
        vec![
            set("tier", "paid".into())(world),
            set("tier", "gold".into())(world),
            set("nick", "\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}".into())(world),
            set("nick", "abcdef".into())(world),
            set("nick", "a\u{7}b".into())(world),
            set("nobody", "x".into())(world),
        ]
    });
    assert_eq!(
        results,
        [
            Ok(()),
            Err(PlatformError::SchemaViolation),
            Ok(()),
            Err(PlatformError::SchemaViolation),
            Err(PlatformError::SchemaViolation),
            Err(PlatformError::UnknownKey)
        ]
    );
    assert_eq!(
        platform(&engine).desired.user_properties["nick"]
            .chars()
            .count(),
        5
    );
}
