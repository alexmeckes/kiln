#[test]
fn a_skipped_draw_keeps_the_pixel_receipt_stale_until_a_frame_is_drawn() {
    use super::pixel_fit_refresh_due;

    // An occluded, outdated or timed-out surface returns Ok without a frame:
    // the receipt still lacks the new pipeline and surface, so it is not read.
    assert!(!pixel_fit_refresh_due(true, true, 0, 0));
    assert!(!pixel_fit_refresh_due(true, true, 7, 7));
    // The first drawn frame after the event refreshes it, across a wrap too.
    assert!(pixel_fit_refresh_due(true, true, 0, 1));
    assert!(pixel_fit_refresh_due(true, true, u32::MAX, 0));
    // A failed draw or a fresh receipt never re-reads.
    assert!(!pixel_fit_refresh_due(true, false, 0, 1));
    assert!(!pixel_fit_refresh_due(false, true, 0, 1));
}

#[test]
fn a_scripted_resize_may_pin_the_surface_and_keeps_its_trace_shape_without_one() {
    use super::Operation;

    let plain = r#"{"op":"resize","width":540,"height":960}"#;
    let operation: Operation = serde_json::from_str(plain).unwrap();
    assert!(matches!(operation, Operation::Resize { surface: None, .. }));
    assert_eq!(serde_json::to_string(&operation).unwrap(), plain);
    let pinned: Operation =
        serde_json::from_str(r#"{"op":"resize","width":540,"height":960,"surface":[1080,1920]}"#)
            .unwrap();
    assert!(matches!(
        pinned,
        Operation::Resize {
            surface: Some([1080, 1920]),
            ..
        }
    ));
}

#[test]
fn escape_resumes_a_paused_modal_but_keeps_running_modal_routing() {
    use super::{EscapePriority, escape_priority};

    // Modal UI gets Escape only while running. Resuming must not submit a
    // close action to a saved dialog whose animation is still suspended.
    assert_eq!(
        escape_priority(true, false, false, true),
        EscapePriority::Resume
    );
    assert_eq!(
        escape_priority(true, false, false, false),
        EscapePriority::Ui
    );
    assert_eq!(
        escape_priority(false, false, false, true),
        EscapePriority::Ui
    );
    assert_eq!(escape_priority(true, true, false, true), EscapePriority::Ui);

    // Cancelling an in-flight load/travel keeps its existing precedence.
    for paused in [false, true] {
        assert_eq!(
            escape_priority(true, false, true, paused),
            EscapePriority::CancelAdmission
        );
    }
}

#[test]
fn wheel_units_and_direction_match_logical_downward_pixels() {
    use super::*;
    assert_eq!(
        logical_wheel(MouseScrollDelta::LineDelta(0.5, -1.), 2.),
        [12., 24.]
    );
    assert_eq!(
        logical_wheel(
            MouseScrollDelta::PixelDelta(tao::dpi::PhysicalPosition::new(24., -48.)),
            2.
        ),
        [12., 24.]
    );
    assert_eq!(
        logical_wheel(MouseScrollDelta::LineDelta(0., f32::NAN), 1.),
        [0., 0.]
    );
}
use super::*;
#[test]
#[allow(deprecated)]
fn scripted_input_ignores_ambient_devices_but_keeps_window_lifecycle() {
    // Tao explicitly provides this dummy identifier for unit tests. It is
    // used only for event classification, never passed to a device API.
    let device_id = unsafe { tao::event::DeviceId::dummy() };
    let events = [
        WindowEvent::CursorMoved {
            device_id,
            position: tao::dpi::PhysicalPosition::new(100., 90.),
            modifiers: Default::default(),
        },
        WindowEvent::CursorLeft { device_id },
        WindowEvent::MouseInput {
            device_id,
            state: ElementState::Pressed,
            button: MouseButton::Left,
            modifiers: Default::default(),
        },
        WindowEvent::MouseWheel {
            device_id,
            delta: MouseScrollDelta::LineDelta(0., 1.),
            phase: tao::event::TouchPhase::Moved,
            modifiers: Default::default(),
        },
    ];
    for event in events {
        assert!(!accepts_window_event(true, &event));
        assert!(accepts_window_event(false, &event));
    }
    for event in [
        WindowEvent::Focused(false),
        WindowEvent::Focused(true),
        WindowEvent::Resized(tao::dpi::PhysicalSize::new(800, 450)),
        WindowEvent::CloseRequested,
    ] {
        assert!(accepts_window_event(true, &event));
        assert!(accepts_window_event(false, &event));
    }
}

#[test]
fn title_keeps_pause_state_and_save_rejection_visible_together() {
    assert_eq!(
        window_title("Fixture", false, None),
        "Fixture — F5 Save · F9 Load · Esc Pause"
    );
    assert_eq!(
        window_title("Fixture", true, Some("Save is incompatible")),
        "Fixture — Paused · F5 Save · F9 Load · Esc Resume — Save is incompatible"
    );
    assert_eq!(
        window_title("Fixture", false, Some("Save is incompatible")),
        "Fixture — F5 Save · F9 Load · Esc Pause — Save is incompatible"
    );
}

#[test]
fn logical_viewport_accepts_hidpi_and_never_rounds_to_zero() {
    assert_eq!(logical_size(5120, 2880, 2.).unwrap(), [2560, 1440]);
    assert_eq!(logical_size(1, 1, 3.).unwrap(), [1, 1]);
    assert!(logical_size(800, 600, f64::NAN).is_err());
    assert!(logical_size(800, 600, 0.).is_err());
    assert!((MAX_LOGICAL_WINDOW_SIDE as usize).pow(2) * 4 <= 32 * 1024 * 1024);
}

#[test]
fn diagnostic_json_measurement_obeys_exact_byte_budget() {
    let value = json!({"text":"Native ✓"});
    let bytes = serde_json::to_vec(&value).unwrap();
    assert_eq!(
        measured_json_size(&value, bytes.len()).unwrap(),
        bytes.len()
    );
    assert!(measured_json_size(&value, bytes.len() - 1).is_err());
}

#[test]
fn scene_binds_escape_detects_escape_keyboard_binding() {
    let plain = json!({
        "schema_version": 1,
        "id": "00000000-0000-4000-8000-000000000001",
        "label": "No Escape",
        "entities": {}
    });
    let sim_plain = engine_runtime::Simulation::from_json(&plain.to_string(), 1, false).unwrap();
    assert!(!scene_binds_escape(sim_plain.engine().world()));

    let with_escape = json!({
        "schema_version": 1,
        "id": "00000000-0000-4000-8000-000000000002",
        "label": "With Escape",
        "entities": {
            "00000000-0000-4000-8000-000000000010": {
                "label": "Input",
                "components": {
                    "engine.input_map@1": {
                        "bindings": [{
                            "kind": "keyboard",
                            "code": "Escape",
                            "action": "move_x",
                            "value": 1.0
                        }]
                    }
                }
            }
        }
    });
    let sim_escape =
        engine_runtime::Simulation::from_json(&with_escape.to_string(), 1, false).unwrap();
    assert!(scene_binds_escape(sim_escape.engine().world()));
}

#[test]
fn fullscreen_action_recovers_after_an_input_context_reset() {
    use super::super::HOST_FULLSCREEN_EVENT as FULLSCREEN;
    use engine_core::input_contexts::{InputContext, InputContextsPlugin, capture_reset_message};
    let scene = || {
        serde_json::from_value(json!({
            "schema_version": 1,
            "id": "00000000-0000-4000-8000-000000000001",
            "label": "Fullscreen",
            "entities": {}
        }))
        .unwrap()
    };
    let plain = engine_core::EngineBuilder::new().build(scene(), 1).unwrap();
    assert!(!reports_fullscreen(plain.world()));

    let mut builder = engine_core::EngineBuilder::new();
    builder
        .register_action(FULLSCREEN, "Fullscreen", 0., 1.)
        .unwrap();
    builder
        .add_plugin(InputContextsPlugin {
            default_context: "game".into(),
            contexts: vec![InputContext {
                name: "game".into(),
                actions: [FULLSCREEN.to_owned()].into(),
                modal: false,
                buffer_samples: 0,
            }],
        })
        .unwrap();
    let mut engine = builder.build(scene(), 1).unwrap();
    let mut seen = Vec::new();
    for tick in 0..6 {
        let mut input = engine_core::InputState::default();
        if tick == 2 {
            input.messages.push(capture_reset_message());
        }
        if reports_fullscreen(engine.world()) {
            input.actions.insert(FULLSCREEN.into(), 1.);
        }
        engine.step(input).unwrap();
        let state = engine.world().action_state("game", FULLSCREEN).unwrap();
        seen.push(state.value);
    }
    assert_eq!(seen, [1., 1., 0., 0., 1., 1.]);
}

#[test]
fn window_title_omits_escape_pause_hint_when_game_owns_escape() {
    assert_eq!(
        window_title_for_controls("Fixture", false, true, None),
        "Fixture — F5 Save · F9 Load"
    );
    assert_eq!(
        window_title_for_controls("Fixture", true, true, None),
        "Fixture — Paused · F5 Save · F9 Load · Esc Resume"
    );
}

#[test]
fn parse_script_bytes_supports_legacy_array_and_trace_envelope() {
    let legacy = br#"[{"op":"step"},{"op":"pause","paused":true}]"#;
    let parsed_legacy = parse_script_bytes(legacy).unwrap();
    assert_eq!(parsed_legacy.trace, TraceMode::Full);
    assert!(parsed_legacy.paths.is_empty());
    assert_eq!(parsed_legacy.operations.len(), 2);
    assert_eq!(
        serde_json::to_string(&parsed_legacy.operations[0]).unwrap(),
        r#"{"op":"step"}"#
    );

    let envelope = br#"{
        "trace": "digest",
        "paths": ["/checkpoint/tick"],
        "operations": [
            {"op": "step"},
            {"op": "step", "trace": "none"},
            {"op": "step", "trace": "digest", "paths": ["/snapshot/entities"]}
        ]
    }"#;
    let parsed_env = parse_script_bytes(envelope).unwrap();
    assert_eq!(parsed_env.trace, TraceMode::Digest);
    assert_eq!(parsed_env.paths, vec!["/checkpoint/tick".to_owned()]);
    assert_eq!(parsed_env.operations.len(), 3);

    // Reject malformed trace pointers.
    let bad_pointer =
        br#"{"trace":"digest","paths":["no_leading_slash"],"operations":[{"op":"step"}]}"#;
    assert!(parse_script_bytes(bad_pointer).is_err());
}

#[test]
fn build_trace_entry_digest_and_paths_avoid_full_state_bloat() {
    let large_blob = "x".repeat(64 * 1024);
    let observation = json!({
        "checkpoint": {"tick": 42, "payload": large_blob},
        "snapshot": {"entities": []},
        "session": null
    });
    let paths = vec!["/checkpoint/tick".to_owned()];
    let digest_entry = build_trace_entry(TraceEntryInput {
        operation: json!({"op": "step"}),
        ui_focus: None,
        ui_modal: None,
        ui_stats: json!({}),
        resources: json!({}),
        audio: json!({}),
        tick: 42,
        observation: observation.clone(),
        mode: TraceMode::Digest,
        paths: &paths,
    })
    .unwrap();
    assert!(digest_entry.get("state").is_none());
    assert_eq!(digest_entry["tick"], 42);
    assert!(digest_entry["state_sha256"].as_str().unwrap().len() == 64);
    assert_eq!(digest_entry["paths"]["/checkpoint/tick"], 42);
    let digest_bytes = serde_json::to_vec(&digest_entry).unwrap().len();
    assert!(
        digest_bytes < 1024,
        "digest entry should stay tiny: {digest_bytes}"
    );

    let full_entry = build_trace_entry(TraceEntryInput {
        operation: json!({"op": "step"}),
        ui_focus: None,
        ui_modal: None,
        ui_stats: json!({}),
        resources: json!({}),
        audio: json!({}),
        tick: 42,
        observation,
        mode: TraceMode::Full,
        paths: &[],
    })
    .unwrap();
    assert!(full_entry.get("state").is_some());
}

#[test]
fn stamp_perf_overlay_renders_within_bounds_and_handles_tiny_surfaces() {
    // Disabled overlay ignores tick/frame telemetry (zero cost when disabled).
    let mut disabled = PerfOverlay::default();
    disabled.observe_tick(5.0);
    disabled.observe_frame(Instant::now());
    assert_eq!(disabled.tick_ms, 0.0);
    assert_eq!(disabled.history_len, 0);

    let mut perf = PerfOverlay {
        enabled: true,
        frame_ms: 16.67,
        tick_ms: 0.42,
        ..Default::default()
    };
    assert!((perf.fps() - 60.0).abs() < 0.2);
    perf.observe_tick(1.0);
    assert!(perf.tick_ms > 0.42);
    // Populate green (<=16.7ms), yellow (<=33.3ms), and red (>33.3ms) samples.
    for _ in 0..10 {
        perf.record_frame_ms(10.0);
    }
    for _ in 0..5 {
        perf.record_frame_ms(24.0);
    }
    for _ in 0..5 {
        perf.record_frame_ms(44.0);
    }
    assert_eq!(perf.history_len, 20);

    // Tiny surfaces must not panic.
    let mut tiny = vec![0u8; 4];
    stamp_perf_overlay(&mut tiny, [1, 1], &perf, 5, PerfHudStats::default());
    let mut empty = Vec::new();
    stamp_perf_overlay(&mut empty, [0, 0], &perf, 0, PerfHudStats::default());

    // Standard surface receives HUD background, bitmap glyphs, 16.7ms reference line,
    // and green/yellow/red sparkline bars.
    let size = [320, 140];
    let mut rgba = vec![0u8; (size[0] * size[1] * 4) as usize];
    stamp_perf_overlay(
        &mut rgba,
        size,
        &perf,
        1497,
        PerfHudStats {
            frame: Some(engine_render::RenderFrameStats {
                sprite_quads: 4000,
                culled_sprites: 120,
                sprite_batches: 3,
                ui_upload_mode: engine_render::UiUploadMode::Partial,
                ui_upload_bytes: 16384,
                ui_overlay_uploads: 5,
                present_mode: "fifo",
                backend: "Dx12",
            }),
            ..Default::default()
        },
    );
    let (pixels, _) = rgba.as_chunks::<4>();
    let non_zero_pixels = pixels.iter().filter(|px| px[3] > 0).count();
    let glyph_pixels = pixels
        .iter()
        .filter(|px| **px == [235, 248, 255, 255])
        .count();
    let ref_pixels = pixels
        .iter()
        .filter(|px| **px == PERF_SPARKLINE_REF_LINE)
        .count();
    let green_pixels = pixels
        .iter()
        .filter(|px| **px == PERF_SPARKLINE_GREEN)
        .count();
    let yellow_pixels = pixels
        .iter()
        .filter(|px| **px == PERF_SPARKLINE_YELLOW)
        .count();
    let red_pixels = pixels
        .iter()
        .filter(|px| **px == PERF_SPARKLINE_RED)
        .count();
    assert!(
        non_zero_pixels > 500,
        "expected HUD box pixels, got {non_zero_pixels}"
    );
    assert!(
        glyph_pixels > 100,
        "expected bitmap text pixels, got {glyph_pixels}"
    );
    assert!(ref_pixels > 0, "expected 16.7ms reference line pixels");
    assert!(green_pixels > 0, "expected green sparkline bar pixels");
    assert!(yellow_pixels > 0, "expected yellow sparkline bar pixels");
    assert!(red_pixels > 0, "expected red sparkline bar pixels");

    // Ring buffer wraps cleanly after >PERF_HISTORY_LEN frames, keeping the newest in order.
    let mut ring = PerfOverlay {
        enabled: true,
        ..Default::default()
    };
    let total = PERF_HISTORY_LEN + 5;
    for i in 1..=total {
        ring.record_frame_ms(i as f64);
    }
    let samples: Vec<f32> = ring.history_samples().collect();
    assert_eq!(samples.len(), PERF_HISTORY_LEN);
    assert_eq!(samples[0], 6.0);
    assert_eq!(samples[PERF_HISTORY_LEN - 1], total as f32);
}

#[test]
fn coop_hud_line_formats_telemetry_without_secrets_and_stamps_into_perf_overlay() {
    use super::{PerfOverlay, format_coop_hud_line, stamp_perf_overlay};

    let stats = super::super::CoopStats {
        connected: true,
        peer: "alice_01".into(),
        generation: 2,
        server_tick: 120,
        predicted_tick: 122,
        reconciliations: 3,
        late_inputs: 1,
        scene_reloads: 0,
        last_error: None,
    };
    let line = format_coop_hud_line(&stats);
    assert_eq!(line, "COOP ALICE_01 S:120 P:122 R:3 L:1");

    let reloaded_stats = super::super::CoopStats {
        scene_reloads: 2,
        ..stats.clone()
    };
    assert_eq!(
        format_coop_hud_line(&reloaded_stats),
        "COOP ALICE_01 S:120 P:122 R:3 L:1 reloads=2"
    );

    // Long peer names are bounded so the HUD box stays compact
    let long_stats = super::super::CoopStats {
        peer: "very_long_peer_name_exceeding_cap".into(),
        ..stats.clone()
    };
    assert_eq!(
        format_coop_hud_line(&long_stats),
        "COOP VERY_LONG_PE S:120 P:122 R:3 L:1"
    );

    let perf = PerfOverlay {
        enabled: true,
        frame_ms: 16.6,
        tick_ms: 0.5,
        ..Default::default()
    };
    let size = [420, 160];
    let mut without_coop = vec![0u8; (size[0] * size[1] * 4) as usize];
    let mut with_coop = vec![0u8; (size[0] * size[1] * 4) as usize];
    stamp_perf_overlay(&mut without_coop, size, &perf, 12, PerfHudStats::default());
    stamp_perf_overlay(
        &mut with_coop,
        size,
        &perf,
        12,
        PerfHudStats {
            coop: Some(&stats),
            ..Default::default()
        },
    );

    let count_glyphs = |buf: &[u8]| {
        let (pixels, _) = buf.as_chunks::<4>();
        pixels
            .iter()
            .filter(|px| **px == [235, 248, 255, 255])
            .count()
    };
    assert!(
        count_glyphs(&with_coop) > count_glyphs(&without_coop),
        "expected co-op HUD line to stamp additional glyph pixels"
    );

    // Tiny surface with co-op stats must not panic
    let mut tiny = vec![0u8; 4];
    stamp_perf_overlay(
        &mut tiny,
        [1, 1],
        &perf,
        1,
        PerfHudStats {
            coop: Some(&stats),
            ..Default::default()
        },
    );

    // Co-op camera mode badge appends compact cam=3P / cam=1P / cam=SCENE on the HUD line
    for tag in ["3P", "1P", "SCENE"] {
        let mut hud = PreparedPerfHud::default();
        assert!(hud.prepare_into(
            size,
            &perf,
            12,
            PerfHudStats {
                coop: Some(&stats),
                coop_camera: Some(tag),
                ..Default::default()
            },
        ));
        let expected_suffix = format!(" cam={tag}");
        assert!(
            hud.active_lines()
                .iter()
                .any(|l| l.starts_with("COOP ALICE_01 ") && l.ends_with(&expected_suffix)),
            "expected TCP co-op HUD line ending with {expected_suffix}, got {:?}",
            hud.active_lines()
        );
    }

    // UDP + rollback HUD lines format cleanly and stamp additional glyph pixels
    let udp_stats = super::super::UdpCoopStats {
        connected: true,
        transport: "UDP-RELAY".into(),
        room_code: Some("WAVE-17".into()),
        peer: "alice".into(),
        session_id: Some("relay:WAVE-17".into()),
        current_tick: 120,
        confirmed_tick: Some(118),
        rollback_window: 8,
        rollbacks: 2,
        resimulated_ticks: 6,
        mispredictions: 2,
        packets_sent: 125,
        packets_received: 121,
        snapshots_received: 0,
        last_snapshot_tick: None,
        last_error: None,
    };
    let udp_lines = super::format_udp_coop_hud_lines(&udp_stats);
    assert_eq!(udp_lines[0], "UDP-RELAY ALICE T:120 C:118 RB:2 RS:6");
    assert_eq!(udp_lines[1], "PKT S:125 R:121 OK");
    let mut with_udp = vec![0u8; (size[0] * size[1] * 4) as usize];
    stamp_perf_overlay(
        &mut with_udp,
        size,
        &perf,
        12,
        PerfHudStats {
            udp_coop: Some(&udp_stats),
            ..Default::default()
        },
    );
    assert!(
        count_glyphs(&with_udp) > count_glyphs(&without_coop),
        "expected UDP rollback HUD lines to stamp additional glyph pixels"
    );
    stamp_perf_overlay(
        &mut tiny,
        [1, 1],
        &perf,
        1,
        PerfHudStats {
            udp_coop: Some(&udp_stats),
            ..Default::default()
        },
    );
    let mut udp_cam_hud = PreparedPerfHud::default();
    assert!(udp_cam_hud.prepare_into(
        size,
        &perf,
        12,
        PerfHudStats {
            udp_coop: Some(&udp_stats),
            coop_camera: Some("1P"),
            ..Default::default()
        },
    ));
    assert!(
        udp_cam_hud
            .active_lines()
            .iter()
            .any(|l| l == "PKT S:125 R:121 OK cam=1P"),
        "expected UDP co-op HUD line with cam=1P, got {:?}",
        udp_cam_hud.active_lines()
    );

    // Hot-reload HUD line formats cleanly and stamps additional glyph pixels
    let reload_stats = super::super::HotReloadStats {
        watched_path: "scenes/main.scene.json".into(),
        reloads_succeeded: 4,
        reloads_failed: 1,
        last_status: Some("tick 0".into()),
        last_error: None,
    };
    assert_eq!(
        super::format_hot_reload_hud_line(&reload_stats),
        "HOTRELOAD OK:4 ERR:1"
    );
    let mut with_reload = vec![0u8; (size[0] * size[1] * 4) as usize];
    stamp_perf_overlay(
        &mut with_reload,
        size,
        &perf,
        12,
        PerfHudStats {
            hot_reload: Some(&reload_stats),
            ..Default::default()
        },
    );
    assert!(
        count_glyphs(&with_reload) > count_glyphs(&without_coop),
        "expected hot-reload HUD line to stamp additional glyph pixels"
    );
    stamp_perf_overlay(
        &mut tiny,
        [1, 1],
        &perf,
        1,
        PerfHudStats {
            hot_reload: Some(&reload_stats),
            ..Default::default()
        },
    );
}

#[test]
fn desktop_control_flow_covers_all_five_adaptive_modes() {
    let now = Instant::now();
    // Active visible gameplay -> Poll (zero OS sleep).
    assert_eq!(
        desktop_control_flow(true, false, false, false, now),
        ControlFlow::Poll
    );
    // Visible co-op -> Poll even if paused flag is true.
    assert_eq!(
        desktop_control_flow(true, true, true, false, now),
        ControlFlow::Poll
    );
    // Scripted harness -> 8 ms deterministic pacing regardless of visibility/pause.
    assert_eq!(
        desktop_control_flow(true, false, false, true, now),
        ControlFlow::WaitUntil(now + Duration::from_millis(8))
    );
    // Visible paused single-player -> 16 ms (~60 Hz responsive UI).
    assert_eq!(
        desktop_control_flow(true, true, false, false, now),
        ControlFlow::WaitUntil(now + Duration::from_millis(16))
    );
    // Hidden/minimized co-op -> 8 ms keeps network sessions responsive.
    assert_eq!(
        desktop_control_flow(false, false, true, false, now),
        ControlFlow::WaitUntil(now + Duration::from_millis(8))
    );
    // Hidden/minimized single-player -> 50 ms low-CPU idle pacing.
    assert_eq!(
        desktop_control_flow(false, false, false, false, now),
        ControlFlow::WaitUntil(now + Duration::from_millis(50))
    );
}

#[test]
fn prepared_perf_hud_subrect_matches_full_surface_stamp_bit_for_bit() {
    let size = [1280u32, 720u32];
    let mut perf = PerfOverlay {
        enabled: true,
        ..Default::default()
    };
    perf.record_frame_ms(8.2);
    perf.record_frame_ms(16.6);
    perf.record_frame_ms(34.5);
    perf.observe_tick(1.4);

    // Non-trivial base UI pattern so sub-rect restoration + overlay blending are verified.
    let mut base = vec![0u8; (size[0] * size[1] * 4) as usize];
    for (i, px) in base.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        px[0] = (i % 251) as u8;
        px[1] = ((i / 7) % 251) as u8;
        px[2] = ((i / 19) % 251) as u8;
        px[3] = 255;
    }

    let mut full = base.clone();
    let full_rect = stamp_perf_overlay(&mut full, size, &perf, 42, PerfHudStats::default())
        .expect("HUD rect on 1280x720");

    let prepared = PreparedPerfHud::prepare(size, &perf, 42, PerfHudStats::default()).unwrap();
    assert_eq!(prepared.rect(), Some(full_rect));

    let mut sub = Vec::new();
    crate::native::ui_upload::extract_subrect(&base, size, full_rect, &mut sub);
    prepared.stamp_into_region(&mut sub, full_rect, size, &perf);

    // Extract the exact same sub-rect from `full` and verify bit-exact equality.
    let mut expected_sub = Vec::new();
    crate::native::ui_upload::extract_subrect(&full, size, full_rect, &mut expected_sub);
    assert_eq!(sub, expected_sub);

    // Verify pixels outside `full_rect` in `full` were untouched.
    let [rx, ry, rw, rh] = full_rect;
    for y in 0..size[1] {
        for x in 0..size[0] {
            if x >= rx && x < rx + rw && y >= ry && y < ry + rh {
                continue;
            }
            let off = ((y * size[0] + x) * 4) as usize;
            assert_eq!(&full[off..off + 4], &base[off..off + 4]);
        }
    }
}

#[test]
fn perf_overlay_percentiles_and_one_percent_low_cover_empty_steady_hitch_and_wrap() {
    // 1. Empty history produces zeroed finite stats.
    let empty = PerfOverlay::default();
    assert_eq!(empty.percentiles(), FrameTimePercentiles::default());
    assert_eq!(PERF_HISTORY_LEN, 120);
    assert_eq!(PERF_SPARKLINE_LEN, 60);

    // 2. Steady 120 FPS (8.3333 ms).
    let mut steady = PerfOverlay::default();
    for _ in 0..100 {
        steady.record_frame_ms(1000.0 / 120.0);
    }
    let s = steady.percentiles();
    assert_eq!(s.samples, 100);
    assert!((s.avg_ms - 8.333_333).abs() < 0.01);
    assert!((s.p50_ms - 8.333_333).abs() < 0.01);
    assert!((s.p95_ms - 8.333_333).abs() < 0.01);
    assert!((s.p99_ms - 8.333_333).abs() < 0.01);
    assert!((s.fps_avg - 120.0).abs() < 0.1);
    assert!((s.fps_1pct_low - 120.0).abs() < 0.1);

    // 3. Single 50 ms hitch in 100 frames (99 x 8 ms + 1 x 50 ms).
    let mut one_hitch = PerfOverlay::default();
    for _ in 0..99 {
        one_hitch.record_frame_ms(8.0);
    }
    one_hitch.record_frame_ms(50.0);
    let h1 = one_hitch.percentiles();
    assert_eq!(h1.samples, 100);
    assert_eq!(h1.p50_ms, 8.0);
    assert_eq!(h1.p95_ms, 8.0);
    assert!((h1.fps_1pct_low - 20.0).abs() < 0.01);

    // 4. Dual 50 ms hitches in full 120-frame window (118 x 8 ms + 2 x 50 ms).
    let mut dual_hitch = PerfOverlay::default();
    for _ in 0..118 {
        dual_hitch.record_frame_ms(8.0);
    }
    dual_hitch.record_frame_ms(50.0);
    dual_hitch.record_frame_ms(50.0);
    let h2 = dual_hitch.percentiles();
    assert_eq!(h2.samples, 120);
    assert_eq!(h2.p50_ms, 8.0);
    assert_eq!(h2.p95_ms, 8.0);
    assert_eq!(h2.p99_ms, 50.0);
    assert!((h2.fps_1pct_low - 20.0).abs() < 0.01);

    // 5. Ring wraparound (>120 samples) completely evicts stale hitches.
    for _ in 0..120 {
        dual_hitch.record_frame_ms(8.0);
    }
    let wrapped = dual_hitch.percentiles();
    assert_eq!(wrapped.samples, 120);
    assert_eq!(wrapped.p99_ms, 8.0);
    assert!((wrapped.fps_1pct_low - 125.0).abs() < 0.01);

    // 6. observe_presented_frame records frame-to-frame deltas even when HUD is disabled.
    let mut hidden = PerfOverlay::default();
    assert!(!hidden.enabled);
    let t0 = Instant::now();
    hidden.observe_presented_frame(t0);
    hidden.observe_presented_frame(t0 + Duration::from_millis(10));
    hidden.observe_presented_frame(t0 + Duration::from_millis(20));
    let hp = hidden.percentiles();
    assert_eq!(hp.samples, 2);
    assert!((hp.p50_ms - 10.0).abs() < 0.05);
    assert!((hp.fps_avg - 100.0).abs() < 0.5);
}

#[test]
fn frame_time_stats_json_and_hud_percentile_line_with_present_mode_tags() {
    assert_eq!(present_mode_short_tag("mailbox"), "MBX");
    assert_eq!(present_mode_short_tag("immediate"), "IMM");
    assert_eq!(present_mode_short_tag("fifo"), "FIFO");
    assert_eq!(present_mode_short_tag("fifo_relaxed"), "FIFR");
    assert_eq!(present_mode_short_tag("auto"), "AUTO");

    let mut perf = PerfOverlay {
        enabled: true,
        ..Default::default()
    };
    for _ in 0..118 {
        perf.record_frame_ms(8.0);
    }
    perf.record_frame_ms(25.0);
    perf.record_frame_ms(40.0);

    let report_stats = frame_time_stats_json(&perf, Some("mailbox"));
    assert_eq!(report_stats["samples"], 120);
    assert_eq!(report_stats["present_mode"], "mailbox");
    assert_eq!(report_stats["p50_ms"].as_f64().unwrap(), 8.0);
    assert_eq!(report_stats["p95_ms"].as_f64().unwrap(), 8.0);
    assert_eq!(report_stats["p99_ms"].as_f64().unwrap(), 25.0);
    assert!(report_stats["avg_ms"].as_f64().unwrap() > 8.0);
    assert!(report_stats["fps_avg"].as_f64().unwrap() > 100.0);
    assert!(report_stats["fps_1pct_low"].as_f64().unwrap() < 40.0);

    // Sub-rect PreparedPerfHud with RenderFrameStats (MBX tag) matches full-surface stamp bit-exact.
    let size = [1280u32, 720u32];
    let base = vec![0u8; (size[0] * size[1] * 4) as usize];
    let stats = engine_render::RenderFrameStats {
        sprite_quads: 1200,
        culled_sprites: 64,
        sprite_batches: 4,
        ui_upload_mode: engine_render::UiUploadMode::Partial,
        ui_upload_bytes: 8192,
        ui_overlay_uploads: 3,
        present_mode: "mailbox",
        backend: "Dx12",
    };
    let mut full = base.clone();
    let hud_stats = PerfHudStats {
        frame: Some(stats),
        ..Default::default()
    };
    let full_rect = stamp_perf_overlay(&mut full, size, &perf, 32, hud_stats).unwrap();
    let prepared = PreparedPerfHud::prepare(size, &perf, 32, hud_stats).unwrap();
    assert_eq!(prepared.rect(), Some(full_rect));

    let mut sub = Vec::new();
    crate::native::ui_upload::extract_subrect(&base, size, full_rect, &mut sub);
    prepared.stamp_into_region(&mut sub, full_rect, size, &perf);
    let mut expected_sub = Vec::new();
    crate::native::ui_upload::extract_subrect(&full, size, full_rect, &mut expected_sub);
    assert_eq!(sub, expected_sub);
}

#[test]
fn focus_scratch_detects_all_transitions_without_reallocation() {
    let mut scratch = FocusScratch::default();

    // None -> None
    scratch.capture(None);
    assert!(!scratch.changed(None));

    // None -> Some
    scratch.capture(None);
    assert!(scratch.changed(Some("widget-alpha")));

    // Some -> Same (warm capacity once, then verify zero reallocations across steady-state frames)
    scratch.capture(Some("widget-alpha"));
    assert!(!scratch.changed(Some("widget-alpha")));
    let ptr = scratch.buffer.as_ptr();
    let cap = scratch.buffer.capacity();
    assert!(cap >= "widget-alpha".len());
    for _ in 0..64 {
        scratch.capture(Some("widget-alpha"));
        assert!(!scratch.changed(Some("widget-alpha")));
        assert_eq!(scratch.buffer.as_ptr(), ptr);
        assert_eq!(scratch.buffer.capacity(), cap);
    }

    // Some -> Different
    scratch.capture(Some("widget-alpha"));
    assert!(scratch.changed(Some("widget-beta")));

    // Some -> None
    scratch.capture(Some("widget-alpha"));
    assert!(scratch.changed(None));

    // Steady-state None keeps capacity without reallocating
    for _ in 0..16 {
        scratch.capture(None);
        assert!(!scratch.changed(None));
        assert_eq!(scratch.buffer.as_ptr(), ptr);
        assert_eq!(scratch.buffer.capacity(), cap);
    }

    // Empty-string focus is distinct from None
    scratch.capture(None);
    assert!(scratch.changed(Some("")));
    scratch.capture(Some(""));
    assert!(!scratch.changed(Some("")));
    assert!(scratch.changed(None));
}

#[test]
fn idle_gamepad_fast_path_and_disconnect_focus_cleanup_semantics() {
    use engine_core::EngineBuilder;
    use engine_features::{FeaturesPlugin, GamepadSample, UI, UI_WIDGET};
    use serde_json::json;

    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "d8000000-0000-4000-8000-000000000000",
        "label": "Gamepad focus cleanup fixture",
        "entities": {
            "d8000000-0000-4000-8000-000000000001": {
                "label": "Toggle",
                "parent": null,
                "components": {
                    UI: { "text": "Toggle", "rect": [8, 8, 120, 40] },
                    UI_WIDGET: { "control": { "kind": "toggle", "initial": false } }
                }
            }
        }
    }))
    .unwrap();
    let engine = builder.build(scene, 1).unwrap();

    let mut ui = NativeUi::new();
    ui.render(engine.world(), 320, 180).unwrap();
    let mut controller_ui = ControllerUi::default();
    let mut input = NativeInput::default();
    let mut focus_scratch = FocusScratch::default();

    // 1) Completely idle when no controllers connected and no samples buffered.
    assert!(gamepads_are_idle(0, &[], &controller_ui, &input));

    // 2) Gameplay sample while unfocused & unpaused feeds NativeInput and makes idle=false.
    let mut gameplay_buttons = vec![0.0; 17];
    gameplay_buttons[0] = 1.0;
    let gameplay_sample = vec![GamepadSample {
        buttons: gameplay_buttons,
        axes: vec![0.5, 0.0, 0.0, 0.0],
    }];
    assert!(!gamepads_are_idle(
        1,
        &gameplay_sample,
        &controller_ui,
        &input
    ));
    let mut player_samples_called = false;
    let focus_changed = sync_gamepad_ui_and_input(
        &mut focus_scratch,
        &mut controller_ui,
        &mut ui,
        &mut input,
        gameplay_sample.clone(),
        || {
            player_samples_called = true;
            gameplay_sample.clone()
        },
        false,
    )
    .unwrap();
    assert!(!focus_changed);
    assert!(player_samples_called);
    assert!(input.has_gamepad_samples());
    assert!(!gamepads_are_idle(0, &[], &controller_ui, &input));

    // 3) Pressing Start (button 9) focuses UI -> focus_changed=true clears stale gamepad samples
    //    and suppresses player_samples without invoking the lazy closure.
    let mut start_buttons = vec![0.0; 17];
    start_buttons[9] = 1.0;
    let start_sample = vec![GamepadSample {
        buttons: start_buttons,
        axes: vec![0.0; 4],
    }];
    player_samples_called = false;
    let focus_changed = sync_gamepad_ui_and_input(
        &mut focus_scratch,
        &mut controller_ui,
        &mut ui,
        &mut input,
        start_sample,
        || {
            player_samples_called = true;
            Vec::new()
        },
        false,
    )
    .unwrap();
    assert!(focus_changed);
    assert!(!player_samples_called);
    assert!(ui.focused().is_some());
    assert!(!input.has_gamepad_samples());
    assert!(!controller_ui.is_idle());

    // 4) Controller disconnects while Start was held -> gamepads_are_idle stays false so
    //    ControllerUi still runs release cleanup; subsequent frame enters idle fast-path.
    assert!(!gamepads_are_idle(0, &[], &controller_ui, &input));
    let focus_changed = sync_gamepad_ui_and_input(
        &mut focus_scratch,
        &mut controller_ui,
        &mut ui,
        &mut input,
        Vec::new(),
        Vec::new,
        false,
    )
    .unwrap();
    assert!(!focus_changed);
    assert!(controller_ui.is_idle());
    assert!(!input.has_gamepad_samples());
    assert!(gamepads_are_idle(0, &[], &controller_ui, &input));
}

#[test]
fn prepared_perf_hud_prepare_into_reuses_line_buffers_with_zero_reallocation_and_matches_prepare() {
    let mut perf = PerfOverlay {
        enabled: true,
        ..Default::default()
    };
    for i in 0..20 {
        perf.record_frame_ms(14.0 + (i % 5) as f64);
    }
    perf.observe_tick(1.25);

    let render_stats = engine_render::RenderFrameStats {
        sprite_quads: 128,
        culled_sprites: 16,
        sprite_batches: 4,
        ui_upload_mode: engine_render::UiUploadMode::Partial,
        ui_upload_bytes: 16_384,
        ui_overlay_uploads: 2,
        present_mode: "mailbox",
        backend: "Dx12",
    };
    let coop = crate::native::CoopStats {
        connected: true,
        peer: "peer_alpha_longname".into(),
        generation: 1,
        server_tick: 120,
        predicted_tick: 122,
        reconciliations: 3,
        late_inputs: 1,
        scene_reloads: 0,
        last_error: None,
    };
    let udp = crate::native::UdpCoopStats {
        connected: true,
        transport: "udp".into(),
        room_code: Some("ROOM-1".into()),
        peer: "host_node_01".into(),
        session_id: Some("sess-1".into()),
        current_tick: 240,
        confirmed_tick: Some(238),
        rollback_window: 8,
        rollbacks: 2,
        resimulated_ticks: 4,
        mispredictions: 1,
        packets_sent: 500,
        packets_received: 498,
        snapshots_received: 12,
        last_snapshot_tick: Some(236),
        last_error: Some("  net timeout!  ".into()),
    };
    let reload = HotReloadStats {
        watched_path: "scenes/main.scene.json".into(),
        reloads_succeeded: 5,
        reloads_failed: 1,
        last_status: Some("ok".into()),
        last_error: None,
    };

    // Warm all 9 line slots once.
    let mut hud = PreparedPerfHud::default();
    let tick_summary = engine_core::TickTimingSummary {
        sample_count: 64,
        p50_total_us: 400,
        p95_total_us: 900,
        p99_total_us: 1200,
        max_total_us: 1500,
        mean_dirty_entities: 3.2,
        p95_dirty_entities: 4,
        max_dirty_entities: 5,
        mean_dirty_components: 5.1,
        max_dirty_components: 8,
        dirty_ratio_p95: 0.25,
    };
    let gpu_timings = engine_render::GpuPassTimings {
        supported: true,
        total_ms: 4.2,
        cull_ms: 0.1,
        z_prepass_ms: 0.2,
        lighting_25d_ms: 0.1,
        shadows_ms: 1.1,
        opaque_ms: 1.6,
        sky_ms: 0.1,
        transparent_ms: 0.1,
        post_ms: 0.9,
        samples: 12,
    };
    let full_stats = PerfHudStats {
        frame: Some(render_stats),
        gpu_stats: Some(engine_render::gpu_profiler::GpuFrameStats {
            draw_calls: 24,
            indirect_draws: 4,
            culled_instances: 128,
            meshlets_drawn: 64,
            pass_timings: gpu_timings,
        }),
        gpu_timings: None,
        drs_scale: Some(0.90),
        tick_timing: Some(tick_summary),
        async_sim: None,
        coop: Some(&coop),
        udp_coop: Some(&udp),
        coop_camera: Some("3P"),
        hot_reload: Some(&reload),
    };
    assert!(hud.prepare_into([1280, 720], &perf, 64, full_stats));
    let reference = PreparedPerfHud::prepare([1280, 720], &perf, 64, full_stats).unwrap();
    assert_eq!(hud.active_lines(), reference.active_lines());
    assert_eq!(hud.rect(), reference.rect());
    assert_eq!(hud.active_lines().len(), 10);

    let vec_ptr = hud.slot_buffers().as_ptr();
    let slot_ptrs_and_caps: Vec<(*const u8, usize)> = hud
        .slot_buffers()
        .iter()
        .map(|s| (s.as_ptr(), s.capacity()))
        .collect();

    // Steady-state frames varying every telemetry field + toggling optional lines on/off.
    for frame in 0..32u64 {
        perf.record_frame_ms(12.0 + (frame % 17) as f64);
        perf.observe_tick(0.8 + (frame % 4) as f64 * 0.25);

        let cur_render = engine_render::RenderFrameStats {
            sprite_quads: (64 + frame * 7) as u32,
            culled_sprites: frame as usize,
            sprite_batches: (2 + frame % 9) as u32,
            ui_upload_mode: match frame % 4 {
                0 => engine_render::UiUploadMode::None,
                1 => engine_render::UiUploadMode::Skipped,
                2 => engine_render::UiUploadMode::Partial,
                _ => engine_render::UiUploadMode::Full,
            },
            ui_upload_bytes: ((frame + 1) * 4096) as usize,
            ui_overlay_uploads: frame,
            present_mode: if frame % 2 == 0 { "fifo" } else { "immediate" },
            backend: "Dx12",
        };
        let cur_coop = crate::native::CoopStats {
            connected: true,
            peer: "peer_beta".into(),
            generation: 1,
            server_tick: 120 + frame,
            predicted_tick: 122 + frame,
            reconciliations: frame,
            late_inputs: frame % 3,
            scene_reloads: 0,
            last_error: None,
        };
        let cur_udp = crate::native::UdpCoopStats {
            connected: frame % 3 != 0,
            transport: "udp".into(),
            room_code: None,
            peer: "peer_two".into(),
            session_id: None,
            current_tick: 240 + frame,
            confirmed_tick: (frame % 2 == 0).then_some(238 + frame),
            rollback_window: 8,
            rollbacks: frame % 5,
            resimulated_ticks: frame * 2,
            mispredictions: frame % 4,
            packets_sent: 500 + frame,
            packets_received: 498 + frame,
            snapshots_received: frame,
            last_snapshot_tick: None,
            last_error: if frame % 4 == 0 {
                Some("  packet_drop  ".into())
            } else {
                None
            },
        };
        let cur_reload = HotReloadStats {
            watched_path: "scenes/main.scene.json".into(),
            reloads_succeeded: 5 + frame,
            reloads_failed: frame % 2,
            last_status: None,
            last_error: None,
        };

        let use_optional = frame % 3 != 1;
        let f_stats = use_optional.then_some(cur_render);
        let c_stats = use_optional.then_some(&cur_coop);
        let u_stats = use_optional.then_some(&cur_udp);
        let r_stats = use_optional.then_some(&cur_reload);

        let cam_tag = use_optional.then_some(match frame % 3 {
            0 => "3P",
            1 => "1P",
            _ => "SCENE",
        });

        let cur_tick = engine_core::TickTimingSummary {
            sample_count: (16 + frame) as usize,
            p50_total_us: 350 + (frame as u32) * 10,
            p95_total_us: 800 + (frame as u32) * 15,
            p99_total_us: 1100 + (frame as u32) * 20,
            max_total_us: 1400 + (frame as u32) * 25,
            mean_dirty_entities: 3.0 + (frame % 5) as f64,
            p95_dirty_entities: 4 + (frame % 5) as u32,
            max_dirty_entities: 6 + (frame % 5) as u32,
            mean_dirty_components: 5.0 + (frame % 7) as f64,
            max_dirty_components: 9 + (frame % 7) as u32,
            dirty_ratio_p95: 0.25,
        };
        let cur_gpu = engine_render::GpuPassTimings {
            supported: true,
            total_ms: 3.5 + (frame % 7) as f32 * 0.4,
            cull_ms: 0.1,
            z_prepass_ms: 0.2,
            lighting_25d_ms: 0.05,
            shadows_ms: 0.8 + (frame % 3) as f32 * 0.2,
            opaque_ms: 1.7 + (frame % 5) as f32 * 0.2,
            sky_ms: 0.1,
            transparent_ms: 0.2,
            post_ms: 0.7 + (frame % 4) as f32 * 0.1,
            samples: 16 + frame,
        };
        let cur_gpu_stats = engine_render::gpu_profiler::GpuFrameStats {
            draw_calls: 12 + (frame as u32 % 20),
            indirect_draws: 3,
            culled_instances: 64,
            meshlets_drawn: 0,
            pass_timings: cur_gpu,
        };
        let hud_stats = PerfHudStats {
            frame: f_stats,
            gpu_stats: use_optional.then_some(cur_gpu_stats),
            gpu_timings: None,
            drs_scale: use_optional.then_some(0.75 + (frame % 5) as f32 * 0.05),
            tick_timing: use_optional.then_some(cur_tick),
            async_sim: None,
            coop: c_stats,
            udp_coop: u_stats,
            coop_camera: cam_tag,
            hot_reload: r_stats,
        };
        assert!(hud.prepare_into([1280, 720], &perf, (32 + frame) as usize, hud_stats));
        let expected =
            PreparedPerfHud::prepare([1280, 720], &perf, (32 + frame) as usize, hud_stats).unwrap();
        assert_eq!(hud.active_lines(), expected.active_lines());
        assert_eq!(hud.rect(), expected.rect());
        assert_eq!(hud.slot_buffers().as_ptr(), vec_ptr);
        for (idx, &(ptr, cap)) in slot_ptrs_and_caps.iter().enumerate() {
            assert_eq!(hud.slot_buffers()[idx].as_ptr(), ptr, "slot {idx} moved");
            assert_eq!(
                hud.slot_buffers()[idx].capacity(),
                cap,
                "slot {idx} reallocated"
            );
        }
    }

    // Zero-size surface returns false cleanly and preserves buffers for subsequent frames.
    assert!(!hud.prepare_into([0, 0], &perf, 10, PerfHudStats::default()));
    assert_eq!(hud.rect(), None);
    assert!(hud.active_lines().is_empty());
    assert!(hud.prepare_into([800, 600], &perf, 10, PerfHudStats::default()));
    assert_eq!(hud.slot_buffers().as_ptr(), vec_ptr);
    for (idx, &(ptr, cap)) in slot_ptrs_and_caps.iter().enumerate() {
        assert_eq!(hud.slot_buffers()[idx].as_ptr(), ptr);
        assert_eq!(hud.slot_buffers()[idx].capacity(), cap);
    }
}

#[test]
fn particle_trail_cache_reuses_buffers_with_zero_steady_state_reallocation() {
    use super::ParticleTrailCache;
    use engine_core::{
        EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext, Transform,
    };
    use engine_model::{EntityDef, Scene};
    use std::collections::BTreeMap;

    const PARTICLE_ID: &str = "00000000-0000-4000-8000-000000000011";
    const TRAIL_ID: &str = "00000000-0000-4000-8000-000000000012";

    fn move_trail(world: &mut EngineWorld, _: &TickContext) -> std::result::Result<(), String> {
        let t = (world.tick() + 1) as f32;
        if let Some(mut transform) = world.get::<Transform>(TRAIL_ID).cloned() {
            transform.translation = [t * 0.25, (t * 0.1).sin() * 0.5, t * 0.15];
            world.insert(TRAIL_ID, transform)?;
        }
        Ok(())
    }

    let mut entities = BTreeMap::new();
    let particle_emitter = engine_features::ParticleEmitter {
        capacity: 32,
        seed: 7,
        autoplay: true,
        burst: 32,
        rate_per_second: 0,
        lifetime_ticks: [120, 140],
        texture: Some(engine_features::ParticleTexture {
            asset: "a".repeat(64),
            columns: 2,
            rows: 2,
            frame_ticks: 4,
            looped: true,
        }),
        trail: Some(engine_features::ParticleTrail {
            capacity: 32,
            points_per_trail: 8,
            lifetime_ticks: 100,
            texture: Some("b".repeat(64)),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut p_components = BTreeMap::new();
    p_components.insert(
        engine_model::TRANSFORM.into(),
        serde_json::to_value(Transform::default()).unwrap(),
    );
    p_components.insert(
        engine_features::PARTICLE_EMITTER.into(),
        serde_json::to_value(&particle_emitter).unwrap(),
    );
    entities.insert(
        PARTICLE_ID.into(),
        EntityDef {
            label: "particles".into(),
            parent: None,
            components: p_components,
        },
    );

    let trail_emitter = engine_features::TrailEmitter {
        capacity: 24,
        autoplay: true,
        lifetime_ticks: 120,
        min_distance: 0.05,
        texture: Some("c".repeat(64)),
        ..Default::default()
    };
    let mut t_components = BTreeMap::new();
    t_components.insert(
        engine_model::TRANSFORM.into(),
        serde_json::to_value(Transform::default()).unwrap(),
    );
    t_components.insert(
        engine_features::TRAIL_EMITTER.into(),
        serde_json::to_value(&trail_emitter).unwrap(),
    );
    entities.insert(
        TRAIL_ID.into(),
        EntityDef {
            label: "trail".into(),
            parent: None,
            components: t_components,
        },
    );

    let scene = Scene {
        schema_version: 1,
        id: "00000000-0000-4000-8000-000000000000".into(),
        label: "Desktop Particle Trail Cache Test".into(),
        entities,
    };
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.desktop_trail_motion@1")
                .before("features.trails")
                .writes(engine_model::TRANSFORM),
            move_trail,
        )
        .unwrap();
    let mut engine = builder.build(scene, 0).unwrap();

    // Warm up past trail capacity so both particle count and trail point lengths are steady-state.
    for _ in 0..30 {
        engine.step(InputState::default()).unwrap();
    }

    let mut cache = ParticleTrailCache::default();
    cache.sync(engine.world(), 30).unwrap();
    assert_eq!(cache.particles().len(), 32);
    assert!(!cache.trails().is_empty());

    let p_ptr = cache.particles.as_ptr();
    let p_cap = cache.particles.capacity();
    let p0_emitter_ptr = cache.particles[0].emitter.as_ptr();
    let p0_emitter_cap = cache.particles[0].emitter.capacity();
    let p0_tex_ptr = cache.particles[0].texture.as_ref().unwrap().as_ptr();
    let p0_tex_cap = cache.particles[0].texture.as_ref().unwrap().capacity();

    let t_ptr = cache.trails.as_ptr();
    let t_cap = cache.trails.capacity();
    let t0_emitter_ptr = cache.trails[0].emitter.as_ptr();
    let t0_emitter_cap = cache.trails[0].emitter.capacity();
    let t0_points_ptr = cache.trails[0].points.as_ptr();
    let t0_points_cap = cache.trails[0].points.capacity();

    // Same world key hits cache without touching buffers.
    cache.sync(engine.world(), 30).unwrap();
    assert_eq!(cache.particles.as_ptr(), p_ptr);
    assert_eq!(cache.trails.as_ptr(), t_ptr);

    // Steady-state simulation ticks reuse outer Vec and inner String/points allocations in place.
    for tick in 31..36u64 {
        engine.step(InputState::default()).unwrap();
        let world = engine.world();
        cache.sync(world, tick).unwrap();

        assert_eq!(cache.particles.as_ptr(), p_ptr);
        assert_eq!(cache.particles.capacity(), p_cap);
        assert_eq!(cache.particles[0].emitter.as_ptr(), p0_emitter_ptr);
        assert_eq!(cache.particles[0].emitter.capacity(), p0_emitter_cap);
        assert_eq!(
            cache.particles[0].texture.as_ref().unwrap().as_ptr(),
            p0_tex_ptr
        );
        assert_eq!(
            cache.particles[0].texture.as_ref().unwrap().capacity(),
            p0_tex_cap
        );

        assert_eq!(cache.trails.as_ptr(), t_ptr);
        assert_eq!(cache.trails.capacity(), t_cap);
        assert_eq!(cache.trails[0].emitter.as_ptr(), t0_emitter_ptr);
        assert_eq!(cache.trails[0].emitter.capacity(), t0_emitter_cap);
        assert_eq!(cache.trails[0].points.as_ptr(), t0_points_ptr);
        assert_eq!(cache.trails[0].points.capacity(), t0_points_cap);

        assert_eq!(
            cache.particles(),
            engine_features::extract_particles(world)
                .unwrap()
                .as_slice()
        );
        assert_eq!(
            cache.trails(),
            engine_features::extract_trails(world).unwrap().as_slice()
        );
    }

    // Reload/reset invalidation clears slices while preserving outer buffer capacities.
    cache.clear_retaining_capacity();
    assert!(cache.particles().is_empty());
    assert!(cache.trails().is_empty());
    assert_eq!(cache.particles.capacity(), p_cap);
    assert_eq!(cache.trails.capacity(), t_cap);

    cache.extract_uncached(engine.world()).unwrap();
    assert_eq!(cache.particles.as_ptr(), p_ptr);
    assert_eq!(cache.particles.capacity(), p_cap);
    assert_eq!(cache.trails.as_ptr(), t_ptr);
    assert_eq!(cache.trails.capacity(), t_cap);
}

#[test]
fn prepared_perf_hud_formats_culled_sprites_without_reallocation_and_omits_when_zero() {
    use super::hud::{PerfOverlay, PreparedPerfHud};

    let mut perf = PerfOverlay {
        enabled: true,
        ..Default::default()
    };
    perf.record_frame_ms(16.0);
    perf.observe_tick(1.0);

    let base_stats = engine_render::RenderFrameStats {
        sprite_quads: 128,
        culled_sprites: 0,
        sprite_batches: 4,
        ui_upload_mode: engine_render::UiUploadMode::Partial,
        ui_upload_bytes: 16_384,
        ui_overlay_uploads: 2,
        present_mode: "mailbox",
        backend: "Dx12",
    };

    let mut hud = PreparedPerfHud::default();
    assert!(hud.prepare_into(
        [1280, 720],
        &perf,
        32,
        PerfHudStats {
            frame: Some(base_stats),
            ..Default::default()
        },
    ));
    assert_eq!(hud.active_lines()[3], "Q   128 B   4 UI PART   16K");

    let vec_ptr = hud.slot_buffers().as_ptr();
    let slot_ptrs_and_caps: Vec<(*const u8, usize)> = hud
        .slot_buffers()
        .iter()
        .map(|s| (s.as_ptr(), s.capacity()))
        .collect();

    for culled in [42usize, 0, 1, 9999, 128, 0] {
        let stats = engine_render::RenderFrameStats {
            culled_sprites: culled,
            ..base_stats
        };
        assert!(hud.prepare_into(
            [1280, 720],
            &perf,
            32,
            PerfHudStats {
                frame: Some(stats),
                ..Default::default()
            },
        ));
        if culled == 0 {
            assert_eq!(hud.active_lines()[3], "Q   128 B   4 UI PART   16K");
        } else {
            assert_eq!(
                hud.active_lines()[3],
                format!("Q   128 B   4 UI PART   16K SC:{culled}")
            );
        }
        assert_eq!(hud.slot_buffers().as_ptr(), vec_ptr);
        for (idx, &(ptr, cap)) in slot_ptrs_and_caps.iter().enumerate() {
            assert_eq!(hud.slot_buffers()[idx].as_ptr(), ptr);
            assert_eq!(hud.slot_buffers()[idx].capacity(), cap);
        }
    }

    // Native --report window.frame_stats serializes RenderFrameStats directly, including culled_sprites.
    let report_stats = serde_json::to_value(engine_render::RenderFrameStats {
        culled_sprites: 42,
        ..base_stats
    })
    .unwrap();
    assert_eq!(report_stats["culled_sprites"], 42);
}

#[test]
fn wave49_perf_hud_span_stamping_matches_scalar_reference_bit_exact() {
    let mut perf = PerfOverlay {
        enabled: true,
        frame_ms: 14.2,
        tick_ms: 0.75,
        ..Default::default()
    };
    for i in 0..75 {
        let ms = match i % 3 {
            0 => 10.5,
            1 => 22.4,
            _ => 41.0,
        };
        perf.record_frame_ms(ms);
    }
    let stats = engine_render::RenderFrameStats {
        sprite_quads: 2048,
        culled_sprites: 64,
        sprite_batches: 5,
        ui_upload_mode: engine_render::UiUploadMode::Partial,
        ui_upload_bytes: 32_768,
        ui_overlay_uploads: 3,
        present_mode: "mailbox",
        backend: "Dx12",
    };

    // Exercise both scale=1 (<1200) and scale=2 (>=1200) across full surface,
    // exact HUD sub-rect, and tightly clipped partial sub-rects.
    for &(full_size, region_rect) in &[
        ([320u32, 140u32], [0u32, 0, 320, 140]),
        ([320, 140], [10, 10, 100, 60]),
        ([1280, 720], [0, 0, 1280, 720]),
        ([1280, 720], [16, 16, 420, 220]),
        ([1280, 720], [30, 24, 180, 90]),
        ([40, 30], [0, 0, 40, 30]),
    ] {
        let hud = PreparedPerfHud::prepare(
            full_size,
            &perf,
            512,
            PerfHudStats {
                frame: Some(stats),
                ..Default::default()
            },
        )
        .unwrap();
        let [rx, ry, rw, rh] = region_rect;
        let mut seed = vec![0u8; (rw * rh * 4) as usize];
        for (i, px) in seed.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *px = [
                ((i * 19 + 3) % 256) as u8,
                ((i * 37 + 11) % 256) as u8,
                ((i * 53 + 29) % 256) as u8,
                255,
            ];
        }
        let mut fast = seed.clone();
        hud.stamp_into_region(&mut fast, region_rect, full_size, &perf);

        // Compare full-surface stamp cropped to region_rect against direct region stamp.
        let mut full = vec![0u8; (full_size[0] * full_size[1] * 4) as usize];
        // Pre-fill full surface with matching seed inside region_rect.
        for ly in 0..rh {
            let y = ry + ly;
            if y < full_size[1] {
                for lx in 0..rw {
                    let x = rx + lx;
                    if x < full_size[0] {
                        let dst = ((y * full_size[0] + x) * 4) as usize;
                        let src = ((ly * rw + lx) * 4) as usize;
                        full[dst..dst + 4].copy_from_slice(&seed[src..src + 4]);
                    }
                }
            }
        }
        hud.stamp_into_region(
            &mut full,
            [0, 0, full_size[0], full_size[1]],
            full_size,
            &perf,
        );
        let mut expected_sub = Vec::with_capacity(fast.len());
        for ly in 0..rh {
            let y = ry + ly;
            let row = (y * full_size[0] + rx) as usize * 4;
            expected_sub.extend_from_slice(&full[row..row + rw as usize * 4]);
        }
        assert_eq!(
            fast, expected_sub,
            "HUD sub-rect stamp mismatch full={full_size:?} region={region_rect:?}"
        );

        // Verify exact border vs interior colors on full-surface stamp.
        if region_rect == [0, 0, full_size[0], full_size[1]] {
            let [bx, by, bw, bh] = hud.rect().unwrap();
            let px_at = |x: u32, y: u32| -> [u8; 4] {
                let off = ((y * full_size[0] + x) * 4) as usize;
                [fast[off], fast[off + 1], fast[off + 2], fast[off + 3]]
            };
            // Top-left corner is border color.
            assert_eq!(px_at(bx, by), [90, 110, 130, 230]);
            if bw > 2 && bh > 2 {
                // Interior padding pixel (1,1) inside box is background color.
                assert_eq!(px_at(bx + 1, by + 1), [12, 16, 22, 210]);
            }
        }
    }
}

#[test]
fn tick_timing_hud_line_formats_compact_summary_omits_empty_and_wires_player_runtime() {
    let summary = engine_core::TickTimingSummary {
        sample_count: 32,
        p50_total_us: 400,
        p95_total_us: 900,
        p99_total_us: 1100,
        max_total_us: 1400,
        mean_dirty_entities: 3.0,
        p95_dirty_entities: 4,
        max_dirty_entities: 4,
        mean_dirty_components: 5.0,
        max_dirty_components: 6,
        dirty_ratio_p95: 0.2,
    };
    assert_eq!(
        format_tick_timing_hud_line(&summary),
        "SIM p50:0.4ms p95:0.9ms DIRTY:3e/5c"
    );

    let perf = PerfOverlay {
        enabled: true,
        frame_ms: 16.6,
        tick_ms: 0.4,
        ..Default::default()
    };
    let size = [420, 160];

    // Empty TickTimingSummary (0 samples) omits the SIM HUD line cleanly.
    let mut empty_hud = PreparedPerfHud::default();
    assert!(empty_hud.prepare_into(
        size,
        &perf,
        20,
        PerfHudStats {
            tick_timing: Some(engine_core::TickTimingSummary::default()),
            ..Default::default()
        },
    ));
    assert!(
        !empty_hud
            .active_lines()
            .iter()
            .any(|l| l.starts_with("SIM ")),
        "zero-sample TickTimingSummary must omit SIM line, got {:?}",
        empty_hud.active_lines()
    );

    // Populated summary emits the compact SIM line and stamps extra glyph pixels safely.
    let mut populated_hud = PreparedPerfHud::default();
    assert!(populated_hud.prepare_into(
        size,
        &perf,
        20,
        PerfHudStats {
            tick_timing: Some(summary),
            ..Default::default()
        },
    ));
    assert!(
        populated_hud
            .active_lines()
            .iter()
            .any(|l| l == "SIM p50:0.4ms p95:0.9ms DIRTY:3e/5c"),
        "expected compact SIM line in HUD, got {:?}",
        populated_hud.active_lines()
    );

    let mut without_sim = vec![0u8; (size[0] * size[1] * 4) as usize];
    let mut with_sim = vec![0u8; (size[0] * size[1] * 4) as usize];
    stamp_perf_overlay(&mut without_sim, size, &perf, 20, PerfHudStats::default());
    stamp_perf_overlay(
        &mut with_sim,
        size,
        &perf,
        20,
        PerfHudStats {
            tick_timing: Some(summary),
            ..Default::default()
        },
    );
    let count_glyphs = |buf: &[u8]| {
        let (pixels, _) = buf.as_chunks::<4>();
        pixels
            .iter()
            .filter(|px| **px == [235, 248, 255, 255])
            .count()
    };
    assert!(count_glyphs(&with_sim) > count_glyphs(&without_sim));

    // Tiny surface must not panic with tick timing enabled.
    let mut tiny = vec![0u8; 4];
    stamp_perf_overlay(
        &mut tiny,
        [1, 1],
        &perf,
        20,
        PerfHudStats {
            tick_timing: Some(summary),
            ..Default::default()
        },
    );

    // Live PlayerRuntime::Scene step_timed populates Engine::tick_timing_ring and F3 summary.
    let scene = json!({
        "schema_version": 1,
        "id": "00000000-0000-4000-8000-000000000099",
        "label": "HUD TickTiming Test",
        "entities": {}
    });
    let sim = engine_runtime::Simulation::from_json(&scene.to_string(), 1, false).unwrap();
    let mut runtime = PlayerRuntime::Scene(Box::new(sim));
    let mut input = engine_core::InputState::default();
    let mut now = 0.0_f64;
    let mut clock = || {
        now += 0.1;
        now
    };
    for _ in 0..5 {
        runtime.step_timed(&mut input, &mut clock).unwrap();
    }
    let live_summary = runtime.tick_timing_summary();
    assert_eq!(live_summary.sample_count, 5);
    assert!(live_summary.p50_total_us > 0);
}

#[test]
fn gpu_timing_hud_line_formats_pass_breakdown_and_drs_scale() {
    let unsupported = engine_render::GpuPassTimings::default();
    assert_eq!(format_gpu_timing_hud_line(&unsupported, None), None);
    assert_eq!(
        format_gpu_timing_hud_line(&unsupported, Some(f32::NAN)),
        None
    );
    assert_eq!(
        format_gpu_timing_hud_line(&unsupported, Some(0.85)).as_deref(),
        Some("DRS 0.85x")
    );

    let timings = engine_render::GpuPassTimings {
        supported: true,
        total_ms: 1.4,
        cull_ms: 0.1,
        z_prepass_ms: 0.1,
        lighting_25d_ms: 0.0,
        shadows_ms: 0.3,
        opaque_ms: 0.5,
        sky_ms: 0.0,
        transparent_ms: 0.0,
        post_ms: 0.4,
        samples: 12,
    };
    assert_eq!(
        format_gpu_timing_hud_line(&timings, None).as_deref(),
        Some("GPU: 1.4ms | SHD 0.3 | OPQ 0.5 | PST 0.4 | DRW 0")
    );
    let gpu_stats = engine_render::gpu_profiler::GpuFrameStats {
        draw_calls: 12,
        indirect_draws: 3,
        culled_instances: 42,
        meshlets_drawn: 8,
        pass_timings: timings,
    };
    assert_eq!(
        format_gpu_frame_stats_hud_line(&gpu_stats, None).as_deref(),
        Some("GPU: 1.4ms | SHD 0.3 | OPQ 0.5 | PST 0.4 | DRW 12")
    );
    assert_eq!(
        format_gpu_frame_stats_hud_line(&gpu_stats, Some(0.90)).as_deref(),
        Some("GPU: 1.4ms | SHD 0.3 | OPQ 0.5 | PST 0.4 | DRW 12 | DRS 0.90x")
    );

    // Non-finite/negative timing fields sanitize cleanly to 0.0 without NaN text.
    let bad = engine_render::GpuPassTimings {
        supported: true,
        total_ms: f32::NAN,
        shadows_ms: -2.0,
        opaque_ms: f32::INFINITY,
        post_ms: 0.5,
        ..Default::default()
    };
    assert_eq!(
        format_gpu_timing_hud_line(&bad, Some(1.0)).as_deref(),
        Some("GPU: 0.0ms | SHD 0.0 | OPQ 0.0 | PST 0.5 | DRW 0 | DRS 1.00x")
    );
}

#[test]
fn perf_hud_includes_live_gpu_timing_and_drs_line() {
    let mut perf = PerfOverlay {
        enabled: true,
        ..Default::default()
    };
    perf.record_frame_ms(16.0);
    let size = [640, 360];

    let unsupported = engine_render::GpuPassTimings::default();
    let hud_none = PreparedPerfHud::prepare(
        size,
        &perf,
        12,
        PerfHudStats {
            gpu_timings: Some(unsupported),
            drs_scale: None,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        !hud_none
            .active_lines()
            .iter()
            .any(|line| line.starts_with("GPU:") || line.starts_with("DRS ")),
        "unsupported GPU timings without DRS must omit GPU/DRS HUD line: {:?}",
        hud_none.active_lines()
    );

    let timings = engine_render::GpuPassTimings {
        supported: true,
        total_ms: 4.2,
        cull_ms: 0.1,
        z_prepass_ms: 0.2,
        lighting_25d_ms: 0.1,
        shadows_ms: 1.1,
        opaque_ms: 1.6,
        sky_ms: 0.1,
        transparent_ms: 0.1,
        post_ms: 0.9,
        samples: 12,
    };
    let gpu_stats = engine_render::gpu_profiler::GpuFrameStats {
        draw_calls: 12,
        indirect_draws: 4,
        culled_instances: 64,
        meshlets_drawn: 16,
        pass_timings: timings,
    };
    perf.observe_gpu_stats(gpu_stats);
    let report_json = frame_time_stats_json(&perf, Some("mailbox"));
    assert_eq!(report_json["gpu_timings"]["supported"], true);
    assert!((report_json["gpu_timings"]["total_ms"].as_f64().unwrap() - 4.2).abs() < 1e-4);
    assert!((report_json["gpu_timings"]["cull_ms"].as_f64().unwrap() - 0.1).abs() < 1e-4);
    assert!((report_json["gpu_timings"]["z_prepass_ms"].as_f64().unwrap() - 0.2).abs() < 1e-4);
    assert!(
        (report_json["gpu_timings"]["lighting_25d_ms"]
            .as_f64()
            .unwrap()
            - 0.1)
            .abs()
            < 1e-4
    );
    assert_eq!(report_json["gpu_frame_stats"]["draw_calls"], 12);
    assert_eq!(report_json["gpu_frame_stats"]["indirect_draws"], 4);

    let expected = format_gpu_frame_stats_hud_line(&gpu_stats, Some(0.90)).unwrap();
    let hud_live = PreparedPerfHud::prepare(
        size,
        &perf,
        12,
        PerfHudStats {
            gpu_stats: Some(gpu_stats),
            drs_scale: Some(0.90),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        hud_live.active_lines().iter().any(|line| line == &expected),
        "expected live GPU timing + DRS HUD line '{expected}', got {:?}",
        hud_live.active_lines()
    );

    // DRS-only line renders even when GPU timestamp queries are unsupported.
    let hud_drs_only = PreparedPerfHud::prepare(
        size,
        &perf,
        12,
        PerfHudStats {
            gpu_timings: Some(unsupported),
            drs_scale: Some(0.85),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        hud_drs_only
            .active_lines()
            .iter()
            .any(|line| line == "DRS 0.85x"),
        "expected DRS-only HUD line when GPU timestamps are unsupported, got {:?}",
        hud_drs_only.active_lines()
    );

    // Verify select_drs_frame_time_ms prefers GPU total_ms > 0 when supported, else CPU frame ms.
    assert_eq!(select_drs_frame_time_ms(&timings, Some(16.6)), Some(4.2));
    let zero_gpu = engine_render::GpuPassTimings {
        supported: true,
        total_ms: 0.0,
        ..Default::default()
    };
    assert_eq!(select_drs_frame_time_ms(&zero_gpu, Some(16.5)), Some(16.5));
    assert_eq!(
        select_drs_frame_time_ms(&unsupported, Some(14.25)),
        Some(14.25)
    );
    assert_eq!(select_drs_frame_time_ms(&unsupported, None), None);
}

#[test]
fn async_sim_eligibility_telemetry_and_hud_line() {
    assert!(!should_activate_async_sim(false, true, false, false, false));
    assert!(should_activate_async_sim(true, true, false, false, false));
    assert!(!should_activate_async_sim(true, false, false, false, false));
    assert!(!should_activate_async_sim(true, true, true, false, false));
    assert!(!should_activate_async_sim(true, true, false, true, false));
    assert!(!should_activate_async_sim(true, true, false, false, true));

    let stats = AsyncSimStats {
        ticks_stepped: 240,
        frames_published: 180,
        frames_consumed: 150,
        dropped_stale_frames: 30,
        buffer_reuses: 177,
        running: true,
    };
    let telemetry = async_sim_telemetry_json(true, true, stats);
    assert_eq!(
        telemetry,
        json!({
            "enabled": true,
            "active": true,
            "steps_completed": 240,
            "frames_published": 180,
            "frames_dropped": 30,
        })
    );
    assert_eq!(
        format_async_sim_hud_line(&stats),
        "ASYNC T:240 PUB:180 DROP:30"
    );

    let mut perf = PerfOverlay {
        enabled: true,
        ..Default::default()
    };
    perf.record_frame_ms(16.0);
    let hud_active = PreparedPerfHud::prepare(
        [640, 360],
        &perf,
        8,
        PerfHudStats {
            async_sim: Some(stats),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        hud_active
            .active_lines()
            .iter()
            .any(|line| line == "ASYNC T:240 PUB:180 DROP:30"),
        "expected ASYNC HUD line when active, got {:?}",
        hud_active.active_lines()
    );

    let hud_inactive = PreparedPerfHud::prepare(
        [640, 360],
        &perf,
        8,
        PerfHudStats {
            async_sim: None,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        !hud_inactive
            .active_lines()
            .iter()
            .any(|line| line.starts_with("ASYNC ")),
        "must omit ASYNC HUD line when inactive: {:?}",
        hud_inactive.active_lines()
    );
}

#[test]
fn async_sim_session_end_to_end_input_consumption_recycling_and_shutdown() {
    const MOVER_ID: &str = "00000000-0000-4000-8000-000000000201";
    const INPUT_ID: &str = "00000000-0000-4000-8000-000000000202";

    let build_engine = || {
        let mut builder = engine_core::EngineBuilder::new();
        builder
            .add_plugin(engine_features::FeaturesPlugin)
            .expect("register FeaturesPlugin");
        builder
            .register_action("move_x", "Move X", -1.0, 1.0)
            .expect("register move_x");
        builder
            .add_system(
                engine_core::SystemDescriptor::new("test.window_async_sim_motion")
                    .writes(engine_model::TRANSFORM),
                |world, ctx| {
                    let dx = ctx.input.actions.get("move_x").copied().unwrap_or(0.0);
                    if let Some(t) = world.get_mut::<engine_core::Transform>(MOVER_ID) {
                        t.translation[0] += dx * 0.25;
                    }
                    Ok(())
                },
            )
            .expect("register motion system");

        let scene: engine_model::Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": "b1000000-0000-4000-8000-000000000000",
            "label": "Window Async Sim Session Test",
            "entities": {
                MOVER_ID: {
                    "label": "Mover",
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [0.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        }
                    }
                },
                INPUT_ID: {
                    "label": "Input",
                    "components": {
                        "engine.input_map@1": {
                            "bindings": [{
                                "kind": "keyboard",
                                "code": "KeyD",
                                "action": "move_x",
                                "value": 1.0
                            }]
                        }
                    }
                }
            }
        }))
        .expect("valid scene");
        builder.build(scene, 99).expect("build engine")
    };

    let mut sync_engine = build_engine();
    let async_engine = build_engine();

    let mut session = AsyncSimSession::spawn(async_engine).expect("spawn AsyncSimSession");
    assert_eq!(session.input_maps.len(), 1);
    assert!(session.active_frame.is_some());

    let mut input = NativeInput::default();
    input.key("KeyD", true, false).expect("press KeyD");

    let mut last_seq = 0u64;
    for _ in 0..30u32 {
        let mapped = input
            .sample_with_maps(
                &session.input_maps,
                session.has_input_contexts,
                engine_core::InputState::default(),
                false,
            )
            .expect("map input");
        assert_eq!(mapped.actions.get("move_x").copied(), Some(1.0));
        sync_engine.step(mapped.clone()).expect("sync step");
        session.driver.step_ticks(1, mapped);
        let _ = session.driver.query_tick().expect("sync tick");
        let frame = session
            .consume_latest_frame()
            .expect("consumed latest ExtractedFrameBuffer");
        assert!(frame.frame_seq > last_seq);
        last_seq = frame.frame_seq;
    }

    session.set_paused(true);
    session
        .driver
        .step_ticks(5, engine_core::InputState::default());
    assert_eq!(session.driver.query_tick().expect("tick while paused"), 30);
    session.set_paused(false);

    let (stats, returned) = session.shutdown();
    let returned_engine = returned.expect("clean shutdown returns Engine");
    assert_eq!(returned_engine.tick(), 30);
    assert_eq!(stats.ticks_stepped, 30);
    assert_eq!(stats.frames_published, 30);
    assert!(stats.buffer_reuses > 0);
    assert_eq!(
        returned_engine.state_hash().expect("async hash"),
        sync_engine.state_hash().expect("sync hash")
    );
}

#[test]
fn ui_world_key_stays_stable_across_unchanged_ticks_and_invalidates_on_ui_or_resource_write() {
    use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
    use engine_features::{FeaturesPlugin, UI, UiElement};
    use serde::{Deserialize, Serialize};

    #[derive(Clone, Default, Serialize, Deserialize)]
    struct HudScore {
        value: u32,
    }

    const MOVER: &str = "f1000000-0000-4000-8000-000000000001";
    const LABEL: &str = "f1000000-0000-4000-8000-000000000002";

    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
        .register_resource("game.hud_score@1", HudScore::default(), |_| Ok(()))
        .unwrap();
    builder
        .add_system(
            SystemDescriptor::new("step_world_only")
                .before("features.ui")
                .writes(engine_model::TRANSFORM)
                .writes(UI)
                .writes("game.hud_score@1"),
            |world, ctx| {
                // Every tick moves a 3D entity; tick 3 updates game resource; tick 5 updates UiElement.
                if let Some(t) = world.get_mut::<Transform>(MOVER) {
                    t.translation[0] += 0.5;
                }
                if ctx.tick == 3 {
                    world.resource_mut::<HudScore>().unwrap().value += 100;
                }
                if ctx.tick == 5
                    && let Some(ui) = world.get_mut::<UiElement>(LABEL)
                {
                    ui.text = "Updated HUD".into();
                }
                Ok(())
            },
        )
        .unwrap();

    let scene: engine_model::Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "f1000000-0000-4000-8000-000000000099",
        "label": "UI world key stability fixture",
        "entities": {
            MOVER: {
                "label": "Mover",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {"translation": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]}
                }
            },
            LABEL: {
                "label": "Score Label",
                "parent": null,
                "components": {
                    UI: {
                        "kind": "text",
                        "text": "Score: {value}",
                        "rect": [10, 10, 200, 32],
                        "binding": {"resource": "game.hud_score@1", "pointer": "/value", "format": "Score: {value}"}
                    }
                }
            }
        }
    }))
    .unwrap();

    let mut engine = builder.build(scene, 1).unwrap();
    let mut tracker = UiWorldKeyTracker::default();
    let mut ui = NativeUi::new();
    let images = crate::native_ui::NativeUiImages::new();
    let projections = engine_features::UiWorldProjections::default();

    let key0 = tracker.compute(&engine, 0, 0);
    let paint_key0 = ui
        .render_with_projected_images_cached_dirty(
            engine.world(),
            [320, 180],
            &images,
            &projections,
            key0,
            None,
        )
        .unwrap()
        .0
        .paint_key;
    let layout_misses_initial = ui.layout_cache_stats().misses;

    // Ticks 0, 1, 2: Transform mutates and engine.tick() advances, but UI & resources do not change.
    for expected_tick in 1..=3 {
        engine.step(InputState::default()).unwrap();
        assert_eq!(engine.tick(), expected_tick);
        let key = tracker.compute(&engine, 0, 0);
        assert_eq!(
            key, key0,
            "ui_world_key must stay stable on tick {expected_tick} when no UI/resource mutated"
        );
        let (frame, dirty) = ui
            .render_with_projected_images_cached_dirty(
                engine.world(),
                [320, 180],
                &images,
                &projections,
                key,
                Some(paint_key0),
            )
            .unwrap();
        assert_eq!(frame.paint_key, paint_key0);
        assert_eq!(
            dirty,
            Some(&[][..]),
            "NativeUi steady_cache must hit with zero dirty rects on tick {expected_tick}"
        );
        assert_eq!(
            ui.layout_cache_stats().misses,
            layout_misses_initial,
            "UiLayoutCache must not miss on unchanged tick {expected_tick}"
        );
    }

    // Tick 3 (4th step): HudScore resource mutates -> ui_world_key MUST change immediately!
    engine.step(InputState::default()).unwrap();
    let key_after_res = tracker.compute(&engine, 0, 0);
    assert_ne!(
        key_after_res, key0,
        "ui_world_key must invalidate immediately when a bound resource mutates"
    );

    // Tick 4 (5th step): idle again -> key stays stable at key_after_res.
    engine.step(InputState::default()).unwrap();
    assert_eq!(tracker.compute(&engine, 0, 0), key_after_res);

    // Tick 5 (6th step): UiElement mutates -> ui_world_key MUST change immediately!
    engine.step(InputState::default()).unwrap();
    let key_after_ui = tracker.compute(&engine, 0, 0);
    assert_ne!(
        key_after_ui, key_after_res,
        "ui_world_key must invalidate immediately when a Ui* component mutates"
    );
}

#[test]
fn live_inspector_keyboard_shortcuts_panel_clicks_and_gizmo_drag_lifecycle() {
    use engine_core::{EngineBuilder, InputState, Transform};
    use engine_features::FeaturesPlugin;
    use inspector::{
        GizmoAxis, InspectorAction, InspectorEdit, InspectorField, LiveInspector,
        apply_inspector_edit_to_engine,
    };

    const HERO: &str = "b2000000-0000-4000-8000-000000000001";
    const PROP: &str = "b2000000-0000-4000-8000-000000000002";

    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder.add_plugin(engine_features::ScriptPlugin).unwrap();
    let scene: engine_model::Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "b2000000-0000-4000-8000-000000000099",
        "label": "Inspector Keyboard & Drag Fixture",
        "entities": {
            HERO: {
                "label": "Hero",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {"translation": [1.0, 2.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]},
                    "engine.shape@1": {"kind": "box", "color": [0.4, 0.6, 0.8]},
                    "engine.material@1": {"color": [0.4, 0.6, 0.8], "roughness": 0.4, "metallic": 0.2},
                    "engine.script@1": {
                        "enabled": true,
                        "source": "fn on_tick() { set_var(\"hp\", 99); }",
                        "fuel_limit": 1000
                    }
                }
            },
            PROP: {
                "label": "Crate",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {"translation": [-2.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]},
                    "engine.shape@1": {"kind": "box", "color": [0.8, 0.5, 0.2]}
                }
            }
        }
    }))
    .unwrap();
    let mut engine = builder.build(scene, 7).unwrap();
    engine.step(InputState::default()).unwrap();

    let mut inspector = LiveInspector::default();
    // Closed inspector ignores keys.
    assert!(
        inspector
            .handle_key("Space", true, false, false, false, &engine)
            .is_none()
    );

    // Open inspector with F4 toggle.
    assert!(inspector.toggle(&engine));
    assert_eq!(inspector.selected_id.as_deref(), Some(HERO));

    // Space -> TogglePause, Period -> SingleStep, KeyG -> snap toggle.
    assert_eq!(
        inspector.handle_key("Space", true, false, false, false, &engine),
        Some(InspectorAction::TogglePause)
    );
    assert_eq!(
        inspector.handle_key("Period", true, false, false, false, &engine),
        Some(InspectorAction::SingleStep)
    );
    assert!(!inspector.snap_enabled);
    assert_eq!(
        inspector.handle_key("KeyG", true, false, false, false, &engine),
        Some(InspectorAction::Consumed)
    );
    assert!(inspector.snap_enabled);

    // BracketRight / BracketLeft cycle entities.
    inspector.handle_key("BracketRight", true, false, false, false, &engine);
    assert_eq!(inspector.selected_id.as_deref(), Some(PROP));
    inspector.handle_key("BracketLeft", true, false, false, false, &engine);
    assert_eq!(inspector.selected_id.as_deref(), Some(HERO));

    // KeyX selects PosX; ArrowRight produces snapped NudgeTranslation([0.25, 0, 0]).
    inspector.active_field = InspectorField::Active;
    inspector.handle_key("KeyX", true, false, false, false, &engine);
    assert_eq!(inspector.active_field, InspectorField::PosX);
    let act = inspector
        .handle_key("ArrowRight", true, false, false, false, &engine)
        .expect("nudge action");
    assert_eq!(
        act,
        InspectorAction::ApplyEdit {
            entity_id: HERO.into(),
            edit: InspectorEdit::NudgeTranslation([0.25, 0.0, 0.0]),
        }
    );
    if let InspectorAction::ApplyEdit { entity_id, edit } = act {
        engine = apply_inspector_edit_to_engine(&engine, &entity_id, &edit)
            .unwrap()
            .0;
    }
    assert_eq!(
        engine.world().get::<Transform>(HERO).unwrap().translation,
        [1.25, 2.0, 0.0]
    );

    // KeyL triggers ReloadScript; KeyR triggers ResetTransform; KeyT toggles Active.
    assert_eq!(
        inspector.handle_key("KeyL", true, false, false, false, &engine),
        Some(InspectorAction::ReloadScript {
            entity_id: HERO.into()
        })
    );
    assert_eq!(
        inspector.handle_key("KeyR", true, false, false, false, &engine),
        Some(InspectorAction::ApplyEdit {
            entity_id: HERO.into(),
            edit: InspectorEdit::ResetTransform
        })
    );
    assert_eq!(
        inspector.handle_key("KeyT", true, false, false, false, &engine),
        Some(InspectorAction::ApplyEdit {
            entity_id: HERO.into(),
            edit: InspectorEdit::SetActive(false)
        })
    );

    // Project gizmo, start a drag on +Y, drag up, then cancel with Escape -> restores start pos!
    inspector.update_gizmo_projection(
        engine.presentation_ref(),
        Some([1.25, 2.0, 8.0]),
        [1280, 720],
        |pts| {
            pts.iter()
                .map(|p| {
                    Some([
                        0.4 + ((p[0] as f32) - 1.25) * 0.08,
                        0.5 - ((p[1] as f32) - 2.0) * 0.08,
                        0.5,
                    ])
                })
                .collect()
        },
    );
    let y_tip = inspector.projected_gizmo.as_ref().unwrap().axes[1].1;
    let start_ray = ([1.25, 2.0, 8.0], [0.0, 0.0, -1.0]);
    assert_eq!(
        inspector.try_begin_gizmo_drag(&engine, y_tip, Some(start_ray)),
        Some(GizmoAxis::Y)
    );
    let moved_ray = ([1.25, 3.12, 8.0], [0.0, 0.0, -1.0]);
    let (drag_id, drag_edit) = inspector
        .update_gizmo_drag([y_tip[0], y_tip[1] - 40.0], Some(moved_ray))
        .expect("drag edit");
    assert_eq!(drag_id, HERO);
    // Snapped to 0.25 -> 1.12 rounds to 1.0 -> y = 2.0 + 1.0 = 3.0.
    assert_eq!(drag_edit, InspectorEdit::SetTranslation([1.25, 3.0, 0.0]));

    // Pressing Escape during a drag cancels the drag and restores original [1.25, 2.0, 0.0].
    let cancel_action = inspector.handle_key("Escape", true, false, false, false, &engine);
    assert_eq!(
        cancel_action,
        Some(InspectorAction::ApplyEdit {
            entity_id: HERO.into(),
            edit: InspectorEdit::SetTranslation([1.25, 2.0, 0.0]),
        })
    );
    assert!(inspector.active_drag.is_none());
    // Pressing Escape again with no active drag requests Close.
    assert_eq!(
        inspector.handle_key("Escape", true, false, false, false, &engine),
        Some(InspectorAction::Close)
    );

    // Emit GPU quads to populate panel hitboxes and verify clicking inside panel is captured.
    let mut quads = Vec::new();
    inspector.emit_gpu_quads(&engine, false, false, [1280, 720], 1, &mut quads);
    let panel = inspector.panel_rect.expect("panel rect");
    assert!(inspector.contains_point([panel[0] + 10.0, panel[1] + 10.0]));
    assert!(
        inspector
            .handle_panel_click([panel[0] + 10.0, panel[1] + 10.0], &engine, false)
            .is_some()
    );
}

#[test]
fn live_inspector_ray_pick_supports_2d_sprites_and_parented_world_matrices() {
    use engine_core::{EngineBuilder, RenderEntity};
    use engine_features::FeaturesPlugin;
    use inspector::ray_pick_entity;

    const SPRITE_ID: &str = "b3000000-0000-4000-8000-000000000001";
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder.add_plugin(engine_features::ScriptPlugin).unwrap();
    let scene: engine_model::Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "b3000000-0000-4000-8000-000000000099",
        "label": "2D Sprite Pick Fixture",
        "entities": {
            SPRITE_ID: {
                "label": "Hero Sprite",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {"translation": [2.0, 1.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]},
                    "engine.sprite@1": {"texture": "0000000000000000000000000000000000000000000000000000000000000001", "size": [2.0, 2.0], "anchor": [0.5, 0.5]}
                }
            }
        }
    }))
    .unwrap();
    let engine = builder.build(scene, 1).unwrap();
    let hit = ray_pick_entity(engine.presentation_ref(), [2.5, 1.5, 5.0], [0.0, 0.0, -1.0])
        .expect("should hit 2D sprite");
    assert_eq!(hit.entity_id, SPRITE_ID);
    assert!(
        ray_pick_entity(engine.presentation_ref(), [5.0, 5.0, 5.0], [0.0, 0.0, -1.0]).is_none()
    );

    // Explicit world_matrix translation overrides raw TRS translation during ray picking.
    let mut parented: RenderEntity = engine.presentation_ref()[0].clone();
    parented.sprite = None;
    parented.kind = "box".into();
    parented.translation = [0.0, 0.0, 0.0];
    parented.world_matrix = Some([
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [10.0, 0.0, 0.0, 1.0],
    ]);
    assert!(ray_pick_entity(&[parented.clone()], [0.0, 0.0, 5.0], [0.0, 0.0, -1.0]).is_none());
    let parented_hit = ray_pick_entity(&[parented], [10.0, 0.0, 5.0], [0.0, 0.0, -1.0])
        .expect("should hit translated world_matrix");
    assert_eq!(parented_hit.entity_id, SPRITE_ID);
}

#[test]
fn gpu_ui_renderer_renders_live_inspector_panel_and_3axis_gizmo_headless() {
    use engine_core::EngineBuilder;
    use engine_features::FeaturesPlugin;
    use gpu_ui::GpuUiRenderer;
    use inspector::LiveInspector;

    const TARGET: &str = "b4000000-0000-4000-8000-000000000001";
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder.add_plugin(engine_features::ScriptPlugin).unwrap();
    let scene: engine_model::Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "b4000000-0000-4000-8000-000000000099",
        "label": "GPU Inspector Render Fixture",
        "entities": {
            TARGET: {
                "label": "Gizmo Target",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {"translation": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]},
                    "engine.shape@1": {"kind": "box", "color": [0.9, 0.3, 0.2]},
                    "engine.material@1": {"color": [0.9, 0.3, 0.2], "roughness": 0.35, "metallic": 0.6},
                    "engine.light@1": {"kind": "point", "color": [1.0, 0.9, 0.7], "intensity": 4.0, "range": 10.0}
                }
            }
        }
    }))
    .unwrap();
    let engine = builder.build(scene, 1).unwrap();
    let viewport = [640u32, 480u32];

    let mut inspector = LiveInspector::default();
    inspector.toggle(&engine);
    inspector.update_gizmo_projection(
        engine.presentation_ref(),
        Some([0.0, 0.0, 6.0]),
        viewport,
        |pts| {
            pts.iter()
                .map(|p| {
                    Some([
                        0.32 + (p[0] as f32) * 0.1 - (p[2] as f32) * 0.05,
                        0.50 - (p[1] as f32) * 0.1 + (p[2] as f32) * 0.05,
                        0.5,
                    ])
                })
                .collect()
        },
    );
    let mut quads = Vec::new();
    inspector.emit_gpu_quads(&engine, false, false, viewport, 1, &mut quads);
    assert!(quads.len() > 60, "expected panel + gizmo quads");

    let mut gpu = GpuUiRenderer::create_headless(wgpu::TextureFormat::Rgba8Unorm, [256, 256])
        .expect("headless GPU UI renderer");
    let (rgba, stats) = gpu
        .render_offscreen_with_textures_and_readback_rgba(
            viewport,
            &quads,
            std::slice::from_ref(hud::perf_hud_font_texture()),
            &[],
            false,
            [256, 256],
            None,
        )
        .expect("headless GPU render of inspector overlay");
    assert_eq!(stats.quads as usize, quads.len());
    assert!(stats.bytes_uploaded > 0);

    let (pixels, _) = rgba.as_chunks::<4>();
    let red_gizmo = pixels
        .iter()
        .filter(|px| px[3] > 200 && px[0] > 200 && px[1] < 120 && px[2] < 120)
        .count();
    let green_gizmo = pixels
        .iter()
        .filter(|px| px[3] > 200 && px[1] > 180 && px[0] < 120 && px[2] < 160)
        .count();
    let blue_gizmo = pixels
        .iter()
        .filter(|px| px[3] > 200 && px[2] > 200 && px[0] < 120)
        .count();
    let glass_panel = pixels
        .iter()
        .filter(|px| px[3] >= 200 && px[0] < 30 && px[1] < 35 && px[2] < 50)
        .count();
    assert!(
        red_gizmo > 20,
        "expected +X red gizmo pixels, got {red_gizmo}"
    );
    assert!(
        green_gizmo > 20,
        "expected +Y green gizmo pixels, got {green_gizmo}"
    );
    assert!(
        blue_gizmo > 20,
        "expected +Z blue gizmo pixels, got {blue_gizmo}"
    );
    assert!(
        glass_panel > 5000,
        "expected translucent dark glass inspector sidebar pixels, got {glass_panel}"
    );
}
