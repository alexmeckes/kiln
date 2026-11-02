use engine_features::*;
fn observation() -> UiCollectionTouchObservation {
    UiCollectionTouchObservation {
        clip_masks: Vec::new(),
        buttons: vec![],
        entity: "d6000000-0000-4000-8000-000000000001".into(),
        generation: 1,
        source: "a".repeat(64),
        rect: [0., 0., 100., 100.],
        clip: [0., 0., 100., 100.],
        enabled: true,
        drag_enabled: true,
        cells: vec![UiDragCell {
            id: "first".into(),
            rect: [0., 0., 100., 100.],
            disabled: false,
        }],
        scroll: 100.,
        scroll_max: 1000.,
    }
}
fn down(t: u64) -> UiCollectionTouchCommand {
    UiCollectionTouchCommand::Down {
        pointer: "one".into(),
        point: [50., 50.],
        elapsed_ms: t,
    }
}
fn motion(up: bool, y: f32, t: u64) -> UiCollectionTouchCommand {
    if up {
        UiCollectionTouchCommand::Up {
            pointer: "one".into(),
            point: [50., y],
            elapsed_ms: t,
        }
    } else {
        UiCollectionTouchCommand::Move {
            pointer: "one".into(),
            point: [50., y],
            elapsed_ms: t,
        }
    }
}
#[test]
fn tap_swipe_hold_are_exclusive_and_coasting_is_bounded() {
    let mut o = observation();
    let mut s = UiCollectionTouchState::default();
    ui_collection_touch_transition(Some(&o), &mut s, down(0));
    let tap = ui_collection_touch_transition(Some(&o), &mut s, motion(true, 50., 100));
    assert_eq!(tap.select.as_deref(), Some("first"));
    assert!(tap.drag.is_empty());
    ui_collection_touch_transition(Some(&o), &mut s, down(100));
    let swipe = ui_collection_touch_transition(Some(&o), &mut s, motion(false, 20., 120));
    assert_eq!(swipe.scroll_delta, 30.);
    assert!(swipe.drag.is_empty());
    o.scroll += swipe.scroll_delta;
    ui_collection_touch_transition(Some(&o), &mut s, motion(true, 20., 130));
    assert_eq!(s.phase, UiCollectionTouchPhase::Coast);
    for t in (146..2000).step_by(16) {
        let out = ui_collection_touch_transition(
            Some(&o),
            &mut s,
            UiCollectionTouchCommand::Frame { elapsed_ms: t },
        );
        assert!(out.scroll_delta >= 0. && out.scroll_delta <= 150.);
        assert!(out.select.is_none());
        o.scroll += out.scroll_delta;
    }
    assert_eq!(s.phase, UiCollectionTouchPhase::Idle);
    assert!(o.scroll > 130. && o.scroll <= 1000.);
    ui_collection_touch_transition(Some(&o), &mut s, down(2000));
    let hold = ui_collection_touch_transition(
        Some(&o),
        &mut s,
        UiCollectionTouchCommand::Frame { elapsed_ms: 2350 },
    );
    assert!(matches!(
        hold.drag.as_slice(),
        [UiDragCommand::Down { .. }, UiDragCommand::Activate { .. }]
    ));
    let up = ui_collection_touch_transition(Some(&o), &mut s, motion(true, 90., 2400));
    assert!(up.select.is_none());
    assert_eq!(up.scroll_delta, 0.);
    assert!(matches!(up.drag.as_slice(), [UiDragCommand::Up { .. }]));
}
#[test]
fn invalidated_source_cancel_and_foreign_finger_cannot_select_or_steal() {
    let mut o = observation();
    let mut s = UiCollectionTouchState::default();
    ui_collection_touch_transition(Some(&o), &mut s, down(0));
    let before = serde_json::to_value(&s).unwrap();
    let mut other = o.clone();
    other.entity = "d6000000-0000-4000-8000-000000000002".into();
    ui_collection_touch_transition(
        Some(&other),
        &mut s,
        UiCollectionTouchCommand::Down {
            pointer: "two".into(),
            point: [20., 20.],
            elapsed_ms: 20,
        },
    );
    assert_eq!(before, serde_json::to_value(&s).unwrap());
    o.source = "b".repeat(64);
    let out = ui_collection_touch_transition(Some(&o), &mut s, motion(true, 50., 100));
    assert!(out.select.is_none());
    assert_eq!(s.phase, UiCollectionTouchPhase::Idle);
    ui_collection_touch_transition(Some(&o), &mut s, down(200));
    ui_collection_touch_transition(
        Some(&o),
        &mut s,
        UiCollectionTouchCommand::Frame { elapsed_ms: 550 },
    );
    let out = ui_collection_touch_transition(None, &mut s, UiCollectionTouchCommand::Cancel);
    assert!(matches!(out.drag.as_slice(), [UiDragCommand::Cancel]));
}
#[test]
fn malformed_state_resets_without_panicking_and_stalls_stop_coast() {
    let o = observation();
    for bad in [
        serde_json::json!({"phase":"pending","entity":o.entity,"started":500,"last":1}),
        serde_json::json!({"phase":"pending","entity":o.entity,"source":o.source,"generation":1}),
    ] {
        let mut state = serde_json::from_value(bad).unwrap();
        ui_collection_touch_transition(
            Some(&o),
            &mut state,
            UiCollectionTouchCommand::Frame { elapsed_ms: 2 },
        );
        assert_eq!(state.phase, UiCollectionTouchPhase::Idle);
    }
    let mut s = UiCollectionTouchState::default();
    ui_collection_touch_transition(Some(&o), &mut s, down(0));
    ui_collection_touch_transition(Some(&o), &mut s, motion(false, 20., 20));
    ui_collection_touch_transition(Some(&o), &mut s, motion(true, 20., 30));
    let out = ui_collection_touch_transition(
        Some(&o),
        &mut s,
        UiCollectionTouchCommand::Frame { elapsed_ms: 1000 },
    );
    assert_eq!(out.scroll_delta, 0.);
    assert_eq!(s.phase, UiCollectionTouchPhase::Idle);
}
#[test]
fn new_touch_stops_inertia_and_can_start_on_another_owner() {
    let o = observation();
    let mut s = UiCollectionTouchState::default();
    ui_collection_touch_transition(Some(&o), &mut s, down(0));
    ui_collection_touch_transition(Some(&o), &mut s, motion(false, 20., 20));
    ui_collection_touch_transition(Some(&o), &mut s, motion(true, 20., 30));
    let mut next = o.clone();
    next.entity = "d6000000-0000-4000-8000-000000000002".into();
    assert!(ui_collection_touch_transition(Some(&next), &mut s, down(40)).handled);
    assert_eq!(s.entity, Some(next.entity));
    assert_eq!(s.phase, UiCollectionTouchPhase::Pending);
}

#[test]
fn button_hold_scroll_disabled_and_price_safe_capture() {
    use UiCollectionTouchCommand::*;
    let mut o = observation();
    o.buttons.push(UiCollectionTouchButton {
        item: o.cells[0].id.clone(),
        id: "buy".into(),
        rect: o.cells[0].rect,
        disabled: false,
    });
    let p = [
        o.rect[0] + o.cells[0].rect[0] + 4.,
        o.rect[1] + o.cells[0].rect[1] + 4.,
    ];
    let mut state = UiCollectionTouchState::default();
    let down = |elapsed_ms| Down {
        pointer: "p".into(),
        point: p,
        elapsed_ms,
    };
    ui_collection_touch_transition(Some(&o), &mut state, down(0));
    assert!(state.pressed_button().is_some());
    let held = ui_collection_touch_transition(Some(&o), &mut state, Frame { elapsed_ms: 1000 });
    assert!(held.drag.is_empty());
    let up = ui_collection_touch_transition(
        Some(&o),
        &mut state,
        Up {
            pointer: "p".into(),
            point: p,
            elapsed_ms: 1001,
        },
    );
    assert!(up.activate.is_some());
    assert!(up.select.is_none());
    ui_collection_touch_transition(Some(&o), &mut state, down(2000));
    let scrolled = ui_collection_touch_transition(
        Some(&o),
        &mut state,
        Move {
            pointer: "p".into(),
            point: [p[0], p[1] + 8.],
            elapsed_ms: 2010,
        },
    );
    assert!(scrolled.activate.is_none());
    assert!(state.pressed_button().is_none());
    ui_collection_touch_transition(Some(&o), &mut state, Cancel);
    ui_collection_touch_transition(Some(&o), &mut state, down(3000));
    o.buttons[0].disabled = true;
    let up = ui_collection_touch_transition(
        Some(&o),
        &mut state,
        Up {
            pointer: "p".into(),
            point: p,
            elapsed_ms: 3010,
        },
    );
    assert!(up.activate.is_none());
    assert!(up.select.is_none());
    assert!(up.drag.is_empty());
}
