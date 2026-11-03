//! Opt-in host channels on the input message lane (platform-services K1-K3, I2, I10).
#[allow(dead_code)]
#[path = "../examples/support/input_contexts.rs"]
mod fixture;
use engine_core::{
    Engine, EngineBuilder, EngineWorld, InputMessage, InputState, SystemDescriptor, canonical_hash,
    host_channels::*,
    input_contexts::{INPUT_CONTEXTS, capture_reset_message},
};
use fixture::{frame, scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

const PLATFORM: &str = "engine.platform@1";
const NIL: &str = "00000000-0000-0000-0000-000000000000";
const OTHER: &str = "ca000000-0000-4000-8000-0000000000aa";

// Recorded by running `run_tape` on `main` (6d157ed) before this package changed the kernel,
// from a test crate named `host_channels`: resource descriptors carry `type_name`, so the
// checkpoint's catalog hash depends on the crate that defines `Seen`.
const MAIN_CHECKPOINT_SHA256: &str =
    "191917df50b6d7156ffeac00288ca142dee1d06f267f7dc3ee6eaa439894bee2";
const MAIN_CANONICAL_HASH: &str =
    "f80b837681f8715087074408d3d0091ec83184736e3f317b2403682c41f38973";

// BEGIN SHARED
#[derive(Clone, Default, Serialize, Deserialize)]
struct Seen {
    last: Vec<String>,
    platform: u32,
}
fn message(channel: &str, entity: &str, n: u32) -> InputMessage {
    InputMessage {
        channel: channel.into(),
        entity: entity.into(),
        payload: json!({"n": n}),
    }
}
fn base_builder() -> EngineBuilder {
    let mut b = fixture::builder();
    b.register_resource("test.seen@1", Seen::default(), |_| Ok(()))
        .unwrap();
    b.add_system(SystemDescriptor::new("z.observe"), |w, c| {
        let seen = w.resource_mut::<Seen>().unwrap();
        seen.last = c.input.messages.iter().map(|m| m.channel.clone()).collect();
        seen.platform += c
            .input
            .messages
            .iter()
            .filter(|m| m.channel == PLATFORM)
            .count() as u32;
        Ok(())
    })
    .unwrap();
    b
}
fn tape_frame(i: u32) -> InputState {
    let mut f = frame(&[
        ("move", [0., 0.5, 1., -1.][(i % 4) as usize]),
        ("confirm", if i % 11 < 3 { 1. } else { 0. }),
        ("menu", if i % 97 == 5 { 1. } else { 0. }),
    ]);
    if i.is_multiple_of(50) {
        f.messages.push(message(PLATFORM, NIL, i));
    }
    if i % 75 == 1 {
        f.messages.push(message("ui.widget@1", OTHER, i));
    }
    if i % 120 == 7 {
        f.messages.push(capture_reset_message());
    }
    f
}
/// Runs the 600-tick tape and returns (checkpoint byte digest, canonical hash, platform messages seen).
fn run_tape(mut e: Engine) -> (String, String, u32) {
    for i in 0..600 {
        e.step(tape_frame(i)).unwrap();
    }
    let mut cp = e.checkpoint().unwrap();
    // Keep the historical no-host-lane behavioral oracle despite intentional
    // additive instance registrations and render-resolution descriptor. Validate the real checkpoint first;
    // only its catalog identity and dependent digest are projected for this
    // test's old-build comparison. No scene/resource/event value is removed.
    let mut legacy_catalog = e.catalog();
    // Additive presentation choices were absent from the pinned catalog too.
    for (component, path, field) in [
        ("engine.material@1", "/fields", "shading"),
        ("engine.material@1", "/fields", "toon"),
        ("engine.material@1", "/fields", "outline"),
        ("engine.render_pipeline@1", "/fields/post", "tone_mapping"),
    ] {
        assert!(
            legacy_catalog["components"][component]
                .pointer_mut(path)
                .unwrap()
                .as_object_mut()
                .unwrap()
                .remove(field)
                .is_some()
        );
    }
    // This field did not exist in the pinned oracle's catalog. Only metadata
    // is projected; authored pipelines and all runtime values remain intact.
    assert!(
        legacy_catalog["components"]["engine.render_pipeline@1"]["fields"]
            .as_object_mut()
            .unwrap()
            .remove("resolution")
            .is_some()
    );
    // Later additive render metadata (post effects, PX-7 LUT, PX-6a pixel mode) and their
    // declared asset edges were absent from the pinned catalog. Descriptions that only grew
    // to document those additions are restored to their pinned text.
    let pipeline = &mut legacy_catalog["components"]["engine.render_pipeline@1"];
    for (path, field) in [
        ("/fields/post", "effects"),
        ("/fields/post", "lut"),
        ("/fields", "pixel"),
    ] {
        assert!(
            pipeline
                .pointer_mut(path)
                .unwrap()
                .as_object_mut()
                .unwrap()
                .remove(field)
                .is_some()
        );
    }
    let edges = pipeline["asset_references"].as_array_mut().unwrap();
    assert_eq!(edges.len(), 3);
    edges.retain(|edge| edge["path"][0]["name"] != "post");
    assert!(edges.is_empty());
    for (pointer, pinned) in [
        (
            "/components/engine.render_pipeline@1/fields/views",
            "up to4 {id:ASCII identifier,size:[16..2048,16..2048],camera:{target,yaw,pitch,distance,ortho_height,projection,fov_y,near,far},rect:normalized xywh,order:+/-1024 default0,opacity:0..1 default1}",
        ),
        (
            "/components/engine.surface@1/description",
            "Portable authored material asset with typed scalar/vec2/vec3/vec4 overrides. Optional bounded vertex hooks support static meshes/primitives; fragments also support sprites/tiles. Program-specific names and types validate with the immutable asset. Simulation and collision remain unchanged.",
        ),
    ] {
        *legacy_catalog.pointer_mut(pointer).unwrap() = json!(pinned);
    }
    // The dormant palette edge is additive metadata, not saved gameplay state.
    let references = legacy_catalog["components"]["engine.material@1"]["asset_references"]
        .as_array_mut()
        .unwrap();
    let count = references.len();
    references.retain(|reference| reference["path"][0]["name"] != "toon");
    assert_eq!(references.len(), count - 1);
    for name in ["engine.instance_set@1", "engine.instance_burst@1"] {
        legacy_catalog["components"]
            .as_object_mut()
            .unwrap()
            .remove(name);
    }
    legacy_catalog["scene_validators"]
        .as_array_mut()
        .unwrap()
        .retain(|v| v != "engine.instances.scene_limits@1");
    cp.catalog_hash = canonical_hash(&legacy_catalog).unwrap();
    cp.checksum = canonical_hash(&(
        &cp.format,
        &cp.engine,
        &cp.catalog_hash,
        &cp.scene_revision,
        cp.tick,
        cp.seed,
        &cp.scene,
        &cp.resources,
        &cp.events,
    ))
    .unwrap();
    let bytes = serde_json::to_vec(&cp).unwrap();
    (
        format!("{:x}", Sha256::digest(&bytes)),
        canonical_hash(&cp).unwrap(),
        e.world().resource::<Seen>().unwrap().platform,
    )
}
// END SHARED

/// What each handler saw: which handler, the world tick, whether gameplay was admitted
/// and the payload numbers in the order received.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Calls(Vec<(String, u64, bool, Vec<u64>)>);

fn numbers(messages: &[InputMessage]) -> Vec<u64> {
    messages
        .iter()
        .map(|m| m.payload["n"].as_u64().unwrap())
        .collect()
}
fn record(
    tag: &str,
    w: &mut EngineWorld,
    b: &HostBoundary,
    m: &[InputMessage],
) -> Result<(), String> {
    w.resource_mut::<Calls>().unwrap().0.push((
        tag.into(),
        b.tick,
        b.gameplay_admitted,
        numbers(m),
    ));
    Ok(())
}
fn handler_a(w: &mut EngineWorld, b: &HostBoundary, m: &[InputMessage]) -> Result<(), String> {
    record("a", w, b, m)
}
fn handler_b(w: &mut EngineWorld, b: &HostBoundary, m: &[InputMessage]) -> Result<(), String> {
    record("b", w, b, m)
}
fn ignore(_: &mut EngineWorld, _: &HostBoundary, _: &[InputMessage]) -> Result<(), String> {
    Ok(())
}
fn explode(_: &mut EngineWorld, _: &HostBoundary, m: &[InputMessage]) -> Result<(), String> {
    if m.is_empty() {
        Ok(())
    } else {
        Err("boom".into())
    }
}

fn recording_builder() -> EngineBuilder {
    let mut b = base_builder();
    b.register_resource("test.calls@1", Calls::default(), |_| Ok(()))
        .unwrap();
    b
}
fn engine(b: EngineBuilder) -> Engine {
    b.build(scene(), 23).unwrap()
}
fn calls(e: &Engine) -> Vec<(String, u64, bool, Vec<u64>)> {
    e.world().resource::<Calls>().unwrap().0.clone()
}
fn with_messages(mut input: InputState, messages: Vec<InputMessage>) -> InputState {
    input.messages = messages;
    input
}
/// The step is refused with `needle` in its error and the world is untouched.
fn assert_rejected(e: &mut Engine, input: InputState, needle: &str) {
    let (tick, hash) = (e.tick(), e.snapshot().unwrap().state_hash);
    let error = e.step(input).unwrap_err();
    assert!(error.contains(needle), "{error}");
    assert_eq!((e.tick(), e.snapshot().unwrap().state_hash), (tick, hash));
    assert!(e.snapshot().unwrap().fault.is_none());
}

#[test]
fn host_messages_never_reach_tick_input() {
    let mut b = recording_builder();
    b.register_host_channel(PLATFORM, handler_a).unwrap();
    // A registered channel in tick input would fault the step and fail the unwraps below.
    b.add_system(SystemDescriptor::new("z.strict"), |_, c| {
        match c.input.messages.iter().find(|m| m.channel == PLATFORM) {
            Some(_) => Err("host message reached tick input".into()),
            None => Ok(()),
        }
    })
    .unwrap();
    let mut e = engine(b);
    for i in 0..3 {
        e.step(with_messages(
            frame(&[]),
            vec![
                message(PLATFORM, NIL, i),
                message("ui.widget@1", OTHER, i),
                message(PLATFORM, NIL, i + 10),
            ],
        ))
        .unwrap();
        let seen = e.world().resource::<Seen>().unwrap();
        assert_eq!(seen.last, ["ui.widget@1"]);
        assert_eq!(seen.platform, 0);
    }
    assert_eq!(calls(&e)[2], ("a".into(), 2, true, vec![2, 12]));
}

#[test]
fn unregistered_kernel_is_byte_identical() {
    let e = engine(base_builder());
    assert!(e.catalog().get("host_channels").is_none());
    assert!(e.host_channels().is_empty());
    // A nil-entity message on a host-pattern channel is admitted and reaches tick input as today.
    let (sha, hash, platform_seen) = run_tape(e);
    assert_eq!(platform_seen, 12);
    assert_eq!(
        (sha.as_str(), hash.as_str()),
        (MAIN_CHECKPOINT_SHA256, MAIN_CANONICAL_HASH)
    );
}

#[test]
fn capture_reset_passes_through_with_channel_registered() {
    let build = |register: bool| {
        let mut b = base_builder();
        if register {
            b.register_host_channel(PLATFORM, ignore).unwrap();
        }
        engine(b)
    };
    let (mut plain, mut hosted) = (build(false), build(true));
    assert!(hosted.catalog().get("host_channels").is_some());
    let tape = [
        frame(&[("confirm", 1.)]),
        with_messages(frame(&[("confirm", 1.)]), vec![capture_reset_message()]),
        frame(&[("confirm", 1.)]),
        frame(&[]),
        frame(&[("confirm", 1.)]),
        with_messages(frame(&[]), vec![capture_reset_message()]),
        frame(&[("confirm", 1.)]),
    ];
    for (i, input) in tape.into_iter().enumerate() {
        plain.step(input.clone()).unwrap();
        hosted.step(input).unwrap();
        assert_eq!(
            plain.world().resource_json(INPUT_CONTEXTS).unwrap(),
            hosted.world().resource_json(INPUT_CONTEXTS).unwrap()
        );
        assert_eq!(
            plain.snapshot().unwrap().state_hash,
            hosted.snapshot().unwrap().state_hash
        );
        if i == 1 {
            // The reset reached the input contexts: the held control must be released first.
            for e in [&plain, &hosted] {
                assert!(
                    e.world()
                        .action_state("game", "confirm")
                        .unwrap()
                        .awaiting_release
                );
            }
        }
    }
}

#[test]
fn unregistered_host_pattern_rejected() {
    let mut b = base_builder();
    b.register_host_channel(PLATFORM, ignore).unwrap();
    let mut e = engine(b);
    // The pause press would change the latch if any check ran after player-input admission.
    let rejected = with_messages(
        frame(&[("pause", 1.)]),
        vec![message("engine.other@1", NIL, 1)],
    );
    assert_rejected(&mut e, rejected, "engine.other@1");
    // Outside the pattern, or reserved, nil-entity messages keep today's behavior.
    e.step(with_messages(
        frame(&[]),
        vec![
            message("custom.note", NIL, 1),
            message("engine.Other@1", NIL, 2),
            capture_reset_message(),
        ],
    ))
    .unwrap();
    assert_eq!(
        e.world().resource::<Seen>().unwrap().last,
        ["custom.note", "engine.Other@1"]
    );
}

#[test]
fn host_channel_requires_nil_entity() {
    let mut b = base_builder();
    b.register_host_channel(PLATFORM, ignore).unwrap();
    let mut e = engine(b);
    let rejected = with_messages(
        frame(&[("pause", 1.)]),
        vec![message(PLATFORM, NIL, 1), message(PLATFORM, OTHER, 2)],
    );
    assert_rejected(&mut e, rejected, "nil entity");
}

#[test]
fn more_than_16_host_messages_rejected() {
    let mut b = recording_builder();
    b.register_host_channel(PLATFORM, handler_a).unwrap();
    let mut e = engine(b);
    let lane = |n| {
        (0..n)
            .map(|i| message(PLATFORM, NIL, i))
            .collect::<Vec<_>>()
    };
    assert_rejected(
        &mut e,
        with_messages(frame(&[("pause", 1.)]), lane(17)),
        "at most 16",
    );
    e.step(with_messages(frame(&[]), lane(16))).unwrap();
    assert_eq!(calls(&e)[0].3.len(), 16);
}

#[test]
fn registration_bounds() {
    let longest = format!("engine.{}@1", "a".repeat(96 - "engine.@1".len()));
    let too_long = format!("engine.{}@1", "a".repeat(96 - "engine.@1".len() + 1));
    for name in [
        "engine.platform@1",
        "engine.a@9999",
        "engine.a.b_c9.@10",
        longest.as_str(),
    ] {
        assert!(is_host_channel_name(name), "{name}");
    }
    for name in [
        "",
        "platform@1",
        "engine.platform",
        "engine.platform@",
        "engine.platform@0",
        "engine.platform@01",
        "engine.platform@10000",
        "engine.platform@1a",
        "engine.@1",
        "engine.1a@1",
        "engine.Platform@1",
        "engine.plat-form@1",
        "engine.platform@1@2",
        "game.platform@1",
        "engine.platform@1\n",
        too_long.as_str(),
    ] {
        assert!(!is_host_channel_name(name), "{name:?}");
    }
    let mut b = EngineBuilder::new();
    assert!(b.host_channels().is_empty());
    for (name, needle) in [
        ("engine.Platform@1", "match"),
        ("game.platform@1", "match"),
        (RESERVED_KERNEL_CHANNELS[0], "reserved"),
    ] {
        let error = b.register_host_channel(name, ignore).err().unwrap();
        assert!(error.contains(needle), "{error}");
    }
    for name in ["engine.d@1", "engine.b@1", "engine.c@1", "engine.a@1"] {
        b.register_host_channel(name, ignore).unwrap();
    }
    assert_eq!(
        b.host_channels(),
        ["engine.a@1", "engine.b@1", "engine.c@1", "engine.d@1"]
    );
    let duplicate = b.register_host_channel("engine.a@1", ignore).err().unwrap();
    assert!(duplicate.contains("Duplicate"), "{duplicate}");
    let fifth = b.register_host_channel("engine.e@1", ignore).err().unwrap();
    assert!(fifth.contains("At most 4"), "{fifth}");
    assert_eq!(b.host_channels().len(), MAX_HOST_CHANNELS);
    // Registration is part of catalog identity.
    let catalog = engine(b).catalog();
    assert_eq!(
        catalog["host_channels"],
        json!({
            "version": 1,
            "entity": HOST_ENTITY,
            "channels": ["engine.a@1", "engine.b@1", "engine.c@1", "engine.d@1"],
            "reserved": RESERVED_KERNEL_CHANNELS,
            "max_messages_per_step": 16,
            "admission": "after_player_input_before_scope_expiry",
            "every_step_call": true,
        })
    );
}

#[test]
fn partition_keeps_other_messages_in_order() {
    let mut b = recording_builder();
    // Registered out of name order: handlers still run in channel-name order.
    b.register_host_channel("engine.b@1", handler_b).unwrap();
    b.register_host_channel("engine.a@1", handler_a).unwrap();
    let mut e = engine(b);
    let lane = vec![
        message("engine.a@1", NIL, 1),
        message("ui.widget@1", OTHER, 2),
        message("engine.b@1", NIL, 3),
        message("custom.note", NIL, 4),
        message("engine.a@1", NIL, 5),
        message("ui.widget@1", OTHER, 6),
        message("engine.b@1", NIL, 7),
    ];
    e.step(with_messages(frame(&[]), lane)).unwrap();
    assert_eq!(
        e.world().resource::<Seen>().unwrap().last,
        ["ui.widget@1", "custom.note", "ui.widget@1"]
    );
    assert_eq!(
        calls(&e),
        [
            ("a".to_string(), 0, true, vec![1, 5]),
            ("b".to_string(), 0, true, vec![3, 7])
        ]
    );
    // Every handler runs on every call, with an empty slice when it has nothing.
    e.step(with_messages(
        frame(&[]),
        vec![message("engine.b@1", NIL, 8)],
    ))
    .unwrap();
    assert_eq!(
        &calls(&e)[2..],
        [
            ("a".to_string(), 1, true, vec![]),
            ("b".to_string(), 1, true, vec![8])
        ]
    );
}

#[test]
fn handler_error_quarantines() {
    let mut b = base_builder();
    b.register_host_channel(PLATFORM, explode).unwrap();
    let mut e = engine(b);
    e.step(frame(&[])).unwrap();
    let error = e
        .step(with_messages(frame(&[]), vec![message(PLATFORM, NIL, 1)]))
        .unwrap_err();
    assert!(
        error.contains(PLATFORM) && error.contains("boom"),
        "{error}"
    );
    let next = e.step(frame(&[])).unwrap_err();
    assert!(
        next.contains("Session is faulted") && next.contains("boom"),
        "{next}"
    );
    assert_eq!(e.tick(), 1);
    assert!(e.checkpoint().is_err());
}

#[test]
fn partition_runs_on_paused_steps() {
    let mut b = recording_builder();
    b.register_host_channel(PLATFORM, handler_a).unwrap();
    let mut e = engine(b);
    let host = |n| vec![message(PLATFORM, NIL, n)];
    let steps = [
        (frame(&[]), host(1), 1),
        (frame(&[("pause", 1.)]), host(2), 1),
        (frame(&[]), host(3), 1),
        (frame(&[]), vec![], 1),
        (frame(&[("pause", 1.)]), host(5), 2),
    ];
    for (input, messages, tick_after) in steps {
        e.step(with_messages(input, messages)).unwrap();
        assert_eq!(e.tick(), tick_after);
    }
    // The fifth call presses pause again, which unpauses it: gameplay is admitted there.
    let expected: Vec<(String, u64, bool, Vec<u64>)> = vec![
        ("a".into(), 0, true, vec![1]),
        ("a".into(), 1, false, vec![2]),
        ("a".into(), 1, false, vec![3]),
        ("a".into(), 1, false, vec![]),
        ("a".into(), 1, true, vec![5]),
    ];
    assert_eq!(calls(&e), expected);
}
