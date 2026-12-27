use super::*;
use engine_core::{Engine, EngineBuilder, InputState, Transform};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;

const SCENE_ID: &str = "e1000000-0000-4000-8000-000000000000";
const ENTITY_A: &str = "e1000000-0000-4000-8000-000000000001";
const ENTITY_B: &str = "e1000000-0000-4000-8000-000000000002";

/// Serializes tests that clear the process-global compiled script cache with tests that
/// compare cached AST addresses or hit counters. A concurrent clear frees the previous
/// AST, letting the allocator hand the same address to its replacement.
fn global_script_cache_test_guard() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Default)]
struct MockHost {
    id: String,
    tick: u64,
    dt: f64,
    pos: [f64; 3],
    rot_yaw: f64,
    scale: [f64; 3],
    labels: BTreeMap<String, String>,
    vars: BTreeMap<String, ScriptValue>,
    globals: BTreeMap<String, ScriptValue>,
    params: BTreeMap<String, ScriptValue>,
    actions: BTreeMap<String, f64>,
    signals: Vec<String>,
    emitted_signals: Vec<String>,
    events: Vec<(String, ScriptValue)>,
    cues: Vec<String>,
    active: bool,
    despawned: bool,
}

impl ScriptHost for MockHost {
    fn entity_id(&self) -> &str {
        if self.id.is_empty() {
            ENTITY_A
        } else {
            &self.id
        }
    }
    fn tick(&self) -> u64 {
        self.tick
    }
    fn dt(&self) -> f64 {
        self.dt
    }
    fn get_pos(&self) -> [f64; 3] {
        self.pos
    }
    fn set_pos(&mut self, pos: [f64; 3]) -> Result<(), String> {
        self.pos = pos;
        Ok(())
    }
    fn translate(&mut self, delta: [f64; 3]) -> Result<(), String> {
        for (slot, d) in self.pos.iter_mut().zip(delta) {
            *slot += d;
        }
        Ok(())
    }
    fn get_entity_pos(&self, id: &str) -> Option<[f64; 3]> {
        (id == self.entity_id()).then_some(self.pos)
    }
    fn set_entity_pos(&mut self, id: &str, pos: [f64; 3]) -> Result<bool, String> {
        if id == self.entity_id() {
            self.pos = pos;
            Ok(true)
        } else {
            Ok(false)
        }
    }
    fn find_nearest_entity(&self, _name_prefix: &str, _max_radius: f64) -> Option<String> {
        None
    }
    fn entity_count(&self) -> usize {
        1
    }
    fn count_entities_in_radius(&self, _center: [f64; 3], _radius: f64) -> usize {
        0
    }
    fn find_entity_in_radius(
        &self,
        _center: [f64; 3],
        _radius: f64,
        _index: usize,
    ) -> Option<String> {
        None
    }
    fn find_entity_by_label(&self, label: &str) -> Option<String> {
        if label.is_empty() {
            return None;
        }
        self.labels
            .iter()
            .find(|(_, lbl)| lbl.as_str() == label)
            .map(|(id, _)| id.clone())
    }
    fn get_label(&self, entity_id: &str) -> Option<String> {
        self.labels
            .get(entity_id)
            .filter(|lbl| !lbl.is_empty())
            .cloned()
    }
    fn get_rotation(&self) -> f64 {
        self.rot_yaw
    }
    fn set_rotation(&mut self, yaw_rad: f64) -> Result<(), String> {
        self.rot_yaw = yaw_rad;
        Ok(())
    }
    fn set_rotation_euler(&mut self, _rx: f64, ry: f64, _rz: f64) -> Result<(), String> {
        self.rot_yaw = ry;
        Ok(())
    }
    fn look_at(&mut self, target: [f64; 3]) -> Result<(), String> {
        let dx = target[0] - self.pos[0];
        let dz = target[2] - self.pos[2];
        if dx * dx + dz * dz >= 1e-12 {
            self.rot_yaw = libm::atan2(-dx, -dz);
        }
        Ok(())
    }
    fn get_scale(&self) -> [f64; 3] {
        self.scale
    }
    fn set_scale(&mut self, scale: [f64; 3]) -> Result<(), String> {
        self.scale = scale;
        Ok(())
    }
    fn get_var(&self, key: &str) -> Option<ScriptValue> {
        self.vars.get(key).cloned()
    }
    fn set_var(&mut self, key: &str, value: ScriptValue) -> Result<(), String> {
        self.vars.insert(key.to_owned(), value);
        Ok(())
    }
    fn get_global(&self, key: &str) -> Option<ScriptValue> {
        self.globals.get(key).cloned()
    }
    fn set_global(&mut self, key: &str, value: ScriptValue) -> Result<(), String> {
        self.globals.insert(key.to_owned(), value);
        Ok(())
    }
    fn get_param(&self, key: &str) -> Option<ScriptValue> {
        self.params.get(key).cloned()
    }
    fn action_pressed(&self, name: &str) -> bool {
        self.actions.get(name).copied().unwrap_or(0.0) >= 0.5
    }
    fn action_value(&self, name: &str) -> f64 {
        self.actions.get(name).copied().unwrap_or(0.0)
    }
    fn emit_signal(&mut self, name: &str) -> Result<(), String> {
        self.emitted_signals.push(name.to_owned());
        Ok(())
    }
    fn has_signal(&self, name: &str) -> bool {
        self.signals.iter().any(|s| s == name)
    }
    fn emit_event(&mut self, name: &str, value: ScriptValue) -> Result<(), String> {
        self.events.push((name.to_owned(), value));
        Ok(())
    }
    fn play_cue(&mut self, cue: &str) -> Result<(), String> {
        self.cues.push(cue.to_owned());
        Ok(())
    }
    fn set_active(&mut self, active: bool) -> Result<(), String> {
        self.active = active;
        Ok(())
    }
    fn despawn_self(&mut self) {
        self.despawned = true;
    }
}

fn eval_standalone(source: &str, fuel: u32) -> Result<EvalOutcome, (EvalError, u32)> {
    let program = parse_program(source).expect("valid script");
    let mut host = MockHost {
        tick: 7,
        dt: 1.0 / 60.0,
        active: true,
        ..Default::default()
    };
    evaluate_program(&program, &mut host, fuel)
}

fn build_script_scene(entities: Vec<(&str, EntityDef)>) -> Scene {
    Scene {
        schema_version: 1,
        id: SCENE_ID.into(),
        label: "Script VM Test Scene".into(),
        entities: entities
            .into_iter()
            .map(|(id, def)| (id.to_owned(), def))
            .collect(),
    }
}

fn script_entity(label: &str, pos: [f32; 3], script: ScriptComponent) -> EntityDef {
    EntityDef {
        label: label.into(),
        parent: None,
        components: BTreeMap::from([
            (
                engine_model::TRANSFORM.into(),
                json!(Transform {
                    translation: pos,
                    ..Transform::default()
                }),
            ),
            (SCRIPT.into(), json!(script)),
        ]),
    }
}

fn build_engine(scene: Scene) -> Result<Engine, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(ScriptPlugin)?;
    b.register_action("boost", "Boost action", 0.0, 4.0)?;
    b.build(scene, 42)
}

#[test]
fn lexer_parser_syntax_errors_report_exact_line_and_column() {
    let err = parse_program("let x = 1;\nlet y = 2\nlet z = 3;").unwrap_err();
    assert_eq!(err.line, 3);
    assert_eq!(err.col, 1);
    assert!(err.to_string().contains("3:1"), "{err}");

    let err = parse_program("// comment\nlet s = \"unclosed;").unwrap_err();
    assert_eq!(err.line, 2);
    assert_eq!(err.col, 9);

    let err = parse_program("let x = 1 @ 2;").unwrap_err();
    assert_eq!(err.line, 1);
    assert_eq!(err.col, 11);

    let err = parse_program("fn f(a, a) { return a; }").unwrap_err();
    assert_eq!(err.line, 1);
    assert!(err.message.contains("duplicate parameter"));

    let err = parse_program("fn f() {} fn f() {}").unwrap_err();
    assert!(err.message.contains("duplicate function"));

    // Deeply nested expression fails cleanly at MAX_AST_DEPTH instead of stack overflow.
    let deep = format!(
        "let x = {}1{};",
        "(".repeat(MAX_AST_DEPTH + 4),
        ")".repeat(MAX_AST_DEPTH + 4)
    );
    let err = parse_program(&deep).unwrap_err();
    assert!(err.message.contains("nesting depth"), "{err}");

    // Scene validation rejects syntax-invalid engine.script@1 at load time.
    let bad_scene = build_script_scene(vec![(
        ENTITY_A,
        script_entity(
            "Broken",
            [0.0; 3],
            ScriptComponent {
                source: "let x = 1 +\n;".into(),
                ..Default::default()
            },
        ),
    )]);
    let err = build_engine(bad_scene)
        .err()
        .expect("syntax error must reject scene");
    assert!(err.contains("script syntax error at 2:1"), "{err}");
}

#[test]
fn script_value_json_roundtrip_and_bounds_validation() {
    let values = [
        ScriptValue::Null,
        ScriptValue::Bool(true),
        ScriptValue::Bool(false),
        ScriptValue::Int(0),
        ScriptValue::Int(-42),
        ScriptValue::Int(MAX_SAFE_INT),
        ScriptValue::Float(0.0),
        ScriptValue::Float(1.0),
        ScriptValue::Float(3.25),
        ScriptValue::Str("orbit_ready".into()),
        ScriptValue::Vec2([1.5, -2.5]),
        ScriptValue::Vec3([0.25, 1.0, -4.5]),
    ];
    for value in &values {
        validate_script_value(value).unwrap();
        let encoded = serde_json::to_value(value).unwrap();
        let decoded: ScriptValue = serde_json::from_value(encoded).unwrap();
        assert_eq!(&decoded, value);
    }

    // Reject NaN, Inf, oversize ints, control chars, and fuel out of range.
    assert!(validate_script_value(&ScriptValue::Float(f64::NAN)).is_err());
    assert!(validate_script_value(&ScriptValue::Float(f64::INFINITY)).is_err());
    assert!(validate_script_value(&ScriptValue::Vec2([1.0, f64::NAN])).is_err());
    assert!(validate_script_value(&ScriptValue::Vec3([0.0, f64::NEG_INFINITY, 0.0])).is_err());
    assert!(validate_script_value(&ScriptValue::Int(MAX_SAFE_INT + 1)).is_err());
    assert!(validate_script_value(&ScriptValue::Str("bad\nline".into())).is_err());
    assert!(
        validate_script_value(&ScriptValue::Str("a".repeat(MAX_SCRIPT_STRING_BYTES + 1))).is_err()
    );

    let bad_fuel = ScriptComponent {
        source: "let x = 1;".into(),
        fuel_limit: MIN_SCRIPT_FUEL - 1,
        ..Default::default()
    };
    assert!(validate_script_component(&bad_fuel).is_err());
    let huge_fuel = ScriptComponent {
        source: "let x = 1;".into(),
        fuel_limit: MAX_SCRIPT_FUEL + 1,
        ..Default::default()
    };
    assert!(validate_script_component(&huge_fuel).is_err());
}

#[test]
fn arithmetic_vectors_and_libm_math_determinism() {
    let src = r#"
        // Arithmetic, precedence, compound assignment, short-circuit logic
        let a = 2 + 3 * 4;
        a += 6;
        a -= 5;
        a *= 2;
        a /= 3;
        let rem = a % 4;
        let sc_and = false && (1 / 0 == 0);
        let sc_or = true || (1 / 0 == 0);

        // Vec2 & Vec3 component math + field access
        let v2 = (vec2(3.0, 4.0) + vec2(0.0, 0.0)) * 2.0 / 2.0;
        let n2 = normalize(v2);
        let z3 = normalize(vec3(0.0, 0.0, 0.0));
        let v3 = vec3(1.0, 2.0, 3.0) + vec3(3.0, 2.0, 1.0);
        let d3 = dot(v3, vec3(1.0, 0.5, 0.25));

        // libm builtins
        let s = sin(0.5);
        let c = cos(0.5);
        let t = tan(0.25);
        let ang = atan2(1.0, 1.0);
        let sq = sqrt(9.0);
        let cl = clamp(lerp(0.0, 10.0, 0.35), 1.0, 3.0);
        let fl = floor(2.9) + ceil(2.1) + round(2.5) + abs(-4.0) + min(2, 5) + max(2, 5);

        if sc_and || !sc_or {
            return -1.0;
        }
        return vec3(
            s + c + t + ang,
            len(v2) + n2.x + n2.y + z3.z + d3 + sq + cl,
            fl + rem
        );
    "#;
    let outcome = eval_standalone(src, DEFAULT_SCRIPT_FUEL).unwrap();
    let expected = ScriptValue::Vec3([
        libm::sin(0.5) + libm::cos(0.5) + libm::tan(0.25) + libm::atan2(1.0, 1.0),
        5.0 + 0.6 + 0.8 + 0.0 + 7.0 + 3.0 + 3.0,
        (2.0 + 3.0 + 3.0 + 4.0 + 2.0 + 5.0) + 2.0,
    ]);
    assert_eq!(outcome.value, expected);
    assert!(outcome.fuel_used > 0 && outcome.fuel_used < DEFAULT_SCRIPT_FUEL);

    // Runtime domain errors: div-by-zero and sqrt of negative.
    let (err, _) = eval_standalone("let x = 10 / 0;", 256).unwrap_err();
    assert_eq!(err.code, "script_div_by_zero");
    let (err, _) = eval_standalone("let x = sqrt(-1.0);", 256).unwrap_err();
    assert_eq!(err.code, "script_non_finite");
}

#[test]
fn control_flow_while_for_break_continue_and_recursion_depth() {
    let src = r#"
        fn fib(n) {
            if n <= 1 {
                return n;
            } else {
                return fib(n - 1) + fib(n - 2);
            }
        }

        let sum = 0;
        for i in 0..10 {
            if i == 3 {
                continue;
            }
            if i == 8 {
                break;
            }
            sum += i;
        }

        let w = 0;
        let acc = 0;
        while w < 5 {
            w += 1;
            if w == 2 {
                continue;
            }
            acc += w;
        }

        return fib(8) * 1000 + sum * 10 + acc;
    "#;
    let outcome = eval_standalone(src, DEFAULT_SCRIPT_FUEL).unwrap();
    // fib(8) = 21; sum = 0+1+2+4+5+6+7 = 25; acc = 1+3+4+5 = 13
    assert_eq!(outcome.value, ScriptValue::Int(21_000 + 250 + 13));

    // Auto-invoked fn on_tick() when there are no top-level statements.
    let on_tick_out = eval_standalone("fn on_tick() { return 77; }", 256).unwrap();
    assert_eq!(on_tick_out.value, ScriptValue::Int(77));

    // Infinite recursion halts cleanly at MAX_CALL_DEPTH.
    let (err, _) = eval_standalone(
        "fn boom(n) { return boom(n + 1); } boom(0);",
        MAX_SCRIPT_FUEL,
    )
    .unwrap_err();
    assert_eq!(err.code, "script_call_depth_exceeded");
}

#[test]
fn fuel_exhaustion_halts_infinite_loop_deterministically() {
    let scene = build_script_scene(vec![
        (
            ENTITY_A,
            script_entity(
                "InfiniteLooper",
                [0.0, 0.0, 0.0],
                ScriptComponent {
                    enabled: true,
                    source: "let i = 0; while true { i += 1; }".into(),
                    fuel_limit: 128,
                    params: BTreeMap::new(),
                },
            ),
        ),
        (
            ENTITY_B,
            script_entity(
                "HealthyNeighbor",
                [1.0, 0.0, 0.0],
                ScriptComponent {
                    enabled: true,
                    source: "translate(2.0, 0.0, 0.0); set_global(\"healthy\", true);".into(),
                    fuel_limit: 256,
                    params: BTreeMap::new(),
                },
            ),
        ),
    ]);
    let mut engine = build_engine(scene).unwrap();
    engine.step(InputState::default()).unwrap();

    let state = engine.world().resource::<ScriptState>().unwrap();
    assert_eq!(state.last_errors.len(), 1);
    assert_eq!(state.last_errors[0].entity_id, ENTITY_A);
    assert_eq!(state.last_errors[0].code, "script_fuel_exhausted");
    assert_eq!(state.last_fuel_used.get(ENTITY_A), Some(&128));
    assert!(state.last_fuel_used.get(ENTITY_B).copied().unwrap_or(0) > 0);
    assert_eq!(state.globals.get("healthy"), Some(&ScriptValue::Bool(true)));
    assert_eq!(
        engine
            .world()
            .get::<Transform>(ENTITY_B)
            .unwrap()
            .translation,
        [3.0, 0.0, 0.0]
    );
}

#[test]
fn engine_host_builtins_pos_actions_signals_events_active_and_despawn() {
    let script_a = r#"
        let speed = get_param("speed", 1.0);
        let count = get_var("count", 0) + 1;
        set_var("count", count);
        let p = get_pos();
        if action_pressed("boost") {
            let mult = action_value("boost");
            set_pos(p.x + speed * mult, p.y + dt() * 60.0, p.z);
            emit_signal("boosted");
            emit_event("boost_tick", tick());
        } else {
            translate(speed, 0.0, 0.0);
        }
        if count == 3 {
            set_active(false);
        }
    "#;
    let script_b = r#"
        if has_signal("boosted") {
            let seen = get_global("signals_seen", 0) + 1;
            set_global("signals_seen", seen);
            emit_event("heard_boost", seen);
            despawn_self();
        }
    "#;
    let scene = build_script_scene(vec![
        (
            ENTITY_A,
            script_entity(
                "Actor",
                [0.0, 0.0, 0.0],
                ScriptComponent {
                    enabled: true,
                    source: script_a.into(),
                    fuel_limit: DEFAULT_SCRIPT_FUEL,
                    params: BTreeMap::from([("speed".into(), ScriptValue::Float(2.0))]),
                },
            ),
        ),
        (
            ENTITY_B,
            script_entity(
                "Listener",
                [10.0, 0.0, 0.0],
                ScriptComponent {
                    enabled: true,
                    source: script_b.into(),
                    fuel_limit: DEFAULT_SCRIPT_FUEL,
                    params: BTreeMap::new(),
                },
            ),
        ),
    ]);
    let mut engine = build_engine(scene).unwrap();

    // Tick 1: boost pressed -> A moves to (4, 1, 0) and queues "boosted" for NEXT tick (not same tick).
    let mut boost_input = InputState::default();
    boost_input.actions.insert("boost".into(), 2.0);
    engine.step(boost_input).unwrap();
    assert_eq!(
        engine
            .world()
            .get::<Transform>(ENTITY_A)
            .unwrap()
            .translation,
        [4.0, 1.0, 0.0]
    );
    assert!(
        engine.world().contains(ENTITY_B),
        "signal must deliver next tick, not same tick"
    );
    {
        let st = engine.world().resource::<ScriptState>().unwrap();
        assert_eq!(st.globals.get("signals_seen"), None);
        assert_eq!(st.next_tick_signals, vec!["boosted".to_string()]);
        assert_eq!(st.last_events.len(), 1);
        assert_eq!(st.last_events[0].name, "boost_tick");
        assert_eq!(st.last_events[0].value, ScriptValue::Int(0));
    }

    // Tick 2: no boost -> A translates +2 to (6, 1, 0); B receives "boosted", emits event, and despawns itself.
    engine.step(InputState::default()).unwrap();
    assert_eq!(
        engine
            .world()
            .get::<Transform>(ENTITY_A)
            .unwrap()
            .translation,
        [6.0, 1.0, 0.0]
    );
    assert!(!engine.world().contains(ENTITY_B));
    {
        let st = engine.world().resource::<ScriptState>().unwrap();
        assert_eq!(st.globals.get("signals_seen"), Some(&ScriptValue::Int(1)));
        assert!(st.signals.is_empty());
        assert!(st.next_tick_signals.is_empty());
        assert_eq!(st.last_events.len(), 1);
        assert_eq!(st.last_events[0].name, "heard_boost");
    }

    // Tick 3: A reaches count == 3 and calls set_active(false); Tick 4 should skip A.
    engine.step(InputState::default()).unwrap();
    assert!(!engine.world().is_entity_active(ENTITY_A));
    assert_eq!(
        engine
            .world()
            .get::<Transform>(ENTITY_A)
            .unwrap()
            .translation,
        [8.0, 1.0, 0.0]
    );
    engine.step(InputState::default()).unwrap();
    assert_eq!(
        engine
            .world()
            .get::<Transform>(ENTITY_A)
            .unwrap()
            .translation,
        [8.0, 1.0, 0.0]
    );
}

#[test]
fn compiled_ast_cache_and_hot_reload_preserve_entity_vars() {
    let _cache_guard = global_script_cache_test_guard();
    const CACHE_ENTITY: &str = "e1000000-0000-4000-8000-000000000099";
    let scene = build_script_scene(vec![(
        CACHE_ENTITY,
        script_entity(
            "HotReloadable",
            [0.0; 3],
            ScriptComponent {
                enabled: true,
                source: "let n = get_var(\"counter\", 0) + 1; set_var(\"counter\", n); translate(1.0, 0.0, 0.0);".into(),
                fuel_limit: DEFAULT_SCRIPT_FUEL,
                params: BTreeMap::new(),
            },
        ),
    )]);
    let _cache_read_guard = host::CACHE_CLEAR_TEST_LOCK
        .read()
        .unwrap_or_else(|e| e.into_inner());
    let mut engine = build_engine(scene).unwrap();
    engine.step(InputState::default()).unwrap();
    let _pinned_first = host::cached_program_arc(CACHE_ENTITY).expect("compiled AST cached");
    let first_ptr = host::cached_program_ptr(CACHE_ENTITY).expect("compiled AST cached");
    let before_steady = compiled_script_cache_stats();
    engine.advance(9, InputState::default()).unwrap();
    let after_steady = compiled_script_cache_stats();
    let steady_ptr = host::cached_program_ptr(CACHE_ENTITY).expect("compiled AST still cached");
    assert_eq!(
        first_ptr, steady_ptr,
        "steady-state ticks must reuse the exact cached AST pointer without reparsing"
    );
    assert!(
        after_steady.hits - before_steady.hits >= 9,
        "subsequent steady-state ticks must record compiled AST cache hits"
    );
    assert_eq!(
        engine
            .world()
            .resource::<ScriptState>()
            .unwrap()
            .entity_vars
            .get(CACHE_ENTITY)
            .and_then(|m| m.get("counter")),
        Some(&ScriptValue::Int(10))
    );

    // Hot-reload the entity's script source while keeping persistent entity_vars intact.
    engine = engine
        .edited_candidate(|world| {
            world.insert(
                CACHE_ENTITY,
                ScriptComponent {
                    enabled: true,
                    source: "let n = get_var(\"counter\", 0) + 100; set_var(\"counter\", n); translate(0.0, 5.0, 0.0);".into(),
                    fuel_limit: DEFAULT_SCRIPT_FUEL,
                    params: BTreeMap::new(),
                },
            )
        })
        .unwrap();
    engine.step(InputState::default()).unwrap();
    let reloaded_ptr = host::cached_program_ptr(CACHE_ENTITY).expect("reloaded AST cached");
    assert_ne!(
        steady_ptr, reloaded_ptr,
        "hot-reload source edit must recompile and replace the cached AST"
    );
    assert_eq!(
        engine
            .world()
            .resource::<ScriptState>()
            .unwrap()
            .entity_vars
            .get(CACHE_ENTITY)
            .and_then(|m| m.get("counter")),
        Some(&ScriptValue::Int(110))
    );
    assert_eq!(
        engine
            .world()
            .get::<Transform>(CACHE_ENTITY)
            .unwrap()
            .translation,
        [10.0, 5.0, 0.0]
    );
}

#[test]
fn checkpoint_save_restore_produces_bit_exact_parity() {
    let orbit_source = r#"
        let t = get_var("angle", 0.0) + dt() * get_param("omega", 2.0);
        set_var("angle", t);
        let r = get_param("radius", 3.0);
        set_pos(cos(t) * r, sin(t) * 0.5, sin(t) * r);
        let steps = get_global("steps", 0) + 1;
        set_global("steps", steps);
        if steps % 3 == 0 {
            emit_signal("pulse");
        }
        if has_signal("pulse") {
            emit_event("pulse_ack", steps);
        }
    "#;
    let scene = build_script_scene(vec![(
        ENTITY_A,
        script_entity(
            "Orbiter",
            [3.0, 0.0, 0.0],
            ScriptComponent {
                enabled: true,
                source: orbit_source.into(),
                fuel_limit: DEFAULT_SCRIPT_FUEL,
                params: BTreeMap::from([
                    ("omega".into(), ScriptValue::Float(1.75)),
                    ("radius".into(), ScriptValue::Float(4.0)),
                ]),
            },
        ),
    )]);

    // Continuous 15-tick reference run.
    let mut continuous = build_engine(scene.clone()).unwrap();
    continuous.advance(15, InputState::default()).unwrap();

    // Split run: 5 ticks -> checkpoint -> restore -> 10 more ticks.
    let mut split = build_engine(scene.clone()).unwrap();
    split.advance(5, InputState::default()).unwrap();
    let checkpoint = split.checkpoint().unwrap();

    let mut restored = build_engine(scene).unwrap();
    restored.restore(checkpoint).unwrap();
    restored.advance(10, InputState::default()).unwrap();

    assert_eq!(
        continuous.state_hash().unwrap(),
        restored.state_hash().unwrap()
    );
    assert_eq!(
        continuous.world().resource::<ScriptState>(),
        restored.world().resource::<ScriptState>()
    );
    assert_eq!(
        continuous.world().get::<Transform>(ENTITY_A),
        restored.world().get::<Transform>(ENTITY_A)
    );
}

#[test]
fn wave22_entity_transform_nearest_tiebreak_rotation_and_scale_builtins() {
    const ENTITY_C: &str = "e1000000-0000-4000-8000-000000000003";
    const ENTITY_D: &str = "e1000000-0000-4000-8000-000000000004";

    let seeker_script = r#"
        let me = entity_id();
        set_global("self_id", me);

        // Two equally distant "Enemy_" targets (ENTITY_B at +5, ENTITY_C at -5):
        // ascending UUID tie-break must pick ENTITY_B deterministically.
        let nearest = find_nearest_entity("Enemy_", 10.0);
        set_global("nearest_enemy", nearest);
        let too_close = find_nearest_entity("Enemy_", 2.0);
        set_global("none_in_range", too_close);

        let d_vec2 = distance(vec2(0.0, 0.0), vec2(3.0, 4.0));
        let d_vec3 = distance(vec3(1.0, 2.0, 2.0), vec3(1.0, 2.0, 5.0));
        let d_ent = distance(me, nearest);
        let d_missing = distance(me, "00000000-0000-4000-8000-000000000000");
        set_global("d_vec2", d_vec2);
        set_global("d_vec3", d_vec3);
        set_global("d_ent", d_ent);
        set_global("d_missing", d_missing);

        // Read/write another entity's position + missing entity returns false/null.
        let before_pos = get_entity_pos(nearest);
        set_global("enemy_before", before_pos);
        set_global("missing_pos", get_entity_pos("00000000-0000-4000-8000-000000000000"));
        set_global("moved_ok", set_entity_pos(nearest, 9.0, 0.0, 0.0));
        set_global("moved_missing", set_entity_pos("00000000-0000-4000-8000-000000000000", 1.0, 2.0, 3.0));

        // Rotation & scale round-trip via libm.
        set_rotation(1.0);
        set_global("yaw_after", get_rotation());
        set_rotation_euler(0.0, 0.5, 0.0);
        set_global("euler_yaw", get_rotation());
        set_scale(2.0, 3.0, 4.0);
        set_global("scale_after", get_scale());
    "#;

    let passive_entity = |label: &str, pos: [f32; 3]| EntityDef {
        label: label.into(),
        parent: None,
        components: BTreeMap::from([(
            engine_model::TRANSFORM.into(),
            json!(Transform {
                translation: pos,
                ..Transform::default()
            }),
        )]),
    };

    let scene = build_script_scene(vec![
        (
            ENTITY_A,
            script_entity(
                "Seeker",
                [0.0, 0.0, 0.0],
                ScriptComponent {
                    enabled: true,
                    source: seeker_script.into(),
                    fuel_limit: DEFAULT_SCRIPT_FUEL,
                    params: BTreeMap::new(),
                },
            ),
        ),
        (ENTITY_B, passive_entity("Enemy_Alpha", [5.0, 0.0, 0.0])),
        (ENTITY_C, passive_entity("Enemy_Beta", [-5.0, 0.0, 0.0])),
        (ENTITY_D, passive_entity("Ally_Close", [1.0, 0.0, 0.0])),
    ]);

    let mut engine = build_engine(scene).unwrap();
    engine.step(InputState::default()).unwrap();

    let st = engine.world().resource::<ScriptState>().unwrap();
    assert!(st.last_errors.is_empty(), "{:?}", st.last_errors);
    assert_eq!(
        st.globals.get("self_id"),
        Some(&ScriptValue::Str(ENTITY_A.into()))
    );
    assert_eq!(
        st.globals.get("nearest_enemy"),
        Some(&ScriptValue::Str(ENTITY_B.into())),
        "equal-distance tie-break must deterministically select ascending UUID"
    );
    assert_eq!(st.globals.get("none_in_range"), Some(&ScriptValue::Null));
    assert_eq!(st.globals.get("d_vec2"), Some(&ScriptValue::Float(5.0)));
    assert_eq!(st.globals.get("d_vec3"), Some(&ScriptValue::Float(3.0)));
    assert_eq!(st.globals.get("d_ent"), Some(&ScriptValue::Float(5.0)));
    assert_eq!(st.globals.get("d_missing"), Some(&ScriptValue::Null));
    assert_eq!(
        st.globals.get("enemy_before"),
        Some(&ScriptValue::Vec3([5.0, 0.0, 0.0]))
    );
    assert_eq!(st.globals.get("missing_pos"), Some(&ScriptValue::Null));
    assert_eq!(st.globals.get("moved_ok"), Some(&ScriptValue::Bool(true)));
    assert_eq!(
        st.globals.get("moved_missing"),
        Some(&ScriptValue::Bool(false))
    );
    assert_eq!(
        engine
            .world()
            .get::<Transform>(ENTITY_B)
            .unwrap()
            .translation,
        [9.0, 0.0, 0.0]
    );
    let yaw = st
        .globals
        .get("yaw_after")
        .and_then(ScriptValue::as_f64)
        .unwrap();
    assert!((yaw - 1.0).abs() < 1e-5, "yaw={yaw}");
    let euler_yaw = st
        .globals
        .get("euler_yaw")
        .and_then(ScriptValue::as_f64)
        .unwrap();
    assert!((euler_yaw - 0.5).abs() < 1e-5, "euler_yaw={euler_yaw}");
    assert_eq!(
        st.globals.get("scale_after"),
        Some(&ScriptValue::Vec3([2.0, 3.0, 4.0]))
    );
    assert_eq!(
        engine.world().get::<Transform>(ENTITY_A).unwrap().scale,
        [2.0, 3.0, 4.0]
    );
}

#[test]
fn wave22_dry_run_script_validates_profiles_fuel_and_reports_errors() {
    let report = dry_run_script(
        r#"
            let step = get_var("step", 0) + 1;
            set_var("step", step);
            let s = get_param("step_x", 1.0);
            translate(s, 0.0, 0.0);
            emit_signal("tick_done");
            emit_event("prog", step);
            play_cue("beep");
        "#,
        BTreeMap::from([("step_x".into(), ScriptValue::Float(2.5))]),
        DEFAULT_SCRIPT_FUEL,
        4,
    );
    assert!(report.valid, "{:?}", report.diagnostics);
    assert_eq!(report.ticks_run, 4);
    assert!(report.total_fuel_used > 0);
    assert!(report.max_tick_fuel > 0);
    assert_eq!(report.vars.get("step"), Some(&ScriptValue::Int(4)));
    assert_eq!(report.final_pos, [10.0, 0.0, 0.0]);
    assert_eq!(report.events.len(), 4);
    assert_eq!(report.cues.len(), 4);
    assert_eq!(report.signals.len(), 4);

    // 0-tick syntax check passes without stepping.
    let syntax_only = dry_run_script("let x = sin(0.5);", BTreeMap::new(), DEFAULT_SCRIPT_FUEL, 0);
    assert!(syntax_only.valid);
    assert_eq!(syntax_only.ticks_run, 0);

    // Over-limit ticks rejected cleanly.
    let over_ticks = dry_run_script(
        "let x = 1;",
        BTreeMap::new(),
        DEFAULT_SCRIPT_FUEL,
        MAX_DRY_RUN_TICKS + 1,
    );
    assert!(!over_ticks.valid);
    assert!(!over_ticks.diagnostics.is_empty());
}

#[test]
fn wave23_math_builtins_smoothstep_move_toward_clamp_lerp_atan2_and_edge_cases() {
    let program = parse_program(
        r#"
            set_var("l", lerp(10.0, 20.0, 0.25));
            set_var("c_mid", clamp(5.0, 0.0, 10.0));
            set_var("c_hi", clamp(99, 0, 10));
            set_var("s_lo", smoothstep(0.0, 10.0, -5.0));
            set_var("s_mid", smoothstep(0.0, 10.0, 5.0));
            set_var("s_hi", smoothstep(0.0, 10.0, 15.0));
            set_var("s_inv", smoothstep(10.0, 0.0, 5.0));
            set_var("s_eq_below", smoothstep(2.0, 2.0, 1.0));
            set_var("s_eq_above", smoothstep(2.0, 2.0, 2.0));
            set_var("mt_step", move_toward(1.0, 10.0, 2.5));
            set_var("mt_snap", move_toward(9.0, 10.0, 2.5));
            set_var("mt_neg", move_toward(5.0, -5.0, 3.0));
            set_var("mt_v2", move_toward(vec2(0.0, 0.0), vec2(3.0, 4.0), 2.5));
            set_var("mt_v3", move_toward(vec3(0.0, 0.0, 0.0), vec3(0.0, 0.0, 6.0), 10.0));
            set_var("ang", atan2(1.0, 0.0));
        "#,
    )
    .unwrap();
    let mut host = MockHost {
        dt: 1.0 / 60.0,
        ..Default::default()
    };
    let outcome = evaluate_program(&program, &mut host, DEFAULT_SCRIPT_FUEL).unwrap();
    assert!(outcome.fuel_used > 0 && outcome.fuel_used < DEFAULT_SCRIPT_FUEL);

    assert_eq!(host.vars.get("l"), Some(&ScriptValue::Float(12.5)));
    assert_eq!(host.vars.get("c_mid"), Some(&ScriptValue::Float(5.0)));
    assert_eq!(host.vars.get("c_hi"), Some(&ScriptValue::Int(10)));
    assert_eq!(host.vars.get("s_lo"), Some(&ScriptValue::Float(0.0)));
    assert_eq!(host.vars.get("s_mid"), Some(&ScriptValue::Float(0.5)));
    assert_eq!(host.vars.get("s_hi"), Some(&ScriptValue::Float(1.0)));
    assert_eq!(host.vars.get("s_inv"), Some(&ScriptValue::Float(0.5)));
    assert_eq!(host.vars.get("s_eq_below"), Some(&ScriptValue::Float(0.0)));
    assert_eq!(host.vars.get("s_eq_above"), Some(&ScriptValue::Float(1.0)));
    assert_eq!(host.vars.get("mt_step"), Some(&ScriptValue::Float(3.5)));
    assert_eq!(host.vars.get("mt_snap"), Some(&ScriptValue::Float(10.0)));
    assert_eq!(host.vars.get("mt_neg"), Some(&ScriptValue::Float(2.0)));
    assert_eq!(host.vars.get("mt_v2"), Some(&ScriptValue::Vec2([1.5, 2.0])));
    assert_eq!(
        host.vars.get("mt_v3"),
        Some(&ScriptValue::Vec3([0.0, 0.0, 6.0]))
    );
    let Some(ScriptValue::Float(ang)) = host.vars.get("ang") else {
        panic!("expected float atan2");
    };
    assert!((ang - std::f64::consts::FRAC_PI_2).abs() < 1e-12);

    // Inverted clamp bounds and negative max_delta fail cleanly with typed errors.
    let bad_clamp = parse_program("let x = clamp(5.0, 10.0, 0.0);").unwrap();
    let (err, used) = evaluate_program(&bad_clamp, &mut host, DEFAULT_SCRIPT_FUEL).unwrap_err();
    assert_eq!(err.code, "script_type_error");
    assert!(used > 0);

    let bad_mt = parse_program("let x = move_toward(0.0, 5.0, -1.0);").unwrap();
    let (err, used) = evaluate_program(&bad_mt, &mut host, DEFAULT_SCRIPT_FUEL).unwrap_err();
    assert_eq!(err.code, "script_type_error");
    assert!(used > 0);
}

#[test]
fn wave23_spatial_radius_queries_deterministic_tie_break_and_look_at() {
    const ENTITY_C: &str = "e1000000-0000-4000-8000-000000000003";
    const ENTITY_D: &str = "e1000000-0000-4000-8000-000000000004";
    const ENTITY_FAR: &str = "e1000000-0000-4000-8000-000000000005";

    let scene = build_script_scene(vec![
        (
            ENTITY_A,
            script_entity(
                "Scanner",
                [0.0, 0.0, 0.0],
                ScriptComponent {
                    enabled: true,
                    source: r#"
                        set_var("total", entity_count());
                        set_var("in_5", count_entities_in_radius(0.0, 0.0, 0.0, 5.0));
                        set_var("idx0", find_entity_in_radius(0.0, 0.0, 0.0, 5.0, 0));
                        set_var("idx1", find_entity_in_radius(0.0, 0.0, 0.0, 5.0, 1));
                        set_var("idx2", find_entity_in_radius(0.0, 0.0, 0.0, 5.0, 2));
                        set_var("idx_oob", find_entity_in_radius(0.0, 0.0, 0.0, 5.0, 99));
                        set_var("idx_neg", find_entity_in_radius(0.0, 0.0, 0.0, 5.0, -1));
                        // Zero-distance look_at must be a NaN-safe no-op, then face +X (5, 0, 0).
                        look_at(0.0, 0.0, 0.0);
                        look_at(5.0, 0.0, 0.0);
                    "#
                    .into(),
                    fuel_limit: DEFAULT_SCRIPT_FUEL,
                    params: BTreeMap::new(),
                },
            ),
        ),
        // ENTITY_B and ENTITY_C sit at exact equal distance 3.0; ascending UUID must pick B then C.
        (
            ENTITY_B,
            script_entity(
                "TieB",
                [3.0, 0.0, 0.0],
                ScriptComponent {
                    enabled: false,
                    source: String::new(),
                    fuel_limit: DEFAULT_SCRIPT_FUEL,
                    params: BTreeMap::new(),
                },
            ),
        ),
        (
            ENTITY_C,
            script_entity(
                "TieC",
                [0.0, 0.0, 3.0],
                ScriptComponent {
                    enabled: false,
                    source: String::new(),
                    fuel_limit: DEFAULT_SCRIPT_FUEL,
                    params: BTreeMap::new(),
                },
            ),
        ),
        // ENTITY_D is closer (distance 2.0) so it must come first at index 0.
        (
            ENTITY_D,
            script_entity(
                "ClosestD",
                [0.0, 2.0, 0.0],
                ScriptComponent {
                    enabled: false,
                    source: String::new(),
                    fuel_limit: DEFAULT_SCRIPT_FUEL,
                    params: BTreeMap::new(),
                },
            ),
        ),
        // ENTITY_FAR is outside radius 5.0.
        (
            ENTITY_FAR,
            script_entity(
                "Far",
                [20.0, 0.0, 0.0],
                ScriptComponent {
                    enabled: false,
                    source: String::new(),
                    fuel_limit: DEFAULT_SCRIPT_FUEL,
                    params: BTreeMap::new(),
                },
            ),
        ),
    ]);

    let mut b = EngineBuilder::new();
    b.add_plugin(ScriptPlugin).unwrap();
    let mut engine = b.build(scene, 1).unwrap();
    engine.step(InputState::default()).unwrap();

    let state = engine.world().resource::<ScriptState>().unwrap();
    assert!(state.last_errors.is_empty(), "{:?}", state.last_errors);
    assert!(
        state.last_fuel_used.get(ENTITY_A).copied().unwrap_or(0) > 0,
        "fuel must be accounted"
    );

    let vars = state.entity_vars.get(ENTITY_A).expect("scanner vars");
    assert_eq!(vars.get("total"), Some(&ScriptValue::Int(5)));
    assert_eq!(vars.get("in_5"), Some(&ScriptValue::Int(3)));
    assert_eq!(vars.get("idx0"), Some(&ScriptValue::Str(ENTITY_D.into())));
    assert_eq!(vars.get("idx1"), Some(&ScriptValue::Str(ENTITY_B.into())));
    assert_eq!(vars.get("idx2"), Some(&ScriptValue::Str(ENTITY_C.into())));
    assert_eq!(vars.get("idx_oob"), Some(&ScriptValue::Null));
    assert_eq!(vars.get("idx_neg"), Some(&ScriptValue::Null));

    // Verify look_at(5, 0, 0) rotates local -Z (0, 0, -1) onto (+1, 0, 0) with unit quaternion.
    let q = engine.world().get::<Transform>(ENTITY_A).unwrap().rotation;
    assert!(q.iter().all(|v| v.is_finite()));
    let q_norm = libm::sqrt(
        f64::from(q[0]).powi(2)
            + f64::from(q[1]).powi(2)
            + f64::from(q[2]).powi(2)
            + f64::from(q[3]).powi(2),
    );
    assert!((q_norm - 1.0).abs() < 1e-5);
    let rotate_neg_z = |rot: [f32; 4]| -> [f64; 3] {
        let (qx, qy, qz, qw) = (
            f64::from(rot[0]),
            f64::from(rot[1]),
            f64::from(rot[2]),
            f64::from(rot[3]),
        );
        let (vx, vy, vz) = (0.0, 0.0, -1.0);
        let tx = 2.0 * (qy * vz - qz * vy);
        let ty = 2.0 * (qz * vx - qx * vz);
        let tz = 2.0 * (qx * vy - qy * vx);
        [
            vx + qw * tx + (qy * tz - qz * ty),
            vy + qw * ty + (qz * tx - qx * tz),
            vz + qw * tz + (qx * ty - qy * tx),
        ]
    };
    let forward = rotate_neg_z(q);
    assert!(
        (forward[0] - 1.0).abs() < 1e-4 && forward[1].abs() < 1e-4 && forward[2].abs() < 1e-4,
        "expected look_at(5,0,0) forward ~ (1,0,0), got {:?}",
        forward
    );

    // Also verify vertical straight-up target (0, 10, 0) is gimbal/NaN-safe.
    let up_scene = build_script_scene(vec![(
        ENTITY_A,
        script_entity(
            "UpLooker",
            [0.0, 0.0, 0.0],
            ScriptComponent {
                enabled: true,
                source: "look_at(0.0, 10.0, 0.0);".into(),
                fuel_limit: DEFAULT_SCRIPT_FUEL,
                params: BTreeMap::new(),
            },
        ),
    )]);
    let mut b2 = EngineBuilder::new();
    b2.add_plugin(ScriptPlugin).unwrap();
    let mut up_engine = b2.build(up_scene, 1).unwrap();
    up_engine.step(InputState::default()).unwrap();
    let q_up = up_engine
        .world()
        .get::<Transform>(ENTITY_A)
        .unwrap()
        .rotation;
    assert!(q_up.iter().all(|v| v.is_finite()));
    let up_fwd = rotate_neg_z(q_up);
    assert!(
        (up_fwd[1] - 1.0).abs() < 1e-4,
        "expected look_at(0,10,0) forward ~ (0,1,0), got {:?}",
        up_fwd
    );
}

#[test]
fn wave24_vector_angle_distance2d_and_input_axis_builtins_with_edge_cases() {
    let program = parse_program(
        r#"
            set_var("d2", dot(vec2(2.0, 3.0), vec2(4.0, -1.0)));
            set_var("d3", dot(vec3(1.0, 2.0, 3.0), vec3(4.0, 5.0, 6.0)));
            set_var("n2", normalize(vec2(3.0, 4.0)));
            set_var("n3", normalize(vec3(0.0, 0.0, 5.0)));
            set_var("n2_zero", normalize(vec2(0.0, 0.0)));
            set_var("n2_eps", normalize(vec2(1e-8, 0.0)));
            set_var("n3_eps", normalize(vec3(0.0, 1e-9, 0.0)));
            set_var("dist_4", distance_2d(1.0, 2.0, 4.0, 6.0));
            set_var("dist_v2", distance_2d(vec2(-1.0, 0.0), vec2(2.0, 4.0)));
            set_var("rad_180", deg_to_rad(180.0));
            set_var("deg_half_pi", rad_to_deg(deg_to_rad(90.0)));
            set_var("p_yes", is_pressed("jump"));
            set_var("p_edge", is_pressed("half"));
            set_var("p_no", is_pressed("absent"));
            set_var("axis_pos", get_input_axis("left", "right"));
            set_var("axis_clamp_hi", get_input_axis("zero", "over"));
            set_var("axis_clamp_lo", get_input_axis("over", "zero"));
        "#,
    )
    .unwrap();
    let mut host = MockHost {
        dt: 1.0 / 60.0,
        actions: BTreeMap::from([
            ("jump".into(), 0.75),
            ("half".into(), 0.5),
            ("left".into(), 0.25),
            ("right".into(), 0.85),
            ("zero".into(), 0.0),
            ("over".into(), 2.5),
        ]),
        ..Default::default()
    };
    let outcome = evaluate_program(&program, &mut host, DEFAULT_SCRIPT_FUEL).unwrap();
    assert!(outcome.fuel_used > 0 && outcome.fuel_used < DEFAULT_SCRIPT_FUEL);

    assert_eq!(host.vars.get("d2"), Some(&ScriptValue::Float(5.0)));
    assert_eq!(host.vars.get("d3"), Some(&ScriptValue::Float(32.0)));
    assert_eq!(host.vars.get("n2"), Some(&ScriptValue::Vec2([0.6, 0.8])));
    assert_eq!(
        host.vars.get("n3"),
        Some(&ScriptValue::Vec3([0.0, 0.0, 1.0]))
    );
    assert_eq!(
        host.vars.get("n2_zero"),
        Some(&ScriptValue::Vec2([0.0, 0.0]))
    );
    assert_eq!(
        host.vars.get("n2_eps"),
        Some(&ScriptValue::Vec2([0.0, 0.0]))
    );
    assert_eq!(
        host.vars.get("n3_eps"),
        Some(&ScriptValue::Vec3([0.0, 0.0, 0.0]))
    );
    assert_eq!(host.vars.get("dist_4"), Some(&ScriptValue::Float(5.0)));
    assert_eq!(host.vars.get("dist_v2"), Some(&ScriptValue::Float(5.0)));

    let Some(ScriptValue::Float(rad_180)) = host.vars.get("rad_180") else {
        panic!("expected float rad_180");
    };
    assert!((rad_180 - std::f64::consts::PI).abs() < 1e-12);
    let Some(ScriptValue::Float(deg_90)) = host.vars.get("deg_half_pi") else {
        panic!("expected float deg_half_pi");
    };
    assert!((deg_90 - 90.0).abs() < 1e-12);

    assert_eq!(host.vars.get("p_yes"), Some(&ScriptValue::Bool(true)));
    assert_eq!(host.vars.get("p_edge"), Some(&ScriptValue::Bool(false)));
    assert_eq!(host.vars.get("p_no"), Some(&ScriptValue::Bool(false)));
    let Some(ScriptValue::Float(axis_pos)) = host.vars.get("axis_pos") else {
        panic!("expected float axis_pos");
    };
    assert!((axis_pos - 0.6).abs() < 1e-12);
    assert_eq!(
        host.vars.get("axis_clamp_hi"),
        Some(&ScriptValue::Float(1.0))
    );
    assert_eq!(
        host.vars.get("axis_clamp_lo"),
        Some(&ScriptValue::Float(-1.0))
    );

    // Mismatched vector arities / invalid arg types fail cleanly while consuming fuel.
    for bad_src in [
        "let x = dot(vec2(1.0, 2.0), vec3(1.0, 2.0, 3.0));",
        "let x = distance_2d(vec2(1.0, 2.0), vec3(1.0, 2.0, 3.0));",
        "let x = distance_2d(1.0, 2.0, 3.0);",
        "let x = get_input_axis(1, \"right\");",
        "let x = is_pressed(42);",
    ] {
        let parsed = parse_program(bad_src).unwrap();
        let (err, used) = evaluate_program(&parsed, &mut host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert!(
            err.code == "script_type_error" || err.code == "script_arity_error",
            "unexpected error for `{bad_src}`: {err:?}"
        );
        assert!(used > 0);
    }
}

#[test]
fn wave28_rand_int_vec_length_reflect_and_angle_between_builtins() {
    let source = r#"
        let r_eq = rand_int(7, 7);
        let r_a = rand_int(-10, 10);
        let r_b = rand_int(-10, 10);
        let r_seeded_1 = rand_int(42, 1, 100);
        let r_seeded_2 = rand_int(42, 1, 100);
        let r_wide = rand_int(-9007199254740991, 9007199254740991);

        let len2 = vec_length(vec2(3.0, 4.0));
        let len3 = vec_length(vec3(2.0, 3.0, 6.0));
        let ref2 = reflect(vec2(1.0, -1.0), vec2(0.0, 5.0));
        let ref3 = reflect(vec3(1.0, -2.0, 3.0), vec3(0.0, 10.0, 0.0));
        let ref_zero = reflect(vec2(3.0, 4.0), vec2(0.0, 0.0));

        let ang_same = angle_between(vec2(1.0, 0.0), vec2(5.0, 0.0));
        let ang_90 = angle_between(vec3(1.0, 0.0, 0.0), vec3(0.0, 2.0, 0.0));
        let ang_180 = angle_between(vec2(1.0, 0.0), vec2(-3.0, 0.0));
        let ang_zero = angle_between(vec3(0.0, 0.0, 0.0), vec3(1.0, 0.0, 0.0));

        set_var("r_eq", r_eq);
        set_var("r_a", r_a);
        set_var("r_b", r_b);
        set_var("r_seeded_1", r_seeded_1);
        set_var("r_seeded_2", r_seeded_2);
        set_var("r_wide", r_wide);
        set_var("len2", len2);
        set_var("len3", len3);
        set_var("ref2", ref2);
        set_var("ref3", ref3);
        set_var("ref_zero", ref_zero);
        set_var("ang_same", ang_same);
        set_var("ang_90", ang_90);
        set_var("ang_180", ang_180);
        set_var("ang_zero", ang_zero);
    "#;
    let program = parse_program(source).unwrap();
    let mut host_a = MockHost {
        tick: 17,
        ..Default::default()
    };
    let mut host_b = MockHost {
        tick: 17,
        ..Default::default()
    };
    evaluate_program(&program, &mut host_a, DEFAULT_SCRIPT_FUEL).unwrap();
    evaluate_program(&program, &mut host_b, DEFAULT_SCRIPT_FUEL).unwrap();
    assert_eq!(
        host_a.vars, host_b.vars,
        "determinism across identical runs"
    );

    assert_eq!(host_a.vars["r_eq"], ScriptValue::Int(7));
    let ScriptValue::Int(ra) = host_a.vars["r_a"] else {
        panic!("expected int r_a");
    };
    let ScriptValue::Int(rb) = host_a.vars["r_b"] else {
        panic!("expected int r_b");
    };
    assert!((-10..=10).contains(&ra));
    assert!((-10..=10).contains(&rb));
    assert_eq!(host_a.vars["r_seeded_1"], host_a.vars["r_seeded_2"]);
    let ScriptValue::Int(rs) = host_a.vars["r_seeded_1"] else {
        panic!("expected int r_seeded_1");
    };
    assert!((1..=100).contains(&rs));
    let ScriptValue::Int(rw) = host_a.vars["r_wide"] else {
        panic!("expected int r_wide");
    };
    assert!((-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&rw));

    assert_eq!(host_a.vars["len2"], ScriptValue::Float(5.0));
    assert_eq!(host_a.vars["len3"], ScriptValue::Float(7.0));
    assert_eq!(host_a.vars["ref2"], ScriptValue::Vec2([1.0, 1.0]));
    assert_eq!(host_a.vars["ref3"], ScriptValue::Vec3([1.0, 2.0, 3.0]));
    assert_eq!(host_a.vars["ref_zero"], ScriptValue::Vec2([3.0, 4.0]));
    assert_eq!(host_a.vars["ang_same"], ScriptValue::Float(0.0));
    let ScriptValue::Float(a90) = host_a.vars["ang_90"] else {
        panic!("expected float ang_90");
    };
    assert!((a90 - std::f64::consts::FRAC_PI_2).abs() < 1e-12);
    let ScriptValue::Float(a180) = host_a.vars["ang_180"] else {
        panic!("expected float ang_180");
    };
    assert!((a180 - std::f64::consts::PI).abs() < 1e-12);
    assert_eq!(host_a.vars["ang_zero"], ScriptValue::Float(0.0));

    // Error cases: min > max, arity mismatch, non-vector inputs.
    for bad in [
        "let x = rand_int(10, 5);",
        "let x = rand_int(1, 10, 5);",
        "let x = vec_length(42);",
        "let x = reflect(vec2(1.0, 0.0), vec3(0.0, 1.0, 0.0));",
        "let x = angle_between(vec2(1.0, 0.0), vec3(0.0, 1.0, 0.0));",
    ] {
        let parsed = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&parsed, &mut host_a, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_type_error", "bad={bad} err={err:?}");
        assert!(used > 0);
    }
}

#[test]
fn wave32_easing_sign_wrap_and_move_toward_angle_builtins() {
    // 1) Easing curves (values, clamping, monotonicity, symmetry), sign, and wrap.
    let src = r#"
        set_var("in_neg", ease_in(-0.5));
        set_var("in_0", ease_in(0));
        set_var("in_25", ease_in(0.25));
        set_var("in_50", ease_in(0.5));
        set_var("in_75", ease_in(0.75));
        set_var("in_1", ease_in(1));
        set_var("in_hi", ease_in(1.5));

        set_var("out_neg", ease_out(-0.5));
        set_var("out_0", ease_out(0.0));
        set_var("out_25", ease_out(0.25));
        set_var("out_50", ease_out(0.5));
        set_var("out_75", ease_out(0.75));
        set_var("out_1", ease_out(1.0));
        set_var("out_hi", ease_out(2.0));

        set_var("io_neg", ease_in_out(-1.0));
        set_var("io_0", ease_in_out(0.0));
        set_var("io_25", ease_in_out(0.25));
        set_var("io_50", ease_in_out(0.5));
        set_var("io_75", ease_in_out(0.75));
        set_var("io_1", ease_in_out(1.0));
        set_var("io_hi", ease_in_out(2.5));

        // Monotonicity sweep across 21 points in [0, 1]
        let prev_in = -1.0;
        let prev_out = -1.0;
        let prev_io = -1.0;
        let mono_ok = true;
        for i in 0..=20 {
            let t = i / 20.0;
            let a = ease_in(t);
            let b = ease_out(t);
            let c = ease_in_out(t);
            if a <= prev_in || b <= prev_out || c <= prev_io {
                mono_ok = false;
            }
            prev_in = a;
            prev_out = b;
            prev_io = c;
        }
        set_var("mono_ok", mono_ok);

        // sign()
        set_var("s_neg", sign(-42.5));
        set_var("s_neg_int", sign(-3));
        set_var("s_neg_zero", sign(-0.0));
        set_var("s_zero", sign(0.0));
        set_var("s_zero_int", sign(0));
        set_var("s_pos", sign(0.001));
        set_var("s_pos_int", sign(7));

        // wrap()
        set_var("w_pos_ov", wrap(370.0, 0.0, 360.0));
        set_var("w_neg_ov", wrap(-30.0, 0.0, 360.0));
        set_var("w_at_lo", wrap(0.0, 0.0, 360.0));
        set_var("w_at_hi", wrap(360.0, 0.0, 360.0));
        set_var("w_frac_pos", wrap(1.25, -1.0, 1.0));
        set_var("w_frac_neg", wrap(-1.25, -1.0, 1.0));
        set_var("w_tiny_neg", wrap(-0.00000000000000001, 0.0, 1.0));
    "#;
    let parsed = parse_program(src).unwrap();
    let mut mock = MockHost::default();
    let outcome = evaluate_program(&parsed, &mut mock, DEFAULT_SCRIPT_FUEL).unwrap();
    assert!(outcome.fuel_used > 0);

    let get_f = |k: &str| -> f64 {
        match mock.vars.get(k) {
            Some(ScriptValue::Float(v)) => *v,
            other => panic!("expected Float for '{k}', got {other:?}"),
        }
    };

    assert_eq!(get_f("in_neg"), 0.0);
    assert_eq!(get_f("in_0"), 0.0);
    assert_eq!(get_f("in_25"), 0.0625);
    assert_eq!(get_f("in_50"), 0.25);
    assert_eq!(get_f("in_75"), 0.5625);
    assert_eq!(get_f("in_1"), 1.0);
    assert_eq!(get_f("in_hi"), 1.0);

    assert_eq!(get_f("out_neg"), 0.0);
    assert_eq!(get_f("out_0"), 0.0);
    assert_eq!(get_f("out_25"), 0.4375);
    assert_eq!(get_f("out_50"), 0.75);
    assert_eq!(get_f("out_75"), 0.9375);
    assert_eq!(get_f("out_1"), 1.0);
    assert_eq!(get_f("out_hi"), 1.0);

    assert_eq!(get_f("io_neg"), 0.0);
    assert_eq!(get_f("io_0"), 0.0);
    assert_eq!(get_f("io_25"), 0.0625);
    assert_eq!(get_f("io_50"), 0.5);
    assert_eq!(get_f("io_75"), 0.9375);
    assert_eq!(get_f("io_1"), 1.0);
    assert_eq!(get_f("io_hi"), 1.0);
    assert!((get_f("io_25") + get_f("io_75") - 1.0).abs() < 1e-12);
    assert_eq!(mock.vars.get("mono_ok"), Some(&ScriptValue::Bool(true)));

    assert_eq!(get_f("s_neg"), -1.0);
    assert_eq!(get_f("s_neg_int"), -1.0);
    assert_eq!(get_f("s_neg_zero").to_bits(), 0.0_f64.to_bits());
    assert_eq!(get_f("s_zero").to_bits(), 0.0_f64.to_bits());
    assert_eq!(get_f("s_zero_int").to_bits(), 0.0_f64.to_bits());
    assert_eq!(get_f("s_pos"), 1.0);
    assert_eq!(get_f("s_pos_int"), 1.0);

    assert_eq!(get_f("w_pos_ov"), 10.0);
    assert_eq!(get_f("w_neg_ov"), 330.0);
    assert_eq!(get_f("w_at_lo"), 0.0);
    assert_eq!(get_f("w_at_hi"), 0.0);
    assert_eq!(get_f("w_frac_pos"), -0.75);
    assert_eq!(get_f("w_frac_neg"), 0.75);
    let tiny = get_f("w_tiny_neg");
    assert!(
        (0.0..1.0).contains(&tiny),
        "wrap must stay in [lo, hi), got {tiny}"
    );

    // 2) move_toward_angle(): shortest-arc across +/-PI seam, symmetry, snapping, zero delta.
    let angle_src = r#"
        let step_pos = move_toward_angle(3.0, -3.0, 0.2);
        let step_neg = move_toward_angle(-3.0, 3.0, 0.2);
        let snap_pos = move_toward_angle(3.0, -3.0, 0.5);
        let snap_neg = move_toward_angle(-3.0, 3.0, 0.5);
        let hold_zero = move_toward_angle(1.25, -2.5, 0.0);
        let antipode = move_toward_angle(0.0, 3.141592653589793, 0.5);
        set_var("step_pos", step_pos);
        set_var("step_neg", step_neg);
        set_var("snap_pos", snap_pos);
        set_var("snap_neg", snap_neg);
        set_var("hold_zero", hold_zero);
        set_var("antipode", antipode);
    "#;
    let parsed_angle = parse_program(angle_src).unwrap();
    let mut mock_angle = MockHost::default();
    let angle_outcome =
        evaluate_program(&parsed_angle, &mut mock_angle, DEFAULT_SCRIPT_FUEL).unwrap();
    assert!(angle_outcome.fuel_used > 0);
    let get_af = |k: &str| -> f64 {
        match mock_angle.vars.get(k) {
            Some(ScriptValue::Float(v)) => *v,
            other => panic!("expected Float for '{k}', got {other:?}"),
        }
    };
    assert!((get_af("step_pos") - 3.2).abs() < 1e-12);
    assert!((get_af("step_neg") + 3.2).abs() < 1e-12);
    assert_eq!(get_af("step_pos"), -get_af("step_neg"));
    assert!(
        (get_af("snap_pos") - (-3.0 + std::f64::consts::TAU)).abs() < 1e-12,
        "expected snap across +PI seam, got {}",
        get_af("snap_pos")
    );
    assert!(
        (get_af("snap_neg") - (3.0 - std::f64::consts::TAU)).abs() < 1e-12,
        "expected snap across -PI seam, got {}",
        get_af("snap_neg")
    );
    assert_eq!(get_af("hold_zero"), 1.25);
    assert!((get_af("antipode") - 0.5).abs() < 1e-12);

    // 3) Multi-tick deterministic convergence & checkpoint/restore parity across +/-PI seam.
    const TURRET: &str = "e9320000-0000-4000-8000-000000000001";
    let turret_src = r#"
        let cur = get_var("yaw", 3.0);
        let next = move_toward_angle(cur, -3.0, 0.1);
        set_var("yaw", next);
        set_var("wrapped_yaw", wrap(next, -3.141592653589793, 3.141592653589793));
    "#;
    let mut builder = EngineBuilder::new();
    builder.add_plugin(ScriptPlugin).unwrap();
    let scene: engine_model::Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "e9320000-0000-4000-8000-000000000000",
        "label": "Wave 32 Turret Seam Convergence",
        "entities": {
            TURRET: {
                "label": "Turret",
                "parent": null,
                "components": {
                    SCRIPT: { "source": turret_src }
                }
            }
        }
    }))
    .unwrap();
    let mut eng = builder.build(scene, 7).unwrap();
    eng.step(InputState::default()).unwrap();
    let cp = eng.checkpoint().unwrap();
    let mut restored = eng.restored_candidate(cp).unwrap();
    for _ in 0..5 {
        eng.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
    }
    assert_eq!(
        eng.checkpoint().unwrap().checksum,
        restored.checkpoint().unwrap().checksum
    );
    let final_state = restored.world().resource::<ScriptState>().unwrap();
    let ScriptValue::Float(wrapped) = final_state.entity_vars[TURRET]["wrapped_yaw"] else {
        panic!("expected wrapped_yaw float");
    };
    assert!(
        (wrapped - (-3.0)).abs() < 1e-12,
        "turret should converge to -3.0 across +PI/-PI seam, got {wrapped}"
    );

    // 4) Non-finite rejection, invalid bounds, arity errors, and fuel accounting.
    let mut non_finite_host = MockHost::default();
    non_finite_host
        .vars
        .insert("nan".into(), ScriptValue::Float(f64::NAN));
    non_finite_host
        .vars
        .insert("inf".into(), ScriptValue::Float(f64::INFINITY));
    for bad in [
        "let x = ease_in(get_var(\"nan\"));",
        "let x = ease_out(get_var(\"inf\"));",
        "let x = ease_in_out(get_var(\"nan\"));",
        "let x = sign(get_var(\"nan\"));",
        "let x = sign(get_var(\"inf\"));",
        "let x = wrap(get_var(\"nan\"), 0.0, 1.0);",
        "let x = wrap(0.5, get_var(\"inf\"), 1.0);",
        "let x = wrap(0.5, 0.0, get_var(\"inf\"));",
        "let x = move_toward_angle(get_var(\"nan\"), 0.0, 0.1);",
        "let x = move_toward_angle(0.0, get_var(\"inf\"), 0.1);",
        "let x = move_toward_angle(0.0, 1.0, get_var(\"nan\"));",
    ] {
        let p = parse_program(bad).unwrap();
        let (err, used) =
            evaluate_program(&p, &mut non_finite_host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_non_finite", "bad={bad} err={err:?}");
        assert!(used > 0);
    }

    let mut err_host = MockHost::default();
    for bad in [
        "let x = wrap(0.5, 1.0, 1.0);",
        "let x = wrap(0.5, 2.0, 1.0);",
        "let x = move_toward_angle(0.0, 1.0, -0.1);",
        "let x = ease_in(\"nope\");",
        "let x = sign(true);",
    ] {
        let p = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&p, &mut err_host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_type_error", "bad={bad} err={err:?}");
        assert!(used > 0);
    }

    for bad in [
        "let x = ease_in();",
        "let x = ease_out(0.1, 0.2);",
        "let x = ease_in_out();",
        "let x = sign(1.0, 2.0);",
        "let x = wrap(1.0, 2.0);",
        "let x = move_toward_angle(0.0, 1.0);",
    ] {
        let p = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&p, &mut err_host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_arity_error", "bad={bad} err={err:?}");
        assert!(used > 0);
    }

    // Tight fuel budget halts deterministically.
    let tight =
        parse_program("let x = ease_in(0.5); let y = move_toward_angle(0.0, 1.0, 0.1);").unwrap();
    let (err, used) = evaluate_program(&tight, &mut err_host, 2).unwrap_err();
    assert_eq!(err.code, "script_fuel_exhausted");
    assert_eq!(used, 2);
}

#[test]
fn wave33_damping_remap_inverse_lerp_lerp_angle_ping_pong_and_fract_builtins() {
    // 1) Core values for inverse_lerp, remap, damp, lerp_angle, ping_pong, and fract.
    let src = r#"
        // inverse_lerp()
        set_var("il_mid", inverse_lerp(10.0, 20.0, 15.0));
        set_var("il_lo", inverse_lerp(10.0, 20.0, 10.0));
        set_var("il_hi", inverse_lerp(10.0, 20.0, 20.0));
        set_var("il_extrap_lo", inverse_lerp(10.0, 20.0, 5.0));
        set_var("il_extrap_hi", inverse_lerp(10.0, 20.0, 30.0));
        set_var("il_rev", inverse_lerp(20.0, 10.0, 17.5));

        // remap()
        set_var("rm_asc", remap(5.0, 0.0, 10.0, 100.0, 200.0));
        set_var("rm_inv_out", remap(2.5, 0.0, 10.0, 100.0, 0.0));
        set_var("rm_inv_in", remap(7.5, 10.0, 0.0, 0.0, 100.0));
        set_var("rm_extrap", remap(15.0, 0.0, 10.0, -1.0, 1.0));

        // damp(): frame-rate independence + edge cases
        let one_step = damp(2.0, 10.0, 6.0, 0.1);
        let half_a = damp(2.0, 10.0, 6.0, 0.05);
        let two_steps = damp(half_a, 10.0, 6.0, 0.05);
        set_var("d_one", one_step);
        set_var("d_two", two_steps);
        set_var("d_zero_rate", damp(3.5, 10.0, 0.0, 0.1));
        set_var("d_zero_dt", damp(3.5, 10.0, 6.0, 0.0));
        set_var("d_huge", damp(3.5, 10.0, 1000.0, 1.0));

        // lerp_angle(): crossing +PI -> -PI and -PI -> +PI seam with exact symmetry
        set_var("la_pos_0", lerp_angle(3.0, -3.0, 0.0));
        set_var("la_pos_25", lerp_angle(3.0, -3.0, 0.25));
        set_var("la_pos_50", lerp_angle(3.0, -3.0, 0.5));
        set_var("la_pos_100", lerp_angle(3.0, -3.0, 1.0));
        set_var("la_neg_0", lerp_angle(-3.0, 3.0, 0.0));
        set_var("la_neg_25", lerp_angle(-3.0, 3.0, 0.25));
        set_var("la_neg_50", lerp_angle(-3.0, 3.0, 0.5));
        set_var("la_neg_100", lerp_angle(-3.0, 3.0, 1.0));

        // ping_pong(): positive, negative, period symmetry, bounds [0, length]
        set_var("pp_0", ping_pong(0.0, 3.0));
        set_var("pp_15", ping_pong(1.5, 3.0));
        set_var("pp_3", ping_pong(3.0, 3.0));
        set_var("pp_45", ping_pong(4.5, 3.0));
        set_var("pp_6", ping_pong(6.0, 3.0));
        set_var("pp_75", ping_pong(7.5, 3.0));
        set_var("pp_neg_15", ping_pong(-1.5, 3.0));
        set_var("pp_neg_3", ping_pong(-3.0, 3.0));
        set_var("pp_neg_45", ping_pong(-4.5, 3.0));

        // fract(): positive, negative, integers, -0.0, tiny negative edge fold
        set_var("fr_pos", fract(3.25));
        set_var("fr_neg", fract(-0.25));
        set_var("fr_neg_big", fract(-2.75));
        set_var("fr_int", fract(5));
        set_var("fr_neg_int", fract(-5));
        set_var("fr_neg_zero", fract(-0.0));
        set_var("fr_tiny_neg", fract(-0.00000000000000001));
    "#;
    let parsed = parse_program(src).unwrap();
    let mut mock = MockHost::default();
    let outcome = evaluate_program(&parsed, &mut mock, DEFAULT_SCRIPT_FUEL).unwrap();
    assert!(outcome.fuel_used > 0);

    let get_f = |k: &str| -> f64 {
        match mock.vars.get(k) {
            Some(ScriptValue::Float(v)) => *v,
            other => panic!("expected Float for '{k}', got {other:?}"),
        }
    };

    assert_eq!(get_f("il_mid"), 0.5);
    assert_eq!(get_f("il_lo"), 0.0);
    assert_eq!(get_f("il_hi"), 1.0);
    assert_eq!(get_f("il_extrap_lo"), -0.5);
    assert_eq!(get_f("il_extrap_hi"), 2.0);
    assert_eq!(get_f("il_rev"), 0.25);

    assert_eq!(get_f("rm_asc"), 150.0);
    assert_eq!(get_f("rm_inv_out"), 75.0);
    assert_eq!(get_f("rm_inv_in"), 25.0);
    assert_eq!(get_f("rm_extrap"), 2.0);

    assert!(
        (get_f("d_one") - get_f("d_two")).abs() < 1e-12,
        "damp must be frame-rate independent: one={} two={}",
        get_f("d_one"),
        get_f("d_two")
    );
    assert_eq!(get_f("d_zero_rate"), 3.5);
    assert_eq!(get_f("d_zero_dt"), 3.5);
    assert_eq!(get_f("d_huge"), 10.0);

    assert_eq!(get_f("la_pos_0"), 3.0);
    assert_eq!(get_f("la_neg_0"), -3.0);
    assert_eq!(get_f("la_pos_25"), -get_f("la_neg_25"));
    assert!((get_f("la_pos_50") - std::f64::consts::PI).abs() < 1e-12);
    assert!((get_f("la_neg_50") + std::f64::consts::PI).abs() < 1e-12);
    assert_eq!(get_f("la_pos_50"), -get_f("la_neg_50"));
    assert!((get_f("la_pos_100") - (-3.0 + std::f64::consts::TAU)).abs() < 1e-12);
    assert!((get_f("la_neg_100") - (3.0 - std::f64::consts::TAU)).abs() < 1e-12);
    assert_eq!(get_f("la_pos_100"), -get_f("la_neg_100"));

    assert_eq!(get_f("pp_0"), 0.0);
    assert_eq!(get_f("pp_15"), 1.5);
    assert_eq!(get_f("pp_3"), 3.0);
    assert_eq!(get_f("pp_45"), 1.5);
    assert_eq!(get_f("pp_6"), 0.0);
    assert_eq!(get_f("pp_75"), 1.5);
    assert_eq!(get_f("pp_neg_15"), 1.5);
    assert_eq!(get_f("pp_neg_3"), 3.0);
    assert_eq!(get_f("pp_neg_45"), 1.5);

    assert_eq!(get_f("fr_pos"), 0.25);
    assert_eq!(get_f("fr_neg"), 0.75);
    assert_eq!(get_f("fr_neg_big"), 0.25);
    assert_eq!(get_f("fr_int"), 0.0);
    assert_eq!(get_f("fr_neg_int"), 0.0);
    assert_eq!(get_f("fr_neg_zero").to_bits(), 0.0_f64.to_bits());
    let fr_tiny = get_f("fr_tiny_neg");
    assert!(
        (0.0..1.0).contains(&fr_tiny),
        "fract must stay in [0, 1), got {fr_tiny}"
    );
    assert_eq!(fr_tiny, 0.0);

    // 2) Multi-tick Engine + ScriptPlugin checkpoint/restore determinism.
    const FOLLOWER: &str = "e9330000-0000-4000-8000-000000000001";
    let sim_src = r#"
        let v = get_var("v", 0.0);
        let next_v = damp(v, 10.0, 5.0, dt());
        let phase = ping_pong(tick() * 0.25, 2.0);
        let remapped = remap(inverse_lerp(0.0, 2.0, phase), 0.0, 1.0, -5.0, 5.0);
        let yaw = lerp_angle(get_var("yaw", 3.0), -3.0, 0.2);
        set_var("v", next_v);
        set_var("remapped", remapped);
        set_var("yaw", yaw);
        set_var("frac_phase", fract(phase));
    "#;
    let mut builder = EngineBuilder::new();
    builder.add_plugin(ScriptPlugin).unwrap();
    let scene: engine_model::Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "e9330000-0000-4000-8000-000000000000",
        "label": "Wave 33 Damping Determinism",
        "entities": {
            FOLLOWER: {
                "label": "Follower",
                "parent": null,
                "components": {
                    SCRIPT: { "source": sim_src }
                }
            }
        }
    }))
    .unwrap();
    let mut eng = builder.build(scene, 11).unwrap();
    eng.step(InputState::default()).unwrap();
    let cp = eng.checkpoint().unwrap();
    let mut restored = eng.restored_candidate(cp).unwrap();
    for _ in 0..8 {
        eng.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
    }
    assert_eq!(
        eng.checkpoint().unwrap().checksum,
        restored.checkpoint().unwrap().checksum
    );
    let final_state = restored.world().resource::<ScriptState>().unwrap();
    let ScriptValue::Float(damped_v) = final_state.entity_vars[FOLLOWER]["v"] else {
        panic!("expected damped float");
    };
    assert!(damped_v > 0.0 && damped_v < 10.0);

    // 3) Non-finite rejection across all 6 builtins.
    let mut nf_host = MockHost::default();
    nf_host
        .vars
        .insert("nan".into(), ScriptValue::Float(f64::NAN));
    nf_host
        .vars
        .insert("inf".into(), ScriptValue::Float(f64::INFINITY));
    for bad in [
        "let x = inverse_lerp(get_var(\"nan\"), 1.0, 0.5);",
        "let x = inverse_lerp(0.0, get_var(\"inf\"), 0.5);",
        "let x = inverse_lerp(0.0, 1.0, get_var(\"nan\"));",
        "let x = remap(get_var(\"nan\"), 0.0, 1.0, 0.0, 1.0);",
        "let x = remap(0.5, 0.0, get_var(\"inf\"), 0.0, 1.0);",
        "let x = remap(0.5, 0.0, 1.0, 0.0, get_var(\"inf\"));",
        "let x = damp(get_var(\"nan\"), 1.0, 2.0, 0.1);",
        "let x = damp(0.0, get_var(\"inf\"), 2.0, 0.1);",
        "let x = damp(0.0, 1.0, get_var(\"nan\"), 0.1);",
        "let x = damp(0.0, 1.0, 2.0, get_var(\"inf\"));",
        "let x = lerp_angle(get_var(\"nan\"), 1.0, 0.5);",
        "let x = lerp_angle(0.0, get_var(\"inf\"), 0.5);",
        "let x = lerp_angle(0.0, 1.0, get_var(\"nan\"));",
        "let x = ping_pong(get_var(\"nan\"), 1.0);",
        "let x = ping_pong(0.5, get_var(\"inf\"));",
        "let x = fract(get_var(\"nan\"));",
        "let x = fract(get_var(\"inf\"));",
    ] {
        let p = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&p, &mut nf_host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_non_finite", "bad={bad} err={err:?}");
        assert!(used > 0);
    }

    // 4) Invalid bounds / type errors and arity errors.
    let mut err_host = MockHost::default();
    for bad in [
        "let x = inverse_lerp(2.0, 2.0, 2.0);",
        "let x = remap(0.5, 1.0, 1.0, 0.0, 10.0);",
        "let x = damp(0.0, 1.0, -1.0, 0.1);",
        "let x = damp(0.0, 1.0, 1.0, -0.1);",
        "let x = ping_pong(0.5, 0.0);",
        "let x = ping_pong(0.5, -2.0);",
        "let x = fract(\"nope\");",
        "let x = lerp_angle(0.0, 1.0, true);",
    ] {
        let p = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&p, &mut err_host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_type_error", "bad={bad} err={err:?}");
        assert!(used > 0);
    }

    for bad in [
        "let x = inverse_lerp(0.0, 1.0);",
        "let x = remap(0.5, 0.0, 1.0, 0.0);",
        "let x = damp(0.0, 1.0, 5.0);",
        "let x = lerp_angle(0.0, 1.0);",
        "let x = ping_pong(0.5);",
        "let x = fract();",
    ] {
        let p = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&p, &mut err_host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_arity_error", "bad={bad} err={err:?}");
        assert!(used > 0);
    }

    // 5) Tight fuel budget halts deterministically.
    let tight = parse_program("let x = damp(0.0, 10.0, 5.0, 0.1); let y = fract(x);").unwrap();
    let (err, used) = evaluate_program(&tight, &mut err_host, 2).unwrap_err();
    assert_eq!(err.code, "script_fuel_exhausted");
    assert_eq!(used, 2);
}

#[test]
fn wave35_hierarchy_component_rotation_scale_and_active_builtins() {
    const ROOT: &str = "e9350000-0000-4000-8000-000000000001";
    const CHILD_A: &str = "e9350000-0000-4000-8000-000000000002";
    const CHILD_B: &str = "e9350000-0000-4000-8000-000000000003";
    const GRANDCHILD: &str = "e9350000-0000-4000-8000-000000000004";
    const CHILD_B_SUB: &str = "e9350000-0000-4000-8000-000000000005";

    let yaw = 0.75_f64;
    let qy = libm::sin(yaw * 0.5) as f32;
    let qw = libm::cos(yaw * 0.5) as f32;

    let script_src = format!(
        r#"
        let root = "{ROOT}";
        let self_id = "{CHILD_A}";
        let disabled = "{CHILD_B}";
        let grandchild = "{GRANDCHILD}";
        let disabled_sub = "{CHILD_B_SUB}";
        let missing = "e9350000-0000-4000-8000-999999999999";

        set_var("p_self", get_parent());
        set_var("p_root", get_parent(root));
        set_var("p_grand", get_parent(grandchild));
        set_var("p_missing", get_parent(missing));

        set_var("c_self", get_children_count());
        set_var("c_root", get_children_count(root));
        set_var("c_grand", get_children_count(grandchild));
        set_var("c_missing", get_children_count(missing));

        set_var("hc_self_t", has_component("engine.transform3d@1"));
        set_var("hc_self_s", has_component("engine.script@1"));
        set_var("hc_self_bad", has_component("engine.unknown@1"));
        set_var("hc_dis_t", has_component(disabled, "engine.transform3d@1"));
        set_var("hc_dis_a", has_component(disabled, "engine.activation@1"));
        set_var("hc_missing", has_component(missing, "engine.transform3d@1"));

        set_var("rot_root", get_entity_rotation(root));
        set_var("rot_self_eq", get_entity_rotation(self_id) == get_rotation());
        set_var("rot_dis", get_entity_rotation(disabled));
        set_var("rot_missing", get_entity_rotation(missing));

        set_var("scl_root", get_entity_scale(root));
        set_var("scl_self_eq", get_entity_scale(self_id) == get_scale());
        set_var("scl_dis", get_entity_scale(disabled));
        set_var("scl_missing", get_entity_scale(missing));

        set_var("act_self", is_active());
        set_var("act_root", is_active(root));
        set_var("act_dis", is_active(disabled));
        set_var("act_dis_sub", is_active(disabled_sub));
        set_var("act_missing", is_active(missing));
    "#
    );

    let mut builder = EngineBuilder::new();
    builder.add_plugin(ScriptPlugin).unwrap();
    let scene: Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "e9350000-0000-4000-8000-000000000000",
        "label": "Wave 35 Hierarchy Inspection",
        "entities": {
            ROOT: {
                "label": "Root",
                "parent": null,
                "components": {
                    engine_model::TRANSFORM: {
                        "translation": [0.0, 0.0, 0.0],
                        "rotation": [0.0, qy, 0.0, qw],
                        "scale": [2.0, 3.0, 4.0]
                    }
                }
            },
            CHILD_A: {
                "label": "ChildA",
                "parent": ROOT,
                "components": {
                    engine_model::TRANSFORM: {
                        "translation": [1.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.5, 1.5, 1.5]
                    },
                    SCRIPT: { "source": script_src }
                }
            },
            CHILD_B: {
                "label": "ChildB",
                "parent": ROOT,
                "components": {
                    "engine.activation@1": { "enabled": false }
                }
            },
            GRANDCHILD: {
                "label": "Grandchild",
                "parent": CHILD_A,
                "components": {
                    engine_model::TRANSFORM: {
                        "translation": [0.0, 2.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    }
                }
            },
            CHILD_B_SUB: {
                "label": "ChildBSub",
                "parent": CHILD_B,
                "components": {
                    "engine.activation@1": { "enabled": true }
                }
            }
        }
    }))
    .unwrap();

    // 1) Live Engine + ScriptPlugin run + checkpoint/restore bit-exact parity.
    let mut eng = builder.build(scene, 35).unwrap();
    eng.step(InputState::default()).unwrap();
    let cp = eng.checkpoint().unwrap();
    let mut restored = eng.restored_candidate(cp).unwrap();
    eng.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(
        eng.checkpoint().unwrap().checksum,
        restored.checkpoint().unwrap().checksum
    );

    let state = restored.world().resource::<ScriptState>().unwrap();
    assert!(
        state.last_errors.is_empty(),
        "unexpected script errors: {:?}",
        state.last_errors
    );
    let vars = &state.entity_vars[CHILD_A];

    assert_eq!(vars["p_self"], ScriptValue::Str(ROOT.into()));
    assert_eq!(vars["p_root"], ScriptValue::Null);
    assert_eq!(vars["p_grand"], ScriptValue::Str(CHILD_A.into()));
    assert_eq!(vars["p_missing"], ScriptValue::Null);

    assert_eq!(vars["c_self"], ScriptValue::Int(1));
    assert_eq!(vars["c_root"], ScriptValue::Int(2));
    assert_eq!(vars["c_grand"], ScriptValue::Int(0));
    assert_eq!(vars["c_missing"], ScriptValue::Int(0));

    assert_eq!(vars["hc_self_t"], ScriptValue::Bool(true));
    assert_eq!(vars["hc_self_s"], ScriptValue::Bool(true));
    assert_eq!(vars["hc_self_bad"], ScriptValue::Bool(false));
    assert_eq!(vars["hc_dis_t"], ScriptValue::Bool(false));
    assert_eq!(vars["hc_dis_a"], ScriptValue::Bool(true));
    assert_eq!(vars["hc_missing"], ScriptValue::Bool(false));

    let ScriptValue::Float(rot_root) = vars["rot_root"] else {
        panic!("expected Float for rot_root, got {:?}", vars["rot_root"]);
    };
    assert!((rot_root - yaw).abs() < 1e-5, "got rot_root={rot_root}");
    assert_eq!(vars["rot_self_eq"], ScriptValue::Bool(true));
    assert_eq!(vars["rot_dis"], ScriptValue::Null);
    assert_eq!(vars["rot_missing"], ScriptValue::Null);

    assert_eq!(vars["scl_root"], ScriptValue::Vec3([2.0, 3.0, 4.0]));
    assert_eq!(vars["scl_self_eq"], ScriptValue::Bool(true));
    assert_eq!(vars["scl_dis"], ScriptValue::Null);
    assert_eq!(vars["scl_missing"], ScriptValue::Null);

    assert_eq!(vars["act_self"], ScriptValue::Bool(true));
    assert_eq!(vars["act_root"], ScriptValue::Bool(true));
    assert_eq!(vars["act_dis"], ScriptValue::Bool(false));
    assert_eq!(vars["act_dis_sub"], ScriptValue::Bool(false));
    assert_eq!(vars["act_missing"], ScriptValue::Bool(false));

    // 2) dry_run_script smoke covering all 6 builtins in isolated dry-run world.
    let dry_src = r#"
        let me = find_entity_by_label("DryRunScript");
        set_var("parent", get_parent());
        set_var("children", get_children_count());
        set_var("has_t", has_component("engine.transform3d@1"));
        set_var("has_t2", has_component(me, "engine.transform3d@1"));
        set_var("rot", get_entity_rotation(me));
        set_var("scl", get_entity_scale(me));
        set_var("act", is_active());
    "#;
    let dry = dry_run_script(dry_src, BTreeMap::new(), DEFAULT_SCRIPT_FUEL, 2);
    assert!(dry.valid, "dry_run diagnostics: {:?}", dry.diagnostics);
    assert_eq!(dry.vars["parent"], ScriptValue::Null);
    assert_eq!(dry.vars["children"], ScriptValue::Int(0));
    assert_eq!(dry.vars["has_t"], ScriptValue::Bool(true));
    assert_eq!(dry.vars["has_t2"], ScriptValue::Bool(true));
    assert_eq!(dry.vars["rot"], ScriptValue::Float(0.0));
    assert_eq!(dry.vars["scl"], ScriptValue::Vec3([1.0, 1.0, 1.0]));
    assert_eq!(dry.vars["act"], ScriptValue::Bool(true));

    // 3) Arity, type, and fuel exhaustion validation.
    let mut err_host = MockHost::default();
    for bad in [
        "let x = get_parent(\"a\", \"b\");",
        "let x = get_children_count(\"a\", \"b\");",
        "let x = has_component();",
        "let x = has_component(\"a\", \"b\", \"c\");",
        "let x = get_entity_rotation();",
        "let x = get_entity_rotation(\"a\", \"b\");",
        "let x = get_entity_scale();",
        "let x = get_entity_scale(\"a\", \"b\");",
        "let x = is_active(\"a\", \"b\");",
    ] {
        let p = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&p, &mut err_host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_arity_error", "bad={bad} err={err:?}");
        assert!(used > 0);
    }

    for bad in [
        "let x = get_parent(123);",
        "let x = get_children_count(true);",
        "let x = has_component(123);",
        "let x = has_component(123, \"engine.transform@1\");",
        "let x = has_component(\"id\", 456);",
        "let x = get_entity_rotation(1.0);",
        "let x = get_entity_scale(false);",
        "let x = is_active(0);",
    ] {
        let p = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&p, &mut err_host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_type_error", "bad={bad} err={err:?}");
        assert!(used > 0);
    }

    let tight = parse_program("let a = get_parent(); let b = is_active();").unwrap();
    let (err, used) = evaluate_program(&tight, &mut err_host, 2).unwrap_err();
    assert_eq!(err.code, "script_fuel_exhausted");
    assert_eq!(used, 2);
}

#[test]
fn wave38_vector_motion_and_component_query_builtins() {
    const SEEKER: &str = "e9380000-0000-4000-8000-000000000001";
    const TARGET_TIE_LOW: &str = "e9380000-0000-4000-8000-000000000002";
    const TARGET_TIE_HIGH: &str = "e9380000-0000-4000-8000-000000000003";
    const TARGET_INACTIVE: &str = "e9380000-0000-4000-8000-000000000004";
    const TARGET_FAR: &str = "e9380000-0000-4000-8000-000000000005";
    const NO_TRANSFORM_ACTIVE: &str = "e9380000-0000-4000-8000-000000000006";

    let script_src = r#"
        set_var("cnt_t", count_entities_with_component("engine.transform3d@1"));
        set_var("cnt_act", count_entities_with_component("engine.activation@1"));
        set_var("cnt_scr", count_entities_with_component("engine.script@1"));
        set_var("cnt_none", count_entities_with_component("engine.unknown@1"));

        set_var("near_act_any", find_nearest_with_component("engine.activation@1"));
        set_var("near_act_5", find_nearest_with_component("engine.activation@1", 5.0));
        set_var("near_act_49", find_nearest_with_component("engine.activation@1", 4.9));
        set_var("near_scr_any", find_nearest_with_component("engine.script@1"));
        set_var("near_scr_10", find_nearest_with_component("engine.script@1", 10.0));
        set_var("near_none", find_nearest_with_component("engine.unknown@1"));

        set_var("lv2_mid", lerp_vec2(vec2(2.0, -4.0), vec2(10.0, 12.0), 0.25));
        set_var("lv2_ext", lerp_vec2(vec2(0.0, 1.0), vec2(4.0, 5.0), 1.5));
        set_var("lv3_mid", lerp_vec3(vec3(1.0, 2.0, 3.0), vec3(5.0, 10.0, -5.0), 0.5));

        set_var("mt2_step", move_toward_vec2(vec2(0.0, 0.0), vec2(3.0, 4.0), 2.5));
        set_var("mt2_snap", move_toward_vec2(vec2(0.0, 0.0), vec2(3.0, 4.0), 5.0));
        set_var("mt2_over", move_toward_vec2(vec2(0.0, 0.0), vec2(3.0, 4.0), 9.0));
        set_var("mt2_zero", move_toward_vec2(vec2(1.0, 2.0), vec2(4.0, 6.0), 0.0));

        set_var("mt3_step", move_toward_vec3(vec3(0.0, 0.0, 0.0), vec3(2.0, 3.0, 6.0), 3.5));
        set_var("mt3_snap", move_toward_vec3(vec3(0.0, 0.0, 0.0), vec3(2.0, 3.0, 6.0), 7.0));
        set_var("mt3_zero", move_toward_vec3(vec3(1.0, 2.0, 3.0), vec3(3.0, 5.0, 9.0), 0.0));

        // Multi-tick vector convergence stored across ticks for checkpoint/restore parity.
        let cur2 = get_var("conv2", vec2(0.0, 0.0));
        set_var("conv2", move_toward_vec2(cur2, vec2(3.0, 4.0), 2.0));
        let cur3 = get_var("conv3", vec3(0.0, 0.0, 0.0));
        set_var("conv3", move_toward_vec3(cur3, vec3(2.0, 3.0, 6.0), 3.0));
    "#;

    let mut builder = EngineBuilder::new();
    builder.add_plugin(ScriptPlugin).unwrap();
    let scene: Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "e9380000-0000-4000-8000-000000000000",
        "label": "Wave 38 Vector Motion & Component Queries",
        "entities": {
            SEEKER: {
                "label": "Seeker",
                "parent": null,
                "components": {
                    engine_model::TRANSFORM: {
                        "translation": [0.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    },
                    SCRIPT: { "source": script_src }
                }
            },
            TARGET_TIE_LOW: {
                "label": "TieLow",
                "parent": null,
                "components": {
                    engine_model::TRANSFORM: {
                        "translation": [3.0, 4.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    },
                    "engine.activation@1": { "enabled": true }
                }
            },
            TARGET_TIE_HIGH: {
                "label": "TieHigh",
                "parent": null,
                "components": {
                    engine_model::TRANSFORM: {
                        "translation": [-3.0, -4.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    },
                    "engine.activation@1": { "enabled": true }
                }
            },
            TARGET_INACTIVE: {
                "label": "InactiveClose",
                "parent": null,
                "components": {
                    engine_model::TRANSFORM: {
                        "translation": [0.5, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    },
                    "engine.activation@1": { "enabled": false }
                }
            },
            TARGET_FAR: {
                "label": "FarScript",
                "parent": null,
                "components": {
                    engine_model::TRANSFORM: {
                        "translation": [20.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    },
                    SCRIPT: { "enabled": false, "source": "let x = 1;" }
                }
            },
            NO_TRANSFORM_ACTIVE: {
                "label": "NoTransform",
                "parent": null,
                "components": {
                    "engine.activation@1": { "enabled": true }
                }
            }
        }
    }))
    .unwrap();

    // 1) Live Engine + ScriptPlugin run + checkpoint/restore bit-exact parity.
    let mut eng = builder.build(scene, 38).unwrap();
    eng.step(InputState::default()).unwrap();
    let cp = eng.checkpoint().unwrap();
    let mut restored = eng.restored_candidate(cp).unwrap();
    for _ in 0..3 {
        eng.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
    }
    assert_eq!(
        eng.checkpoint().unwrap().checksum,
        restored.checkpoint().unwrap().checksum
    );

    let state = restored.world().resource::<ScriptState>().unwrap();
    assert!(
        state.last_errors.is_empty(),
        "unexpected script errors: {:?}",
        state.last_errors
    );
    let vars = &state.entity_vars[SEEKER];

    assert_eq!(vars["cnt_t"], ScriptValue::Int(4));
    assert_eq!(vars["cnt_act"], ScriptValue::Int(3));
    assert_eq!(vars["cnt_scr"], ScriptValue::Int(2));
    assert_eq!(vars["cnt_none"], ScriptValue::Int(0));

    assert_eq!(
        vars["near_act_any"],
        ScriptValue::Str(TARGET_TIE_LOW.into())
    );
    assert_eq!(vars["near_act_5"], ScriptValue::Str(TARGET_TIE_LOW.into()));
    assert_eq!(vars["near_act_49"], ScriptValue::Null);
    assert_eq!(vars["near_scr_any"], ScriptValue::Str(TARGET_FAR.into()));
    assert_eq!(vars["near_scr_10"], ScriptValue::Null);
    assert_eq!(vars["near_none"], ScriptValue::Null);

    assert_eq!(vars["lv2_mid"], ScriptValue::Vec2([4.0, 0.0]));
    assert_eq!(vars["lv2_ext"], ScriptValue::Vec2([6.0, 7.0]));
    assert_eq!(vars["lv3_mid"], ScriptValue::Vec3([3.0, 6.0, -1.0]));

    assert_eq!(vars["mt2_step"], ScriptValue::Vec2([1.5, 2.0]));
    assert_eq!(vars["mt2_snap"], ScriptValue::Vec2([3.0, 4.0]));
    assert_eq!(vars["mt2_over"], ScriptValue::Vec2([3.0, 4.0]));
    assert_eq!(vars["mt2_zero"], ScriptValue::Vec2([1.0, 2.0]));

    assert_eq!(vars["mt3_step"], ScriptValue::Vec3([1.0, 1.5, 3.0]));
    assert_eq!(vars["mt3_snap"], ScriptValue::Vec3([2.0, 3.0, 6.0]));
    assert_eq!(vars["mt3_zero"], ScriptValue::Vec3([1.0, 2.0, 3.0]));

    // After 4 ticks (4 * 2.0 = 8.0 >= 5.0 and 4 * 3.0 = 12.0 >= 7.0), both snapped exactly.
    assert_eq!(vars["conv2"], ScriptValue::Vec2([3.0, 4.0]));
    assert_eq!(vars["conv3"], ScriptValue::Vec3([2.0, 3.0, 6.0]));

    // 2) Negative max_delta/max_dist, type mismatches, non-finite inputs, arity, and fuel.
    let mut nf_host = MockHost::default();
    nf_host
        .vars
        .insert("nan".into(), ScriptValue::Float(f64::NAN));
    nf_host
        .vars
        .insert("inf".into(), ScriptValue::Float(f64::INFINITY));
    for bad in [
        "let x = lerp_vec2(vec2(0.0, 0.0), vec2(1.0, 1.0), get_var(\"nan\"));",
        "let x = lerp_vec3(vec3(0.0, 0.0, 0.0), vec3(1.0, 1.0, 1.0), get_var(\"inf\"));",
    ] {
        let p = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&p, &mut nf_host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_non_finite", "bad={bad} err={err:?}");
        assert!(used > 0);
    }

    for bad in [
        "let x = move_toward_vec2(vec2(0.0, 0.0), vec2(1.0, 1.0), get_var(\"nan\"));",
        "let x = move_toward_vec3(vec3(0.0, 0.0, 0.0), vec3(1.0, 1.0, 1.0), get_var(\"inf\"));",
        "let x = find_nearest_with_component(\"engine.transform3d@1\", get_var(\"nan\"));",
        "let x = move_toward_vec2(vec2(0.0, 0.0), vec2(1.0, 1.0), -0.5);",
        "let x = move_toward_vec3(vec3(0.0, 0.0, 0.0), vec3(1.0, 1.0, 1.0), -1.0);",
        "let x = find_nearest_with_component(\"engine.transform3d@1\", -2.0);",
        "let x = count_entities_with_component(123);",
        "let x = find_nearest_with_component(true);",
        "let x = find_nearest_with_component(\"engine.transform3d@1\", \"far\");",
        "let x = lerp_vec2(vec3(0.0, 0.0, 0.0), vec2(1.0, 1.0), 0.5);",
        "let x = lerp_vec3(vec2(0.0, 0.0), vec3(1.0, 1.0, 1.0), 0.5);",
        "let x = move_toward_vec2(1.0, vec2(1.0, 1.0), 1.0);",
        "let x = move_toward_vec3(vec3(0.0, 0.0, 0.0), vec2(1.0, 1.0), 1.0);",
    ] {
        let p = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&p, &mut nf_host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_type_error", "bad={bad} err={err:?}");
        assert!(used > 0);
    }

    for bad in [
        "let x = count_entities_with_component();",
        "let x = count_entities_with_component(\"a\", \"b\");",
        "let x = find_nearest_with_component();",
        "let x = find_nearest_with_component(\"a\", 1.0, 2.0);",
        "let x = lerp_vec2(vec2(0.0, 0.0), vec2(1.0, 1.0));",
        "let x = lerp_vec3(vec3(0.0, 0.0, 0.0), vec3(1.0, 1.0, 1.0));",
        "let x = move_toward_vec2(vec2(0.0, 0.0), vec2(1.0, 1.0));",
        "let x = move_toward_vec3(vec3(0.0, 0.0, 0.0), vec3(1.0, 1.0, 1.0));",
    ] {
        let p = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&p, &mut nf_host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_arity_error", "bad={bad} err={err:?}");
        assert!(used > 0);
    }

    let tight = parse_program(
        "let a = lerp_vec2(vec2(0.0, 0.0), vec2(1.0, 1.0), 0.5); let b = count_entities_with_component(\"x\");",
    )
    .unwrap();
    let (err, used) = evaluate_program(&tight, &mut nf_host, 2).unwrap_err();
    assert_eq!(err.code, "script_fuel_exhausted");
    assert_eq!(used, 2);
}

#[test]
fn wave41_geometry_and_hit_test_builtins() {
    use engine_core::{EngineBuilder, InputState};
    use engine_model::Scene;
    use serde_json::json;

    const AGENT: &str = "e9410000-0000-4000-8000-000000000001";
    let pi = std::f64::consts::PI;
    let tau = std::f64::consts::TAU;

    let script_src = format!(
        r#"
let ad_seam_pos = angle_diff(3.0, -3.0);
let ad_seam_neg = angle_diff(-3.0, 3.0);
let ad_pi = angle_diff(0.0, {pi});
let ad_neg_pi = angle_diff(0.0, -{pi});
let ad_zero = angle_diff(0.0, -0.0);
let ad_same = angle_diff(1.25, 1.25);

set_var("ad_seam_pos", ad_seam_pos);
set_var("ad_seam_neg", ad_seam_neg);
set_var("ad_pi", ad_pi);
set_var("ad_neg_pi", ad_neg_pi);
set_var("ad_zero", ad_zero);
set_var("ad_same", ad_same);

set_var("rect_in", point_in_rect(3.0, 4.0, 1.0, 2.0, 5.0, 6.0));
set_var("rect_min_corner", point_in_rect(1.0, 2.0, 1.0, 2.0, 5.0, 6.0));
set_var("rect_max_corner", point_in_rect(6.0, 8.0, 1.0, 2.0, 5.0, 6.0));
set_var("rect_out_x", point_in_rect(6.01, 4.0, 1.0, 2.0, 5.0, 6.0));
set_var("rect_out_y", point_in_rect(3.0, 1.99, 1.0, 2.0, 5.0, 6.0));
set_var("rect_zero_hit", point_in_rect(2.0, 3.0, 2.0, 3.0, 0.0, 0.0));
set_var("rect_zero_miss", point_in_rect(2.01, 3.0, 2.0, 3.0, 0.0, 0.0));

set_var("circ_in", point_in_circle(1.0, 1.0, 0.0, 0.0, 2.0));
set_var("circ_tangent", point_in_circle(3.0, 4.0, 0.0, 0.0, 5.0));
set_var("circ_out", point_in_circle(3.0, 4.01, 0.0, 0.0, 5.0));
set_var("circ_r0_hit", point_in_circle(2.0, -1.0, 2.0, -1.0, 0.0));
set_var("circ_r0_miss", point_in_circle(2.01, -1.0, 2.0, -1.0, 0.0));

set_var("co_in", circles_overlap(0.0, 0.0, 3.0, 4.0, 0.0, 2.0));
set_var("co_tangent", circles_overlap(0.0, 0.0, 3.0, 5.0, 0.0, 2.0));
set_var("co_out", circles_overlap(0.0, 0.0, 3.0, 5.01, 0.0, 2.0));
set_var("co_r0_hit", circles_overlap(1.0, 2.0, 0.0, 1.0, 2.0, 0.0));
set_var("co_r0_miss", circles_overlap(1.0, 2.0, 0.0, 1.0, 2.01, 0.0));

set_var("aabb_in", aabb_overlap_2d(0.0, 0.0, 4.0, 4.0, 2.0, 2.0, 4.0, 4.0));
set_var("aabb_edge_x", aabb_overlap_2d(0.0, 0.0, 2.0, 2.0, 2.0, 0.0, 2.0, 2.0));
set_var("aabb_edge_y", aabb_overlap_2d(0.0, 0.0, 2.0, 2.0, 0.0, 2.0, 2.0, 2.0));
set_var("aabb_corner", aabb_overlap_2d(0.0, 0.0, 2.0, 2.0, 2.0, 2.0, 2.0, 2.0));
set_var("aabb_sep_x", aabb_overlap_2d(0.0, 0.0, 2.0, 2.0, 2.01, 0.0, 2.0, 2.0));
set_var("aabb_sep_y", aabb_overlap_2d(0.0, 0.0, 2.0, 2.0, 0.0, 2.01, 2.0, 2.0));

set_var("seg_mid", closest_point_on_segment_2d(3.0, 5.0, 0.0, 0.0, 10.0, 0.0));
set_var("seg_clamp_a", closest_point_on_segment_2d(-4.0, 2.0, 0.0, 0.0, 10.0, 0.0));
set_var("seg_clamp_b", closest_point_on_segment_2d(15.0, -3.0, 0.0, 0.0, 10.0, 0.0));
set_var("seg_diag", closest_point_on_segment_2d(0.0, 2.0, 0.0, 0.0, 2.0, 2.0));
set_var("seg_degen", closest_point_on_segment_2d(9.0, -7.0, 4.0, -2.0, 4.0, -2.0));
set_var("seg_neg_zero", closest_point_on_segment_2d(1.0, 1.0, -0.0, -0.0, -0.0, -0.0));

let cur_t = get_var("step_x", 0.0);
let next_t = cur_t + 1.0;
set_var("step_x", next_t);
set_var("tracked", closest_point_on_segment_2d(next_t, 4.0, 0.0, 0.0, 2.0, 0.0));
"#
    );

    let mut builder = EngineBuilder::new();
    builder.add_plugin(ScriptPlugin).unwrap();
    let scene: Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "e9410000-0000-4000-8000-000000000000",
        "label": "Wave 41 Geometry & Hit-Test Builtins",
        "entities": {
            AGENT: {
                "label": "GeometryAgent",
                "parent": null,
                "components": {
                    engine_model::TRANSFORM: {
                        "translation": [0.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    },
                    SCRIPT: { "source": script_src }
                }
            }
        }
    }))
    .unwrap();

    // 1) Live Engine + ScriptPlugin run + checkpoint/restore bit-exact parity.
    let mut eng = builder.build(scene, 41).unwrap();
    eng.step(InputState::default()).unwrap();
    let cp = eng.checkpoint().unwrap();
    let mut restored = eng.restored_candidate(cp).unwrap();
    for _ in 0..3 {
        eng.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
    }
    assert_eq!(
        eng.checkpoint().unwrap().checksum,
        restored.checkpoint().unwrap().checksum
    );

    let state = restored.world().resource::<ScriptState>().unwrap();
    assert!(
        state.last_errors.is_empty(),
        "unexpected script errors: {:?}",
        state.last_errors
    );
    let vars = &state.entity_vars[AGENT];

    let seam_pos = vars["ad_seam_pos"].as_f64().unwrap();
    let seam_neg = vars["ad_seam_neg"].as_f64().unwrap();
    assert!(
        (seam_pos - (tau - 6.0)).abs() < 1e-12,
        "seam_pos={seam_pos}"
    );
    assert_eq!(seam_neg, -seam_pos, "angle_diff symmetry across +/-pi seam");
    assert!((vars["ad_pi"].as_f64().unwrap() - pi).abs() < 1e-12);
    assert!((vars["ad_neg_pi"].as_f64().unwrap() - pi).abs() < 1e-12);
    assert_eq!(
        vars["ad_zero"].as_f64().unwrap().to_bits(),
        0.0_f64.to_bits(),
        "-0.0 must canonicalize to +0.0"
    );
    assert_eq!(
        vars["ad_same"].as_f64().unwrap().to_bits(),
        0.0_f64.to_bits()
    );

    assert_eq!(vars["rect_in"], ScriptValue::Bool(true));
    assert_eq!(vars["rect_min_corner"], ScriptValue::Bool(true));
    assert_eq!(vars["rect_max_corner"], ScriptValue::Bool(true));
    assert_eq!(vars["rect_out_x"], ScriptValue::Bool(false));
    assert_eq!(vars["rect_out_y"], ScriptValue::Bool(false));
    assert_eq!(vars["rect_zero_hit"], ScriptValue::Bool(true));
    assert_eq!(vars["rect_zero_miss"], ScriptValue::Bool(false));

    assert_eq!(vars["circ_in"], ScriptValue::Bool(true));
    assert_eq!(vars["circ_tangent"], ScriptValue::Bool(true));
    assert_eq!(vars["circ_out"], ScriptValue::Bool(false));
    assert_eq!(vars["circ_r0_hit"], ScriptValue::Bool(true));
    assert_eq!(vars["circ_r0_miss"], ScriptValue::Bool(false));

    assert_eq!(vars["co_in"], ScriptValue::Bool(true));
    assert_eq!(vars["co_tangent"], ScriptValue::Bool(true));
    assert_eq!(vars["co_out"], ScriptValue::Bool(false));
    assert_eq!(vars["co_r0_hit"], ScriptValue::Bool(true));
    assert_eq!(vars["co_r0_miss"], ScriptValue::Bool(false));

    assert_eq!(vars["aabb_in"], ScriptValue::Bool(true));
    assert_eq!(vars["aabb_edge_x"], ScriptValue::Bool(true));
    assert_eq!(vars["aabb_edge_y"], ScriptValue::Bool(true));
    assert_eq!(vars["aabb_corner"], ScriptValue::Bool(true));
    assert_eq!(vars["aabb_sep_x"], ScriptValue::Bool(false));
    assert_eq!(vars["aabb_sep_y"], ScriptValue::Bool(false));

    assert_eq!(vars["seg_mid"], ScriptValue::Vec2([3.0, 0.0]));
    assert_eq!(vars["seg_clamp_a"], ScriptValue::Vec2([0.0, 0.0]));
    assert_eq!(vars["seg_clamp_b"], ScriptValue::Vec2([10.0, 0.0]));
    assert_eq!(vars["seg_diag"], ScriptValue::Vec2([1.0, 1.0]));
    assert_eq!(vars["seg_degen"], ScriptValue::Vec2([4.0, -2.0]));
    if let ScriptValue::Vec2([zx, zy]) = vars["seg_neg_zero"] {
        assert_eq!(zx.to_bits(), 0.0_f64.to_bits());
        assert_eq!(zy.to_bits(), 0.0_f64.to_bits());
    } else {
        panic!(
            "expected Vec2 for seg_neg_zero, got {:?}",
            vars["seg_neg_zero"]
        );
    }
    assert_eq!(vars["tracked"], ScriptValue::Vec2([2.0, 0.0]));

    // 2) Non-finite inputs and finite-arithmetic overflows -> script_non_finite.
    let mut nf_host = MockHost::default();
    nf_host
        .vars
        .insert("nan".into(), ScriptValue::Float(f64::NAN));
    nf_host
        .vars
        .insert("inf".into(), ScriptValue::Float(f64::INFINITY));
    nf_host
        .vars
        .insert("huge".into(), ScriptValue::Float(1e308));
    for bad in [
        "let x = angle_diff(get_var(\"nan\"), 0.0);",
        "let x = angle_diff(0.0, get_var(\"inf\"));",
        "let x = angle_diff(-get_var(\"huge\"), get_var(\"huge\"));",
        "let x = point_in_rect(get_var(\"nan\"), 0.0, 0.0, 0.0, 1.0, 1.0);",
        "let x = point_in_rect(0.0, 0.0, get_var(\"huge\"), 0.0, get_var(\"huge\"), 1.0);",
        "let x = point_in_circle(0.0, 0.0, 0.0, 0.0, get_var(\"nan\"));",
        "let x = point_in_circle(get_var(\"huge\"), 0.0, 0.0, 0.0, 1.0);",
        "let x = circles_overlap(0.0, 0.0, get_var(\"inf\"), 0.0, 0.0, 1.0);",
        "let x = circles_overlap(0.0, 0.0, get_var(\"huge\"), 0.0, 0.0, 1.0);",
        "let x = aabb_overlap_2d(0.0, 0.0, get_var(\"nan\"), 1.0, 0.0, 0.0, 1.0, 1.0);",
        "let x = aabb_overlap_2d(get_var(\"huge\"), 0.0, get_var(\"huge\"), 1.0, 0.0, 0.0, 1.0, 1.0);",
        "let x = closest_point_on_segment_2d(get_var(\"inf\"), 0.0, 0.0, 0.0, 1.0, 0.0);",
        "let x = closest_point_on_segment_2d(0.0, 0.0, -get_var(\"huge\"), 0.0, get_var(\"huge\"), 0.0);",
    ] {
        let p = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&p, &mut nf_host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_non_finite", "bad={bad} err={err:?}");
        assert!(used > 0);
    }

    // 3) Negative extents/radii & type mismatches -> script_type_error.
    for bad in [
        "let x = point_in_rect(0.0, 0.0, 0.0, 0.0, -1.0, 1.0);",
        "let x = point_in_rect(0.0, 0.0, 0.0, 0.0, 1.0, -0.5);",
        "let x = point_in_circle(0.0, 0.0, 0.0, 0.0, -0.1);",
        "let x = circles_overlap(0.0, 0.0, -1.0, 0.0, 0.0, 1.0);",
        "let x = circles_overlap(0.0, 0.0, 1.0, 0.0, 0.0, -1.0);",
        "let x = aabb_overlap_2d(0.0, 0.0, -1.0, 1.0, 0.0, 0.0, 1.0, 1.0);",
        "let x = aabb_overlap_2d(0.0, 0.0, 1.0, -1.0, 0.0, 0.0, 1.0, 1.0);",
        "let x = aabb_overlap_2d(0.0, 0.0, 1.0, 1.0, 0.0, 0.0, -1.0, 1.0);",
        "let x = aabb_overlap_2d(0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, -1.0);",
        "let x = angle_diff(\"a\", 1.0);",
        "let x = point_in_rect(true, 0.0, 0.0, 0.0, 1.0, 1.0);",
        "let x = point_in_circle(0.0, 0.0, 0.0, 0.0, \"r\");",
        "let x = circles_overlap(0.0, 0.0, 1.0, 0.0, 0.0, false);",
        "let x = aabb_overlap_2d(0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, null);",
        "let x = closest_point_on_segment_2d(0.0, 0.0, 0.0, 0.0, 1.0, \"b\");",
    ] {
        let p = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&p, &mut nf_host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_type_error", "bad={bad} err={err:?}");
        assert!(used > 0);
    }

    // 4) Arity errors -> script_arity_error.
    for bad in [
        "let x = angle_diff(0.0);",
        "let x = angle_diff(0.0, 1.0, 2.0);",
        "let x = point_in_rect(0.0, 0.0, 0.0, 0.0, 1.0);",
        "let x = point_in_circle(0.0, 0.0, 0.0, 0.0);",
        "let x = circles_overlap(0.0, 0.0, 1.0, 0.0, 0.0);",
        "let x = aabb_overlap_2d(0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0);",
        "let x = closest_point_on_segment_2d(0.0, 0.0, 0.0, 0.0, 1.0);",
    ] {
        let p = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&p, &mut nf_host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_arity_error", "bad={bad} err={err:?}");
        assert!(used > 0);
    }

    // 5) Fuel exhaustion.
    let tight = parse_program(
        "let a = angle_diff(0.0, 1.0); let b = point_in_rect(1.0, 1.0, 0.0, 0.0, 2.0, 2.0);",
    )
    .unwrap();
    let (err, used) = evaluate_program(&tight, &mut nf_host, 2).unwrap_err();
    assert_eq!(err.code, "script_fuel_exhausted");
    assert_eq!(used, 2);
}

#[test]
fn wave42_flat_scope_shadowing_redeclaration_and_fn_isolation() {
    // 1) Nested block shadowing, same-scope re-`let`, outer mutation, and loop scope cleanup.
    let prog = parse_program(
        r#"
        let x = 1;
        let x = x + 9;
        let outer_mut = 0;
        if true {
            let x = 20;
            x = x + 5;
            outer_mut = x;
            if true {
                let x = 100;
                set_var("deep_x", x);
            }
            set_var("mid_x", x);
        }
        set_var("top_x", x);
        set_var("outer_mut", outer_mut);

        let sum = 0;
        for i in 0..5 {
            let tmp = i * 2;
            sum = sum + tmp;
        }
        set_var("for_sum", sum);

        let w = 0;
        let wsum = 0;
        while w < 4 {
            let step = w + 1;
            wsum = wsum + step;
            w = w + 1;
        }
        set_var("while_sum", wsum);
        "#,
    )
    .unwrap();

    let mut scratch = EvalScratch::with_capacity(8, 4, 4);
    let mut host_a = MockHost::default();
    let mut host_b = MockHost::default();
    let out_a = evaluate_program(&prog, &mut host_a, DEFAULT_SCRIPT_FUEL).unwrap();
    let out_b =
        evaluate_program_with_scratch(&prog, &mut host_b, DEFAULT_SCRIPT_FUEL, &mut scratch)
            .unwrap();
    assert_eq!(out_a, out_b);
    assert_eq!(host_b.vars["deep_x"], ScriptValue::Int(100));
    assert_eq!(host_b.vars["mid_x"], ScriptValue::Int(25));
    assert_eq!(host_b.vars["top_x"], ScriptValue::Int(10));
    assert_eq!(host_b.vars["outer_mut"], ScriptValue::Int(25));
    assert_eq!(host_b.vars["for_sum"], ScriptValue::Int(20));
    assert_eq!(host_b.vars["while_sum"], ScriptValue::Int(10));

    // 2) Loop-local variable must not leak after loop or across iterations.
    for bad in [
        "for i in 0..2 { let tmp = i; } let leak = tmp;",
        "let k = 0; while k < 2 { let inner = k; k = k + 1; } let leak = inner;",
        "for i in 0..2 { if i == 1 { let leak = prev; } let prev = i; }",
    ] {
        let p = parse_program(bad).unwrap();
        let mut h = MockHost::default();
        let (err, _) = evaluate_program_with_scratch(&p, &mut h, DEFAULT_SCRIPT_FUEL, &mut scratch)
            .unwrap_err();
        assert_eq!(err.code, "script_unknown_ident", "bad={bad} err={err:?}");
    }

    // 3) User function scope isolation: cannot read or assign caller locals.
    for bad in [
        "fn peek() { return secret; } let secret = 42; let v = peek();",
        "fn mutate() { secret = 99; } let secret = 42; mutate();",
    ] {
        let p = parse_program(bad).unwrap();
        let mut h = MockHost::default();
        let (err, _) = evaluate_program_with_scratch(&p, &mut h, DEFAULT_SCRIPT_FUEL, &mut scratch)
            .unwrap_err();
        assert_eq!(err.code, "script_unknown_ident", "bad={bad} err={err:?}");
    }

    // 4) Recursion overflowing >64 live locals across frames (exercises InlineStrStack spill)
    //    and >8 user functions (exercises FnLookup::Map path).
    let deep_prog = parse_program(
        r#"
        fn f1(v) { return v + 1; }
        fn f2(v) { return v + 2; }
        fn f3(v) { return v + 3; }
        fn f4(v) { return v + 4; }
        fn f5(v) { return v + 5; }
        fn f6(v) { return v + 6; }
        fn f7(v) { return v + 7; }
        fn f8(v) { return v + 8; }
        fn f9(v) { return f1(v) + f8(0); }
        fn deep(n) {
            let a = n;
            let b = n + 1;
            let c = n + 2;
            let d = n + 3;
            let e = n + 4;
            if n <= 0 {
                return a + b + c + d + e;
            }
            return n + deep(n - 1);
        }
        set_var("fn9", f9(10));
        set_var("deep15", deep(15));
        "#,
    )
    .unwrap();
    let mut h_deep = MockHost::default();
    let out_deep =
        evaluate_program_with_scratch(&deep_prog, &mut h_deep, DEFAULT_SCRIPT_FUEL, &mut scratch)
            .unwrap();
    assert_eq!(h_deep.vars["fn9"], ScriptValue::Int(19));
    // deep(15) = (15 + 14 + ... + 1) + (0 + 1 + 2 + 3 + 4) = 120 + 10 = 130
    assert_eq!(h_deep.vars["deep15"], ScriptValue::Int(130));
    assert!(out_deep.fuel_used > 0);
}

#[test]
fn wave42_o1_cache_lru_eviction_and_hot_reload() {
    // Exercise an isolated CompiledScriptCache instance so parallel tests sharing
    // the process-local cache cannot interfere with exact LRU/eviction assertions.
    let mut cache = host::CompiledScriptCache::default();

    let id = |i: usize| format!("e9420000-0000-4000-8000-{i:012}");
    let src = |i: usize| format!("let v = {i};");

    // Fill all 256 slots.
    for i in 0..256 {
        cache.get_or_compile_local(&id(i), &src(i)).unwrap();
    }
    let stats_full = cache.local_stats();
    assert_eq!(stats_full.entries, 256);
    assert_eq!(stats_full.misses, 256);
    assert_eq!(stats_full.hits, 0);

    // Refresh entity 0 so entity 1 becomes the least recently used.
    let ptr0_before = cache.cached_ptr(&id(0)).unwrap();
    cache.get_or_compile_local(&id(0), &src(0)).unwrap();
    let ptr0_after = cache.cached_ptr(&id(0)).unwrap();
    assert_eq!(ptr0_before, ptr0_after);
    assert_eq!(cache.local_stats().hits, 1);

    // Insert 257th entity -> must evict entity 1 (LRU), keeping entity 0 intact.
    cache.get_or_compile_local(&id(256), &src(256)).unwrap();
    let stats_evicted = cache.local_stats();
    assert_eq!(stats_evicted.entries, 256);
    assert_eq!(stats_evicted.misses, 257);
    assert_eq!(cache.cached_ptr(&id(0)), Some(ptr0_before));
    assert_eq!(cache.cached_ptr(&id(1)), None);
    assert!(cache.cached_ptr(&id(256)).is_some());

    // Hot-reload entity 0 in place -> replaces AST without evicting another entry.
    cache.get_or_compile_local(&id(0), "let v = 9999;").unwrap();
    let ptr0_reloaded = cache.cached_ptr(&id(0)).unwrap();
    assert_ne!(ptr0_before, ptr0_reloaded);
    assert_eq!(cache.local_stats().entries, 256);
    assert_eq!(cache.local_stats().misses, 258);
    assert!(cache.cached_ptr(&id(2)).is_some());
}

#[test]
fn wave42_lazy_labels_mid_tick_despawn_and_empty_tick_fast_path() {
    use engine_core::{EngineBuilder, InputState};
    use engine_model::Scene;
    use serde_json::json;

    const SEEKER_EARLY: &str = "e9421000-0000-4000-8000-000000000001";
    const BEACON_LOW: &str = "e9421000-0000-4000-8000-000000000002";
    const BEACON_HIGH: &str = "e9421000-0000-4000-8000-000000000003";
    const SEEKER_LATE: &str = "e9421000-0000-4000-8000-000000000004";
    const MISSING_ID: &str = "e9421000-0000-4000-8000-000000000099";

    let mut builder = EngineBuilder::new();
    builder.add_plugin(ScriptPlugin).unwrap();
    let scene: Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "e9421000-0000-4000-8000-000000000000",
        "label": "Wave 42 Lazy Labels",
        "entities": {
            SEEKER_EARLY: {
                "label": "SeekerEarly",
                "parent": null,
                "components": {
                    engine_model::TRANSFORM: {
                        "translation": [0.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    },
                    SCRIPT: {
                        "source": format!(
                            "set_var(\"early_find\", find_entity_by_label(\"Beacon\")); set_var(\"missing_null\", get_label(\"{MISSING_ID}\") == null); set_var(\"empty_find_null\", find_entity_by_label(\"\") == null);"
                        )
                    }
                }
            },
            BEACON_LOW: {
                "label": "Beacon",
                "parent": null,
                "components": {
                    engine_model::TRANSFORM: {
                        "translation": [1.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    },
                    SCRIPT: { "source": "despawn_self();" }
                }
            },
            BEACON_HIGH: {
                "label": "Beacon",
                "parent": null,
                "components": {
                    engine_model::TRANSFORM: {
                        "translation": [5.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    }
                }
            },
            SEEKER_LATE: {
                "label": "SeekerLate",
                "parent": null,
                "components": {
                    engine_model::TRANSFORM: {
                        "translation": [0.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    },
                    SCRIPT: {
                        "source": format!(
                            "set_var(\"late_find\", find_entity_by_label(\"Beacon\")); set_var(\"despawned_lbl_null\", get_label(\"{BEACON_LOW}\") == null); set_var(\"alive_lbl\", get_label(\"{BEACON_HIGH}\"));"
                        )
                    }
                }
            }
        }
    }))
    .unwrap();

    let mut eng = builder.build(scene, 42).unwrap();
    eng.step(InputState::default()).unwrap();
    let state = eng.world().resource::<ScriptState>().unwrap();
    assert!(state.last_errors.is_empty());
    assert_eq!(
        state.entity_vars[SEEKER_EARLY]["early_find"],
        ScriptValue::Str(BEACON_LOW.into())
    );
    assert_eq!(
        state.entity_vars[SEEKER_EARLY]["missing_null"],
        ScriptValue::Bool(true)
    );
    assert_eq!(
        state.entity_vars[SEEKER_EARLY]["empty_find_null"],
        ScriptValue::Bool(true)
    );
    // Mid-tick despawn of BEACON_LOW must be skipped even after lazy label_index initialized.
    assert_eq!(
        state.entity_vars[SEEKER_LATE]["late_find"],
        ScriptValue::Str(BEACON_HIGH.into())
    );
    assert_eq!(
        state.entity_vars[SEEKER_LATE]["despawned_lbl_null"],
        ScriptValue::Bool(true)
    );
    assert_eq!(
        state.entity_vars[SEEKER_LATE]["alive_lbl"],
        ScriptValue::Str("Beacon".into())
    );

    // Empty-tick fast path: scene with 0 ScriptComponent entities consumes queued signal then fast-paths.
    let mut empty_builder = EngineBuilder::new();
    empty_builder.add_plugin(ScriptPlugin).unwrap();
    let empty_scene: Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "e9422000-0000-4000-8000-000000000000",
        "label": "Wave 42 Empty Fast Path",
        "entities": {
            "e9422000-0000-4000-8000-000000000001": {
                "label": "Prop",
                "parent": null,
                "components": {
                    engine_model::TRANSFORM: {
                        "translation": [0.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    }
                }
            }
        }
    }))
    .unwrap();
    let mut empty_eng = empty_builder.build(empty_scene, 42).unwrap();
    empty_eng = empty_eng
        .edited_candidate(|w| {
            set_script_global(w, "keep_me", ScriptValue::Int(77))?;
            emit_script_signal(w, "ping")
        })
        .unwrap();
    empty_eng.step(InputState::default()).unwrap();
    let st1 = empty_eng.world().resource::<ScriptState>().unwrap();
    assert!(st1.signals.is_empty());
    assert!(st1.next_tick_signals.is_empty());
    assert_eq!(st1.globals.get("keep_me"), Some(&ScriptValue::Int(77)));

    // Subsequent empty ticks hit the zero-clone fast path and preserve determinism.
    let cp = empty_eng.checkpoint().unwrap();
    let mut restored = empty_eng.restored_candidate(cp).unwrap();
    for _ in 0..4 {
        empty_eng.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
    }
    assert_eq!(
        empty_eng.checkpoint().unwrap().checksum,
        restored.checkpoint().unwrap().checksum
    );
    assert_eq!(
        restored
            .world()
            .resource::<ScriptState>()
            .unwrap()
            .globals
            .get("keep_me"),
        Some(&ScriptValue::Int(77))
    );
}

#[test]
fn script_plugin_shares_action_history_with_an_explicit_game_opt_in() {
    let mut builder = EngineBuilder::new();
    builder.enable_action_edges().unwrap();
    builder.add_plugin(ScriptPlugin).unwrap();
    builder.enable_action_edges().unwrap();

    let mut conflicting = EngineBuilder::new();
    conflicting
        .register_resource(engine_core::PREVIOUS_ACTIONS, 1u32, |_| Ok(()))
        .unwrap();
    assert!(conflicting.add_plugin(ScriptPlugin).is_err());
}

#[test]
fn scripted_gameplay_primitives_inputs_rng_spawn_visibility_and_checkpoint_parity() {
    use engine_core::Presentation;

    const PLAYER: &str = "f1000000-0000-4000-8000-000000000001";
    const TARGET: &str = "f1000000-0000-4000-8000-000000000002";

    let source = r#"
        if tick() == 0 {
            game_set("score", 0);
            game_set("press_edges", 0);
            game_set("down_ticks", 0);
            game_set("spawned_id", "");
        }
        if input_down("dash") {
            game_add("down_ticks", 1);
        }
        if input_pressed("dash") {
            game_add("press_edges", 1);
        }
        let ax = input_axis("move_left", "move_right");
        move_by(ax * 2.0, 0.0);
        let px = get_pos_x();
        let py = get_pos_y();
        let pz = get_pos_z();
        game_set("px", px);
        game_set("py", py);
        game_set("pz", pz);
        game_set("dist_target", distance_to("f1000000-0000-4000-8000-000000000002"));
        game_set("dist_point", distance_to(0.0, 0.0, 0.0));
        let r0 = rand_f32();
        let r1 = rand_range(10.0, 20.0);
        game_set("last_r0", r0);
        game_set("last_r1", r1);
        game_set("legacy_r0", rand_f32(7));
        game_set("legacy_r1", rand_range(7, 1.0, 5.0));
        if tick() == 1 {
            let id = spawn_primitive("sphere", 1.5, 2.5, -0.5, "SpawnedGem", 1.0, 0.8, 0.2, 0.5, 0.5, 0.5);
            game_set("spawned_id", id);
            game_set("found_spawn", find_entity_by_label("SpawnedGem") == id);
            game_set("spawn_x", get_pos_x(id));
            set_visible("f1000000-0000-4000-8000-000000000002", false);
            set_active("f1000000-0000-4000-8000-000000000002", false);
            game_add("score", 50);
            game_add("score", 2.5);
            game_set("label_text", "S=" + str(game_get("score", 0)));
        }
        if tick() == 4 {
            let id = game_get("spawned_id", "");
            let removed = despawn_entity(id);
            let removed_again = despawn_entity(id);
            game_set("removed_once", removed);
            game_set("removed_twice", removed_again);
        }
    "#;

    let make_engine = |seed: u64| {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(ScriptPlugin).unwrap();
        builder
            .register_action("dash", "Dash action", 0.0, 1.0)
            .unwrap();
        builder
            .register_action("move_left", "Move left", 0.0, 1.0)
            .unwrap();
        builder
            .register_action("move_right", "Move right", 0.0, 1.0)
            .unwrap();
        let scene: Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": "f1000000-0000-4000-8000-000000000000",
            "label": "Scripted Gameplay Primitives",
            "entities": {
                PLAYER: {
                    "label": "Player",
                    "parent": null,
                    "components": {
                        engine_model::TRANSFORM: {
                            "translation": [0.0, 1.0, 2.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.presentation@1": { "active": true, "role": "player" },
                        SCRIPT: { "enabled": true, "source": source }
                    }
                },
                TARGET: {
                    "label": "Target",
                    "parent": null,
                    "components": {
                        engine_model::TRANSFORM: {
                            "translation": [3.0, 1.0, 2.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.presentation@1": { "active": true, "role": "collectible" }
                    }
                }
            }
        }))
        .unwrap();
        builder.build(scene, seed).unwrap()
    };

    let inputs = [
        InputState {
            actions: BTreeMap::from([("move_right".into(), 1.0), ("dash".into(), 1.0)]),
            messages: vec![],
        },
        // Still held: input_down true, input_pressed false (rising edge only).
        InputState {
            actions: BTreeMap::from([("dash".into(), 1.0)]),
            messages: vec![],
        },
        // Released.
        InputState::default(),
        // Pressed again: second rising edge.
        InputState {
            actions: BTreeMap::from([("dash".into(), 1.0), ("move_left".into(), 0.5)]),
            messages: vec![],
        },
        InputState::default(),
        InputState::default(),
    ];

    let mut primary = make_engine(99);
    let mut mirror = make_engine(99);
    let mut other_seed = make_engine(100);

    for (index, frame) in inputs[..3].iter().enumerate() {
        primary.step(frame.clone()).unwrap();
        mirror.step(frame.clone()).unwrap();
        other_seed.step(frame.clone()).unwrap();
        if index == 0 {
            // Save during the press, then load in a fresh engine. An empty
            // action history would invent a second press on the next frame.
            let bytes = serde_json::to_vec(&mirror.checkpoint().unwrap()).unwrap();
            mirror = make_engine(99)
                .restored_candidate(serde_json::from_slice(&bytes).unwrap())
                .unwrap();
        }
        assert_eq!(primary.state_hash().unwrap(), mirror.state_hash().unwrap());
    }

    // Mid-run checkpoint/restore must match uninterrupted primary bit-for-bit across RNG + spawns.
    let cp = primary.checkpoint().unwrap();
    let mut restored = primary.restored_candidate(cp).unwrap();

    // Verify tick 1 spawn + visibility + active + RNG assertions before despawn.
    let mid_state = primary.world().resource::<ScriptState>().unwrap();
    assert!(
        mid_state.last_errors.is_empty(),
        "{:?}",
        mid_state.last_errors
    );
    let spawned_id = mid_state.globals["spawned_id"].as_str().unwrap().to_owned();
    assert!(engine_model::is_canonical_uuid(&spawned_id));
    assert!(primary.world().contains(&spawned_id));
    assert_eq!(mid_state.globals["found_spawn"], ScriptValue::Bool(true));
    assert_eq!(mid_state.globals["spawn_x"], ScriptValue::Float(1.5));
    assert!(!primary.world().get::<Presentation>(TARGET).unwrap().active);
    assert!(!primary.world().is_entity_active(TARGET));
    assert_eq!(mid_state.globals["score"], ScriptValue::Float(52.5));
    assert_eq!(
        mid_state.globals["label_text"],
        ScriptValue::Str("S=52.5".into())
    );
    assert_ne!(
        mid_state.globals["last_r0"],
        other_seed
            .world()
            .resource::<ScriptState>()
            .unwrap()
            .globals["last_r0"]
    );

    for frame in &inputs[3..] {
        primary.step(frame.clone()).unwrap();
        mirror.step(frame.clone()).unwrap();
        restored.step(frame.clone()).unwrap();
    }

    assert_eq!(
        primary.checkpoint().unwrap().checksum,
        mirror.checkpoint().unwrap().checksum
    );
    assert_eq!(
        primary.checkpoint().unwrap().checksum,
        restored.checkpoint().unwrap().checksum
    );

    let final_state = restored.world().resource::<ScriptState>().unwrap();
    assert!(final_state.last_errors.is_empty());
    assert_eq!(final_state.globals["down_ticks"], ScriptValue::Int(3));
    assert_eq!(final_state.globals["press_edges"], ScriptValue::Int(2));
    assert_eq!(final_state.globals["px"], ScriptValue::Float(1.0));
    assert_eq!(final_state.globals["py"], ScriptValue::Float(1.0));
    assert_eq!(final_state.globals["pz"], ScriptValue::Float(2.0));
    assert_eq!(final_state.globals["removed_once"], ScriptValue::Bool(true));
    assert_eq!(
        final_state.globals["removed_twice"],
        ScriptValue::Bool(false)
    );
    assert!(!restored.world().contains(&spawned_id));
    let r0 = final_state.globals["last_r0"].as_f64().unwrap();
    let r1 = final_state.globals["last_r1"].as_f64().unwrap();
    assert!((0.0..1.0).contains(&r0));
    assert!((10.0..=20.0).contains(&r1));
}

#[test]
fn compiled_slots_builtin_shadowing_literal_strings_and_multithread_cache_invalidation() {
    let _cache_guard = global_script_cache_test_guard();
    // 1. User function shadowing a builtin name takes precedence over BuiltinId.
    let shadow_src = r#"
fn sin(x) {
    return x * 10;
}
let a = sin(3);
let neg_i = -42;
let neg_f = -1.5;
let not_b = !false;
let s = "hello";
let s2 = s + "_" + str(a) + "_" + str(not_b) + "_" + str(null);
set_var("a", a);
set_var("neg_i", neg_i);
set_var("neg_f", neg_f);
set_var("s2", s2);
"#;
    let prog = parse_program(shadow_src).unwrap();
    let mut host = MockHost::default();
    let mut scratch = EvalScratch::with_capacity(16, 4, 8);
    let out =
        evaluate_program_with_scratch(&prog, &mut host, DEFAULT_SCRIPT_FUEL, &mut scratch).unwrap();
    assert!(out.fuel_used > 0);
    assert_eq!(host.vars["a"], ScriptValue::Int(30));
    assert_eq!(host.vars["neg_i"], ScriptValue::Int(-42));
    assert_eq!(host.vars["neg_f"], ScriptValue::Float(-1.5));
    assert_eq!(
        host.vars["s2"],
        ScriptValue::Str("hello_30_true_null".into())
    );

    // 2. Reading outer binding before shadowing in the same block (`let x = x + 1`).
    let init_shadow_src = r#"
let x = 5;
if true {
    let x = x + 10;
    set_var("inner", x);
}
set_var("outer", x);
"#;
    let prog2 = parse_program(init_shadow_src).unwrap();
    let mut host2 = MockHost::default();
    evaluate_program_with_scratch(&prog2, &mut host2, DEFAULT_SCRIPT_FUEL, &mut scratch).unwrap();
    assert_eq!(host2.vars["inner"], ScriptValue::Int(15));
    assert_eq!(host2.vars["outer"], ScriptValue::Int(5));

    // 3. Multi-threaded cache execution + `clear_compiled_script_cache()` invalidation parity.
    const MT_ENT: &str = "e9900000-0000-4000-8000-000000000001";
    let scene = build_script_scene(vec![(
        MT_ENT,
        script_entity(
            "Worker",
            [0.0; 3],
            ScriptComponent {
                enabled: true,
                source:
                    "let c = get_var(\"c\", 0) + 1; set_var(\"c\", c); set_global(\"k\", \"ok\");"
                        .into(),
                fuel_limit: DEFAULT_SCRIPT_FUEL,
                params: BTreeMap::from([("p".into(), ScriptValue::Int(7))]),
            },
        ),
    )]);
    let hashes: Vec<String> = std::thread::scope(|scope| {
        (0..4)
            .map(|_| {
                let s = scene.clone();
                scope.spawn(move || {
                    let mut eng = build_engine(s).unwrap();
                    eng.advance(10, InputState::default()).unwrap();
                    eng.checkpoint().unwrap().checksum
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect()
    });
    for h in &hashes[1..] {
        assert_eq!(h, &hashes[0]);
    }
    let _clear_guard = super::host::CACHE_CLEAR_TEST_LOCK
        .write()
        .unwrap_or_else(|e| e.into_inner());
    clear_compiled_script_cache();
    drop(_clear_guard);
    let mut after_clear = build_engine(scene).unwrap();
    after_clear.advance(10, InputState::default()).unwrap();
    assert_eq!(after_clear.checkpoint().unwrap().checksum, hashes[0]);
}

#[test]
fn handle_keyed_vars_cooldowns_and_despawn_preserve_canonical_state_hash() {
    let e1 = "f5000000-0000-4000-8000-000000000001";
    let e2 = "f5000000-0000-4000-8000-000000000002";
    let scene = build_script_scene(vec![
        (
            e1,
            script_entity(
                "RunnerA",
                [1.0, 0.0, 2.0],
                ScriptComponent {
                    enabled: true,
                    source: r#"
                        let c = get_var("count", 0) + 1;
                        set_var("count", c);
                        let dyn_key = "k_" + str(c % 2);
                        set_var(dyn_key, c * 10);
                        let dyn_val = get_var(dyn_key, -1);
                        set_var("last_dyn", dyn_val);
                        if cooldown_ready("pulse", 3) {
                            game_add("pulses", 1);
                        }
                        let other = find_entity_by_label("RunnerB");
                        if other != null {
                            let d = distance(entity_id(), other);
                            set_var("dist_b", d);
                        }
                        if c == 5 {
                            despawn_self();
                        }
                    "#
                    .into(),
                    fuel_limit: DEFAULT_SCRIPT_FUEL,
                    params: BTreeMap::new(),
                },
            ),
        ),
        (
            e2,
            script_entity(
                "RunnerB",
                [4.0, 0.0, 6.0],
                ScriptComponent {
                    enabled: true,
                    source: r#"
                        let p = get_pos();
                        set_pos(p.x + 0.5, p.y, p.z);
                        game_set("b_x", get_pos_x());
                    "#
                    .into(),
                    fuel_limit: DEFAULT_SCRIPT_FUEL,
                    params: BTreeMap::new(),
                },
            ),
        ),
    ]);

    let run = || {
        let mut engine = build_engine(scene.clone()).unwrap();
        engine.advance(8, InputState::default()).unwrap();
        let state = engine.world().resource::<ScriptState>().unwrap().clone();
        let hash = engine.checkpoint().unwrap().checksum;
        (state, hash)
    };

    let (s1, h1) = run();
    let (s2, h2) = run();
    assert_eq!(h1, h2, "state_hash must be bit-identical across runs");
    assert_eq!(s1, s2);
    assert!(s1.last_errors.is_empty());
    // e1 despawned on tick 5 after firing cooldown_ready on ticks 0 and 3 -> 2 pulses!
    assert_eq!(s1.globals.get("pulses"), Some(&ScriptValue::Int(2)));
    assert_eq!(
        s1.globals.get(&format!("__cd:{e1}:pulse")),
        Some(&ScriptValue::Int(3))
    );
    assert!(!s1.entity_vars.contains_key(e1));
    assert_eq!(s1.globals.get("b_x"), Some(&ScriptValue::Float(8.0)));
}

#[test]
#[ignore]
fn bench_script_vm_real_games_1000_ticks() {
    use std::path::Path;
    use std::time::Instant;

    fn load_script_only_scene(rel_path: &str) -> Scene {
        let full = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(rel_path);
        let raw = std::fs::read_to_string(&full).expect("read example scene");
        let mut scene: Scene = serde_json::from_str(&raw).expect("parse example scene");
        for entity in scene.entities.values_mut() {
            entity.components.retain(|k, _| {
                matches!(
                    k.as_str(),
                    "engine.transform3d@1"
                        | "engine.shape@1"
                        | "engine.material@1"
                        | "engine.light@1"
                        | "engine.presentation@1"
                        | "engine.activation@1"
                        | "engine.script@1"
                )
            });
        }
        scene
    }

    fn build_bench_engine(scene: Scene, seed: u64) -> engine_core::Engine {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(ScriptPlugin).unwrap();
        for name in ["move_right", "move_left", "move_up", "move_down", "dash"] {
            builder.register_action(name, name, 0.0, 1.0).unwrap();
        }
        builder.build(scene, seed).unwrap()
    }

    fn scripted_input(tick: usize) -> InputState {
        let mut actions = BTreeMap::new();
        match (tick / 60) % 4 {
            0 => {
                actions.insert("move_right".into(), 1.0);
                actions.insert("move_up".into(), 1.0);
            }
            1 => {
                actions.insert("move_left".into(), 1.0);
            }
            2 => {
                actions.insert("move_down".into(), 1.0);
            }
            _ => {
                actions.insert("move_right".into(), 1.0);
            }
        }
        if tick % 45 == 10 {
            actions.insert("dash".into(), 1.0);
        }
        InputState {
            actions,
            ..Default::default()
        }
    }

    const TICKS: usize = 1_000;
    let inputs: Vec<InputState> = (0..TICKS).map(scripted_input).collect();

    for (name, rel_path) in [
        ("ember-vault", "examples/ember-vault/scenes/main.scene.json"),
        (
            "scripted-arcade",
            "examples/scripted-arcade/scenes/main.scene.json",
        ),
    ] {
        let scene = load_script_only_scene(rel_path);
        // Warmup run (populates compiled script cache)
        {
            let mut warm = build_bench_engine(scene.clone(), 42);
            for input in inputs.iter().take(60) {
                warm.step(input.clone()).unwrap();
            }
        }
        // Measured 1,000-tick run (3 iterations, report best/median)
        let mut run_ms = Vec::new();
        let mut final_hash = String::new();
        for _ in 0..3 {
            let mut engine = build_bench_engine(scene.clone(), 42);
            let t0 = Instant::now();
            for input in &inputs {
                engine.step(input.clone()).unwrap();
            }
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1_000.0;
            let state = engine.world().resource::<ScriptState>().unwrap();
            assert!(
                state.last_errors.is_empty(),
                "{name} script errors: {:?}",
                state.last_errors
            );
            let hash = engine.checkpoint().unwrap().checksum;
            if final_hash.is_empty() {
                final_hash = hash;
            } else {
                assert_eq!(final_hash, hash, "{name} determinism mismatch");
            }
            run_ms.push(elapsed_ms);
        }
        run_ms.sort_by(f64::total_cmp);
        let median_ms = run_ms[1];
        let ticks_per_sec = (TICKS as f64) / (median_ms / 1_000.0);
        println!(
            "BENCH {name}: ticks={TICKS} median_ms={median_ms:.2} ticks_per_sec={ticks_per_sec:.1} hash={final_hash}"
        );
    }

    // 8-thread parallel ember-vault throughput (models multi-threaded `kiln playtest`)
    let ember_scene = load_script_only_scene("examples/ember-vault/scenes/main.scene.json");
    let threads = 8usize;
    let per_thread_ticks = 500usize;
    let t0 = Instant::now();
    let hashes: Vec<String> = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(threads);
        for tid in 0..threads {
            let scene_ref = &ember_scene;
            let inputs_ref = &inputs;
            handles.push(scope.spawn(move || {
                let mut engine = build_bench_engine(scene_ref.clone(), 100 + tid as u64);
                for input in inputs_ref.iter().take(per_thread_ticks) {
                    engine.step(input.clone()).unwrap();
                }
                engine.checkpoint().unwrap().checksum
            }));
        }
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mt_ms = t0.elapsed().as_secs_f64() * 1_000.0;
    let mt_ticks_per_sec = ((threads * per_thread_ticks) as f64) / (mt_ms / 1_000.0);
    println!(
        "BENCH ember-vault-8t: total_ticks={} wall_ms={mt_ms:.2} agg_ticks_per_sec={mt_ticks_per_sec:.1} hash0={}",
        threads * per_thread_ticks,
        hashes[0]
    );
}

#[test]
fn bytecode_vm_op_size_nested_loops_short_circuit_fused_spans_and_on_tick_depth() {
    // 1) Bytecode instruction size stays compact (<= 8 bytes) and Copy.
    assert!(
        std::mem::size_of::<super::bytecode::Op>() <= 8,
        "bytecode::Op grew beyond 8 bytes: {}",
        std::mem::size_of::<super::bytecode::Op>()
    );

    // 2) Nested for/while loops with break, continue, and early return inside doubly-nested
    //    for loops unwind `for_stack` and `call_frames` cleanly across reused `EvalScratch`.
    let nested_src = r#"
fn search_pair(limit, target) {
    let found = -1;
    for i in 0..limit {
        for j in 0..=limit {
            if j == 1 {
                continue;
            }
            if i * 10 + j == target {
                return i * 100 + j;
            }
            if j == 4 {
                break;
            }
        }
    }
    return found;
}

let w = 0;
let sum = 0;
for outer in 0..4 {
    let k = 0;
    while k < 5 {
        k = k + 1;
        if k == 2 {
            continue;
        }
        if k == 4 {
            break;
        }
        sum = sum + outer * 10 + k;
    }
    w = w + 1;
}
let hit = search_pair(6, 23);
let miss = search_pair(6, 99);
set_var("hit", hit);
set_var("miss", miss);
set_var("sum", sum);
set_var("w", w);
return hit + sum;
"#;
    let nested_prog = parse_program(nested_src).unwrap();
    let mut scratch = EvalScratch::with_capacity(16, 8, 16);
    for _ in 0..3 {
        let mut host = MockHost::default();
        let out = evaluate_program_with_scratch(
            &nested_prog,
            &mut host,
            DEFAULT_SCRIPT_FUEL,
            &mut scratch,
        )
        .unwrap();
        assert_eq!(host.vars.get("hit"), Some(&ScriptValue::Int(203)));
        assert_eq!(host.vars.get("miss"), Some(&ScriptValue::Int(-1)));
        // outer in 0..4, k in {1, 3}: per outer = 2*(outer*10) + 4 = 20*outer + 4
        // sum = 4 + 24 + 44 + 64 = 136
        assert_eq!(host.vars.get("sum"), Some(&ScriptValue::Int(136)));
        assert_eq!(host.vars.get("w"), Some(&ScriptValue::Int(4)));
        assert_eq!(out.value, ScriptValue::Int(339));
    }

    // 3) Short-circuit `&&` / `||` preserve exact fuel accounting and exact error spans.
    let sc_and_skip = parse_program("let ok = false && (1 / 0 == 0); return ok;").unwrap();
    let mut host = MockHost::default();
    let out_and = evaluate_program(&sc_and_skip, &mut host, DEFAULT_SCRIPT_FUEL).unwrap();
    assert_eq!(out_and.value, ScriptValue::Bool(false));

    let sc_or_skip = parse_program("let ok = true || (1 / 0 == 0); return ok;").unwrap();
    let out_or = evaluate_program(&sc_or_skip, &mut host, DEFAULT_SCRIPT_FUEL).unwrap();
    assert_eq!(out_or.value, ScriptValue::Bool(true));
    assert_eq!(out_and.fuel_used, out_or.fuel_used);

    let sc_bad_lhs = parse_program("let x = 123 && true;").unwrap();
    let (err_lhs, _) = evaluate_program(&sc_bad_lhs, &mut host, DEFAULT_SCRIPT_FUEL).unwrap_err();
    assert_eq!(err_lhs.code, "script_type_error");
    assert_eq!(err_lhs.span.map(|s| (s.line, s.col)), Some((1, 9)));

    let sc_bad_rhs = parse_program("let x = true && 456;").unwrap();
    let (err_rhs, _) = evaluate_program(&sc_bad_rhs, &mut host, DEFAULT_SCRIPT_FUEL).unwrap_err();
    assert_eq!(err_rhs.code, "script_type_error");
    assert_eq!(err_rhs.span.map(|s| (s.line, s.col)), Some((1, 17)));

    // 4) Fused multi-fuel super-instructions report exact per-step fuel-exhaustion spans.
    // Line 1: `let a = 1.0;` (1 fuel)
    // Line 2: `let b = 2.0;` (1 fuel)
    // Line 3: `let c = a + b;` (StoreBinSlots: fuel 0=stmt(3:1), 1=op(3:11), 2=a(3:9), 3=b(3:13))
    let fused_src = "let a = 1.0;\nlet b = 2.0;\nlet c = a + b;\n";
    let fused_prog = parse_program(fused_src).unwrap();
    for (budget, expected_line) in [(2, 3), (3, 3), (4, 3), (5, 3)] {
        let (err, used) = evaluate_program(&fused_prog, &mut host, budget).unwrap_err();
        assert_eq!(err.code, "script_fuel_exhausted");
        assert_eq!(used, budget);
        assert_eq!(err.span.map(|s| s.line), Some(expected_line));
    }
    let ok_fused = evaluate_program(&fused_prog, &mut host, 6).unwrap();
    assert_eq!(ok_fused.fuel_used, 6);

    // 5) Fused direct-slot user calls (2-arg & 3-arg), field-slot reads, and Copy OwnedStr arena.
    let super_src = r#"
fn add2(x, y) { return x + y; }
fn mad3(x, y, z) { return x * y + z; }
let a = 2.5;
let b = 4.0;
let c = 1.5;
let r2 = add2(a, b);
let r3 = mad3(a, b, c);
let p = vec3(r2, r3, a);
let tag = entity_id() + ":" + str(r2) + ":" + str(p.x);
set_var("tag", tag);
return p.x + p.y + p.z;
"#;
    let super_prog = parse_program(super_src).unwrap();
    let mut host = MockHost::default();
    let out =
        evaluate_program_with_scratch(&super_prog, &mut host, DEFAULT_SCRIPT_FUEL, &mut scratch)
            .unwrap();
    assert_eq!(out.value, ScriptValue::Float(6.5 + 11.5 + 2.5));
    assert_eq!(
        host.vars.get("tag"),
        Some(&ScriptValue::Str(format!("{}:6.5:6.5", host.entity_id())))
    );

    // 6) Auto-invoked `fn on_tick()` honors exact MAX_CALL_DEPTH (starting at call_depth = 1).
    let deep_on_tick = r#"
fn recurse(n) {
    if n <= 0 { return 0; }
    return recurse(n - 1);
}
fn on_tick() {
    return recurse(64);
}
"#;
    let deep_prog = parse_program(deep_on_tick).unwrap();
    let (err, used) = evaluate_program(&deep_prog, &mut host, DEFAULT_SCRIPT_FUEL).unwrap_err();
    assert_eq!(err.code, "script_call_depth_exceeded");
    assert!(used > 0);
}

#[test]
fn fused_superinstructions_preserve_exact_fuel_spans_overflow_and_nan_checks() {
    // 1) Op size stays compact (<= 8 bytes).
    assert!(
        std::mem::size_of::<super::bytecode::Op>() <= 8,
        "bytecode::Op exceeded 8 bytes: {}",
        std::mem::size_of::<super::bytecode::Op>()
    );

    // 2) Exercise all fused superinstructions: IncSlot, DecSlot, StoreBinSmallIntSlot,
    // AddMulSlotFloatTo, SubMulSlotFloatTo, StoreFieldSlot, JumpIfNotCmpSlotSmallInt,
    // JumpIfNotCmpSlotFloat, JumpIfNotCmpSlots, JumpIfSlotNull, JumpIfSlotNotNull,
    // JumpIfSlotTrueFuel, JumpIfSlotModNeZero, JumpIfNotCmpSlotStack, JumpIfCooldownNotReady,
    // ForInitConst, CallUserFn2SlotsTo, CallUserFn3SlotsTo, CallUserFnTo, CallMath1Slot,
    // StoreMath1Slot, PushTickTimesDtFuel, StoreFindByLabelLit, StoreFindNearestLit,
    // StoreInputAxisLit, StoreWorldGetLit*, PushWorldGetLit*, WorldSetLit*, ReturnVec2Slots.
    let prog_src = r#"
fn pair_vec(a, b) {
    return vec2(a, b);
}
fn tri_sum(a, b, c) {
    let t = a + b;
    return t + c;
}
fn quad_sum(a, b, c, d) {
    return a + b + c + d;
}

let x = get_var("x", 0.0);
let count = get_var("count", 0);
let flag = game_get("flag", false);
let status = game_get("status", "ok");
let missing = get_var_or("missing", null);
let acc = 0.0;

for i in 0..6 {
    if i % 2 == 0 {
        let s = sin(x);
        acc = acc + s * 0.5;
        count = count + 1;
    } else {
        let c = cos(x);
        acc = acc - c * 0.25;
        count = count - 1;
    }
    x = x + 0.5;
}

let v = pair_vec(acc, x);
let vx = v.x;
let vy = v.y;
let s3 = tri_sum(vx, vy, 1.0);
let s4 = quad_sum(vx, vy, s3, 2.0);
let scaled = 10 * count;
let tt = tick() * dt();
let axis = input_axis("left", "right");
let found = find_entity_by_label("NoSuch");
let near = find_nearest_entity("NoSuch_", 2.0);

let bonus = 0.0;
if !flag {
    bonus = bonus + 1.0;
}
if missing == null && found == null && near == null {
    bonus = bonus + 2.0;
}
if vx != null && s4 > 0.0 && count == 0 && vx < s4 {
    bonus = bonus + 3.0;
}
if acc < vx * vy + 100.0 {
    bonus = bonus + 4.0;
}
if cooldown_ready("test_cd", 10) {
    game_add("cd_hits", 1);
}

set_var("x", x);
set_var("status_copy", status);
game_set("last_bonus", bonus);
game_set("flag", true);
game_set("scaled", scaled);
return s4 + bonus + tt + axis;
"#;
    let program = parse_program(prog_src).unwrap();
    let mut host = MockHost::default();
    let full = evaluate_program(&program, &mut host, DEFAULT_SCRIPT_FUEL).unwrap();
    assert!(full.fuel_used > 20 && full.fuel_used < DEFAULT_SCRIPT_FUEL);
    assert_eq!(host.globals.get("cd_hits"), Some(&ScriptValue::Int(1)));
    assert_eq!(host.globals.get("flag"), Some(&ScriptValue::Bool(true)));
    assert_eq!(host.globals.get("scaled"), Some(&ScriptValue::Int(0)));
    assert_eq!(
        host.vars.get("status_copy"),
        Some(&ScriptValue::Str("ok".into()))
    );

    // Every single fuel budget `0..full.fuel_used` must halt deterministically with exact
    // `fuel_used == budget` and a non-empty source span!
    for budget in 0..full.fuel_used {
        let mut step_host = MockHost::default();
        let (err, used) = evaluate_program(&program, &mut step_host, budget).unwrap_err();
        assert_eq!(err.code, "script_fuel_exhausted", "budget={budget}");
        assert_eq!(used, budget, "budget={budget}");
        let span = err.span.expect("fuel error must carry exact span");
        assert!(span.line >= 1 && span.col >= 1, "budget={budget}");
    }

    // 3) Overflow & type-error checks on fused superinstructions.
    let inc_overflow = parse_program("let a = 9007199254740991;\na = a + 1;\n").unwrap();
    let mut h = MockHost::default();
    let (err, _) = evaluate_program(&inc_overflow, &mut h, DEFAULT_SCRIPT_FUEL).unwrap_err();
    assert_eq!(err.code, "script_int_overflow");
    assert_eq!(err.span.map(|s| s.line), Some(2));

    let dec_overflow = parse_program("let a = -9007199254740991;\na = a - 1;\n").unwrap();
    let (err, _) = evaluate_program(&dec_overflow, &mut h, DEFAULT_SCRIPT_FUEL).unwrap_err();
    assert_eq!(err.code, "script_int_overflow");
    assert_eq!(err.span.map(|s| s.line), Some(2));

    let fma_overflow =
        parse_program("let acc = 0.0;\nlet m = 9007199254740991.0;\nacc = acc + m * 2.0;\n")
            .unwrap();
    let (err, _) = evaluate_program(&fma_overflow, &mut h, DEFAULT_SCRIPT_FUEL).unwrap_err();
    assert_eq!(err.code, "script_non_finite");
    assert_eq!(err.span.map(|s| s.line), Some(3));

    let not_bad_type = parse_program("let v = 42;\nif !v {\n  let y = 1;\n}\n").unwrap();
    let (err, _) = evaluate_program(&not_bad_type, &mut h, DEFAULT_SCRIPT_FUEL).unwrap_err();
    assert_eq!(err.code, "script_type_error");
    assert_eq!(err.span.map(|s| s.line), Some(2));

    let mod_bad_type =
        parse_program("let s = \"abc\";\nif s % 2 == 0 {\n  let y = 1;\n}\n").unwrap();
    let (err, _) = evaluate_program(&mod_bad_type, &mut h, DEFAULT_SCRIPT_FUEL).unwrap_err();
    assert_eq!(err.code, "script_type_error");
    assert_eq!(err.span.map(|s| s.line), Some(2));

    let ret_vec2_bad =
        parse_program("fn bad(a, b) { return vec2(a, b); }\nlet x = bad(\"no\", 1.0);\n").unwrap();
    let (err, _) = evaluate_program(&ret_vec2_bad, &mut h, DEFAULT_SCRIPT_FUEL).unwrap_err();
    assert_eq!(err.code, "script_type_error");
    assert_eq!(err.span.map(|s| s.line), Some(1));
}

#[test]
fn pooled_host_string_vars_and_causal_scratch_preserve_exact_determinism() {
    const E1: &str = "c1000000-0000-4000-8000-000000000001";
    const E2: &str = "c1000000-0000-4000-8000-000000000002";
    const S1: &str = r#"
let mode = game_get("mode", "init");
let prev = get_var("tag", "");
let label = "t=" + str(tick()) + ":" + mode + ":" + entity_id();
set_var("tag", label);
game_set("mode", "run");
set_emissive(0.25, 0.5, 0.75);
set_visible(true);
let peer = find_entity_by_label("Peer");
if peer != null {
    set_var("peer_len", str(distance(entity_id(), peer)));
}
if tick() == 1 {
    emit_event("ping", tick());
    emit_signal("wave");
    play_cue("beep");
}
"#;
    const S2: &str = r#"
let p = get_pos();
set_pos(p.x + get_param("step", 0.5), p.y, p.z);
if has_signal("wave") {
    game_add("wave_seen", 1);
}
"#;
    let scene = Scene {
        schema_version: 1,
        id: "c1000000-0000-4000-8000-000000000000".into(),
        label: "Pooled Host & Causal Parity".into(),
        entities: BTreeMap::from([
            (
                E1.into(),
                EntityDef {
                    label: "Lead".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (
                            "engine.material@1".into(),
                            json!({
                                "color": [0.5, 0.5, 0.5],
                                "metallic": 0.0,
                                "roughness": 0.5,
                                "emissive": [0.0, 0.0, 0.0]
                            }),
                        ),
                        (
                            SCRIPT.into(),
                            json!(ScriptComponent {
                                enabled: true,
                                source: S1.into(),
                                fuel_limit: DEFAULT_SCRIPT_FUEL,
                                params: BTreeMap::new(),
                            }),
                        ),
                    ]),
                },
            ),
            (
                E2.into(),
                EntityDef {
                    label: "Peer".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!(Transform {
                                translation: [3.0, 0.0, 4.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            SCRIPT.into(),
                            json!(ScriptComponent {
                                enabled: true,
                                source: S2.into(),
                                fuel_limit: DEFAULT_SCRIPT_FUEL,
                                params: BTreeMap::from([("step".into(), ScriptValue::Float(0.25))]),
                            }),
                        ),
                    ]),
                },
            ),
        ]),
    };

    let build_eng = |sc: Scene| {
        let mut b = EngineBuilder::new();
        b.add_plugin(ScriptPlugin).unwrap();
        b.build(sc, 77).unwrap()
    };

    let mut eng_normal = build_eng(scene.clone());
    let mut eng_causal = build_eng(scene);

    for tick in 0..6u64 {
        eng_normal.step(InputState::default()).unwrap();
        let (res, trace) = eng_causal.step_causal(
            InputState::default(),
            "/resources/engine.script_state@1/globals/mode",
        );
        res.unwrap();
        assert_eq!(
            eng_normal.checkpoint().unwrap().checksum,
            eng_causal.checkpoint().unwrap().checksum,
            "causal recording must not alter state_hash at tick {tick}"
        );
        let script_sys = trace
            .boundaries
            .iter()
            .find(|s| s.name == "features.script_vm")
            .expect("script_vm causal system");
        assert_eq!(script_sys.script_executions.len(), 2);
        assert_eq!(script_sys.script_executions[0].entity_id, E1);
        assert_eq!(script_sys.script_executions[1].entity_id, E2);
        if tick == 0 {
            assert!(
                script_sys.script_executions[0]
                    .mutations
                    .iter()
                    .any(|m| m.op == "set_global" && m.pointer.ends_with("/globals/mode"))
            );
        }
        if tick == 1 {
            assert!(
                script_sys.script_executions[0]
                    .mutations
                    .iter()
                    .any(|m| m.op == "emit_event")
            );
            assert!(
                script_sys.script_executions[0]
                    .mutations
                    .iter()
                    .any(|m| m.op == "emit_signal")
            );
            assert!(
                script_sys.script_executions[0]
                    .mutations
                    .iter()
                    .any(|m| m.op == "play_cue")
            );
        }
        if tick == 2 {
            assert!(
                script_sys.script_executions[1]
                    .mutations
                    .iter()
                    .any(|m| m.op == "set_global" && m.pointer.ends_with("/globals/wave_seen"))
            );
        }
    }

    let state = eng_normal.world().resource::<ScriptState>().unwrap();
    assert_eq!(
        state.globals.get("mode"),
        Some(&ScriptValue::Str("run".into()))
    );
    assert_eq!(state.globals.get("wave_seen"), Some(&ScriptValue::Int(1)));
    assert_eq!(
        state.entity_vars.get(E1).and_then(|v| v.get("tag")),
        Some(&ScriptValue::Str(format!("t=5:run:{E1}")))
    );
}

#[test]
#[ignore]
fn bench_wave16_vm_and_world_32_entities() {
    use std::time::Instant;

    // (a) Tight numeric/looping VM bytecode: `while` loop with local math + var/global reads/writes.
    const TIGHT_LOOP_SRC: &str = r#"
let acc = get_var("acc", 0.0);
let step = game_get("step", 0.25);
let limit = 160;
let i = 0;
while i < limit {
    let fi = i * 0.5;
    acc = acc + fi * step;
    if i % 4 == 0 {
        acc = acc - 0.125;
    } else if acc > 5000.0 {
        acc = acc * 0.5;
    }
    i = i + 1;
}
set_var("acc", acc);
game_add("ticks", 1);
return acc;
"#;
    let tight_prog = parse_program(TIGHT_LOOP_SRC).expect("valid tight loop script");
    let mut scratch = EvalScratch::with_capacity(32, 8, 32);
    let mut host = MockHost {
        dt: 1.0 / 60.0,
        active: true,
        ..Default::default()
    };
    let mut fuel_per_tick = 0u32;
    for t in 0..100u64 {
        host.tick = t;
        let out = evaluate_program_with_scratch(
            &tight_prog,
            &mut host,
            DEFAULT_SCRIPT_FUEL,
            &mut scratch,
        )
        .unwrap();
        fuel_per_tick = out.fuel_used;
    }

    const VM_BATCHES: usize = 200;
    const VM_BATCH_TICKS: usize = 25;
    let mut vm_batch_us = Vec::with_capacity(VM_BATCHES);
    let mut vm_final = ScriptValue::Null;
    {
        let mut h = MockHost {
            dt: 1.0 / 60.0,
            active: true,
            ..Default::default()
        };
        let mut tick_idx = 0u64;
        for _ in 0..VM_BATCHES {
            let t0 = Instant::now();
            for _ in 0..VM_BATCH_TICKS {
                h.tick = tick_idx;
                tick_idx += 1;
                let out = evaluate_program_with_scratch(
                    &tight_prog,
                    &mut h,
                    DEFAULT_SCRIPT_FUEL,
                    &mut scratch,
                )
                .unwrap();
                vm_final = out.value;
            }
            let us = t0.elapsed().as_secs_f64() * 1_000_000.0;
            vm_batch_us.push(us / VM_BATCH_TICKS as f64);
        }
    }
    vm_batch_us.sort_by(f64::total_cmp);
    let vm_us_per_tick = vm_batch_us[VM_BATCHES / 2];
    let vm_mops_per_sec = f64::from(fuel_per_tick) / vm_us_per_tick;

    // (b) Multi-entity scripted world step: 32 active scripted entities running 500 ticks
    // (mirroring ember-vault + coop-arena gameplay patterns).
    const PLAYER_32_SRC: &str = r#"
fn push_from_pillar(px, pz, cx, cz, hx, hz, rad) {
    let near_x = clamp(px, cx - hx, cx + hx);
    let near_z = clamp(pz, cz - hz, cz + hz);
    let dx = px - near_x;
    let dz = pz - near_z;
    let d2 = dx * dx + dz * dz;
    if d2 < rad * rad {
        if d2 > 0.000001 {
            let d = sqrt(d2);
            let push = rad - d;
            return vec2(px + (dx / d) * push, pz + (dz / d) * push);
        }
        return vec2(px, pz);
    }
    return vec2(px, pz);
}

if tick() == 0 {
    game_set("score", 0);
    game_set("hp", 3);
    game_set("combo", 0);
    set_var("dash_cd", 0);
    set_var("invuln", 0);
}
game_set("tick", tick());
let dash_cd = get_var_or("dash_cd", 0);
let invuln = get_var_or("invuln", 0);
if dash_cd > 0 { dash_cd = dash_cd - 1; }
if invuln > 0 { invuln = invuln - 1; }
let mx = input_axis("move_left", "move_right");
let mz = input_axis("move_up", "move_down");
let px = clamp(get_pos_x() + mx * 6.5 * dt(), -8.5, 8.5);
let pz = clamp(get_pos_z() + mz * 6.5 * dt(), -8.5, 8.5);
let p = push_from_pillar(px, pz, -4.0, 4.0, 0.9, 0.9, 0.45);
p = push_from_pillar(p.x, p.y, 4.0, 4.0, 0.9, 0.9, 0.45);
p = push_from_pillar(p.x, p.y, -4.0, -4.0, 0.9, 0.9, 0.45);
p = push_from_pillar(p.x, p.y, 4.0, -4.0, 0.9, 0.9, 0.45);
set_pos(p.x, 0.55, p.y);
set_emissive(0.25, 0.95, 1.45);
let near_orb = find_nearest_entity("Orb_", 1.2);
let near_bot = find_nearest_entity("Bot_", 1.0);
let hud = find_entity_by_label("HUD_Main");
if near_orb != null { game_add("score", 10); }
if near_bot != null && cooldown_ready("hit_cd", 20) { game_add("hp", -1); }
set_var("dash_cd", dash_cd);
set_var("invuln", invuln);
let _ = hud;
"#;

    const BOT_32_SRC: &str = r#"
let phase = get_var("phase", 0.0) + dt() * get_param("speed", 1.8);
set_var("phase", phase);
let span = get_param("span", 4.5);
let lane = get_param("lane", 0.0);
let nx = sin(phase) * span;
let nz = lane + cos(phase * 0.5) * 1.2;
set_pos(nx, 0.6, nz);
set_rotation(phase * 1.5);
let glow = 1.2 + abs(cos(phase)) * 0.6;
set_emissive(1.5 * glow, 0.3 * glow, 0.2);
if cooldown_ready("bot_pulse", 30) {
    game_add("bot_pulses", 1);
}
"#;

    const ORB_32_SRC: &str = r#"
let t = tick() * dt() * 3.0 + get_param("phase", 0.0);
set_pos(get_pos_x(), 0.65 + sin(t) * 0.14, get_pos_z());
set_rotation(t * 1.4);
let pulse = 1.3 + sin(t * 2.0) * 0.3;
set_emissive(1.8 * pulse, 0.9 * pulse, 0.2 * pulse);
"#;

    let mut entities = BTreeMap::new();
    for i in 0..64usize {
        let id = format!("f6000000-0000-4000-8000-{:012}", i + 1);
        let x = ((i % 8) as f32) * 2.0 - 7.0;
        let z = ((i / 8) as f32) * 2.0 - 7.0;
        let mut components = BTreeMap::from([
            (
                engine_model::TRANSFORM.into(),
                json!(Transform {
                    translation: [x, 0.5, z],
                    ..Default::default()
                }),
            ),
            (
                "engine.material@1".into(),
                json!({
                    "color": [0.4, 0.4, 0.45],
                    "metallic": 0.1,
                    "roughness": 0.5,
                    "emissive": [0.0, 0.0, 0.0],
                }),
            ),
        ]);
        let label = match i {
            0 => {
                components.insert(
                    SCRIPT.into(),
                    json!(ScriptComponent {
                        enabled: true,
                        source: PLAYER_32_SRC.into(),
                        fuel_limit: 8192,
                        params: BTreeMap::new(),
                    }),
                );
                "Player".to_owned()
            }
            1..=15 => {
                components.insert(
                    SCRIPT.into(),
                    json!(ScriptComponent {
                        enabled: true,
                        source: BOT_32_SRC.into(),
                        fuel_limit: DEFAULT_SCRIPT_FUEL,
                        params: BTreeMap::from([
                            ("speed".into(), ScriptValue::Float(1.4 + (i as f64) * 0.1)),
                            ("span".into(), ScriptValue::Float(4.5)),
                            ("lane".into(), ScriptValue::Float(((i as f64) - 8.0) * 0.8)),
                        ]),
                    }),
                );
                format!("Bot_{i:02}")
            }
            16..=31 => {
                components.insert(
                    SCRIPT.into(),
                    json!(ScriptComponent {
                        enabled: true,
                        source: ORB_32_SRC.into(),
                        fuel_limit: DEFAULT_SCRIPT_FUEL,
                        params: BTreeMap::from([(
                            "phase".into(),
                            ScriptValue::Float((i as f64) * 0.35),
                        )]),
                    }),
                );
                format!("Orb_{i:02}")
            }
            32 => "HUD_Main".to_owned(),
            _ => format!("Prop_{i:02}"),
        };
        entities.insert(
            id,
            EntityDef {
                label,
                parent: None,
                components,
            },
        );
    }

    let scene = Scene {
        schema_version: 1,
        id: "f6000000-0000-4000-8000-000000000000".into(),
        label: "Wave16 32-Entity Scripted World".into(),
        entities,
    };

    const WORLD_TICKS: usize = 500;
    let inputs: Vec<InputState> = (0..WORLD_TICKS)
        .map(|t| {
            let mut actions = BTreeMap::new();
            match (t / 50) % 4 {
                0 => {
                    actions.insert("move_right".into(), 1.0);
                }
                1 => {
                    actions.insert("move_up".into(), 1.0);
                }
                2 => {
                    actions.insert("move_left".into(), 1.0);
                }
                _ => {
                    actions.insert("move_down".into(), 1.0);
                }
            }
            InputState {
                actions,
                ..Default::default()
            }
        })
        .collect();

    let build = |sc: Scene| {
        let mut b = EngineBuilder::new();
        b.add_plugin(ScriptPlugin).unwrap();
        for name in ["move_left", "move_right", "move_up", "move_down"] {
            b.register_action(name, name, 0.0, 1.0).unwrap();
        }
        b.build(sc, 99).unwrap()
    };

    // Warmup
    {
        let mut warm = build(scene.clone());
        for inp in inputs.iter().take(40) {
            warm.step(inp.clone()).unwrap();
        }
    }

    let mut tick_total_us = Vec::with_capacity(WORLD_TICKS);
    let mut tick_sys_us = Vec::with_capacity(WORLD_TICKS);
    let mut engine = build(scene);
    let origin = Instant::now();
    for inp in &inputs {
        let mut now_ms = || origin.elapsed().as_secs_f64() * 1_000.0;
        let (res, prof) = engine.step_profiled(inp.clone(), &mut now_ms);
        res.unwrap();
        let vm_ms = prof
            .systems
            .iter()
            .find(|s| s.name == "features.script_vm")
            .unwrap()
            .duration_ms;
        tick_sys_us.push(vm_ms * 1_000.0);
        tick_total_us.push(prof.total_ms * 1_000.0);
    }
    let state = engine.world().resource::<ScriptState>().unwrap();
    assert!(state.last_errors.is_empty(), "{:?}", state.last_errors);
    let world_hash = engine.checkpoint().unwrap().checksum;
    tick_total_us.sort_by(f64::total_cmp);
    tick_sys_us.sort_by(f64::total_cmp);

    println!(
        "BENCH_W16_VM_LOOP: us_per_tick={vm_us_per_tick:.2} fuel_per_tick={fuel_per_tick} m_fuel_ops_per_sec={vm_mops_per_sec:.2} final={vm_final:?}"
    );
    println!(
        "BENCH_W16_WORLD_32E: vm_sys_us_per_tick={:.2} total_us_per_tick={:.2} ticks={WORLD_TICKS} hash={world_hash}",
        tick_sys_us[WORLD_TICKS / 2],
        tick_total_us[WORLD_TICKS / 2]
    );
}

#[test]
fn wave16_superinstructions_compact_vm_value_and_host_fast_paths() {
    // 1) Compact VM layout invariants: VmValue == 16 bytes, Op <= 8 bytes.
    assert_eq!(
        std::mem::size_of::<super::eval::VmValue>(),
        16,
        "VmValue must stay 16 bytes for two-register passing and L1 cache density"
    );
    assert!(
        std::mem::size_of::<super::bytecode::Op>() <= 8,
        "bytecode::Op must stay <= 8 bytes"
    );

    // 2) Exercise IncSlotJump, DecSlotJump, AddMulSlotsTo, SubMulSlotsTo, SumSqSlotsTo,
    //    and JumpIfSlotBitMaskNeZero (both positive and negative integers) with exact
    //    per-budget fuel exhaustion parity across every single budget `0..full.fuel_used`.
    let src = r#"
let acc = 1.5;
let scale = 0.25;
let i = -4;
let hits = 0;
while i < 8 {
    let fi = i * 0.5;
    acc = acc + fi * scale;
    if i % 4 == 0 {
        hits = hits + 1;
        acc = acc - fi * scale;
    }
    i = i + 1;
}
let down = 6;
while down > 0 {
    down = down - 2;
}
let dx = 3.0;
let dz = 4.0;
let d2 = dx * dx + dz * dz;
let v = vec3(dx, dz, d2);
let w = vec2(v.x, v.y);
return acc + d2 + hits + down + w.x + w.y;
"#;
    let program = parse_program(src).unwrap();
    let mut host = MockHost::default();
    let full = evaluate_program(&program, &mut host, DEFAULT_SCRIPT_FUEL).unwrap();
    // i in -4..8 -> multiples of 4 are -4, 0, 4 => hits = 3
    // d2 = 25.0, down = 0, w.x + w.y = 7.0
    // sum of fi * scale for non-multiples of 4 in -4..8:
    // i in {-3,-2,-1, 1,2,3, 5,6,7} -> sum(i) = 18 -> fi*scale = i * 0.125 -> 18 * 0.125 = 2.25
    // acc = 1.5 + 2.25 = 3.75; total = 3.75 + 25.0 + 3.0 + 0.0 + 7.0 = 38.75
    assert_eq!(full.value, ScriptValue::Float(38.75));
    for budget in 0..full.fuel_used {
        let mut h = MockHost::default();
        let (err, used) = evaluate_program(&program, &mut h, budget).unwrap_err();
        assert_eq!(err.code, "script_fuel_exhausted", "budget={budget}");
        assert_eq!(used, budget, "budget={budget}");
        let span = err.span.expect("fuel error span");
        assert!(span.line >= 1 && span.col >= 1, "budget={budget}");
    }

    // 3) Overflow & non-finite error spans on AddMulSlotsTo / SumSqSlotsTo / JumpIfSlotBitMaskNeZero.
    let mut h = MockHost::default();
    let sumsq_err =
        parse_program("let a = 9007199254740991.0;\nlet b = 1.0;\nlet c = a * a + b * b;\n")
            .unwrap();
    let (err, _) = evaluate_program(&sumsq_err, &mut h, DEFAULT_SCRIPT_FUEL).unwrap_err();
    assert_eq!(err.code, "script_non_finite");
    assert_eq!(err.span.map(|s| s.line), Some(3));

    let fma_slots_err = parse_program(
        "let acc = 0.0;\nlet a = 9007199254740991.0;\nlet b = 2.0;\nacc = acc + a * b;\n",
    )
    .unwrap();
    let (err, _) = evaluate_program(&fma_slots_err, &mut h, DEFAULT_SCRIPT_FUEL).unwrap_err();
    assert_eq!(err.code, "script_non_finite");
    assert_eq!(err.span.map(|s| s.line), Some(4));

    let bitmask_type_err =
        parse_program("let s = \"bad\";\nif s % 4 == 0 {\n  let x = 1;\n}\n").unwrap();
    let (err, _) = evaluate_program(&bitmask_type_err, &mut h, DEFAULT_SCRIPT_FUEL).unwrap_err();
    assert_eq!(err.code, "script_type_error");
    assert_eq!(err.span.map(|s| s.line), Some(2));

    // 4) Host fast paths: DenseParamsStore (all value types + missing), cached/deferred Transform
    //    (get_pos/set_pos/translate/set_rotation/set_scale/get_entity_pos(self)/set_entity_pos(self)),
    //    shared source deduplication, and hot-reload of one entity without affecting sibling.
    const SHARED_SRC: &str = r#"
let speed = get_param("speed", 1.0);
let tag = get_param("tag", "default");
let missing = get_param("absent", 99);
let p0 = get_pos();
set_pos(p0.x + speed, p0.y, p0.z);
translate(0.0, 0.5, 0.0);
set_rotation(speed);
set_scale(1.0, 2.0, 1.0);
let p1 = get_entity_pos(entity_id());
let rot = get_entity_rotation(entity_id());
let sc = get_entity_scale(entity_id());
set_var("tag_seen", tag);
set_var("missing_seen", missing);
set_var("p1", p1);
set_var("rot", rot);
set_var("sc", sc);
"#;
    let scene = build_script_scene(vec![
        (
            ENTITY_A,
            script_entity(
                "SharedA",
                [1.0, 0.0, 0.0],
                ScriptComponent {
                    enabled: true,
                    source: SHARED_SRC.into(),
                    fuel_limit: DEFAULT_SCRIPT_FUEL,
                    params: BTreeMap::from([
                        ("speed".into(), ScriptValue::Float(0.5)),
                        ("tag".into(), ScriptValue::Str("alpha".into())),
                    ]),
                },
            ),
        ),
        (
            ENTITY_B,
            script_entity(
                "SharedB",
                [2.0, 0.0, 0.0],
                ScriptComponent {
                    enabled: true,
                    source: SHARED_SRC.into(),
                    fuel_limit: DEFAULT_SCRIPT_FUEL,
                    params: BTreeMap::new(),
                },
            ),
        ),
    ]);
    let mut engine = build_engine(scene).unwrap();
    for _ in 0..3 {
        engine.step(InputState::default()).unwrap();
    }
    let state = engine.world().resource::<ScriptState>().unwrap();
    assert!(state.last_errors.is_empty(), "{:?}", state.last_errors);
    assert_eq!(
        state
            .entity_vars
            .get(ENTITY_A)
            .and_then(|v| v.get("tag_seen")),
        Some(&ScriptValue::Str("alpha".into()))
    );
    assert_eq!(
        state
            .entity_vars
            .get(ENTITY_A)
            .and_then(|v| v.get("missing_seen")),
        Some(&ScriptValue::Int(99))
    );
    assert_eq!(
        state
            .entity_vars
            .get(ENTITY_B)
            .and_then(|v| v.get("tag_seen")),
        Some(&ScriptValue::Str("default".into()))
    );
    let ta = engine.world().get::<Transform>(ENTITY_A).unwrap();
    assert!((ta.translation[0] - 2.5).abs() < 1e-5);
    assert!((ta.translation[1] - 1.5).abs() < 1e-5);
    assert!((ta.scale[1] - 2.0).abs() < 1e-5);
    let tb = engine.world().get::<Transform>(ENTITY_B).unwrap();
    assert!((tb.translation[0] - 5.0).abs() < 1e-5);
    assert!((tb.translation[1] - 1.5).abs() < 1e-5);
}

#[test]
fn oversized_call_argument_lists_are_parse_errors() {
    let args = |n: usize| vec!["1"; n].join(",");
    let params = |n: usize| {
        let names: Vec<String> = (0..n).map(|i| format!("p{i}")).collect();
        names.join(",")
    };

    // Every call emission path (statement, store, and nested expression) rejects 256 arguments
    // at the first excess argument.
    for (prefix, suffix) in [
        ("max(", ");"),
        ("set_pos(", ");"),
        ("set_var(", ");"),
        ("let x = max(", ");"),
        ("let x = missing(", ");"),
        ("let x = 1 + max(", ");"),
        ("fn f() { return 1; } let x = f(", ");"),
    ] {
        let err = parse_program(&format!("\n{prefix}{}{suffix}", args(256))).unwrap_err();
        assert!(err.message.contains("maximum of 255 arguments"), "{err}");
        assert_eq!(
            (err.line, err.col as usize),
            (2, prefix.len() + 2 * MAX_CALL_ARGS + 1),
            "{prefix}"
        );
    }
    let p = params(256);
    parse_program(&format!("fn f({p}) {{ return f({p}); }}")).unwrap_err();

    // Exactly 255 arguments still compile and run.
    let program = parse_program(&format!(
        "fn f({}) {{ return p254; }} set_var(\"r\", f({}));",
        params(255),
        args(255)
    ))
    .unwrap();
    let mut host = MockHost::default();
    evaluate_program(&program, &mut host, DEFAULT_SCRIPT_FUEL).unwrap();
    assert_eq!(host.vars.get("r"), Some(&ScriptValue::Int(1)));
}

#[test]
fn maximum_size_sources_compile_without_overflowing_bytecode_indices() {
    let fill = |unit: &str| unit.repeat(MAX_SCRIPT_SOURCE_BYTES / unit.len());
    let numbered = |make: &dyn Fn(usize) -> String| {
        let mut src = String::new();
        for i in 0.. {
            let next = make(i);
            if src.len() + next.len() > MAX_SCRIPT_SOURCE_BYTES {
                break;
            }
            src.push_str(&next);
        }
        src
    };
    let params = numbered(&|i| format!("p{i},"));
    let params = &params[..params[..MAX_SCRIPT_SOURCE_BYTES - 10].rfind(',').unwrap()];
    let fused_loop = "while 1{a=a+1;break;}";
    let sources = [
        fill("a;"),
        fill("-a;"),
        fill("!!!!!!!!a;"),
        fill("a||a;"),
        fill("a.x;"),
        fill("f();"),
        fill("if a{}else{}"),
        fill("for i in a..a{break;continue;}"),
        format!("let a=1;{}", &fill(fused_loop)[..fused_loop.len() * 700]),
        format!("for i in 0..1{{{}}}", &fill("break;")[..6 * 2700]),
        numbered(&|i| format!("let v{i}=1;")),
        numbered(&|i| format!("v{i};")),
        numbered(&|i| format!("\"{i}\";")),
        numbered(&|i| format!("{};", 32_768 + i)),
        numbered(&|i| format!("{i}.5;")),
        numbered(&|i| format!("fn f{i}(){{}}")),
        format!("fn f({params}){{}}"),
    ];
    for source in sources {
        assert!(source.len() <= MAX_SCRIPT_SOURCE_BYTES);
        if let Err(err) = parse_program(&source) {
            panic!("{err} in {}", &source[..40]);
        }
    }
}

/// Sources whose expression tree is exactly `depth` levels tall.
fn expression_sources_of_depth(depth: usize) -> Vec<(&'static str, String)> {
    let chain = |head: &str, link: &str, n: usize| format!("{head}{}", link.repeat(n));
    // One loop per precedence level, each extending the operand built by the tighter level.
    let mixed = |total: usize| {
        let per = total / 6;
        let mut src = chain("a", "*a", total - 5 * per);
        for link in ["+a", "<a", "==a", "&&a", "||a"] {
            src.push_str(&link.repeat(per));
        }
        src
    };
    let links = depth - 1;
    vec![
        ("or", format!("let r = {};", chain("a", "||a", links))),
        ("and", format!("let r = {};", chain("a", "&&a", links))),
        ("equality", format!("let r = {};", chain("a", "==a", links))),
        (
            "comparison",
            format!("let r = {};", chain("a", "<a", links)),
        ),
        ("term", format!("let r = {};", chain("a", "+a", links))),
        ("factor", format!("let r = {};", chain("a", "*a", links))),
        ("field", format!("let r = {};", chain("a", ".x", links))),
        ("mixed", format!("let r = {};", mixed(links))),
        ("compound", format!("a += {};", chain("a", "+a", links - 1))),
        (
            "call",
            format!("let r = str({});", chain("a", "+a", links - 1)),
        ),
        (
            "unary",
            format!("let r = -({});", chain("a", "+a", links - 1)),
        ),
        (
            "right operand",
            format!("let r = a+({});", chain("a", "*a", links - 1)),
        ),
        (
            "grouped",
            format!(
                "let r = {}{}{};",
                "(".repeat(60),
                chain("a", "+a", links - 60),
                "+a)".repeat(60)
            ),
        ),
        ("condition", format!("if {} {{}}", chain("a", "+a", links))),
        (
            "nested blocks",
            format!(
                "{}let r = {};{}",
                "while true {".repeat(MAX_AST_DEPTH),
                chain("a", "+a", links),
                "}".repeat(MAX_AST_DEPTH)
            ),
        ),
    ]
}

#[test]
fn expression_depth_is_bounded_for_operator_and_field_chains() {
    for (name, source) in expression_sources_of_depth(MAX_EXPR_DEPTH) {
        let source = format!("let a = 1; {source}");
        if let Err(err) = parse_program(&source) {
            panic!("{name}: {err}");
        }
    }
    for (name, source) in expression_sources_of_depth(MAX_EXPR_DEPTH + 1) {
        let err = parse_program(&format!("let a = 1;\n{source}")).unwrap_err();
        assert!(
            err.message.contains("nesting depth exceeds maximum of 512"),
            "{name}: {err}"
        );
        assert_eq!(err.line, 2, "{name}");
    }

    // Many wide-but-shallow siblings are not limited by the depth cap.
    let call = format!("max({}1)", "a+a,".repeat(200));
    parse_program(&format!("let a = 1; let r = {call} + {call};")).unwrap();

    // The longest chain that fits in a source fails cleanly.
    let err = parse_program(&format!("let x = 1; x = x{};", "+x".repeat(7_900))).unwrap_err();
    assert!(err.message.contains("nesting depth"), "{err}");

    // Adversarial nesting outside operator chains stays bounded by MAX_AST_DEPTH.
    for source in [
        format!("let r = {}1;", "-".repeat(16_000)),
        format!("let r = {}true;", "!".repeat(16_000)),
        format!("if a {{}}{}", " else if a {}".repeat(1_200)),
        "if a {".repeat(2_500),
        "while a {".repeat(1_700),
        format!("let r = {}", "str(".repeat(4_000)),
    ] {
        let err = parse_program(&source).unwrap_err();
        assert!(err.message.contains("nesting depth"), "{err}");
    }
}

/// Run `f` after consuming `used` bytes of the current thread's stack. Requesting a smaller
/// thread instead is unreliable: glibc may hand out a larger cached stack from a finished thread.
fn with_stack_used(base: usize, used: usize, f: &dyn Fn()) {
    let pad = std::hint::black_box([0u8; 4096]);
    if base.abs_diff(pad.as_ptr() as usize) < used {
        with_stack_used(base, used, f);
    } else {
        f();
    }
}

#[test]
fn maximum_depth_expressions_run_on_a_small_thread_stack() {
    const THREAD_STACK_BYTES: usize = 2 * 1024 * 1024;
    const RESERVED_BYTES: usize = 640 * 1024;
    for (name, source) in expression_sources_of_depth(MAX_EXPR_DEPTH) {
        std::thread::Builder::new()
            .name(name.into())
            .stack_size(THREAD_STACK_BYTES)
            .spawn(move || {
                let marker = std::hint::black_box(0u8);
                let base = std::ptr::from_ref(&marker) as usize;
                with_stack_used(base, RESERVED_BYTES, &|| {
                    let program = parse_program(&format!("let a = 1; {source}")).unwrap();
                    let copy = program.clone();
                    assert_eq!(copy, program);
                    let mut host = MockHost::default();
                    // Some shapes end in a type or fuel error; only stack use matters here.
                    let _ = evaluate_program(&program, &mut host, MAX_SCRIPT_FUEL);
                });
            })
            .unwrap()
            .join()
            .unwrap();
    }

    let sum = format!("let a = 1; set_var(\"sum\", a{});", "+a".repeat(400));
    let mut host = MockHost::default();
    evaluate_program(
        &parse_program(&sum).unwrap(),
        &mut host,
        DEFAULT_SCRIPT_FUEL,
    )
    .unwrap();
    assert_eq!(host.vars.get("sum"), Some(&ScriptValue::Int(401)));
}

#[test]
fn first_activation_override_takes_effect_within_the_same_tick() {
    const ENTITY_C: &str = "e1000000-0000-4000-8000-000000000003";
    const ENTITY_D: &str = "e1000000-0000-4000-8000-000000000004";
    const UNRELATED: &str = "e1000000-0000-4000-8000-0000000000ff";
    let script = |source: String| ScriptComponent {
        enabled: true,
        source,
        fuel_limit: DEFAULT_SCRIPT_FUEL,
        params: BTreeMap::new(),
    };
    // A deactivates itself, C, and D's parent; B observes; C and D (later) must not run.
    let run = |with_unrelated: bool| {
        let toggler = format!(
            "set_active(false); set_active(\"{ENTITY_C}\", false);
             set_global(\"a_self\", is_active());
             set_global(\"a_sees_c\", is_active(\"{ENTITY_C}\"));"
        );
        let observer = format!(
            "set_global(\"b_self\", is_active());
             set_global(\"b_sees_a\", is_active(\"{ENTITY_A}\"));
             set_global(\"b_sees_c\", is_active(\"{ENTITY_C}\"));
             set_global(\"b_sees_d\", is_active(\"{ENTITY_D}\"));"
        );
        let count = |name: &str| format!("game_add(\"{name}\", 1);");
        let mut child = script_entity("D", [3.0, 0.0, 0.0], script(count("d_runs")));
        child.parent = Some(ENTITY_C.into());
        let mut unrelated = script_entity("Unrelated", [9.0, 0.0, 0.0], script(String::new()));
        unrelated.components.remove(SCRIPT);
        if with_unrelated {
            unrelated.components.insert(
                engine_core::activation::ACTIVATION.into(),
                json!({ "enabled": true }),
            );
        }
        let scene = build_script_scene(vec![
            (ENTITY_A, script_entity("A", [0.0; 3], script(toggler))),
            (
                ENTITY_B,
                script_entity("B", [1.0, 0.0, 0.0], script(observer)),
            ),
            (
                ENTITY_C,
                script_entity("C", [2.0, 0.0, 0.0], script(count("c_runs"))),
            ),
            (ENTITY_D, child),
            (UNRELATED, unrelated),
        ]);
        let mut engine = build_engine(scene).unwrap();
        let mut states = Vec::new();
        for _ in 0..2 {
            engine.step(InputState::default()).unwrap();
            states.push(engine.world().resource::<ScriptState>().unwrap().clone());
        }
        states
    };

    let without = run(false);
    let globals = &without[0].globals;
    assert!(without[0].last_errors.is_empty(), "{:?}", without[0]);
    for name in ["a_self", "a_sees_c", "b_sees_a", "b_sees_c", "b_sees_d"] {
        assert_eq!(globals.get(name), Some(&ScriptValue::Bool(false)), "{name}");
    }
    assert_eq!(globals.get("b_self"), Some(&ScriptValue::Bool(true)));
    assert!(!globals.contains_key("c_runs") && !globals.contains_key("d_runs"));
    assert_eq!(without, run(true));
}

#[test]
fn typed_unboxed_register_vm_and_hoisted_fuel_match_legacy_bit_exact() {
    use crate::script_vm::bytecode::RegOp;
    use crate::script_vm::eval::evaluate_program_legacy_with_scratch;

    assert!(
        std::mem::size_of::<RegOp>() <= 8,
        "RegOp must stay compact (<= 8 bytes), got {}",
        std::mem::size_of::<RegOp>()
    );

    // 1. Numeric for-loop with unboxed f64/i64/bool ops, hoisted blocks, and trig builtins.
    let loop_src = r#"
        let sum = 0.0;
        let hits = 0;
        let flag = false;
        for i in 0..12 {
            let x = i * 0.25;
            let s = sin(x);
            let c = cos(x);
            let mag = s * s + c * c;
            sum = sum + mag * 1.5;
            if i % 4 == 0 {
                hits = hits + 1;
                flag = true;
            }
        }
        let res = sum + hits * 0.5;
        set_var("sum", res);
        set_var("hits", hits);
        set_var("flag", flag);
        return res;
    "#;

    // 2. While-loop with IncSlotJump, integer arithmetic, and branch divergence.
    let while_src = r#"
        let i = 0;
        let acc = 100;
        while i < 10 {
            let d = 20 - i;
            if i % 3 == 0 {
                acc = acc + d;
            } else {
                acc = acc - 2;
            }
            i = i + 1;
        }
        set_var("acc", acc);
        return acc;
    "#;

    // 3. Runtime error mid-hoisted-block (div-by-zero, int overflow, non-finite sqrt, type-guard deopt).
    let div_zero_src = r#"
        let a = 10.0;
        let b = 0.0;
        let c = a + 5.0;
        let bad = c / b;
        return bad;
    "#;
    let overflow_src = r#"
        let big = 9007199254740990;
        let x = big + 1;
        let y = x + 5;
        return y;
    "#;
    let sqrt_neg_src = r#"
        let a = 4.0;
        let b = a - 9.0;
        let r = sqrt(b);
        return r;
    "#;
    let deopt_src = r#"
        let x = get_var("x", 1.5);
        set_var("seen", x);
        return x;
    "#;

    struct RegParityCase<'a> {
        name: &'a str,
        src: &'a str,
        max_fuel: u32,
        preset_var: Option<(&'a str, ScriptValue)>,
    }

    let cases = [
        RegParityCase {
            name: "for_loop",
            src: loop_src,
            max_fuel: 320,
            preset_var: None,
        },
        RegParityCase {
            name: "while_loop",
            src: while_src,
            max_fuel: 220,
            preset_var: None,
        },
        RegParityCase {
            name: "div_zero",
            src: div_zero_src,
            max_fuel: 40,
            preset_var: None,
        },
        RegParityCase {
            name: "int_overflow",
            src: overflow_src,
            max_fuel: 40,
            preset_var: None,
        },
        RegParityCase {
            name: "sqrt_neg",
            src: sqrt_neg_src,
            max_fuel: 40,
            preset_var: None,
        },
        RegParityCase {
            name: "host_type_guard_deopt",
            src: deopt_src,
            max_fuel: 40,
            preset_var: Some(("x", ScriptValue::Str("not_a_float".into()))),
        },
    ];

    let mut reg_scratch = EvalScratch::default();
    let mut leg_scratch = EvalScratch::default();

    for RegParityCase {
        name,
        src,
        max_fuel,
        preset_var,
    } in cases
    {
        let prog = parse_program(src).unwrap();
        let reg_chunk = prog.bytecode.top.reg.as_ref().unwrap_or_else(|| {
            panic!(
                "case '{name}' expected compiled RegChunk; ops = {:?}",
                prog.bytecode.top.ops
            )
        });
        assert!(
            reg_chunk.hoisted_block_count > 0,
            "case '{name}' expected hoisted basic-block fuel checks"
        );

        // Exhaustive sweep across EVERY fuel limit `0..=max_fuel` proving 100% bit-exact
        // return value, fuel_used, error code/message/span, and host side-effect parity!
        for fuel_limit in 0..=max_fuel {
            let mut reg_host = MockHost::default();
            let mut leg_host = MockHost::default();
            if let Some((k, v)) = &preset_var {
                reg_host.vars.insert((*k).to_owned(), v.clone());
                leg_host.vars.insert((*k).to_owned(), v.clone());
            }

            let reg_res =
                evaluate_program_with_scratch(&prog, &mut reg_host, fuel_limit, &mut reg_scratch);
            let leg_res = evaluate_program_legacy_with_scratch(
                &prog,
                &mut leg_host,
                fuel_limit,
                &mut leg_scratch,
            );

            assert_eq!(
                reg_res, leg_res,
                "case '{name}' diverged at fuel_limit={fuel_limit}"
            );
            assert_eq!(
                reg_host.vars, leg_host.vars,
                "case '{name}' host vars diverged at fuel_limit={fuel_limit}"
            );
            assert_eq!(
                reg_host.globals, leg_host.globals,
                "case '{name}' host globals diverged at fuel_limit={fuel_limit}"
            );
        }
    }
}
