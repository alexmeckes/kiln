use super::*;
use crate::FeaturesPlugin;
use engine_core::{Engine, EngineBuilder, InputState, Transform, canonical_hash};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;

const SCENE_ID: &str = "e1000000-0000-4000-8000-000000000000";
const ENTITY_A: &str = "e1000000-0000-4000-8000-000000000001";
const ENTITY_B: &str = "e1000000-0000-4000-8000-000000000002";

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
    let mut engine = build_engine(scene).unwrap();
    engine.step(InputState::default()).unwrap();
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
fn script_plugin_does_not_alter_features_plugin_catalog_hash() {
    let mut base = EngineBuilder::new();
    base.add_plugin(FeaturesPlugin).unwrap();
    let base_catalog = base.catalog();
    assert!(
        !base_catalog["components"]
            .as_object()
            .unwrap()
            .contains_key(SCRIPT)
    );
    assert!(
        !base_catalog["resources"]
            .as_object()
            .unwrap()
            .contains_key(SCRIPT_STATE)
    );
    let base_hash = canonical_hash(&base_catalog).unwrap();

    let mut base2 = EngineBuilder::new();
    base2.add_plugin(FeaturesPlugin).unwrap();
    assert_eq!(canonical_hash(&base2.catalog()).unwrap(), base_hash);

    // Installing ScriptPlugin alongside FeaturesPlugin succeeds cleanly without conflict.
    let mut combined = EngineBuilder::new();
    combined.add_plugin(FeaturesPlugin).unwrap();
    combined.add_plugin(ScriptPlugin).unwrap();
    let combined_catalog = combined.catalog();
    assert!(
        combined_catalog["components"]
            .as_object()
            .unwrap()
            .contains_key(SCRIPT)
    );
    assert!(
        combined_catalog["resources"]
            .as_object()
            .unwrap()
            .contains_key(SCRIPT_STATE)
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
fn wave22_audio_cue_dispatch_and_splitmix64_rng_determinism() {
    // 1. SplitMix64 rand_f32 / rand_range determinism + exact checkpoint parity + play_cue without AudioPlugin.
    let rng_script = r#"
        let r = rand_f32(1337);
        let x = rand_range(1337, -10.0, 10.0);
        set_var("r", r);
        set_var("x", x);
        play_cue("laser_shot");
    "#;
    let scene = build_script_scene(vec![(
        ENTITY_A,
        script_entity(
            "RngActor",
            [0.0; 3],
            ScriptComponent {
                enabled: true,
                source: rng_script.into(),
                fuel_limit: DEFAULT_SCRIPT_FUEL,
                params: BTreeMap::new(),
            },
        ),
    )]);

    let mut continuous = build_engine(scene.clone()).unwrap();
    continuous.advance(8, InputState::default()).unwrap();

    let mut split = build_engine(scene.clone()).unwrap();
    split.advance(3, InputState::default()).unwrap();
    let cp = split.checkpoint().unwrap();
    let mut restored = build_engine(scene).unwrap();
    restored.restore(cp).unwrap();
    restored.advance(5, InputState::default()).unwrap();

    assert_eq!(
        continuous.state_hash().unwrap(),
        restored.state_hash().unwrap()
    );
    let st = continuous.world().resource::<ScriptState>().unwrap();
    assert_eq!(st.last_cues.len(), 1);
    assert_eq!(st.last_cues[0].cue, "laser_shot");
    assert_eq!(st.last_cues[0].entity_id, ENTITY_A);
    let r = st.entity_vars[ENTITY_A]["r"].as_f64().unwrap();
    let x = st.entity_vars[ENTITY_A]["x"].as_f64().unwrap();
    assert!((0.0..1.0).contains(&r));
    assert!((-10.0..=10.0).contains(&x));
    assert_eq!(r, deterministic_rand_f32(1337, 7));

    // 2. When AudioMixer IS present (via FeaturesPlugin), play_cue also dispatches to AudioMixer.
    let mixer_scene = build_script_scene(vec![
        (
            ENTITY_A,
            script_entity(
                "CueEmitter",
                [1.0, 2.0, 3.0],
                ScriptComponent {
                    enabled: true,
                    source: "play_cue(\"ping\");".into(),
                    fuel_limit: DEFAULT_SCRIPT_FUEL,
                    params: BTreeMap::new(),
                },
            ),
        ),
        (
            ENTITY_B,
            EntityDef {
                label: "Mixer".into(),
                parent: None,
                components: BTreeMap::from([(
                    crate::audio_mixer::AUDIO_MIXER.into(),
                    json!({
                        "seed": 7,
                        "buses": { "master": { "gain": 1.0 } },
                        "cues": {
                            "ping": {
                                "bus": "master",
                                "variants": [{ "asset": "a".repeat(64), "duration_ticks": 30 }]
                            }
                        }
                    }),
                )]),
            },
        ),
    ]);
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin).unwrap();
    b.add_plugin(ScriptPlugin).unwrap();
    let mut engine = b.build(mixer_scene, 1).unwrap();
    engine.step(InputState::default()).unwrap();
    let mixer_state = engine
        .world()
        .get::<crate::audio_mixer::AudioMixerState>(ENTITY_B)
        .unwrap();
    assert_eq!(mixer_state.voices.len(), 1);
    assert_eq!(mixer_state.voices[0].cue, "ping");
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
fn wave27_label_lookup_distance_to_pursuit_and_get_var_or_builtins() {
    const PURSUER: &str = "e1000000-0000-4000-8000-000000000010";
    const TARGET_LOW: &str = "e1000000-0000-4000-8000-000000000020";
    const TARGET_HIGH: &str = "e1000000-0000-4000-8000-000000000030";
    const NO_TRANSFORM: &str = "e1000000-0000-4000-8000-000000000050";

    let script = r#"
        let found = find_entity_by_label("Beacon");
        let missing = find_entity_by_label("NoSuchLabel");
        let lbl_found = get_label(found);
        let lbl_self = get_label(entity_id());
        let lbl_unknown = get_label("e1000000-0000-4000-8000-000000000099");

        set_var("found", found);
        set_var("missing_is_null", missing == null);
        set_var("lbl_found", lbl_found);
        set_var("lbl_self", lbl_self);
        set_var("lbl_unknown_is_null", lbl_unknown == null);

        let d_missing = distance_to("e1000000-0000-4000-8000-000000000099");
        let d_no_xform = distance_to("e1000000-0000-4000-8000-000000000050");
        let d_before = distance_to(found);
        set_var("d_missing", d_missing);
        set_var("d_no_xform", d_no_xform);
        set_var("d_before", d_before);

        // Zero-step no-op does not move and returns false while away from target.
        let noop_res = move_toward_entity(found, 0.0);
        let miss_res = move_toward_entity("e1000000-0000-4000-8000-000000000099", 2.0);
        set_var("noop_res", noop_res);
        set_var("miss_res", miss_res);

        // get_var_or returns default when unset without mutating globals, then reads set global.
        let step_speed = get_var_or("pursuit_speed", 4.0);
        set_var("step_speed", step_speed);
        let arrived = move_toward_entity(found, step_speed);
        set_var("arrived", arrived);
    "#;

    let mut entities = BTreeMap::new();
    entities.insert(
        PURSUER.into(),
        EntityDef {
            label: "Pursuer".into(),
            parent: None,
            components: BTreeMap::from([
                (engine_model::TRANSFORM.into(), json!(Transform::default())),
                (
                    SCRIPT.into(),
                    json!({
                        "enabled": true,
                        "source": script,
                        "fuel_limit": 4096
                    }),
                ),
            ]),
        },
    );
    // Two entities share the label "Beacon"; lowest UUID (TARGET_LOW) must win deterministically.
    entities.insert(
        TARGET_LOW.into(),
        EntityDef {
            label: "Beacon".into(),
            parent: None,
            components: BTreeMap::from([(
                engine_model::TRANSFORM.into(),
                json!(Transform {
                    translation: [6.0, 8.0, 0.0],
                    ..Transform::default()
                }),
            )]),
        },
    );
    entities.insert(
        TARGET_HIGH.into(),
        EntityDef {
            label: "Beacon".into(),
            parent: None,
            components: BTreeMap::from([(
                engine_model::TRANSFORM.into(),
                json!(Transform {
                    translation: [100.0, 0.0, 0.0],
                    ..Transform::default()
                }),
            )]),
        },
    );
    entities.insert(
        NO_TRANSFORM.into(),
        EntityDef {
            label: "NoTransform".into(),
            parent: None,
            components: BTreeMap::new(),
        },
    );

    let scene = Scene {
        schema_version: 1,
        id: SCENE_ID.into(),
        label: "Wave 27 VM v5 test".into(),
        entities,
    };
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder.add_plugin(ScriptPlugin).unwrap();
    let mut engine = builder.build(scene, 1).unwrap();

    // Tick 1: starts at (0,0,0), distance to (6,8,0) is 10.0, moves 4.0 -> (2.4, 3.2, 0.0), not arrived.
    engine.step(InputState::default()).unwrap();
    let state1 = engine.world().resource::<ScriptState>().unwrap().clone();
    assert!(state1.last_errors.is_empty(), "{:?}", state1.last_errors);
    assert!(
        !state1.globals.contains_key("pursuit_speed"),
        "get_var_or must not mutate globals"
    );
    let vars1 = &state1.entity_vars[PURSUER];
    assert_eq!(vars1["found"], ScriptValue::Str(TARGET_LOW.into()));
    assert_eq!(vars1["missing_is_null"], ScriptValue::Bool(true));
    assert_eq!(vars1["lbl_found"], ScriptValue::Str("Beacon".into()));
    assert_eq!(vars1["lbl_self"], ScriptValue::Str("Pursuer".into()));
    assert_eq!(vars1["lbl_unknown_is_null"], ScriptValue::Bool(true));
    assert_eq!(vars1["d_missing"], ScriptValue::Float(-1.0));
    assert_eq!(vars1["d_no_xform"], ScriptValue::Float(-1.0));
    assert_eq!(vars1["d_before"], ScriptValue::Float(10.0));
    assert_eq!(vars1["noop_res"], ScriptValue::Bool(false));
    assert_eq!(vars1["miss_res"], ScriptValue::Bool(false));
    assert_eq!(vars1["step_speed"], ScriptValue::Float(4.0));
    assert_eq!(vars1["arrived"], ScriptValue::Bool(false));
    let pos1 = engine
        .world()
        .get::<Transform>(PURSUER)
        .unwrap()
        .translation;
    assert!((pos1[0] - 2.4).abs() < 1e-4 && (pos1[1] - 3.2).abs() < 1e-4);

    // Set global "pursuit_speed" = 6.0 so get_var_or reads stored global and arrives on Tick 2!
    engine = engine
        .edited_candidate(|world| {
            set_script_global(world, "pursuit_speed", ScriptValue::Float(6.0))
        })
        .unwrap();
    engine.step(InputState::default()).unwrap();
    let state2 = engine.world().resource::<ScriptState>().unwrap().clone();
    assert!(state2.last_errors.is_empty(), "{:?}", state2.last_errors);
    let vars2 = &state2.entity_vars[PURSUER];
    assert_eq!(vars2["step_speed"], ScriptValue::Float(6.0));
    assert_eq!(vars2["arrived"], ScriptValue::Bool(true));
    let pos2 = engine
        .world()
        .get::<Transform>(PURSUER)
        .unwrap()
        .translation;
    assert!((pos2[0] - 6.0).abs() < 1e-4 && (pos2[1] - 8.0).abs() < 1e-4);

    // Tick 3: already at target (within 1e-5) -> returns true immediately.
    engine.step(InputState::default()).unwrap();
    let state3 = engine.world().resource::<ScriptState>().unwrap().clone();
    assert_eq!(
        state3.entity_vars[PURSUER]["arrived"],
        ScriptValue::Bool(true)
    );

    // Unlabeled entity returns Null for get_label, and negative max_step fails cleanly.
    let mut mock = MockHost {
        labels: BTreeMap::from([
            (ENTITY_A.into(), "Guard".into()),
            (ENTITY_B.into(), "".into()),
        ]),
        ..Default::default()
    };
    let label_prog = parse_program(
        r#"
        set_var("a", get_label("e1000000-0000-4000-8000-000000000001"));
        set_var("b_null", get_label("e1000000-0000-4000-8000-000000000002") == null);
        set_var("empty_find_null", find_entity_by_label("") == null);
        "#,
    )
    .unwrap();
    evaluate_program(&label_prog, &mut mock, DEFAULT_SCRIPT_FUEL).unwrap();
    assert_eq!(mock.vars.get("a"), Some(&ScriptValue::Str("Guard".into())));
    assert_eq!(mock.vars.get("b_null"), Some(&ScriptValue::Bool(true)));
    assert_eq!(
        mock.vars.get("empty_find_null"),
        Some(&ScriptValue::Bool(true))
    );

    let neg_prog = parse_program(
        "let x = move_toward_entity(\"e1000000-0000-4000-8000-000000000001\", -1.0);",
    )
    .unwrap();
    let (err, used) = evaluate_program(&neg_prog, &mut mock, DEFAULT_SCRIPT_FUEL).unwrap_err();
    assert_eq!(err.code, "script_type_error");
    assert!(used > 0);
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
fn wave28_cooldown_ready_timers_isolate_entities_and_survive_checkpoint_restore() {
    let script_a = r#"
        let fired_long_name = cooldown_ready("primary_ability_cooldown_timer_name_exceeding_22_chars", 4);
        let fired_alt = cooldown_ready("alt", 2);
        if fired_long_name {
            set_var("long_fires", get_var("long_fires", 0) + 1);
        }
        if fired_alt {
            set_var("alt_fires", get_var("alt_fires", 0) + 1);
        }
        set_var("last_long", fired_long_name);
        set_var("last_alt", fired_alt);
    "#;
    let script_b = r#"
        let fired_alt = cooldown_ready("alt", 3);
        if fired_alt {
            set_var("alt_fires", get_var("alt_fires", 0) + 1);
        }
        set_var("last_alt", fired_alt);
    "#;

    let build_scene = || {
        let mut entities = BTreeMap::new();
        entities.insert(
            ENTITY_A.into(),
            EntityDef {
                label: "EntityA".into(),
                parent: None,
                components: BTreeMap::from([
                    (engine_model::TRANSFORM.into(), json!(Transform::default())),
                    (
                        SCRIPT.into(),
                        json!({ "enabled": true, "source": script_a, "fuel_limit": 2048 }),
                    ),
                ]),
            },
        );
        entities.insert(
            ENTITY_B.into(),
            EntityDef {
                label: "EntityB".into(),
                parent: None,
                components: BTreeMap::from([
                    (engine_model::TRANSFORM.into(), json!(Transform::default())),
                    (
                        SCRIPT.into(),
                        json!({ "enabled": true, "source": script_b, "fuel_limit": 2048 }),
                    ),
                ]),
            },
        );
        Scene {
            schema_version: 1,
            id: SCENE_ID.into(),
            label: "Wave 28 Cooldowns".into(),
            entities,
        }
    };

    let make_engine = || {
        let mut b = EngineBuilder::new();
        b.add_plugin(FeaturesPlugin).unwrap();
        b.add_plugin(ScriptPlugin).unwrap();
        b.build(build_scene(), 1).unwrap()
    };

    let mut eng = make_engine();
    // Tick 1: first tick fires all cooldowns (long=true, alt_a=true, alt_b=true).
    eng.step(InputState::default()).unwrap();
    let s1 = eng.world().resource::<ScriptState>().unwrap().clone();
    assert!(s1.last_errors.is_empty(), "{:?}", s1.last_errors);
    assert_eq!(
        s1.entity_vars[ENTITY_A]["last_long"],
        ScriptValue::Bool(true)
    );
    assert_eq!(
        s1.entity_vars[ENTITY_A]["last_alt"],
        ScriptValue::Bool(true)
    );
    assert_eq!(
        s1.entity_vars[ENTITY_B]["last_alt"],
        ScriptValue::Bool(true)
    );

    // Tick 2: blocked for all (long needs 4, alt_a needs 2, alt_b needs 3).
    eng.step(InputState::default()).unwrap();
    let s2 = eng.world().resource::<ScriptState>().unwrap().clone();
    assert_eq!(
        s2.entity_vars[ENTITY_A]["last_long"],
        ScriptValue::Bool(false)
    );
    assert_eq!(
        s2.entity_vars[ENTITY_A]["last_alt"],
        ScriptValue::Bool(false)
    );
    assert_eq!(
        s2.entity_vars[ENTITY_B]["last_alt"],
        ScriptValue::Bool(false)
    );

    // Checkpoint mid-cooldown and restore into a brand new Engine!
    let cp = eng.checkpoint().unwrap();
    let mut restored = make_engine();
    restored.restore(cp).unwrap();

    // Tick 3: alt_a fires (tick 3 - 1 == 2), long (needs 4) & alt_b (needs 3) stay blocked.
    eng.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(
        eng.checkpoint().unwrap().checksum,
        restored.checkpoint().unwrap().checksum
    );
    let s3 = restored.world().resource::<ScriptState>().unwrap().clone();
    assert_eq!(
        s3.entity_vars[ENTITY_A]["last_long"],
        ScriptValue::Bool(false)
    );
    assert_eq!(
        s3.entity_vars[ENTITY_A]["last_alt"],
        ScriptValue::Bool(true)
    );
    assert_eq!(
        s3.entity_vars[ENTITY_B]["last_alt"],
        ScriptValue::Bool(false)
    );

    // Tick 4: alt_b fires (4 - 1 == 3), long stays blocked (4 - 1 == 3 < 4).
    eng.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    let s4 = restored.world().resource::<ScriptState>().unwrap().clone();
    assert_eq!(
        s4.entity_vars[ENTITY_A]["last_long"],
        ScriptValue::Bool(false)
    );
    assert_eq!(
        s4.entity_vars[ENTITY_B]["last_alt"],
        ScriptValue::Bool(true)
    );

    // Tick 5: long fires again (5 - 1 == 4)!
    eng.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    let s5 = restored.world().resource::<ScriptState>().unwrap().clone();
    assert_eq!(
        s5.entity_vars[ENTITY_A]["last_long"],
        ScriptValue::Bool(true)
    );
    assert_eq!(s5.entity_vars[ENTITY_A]["long_fires"], ScriptValue::Int(2));
    assert_eq!(s5.entity_vars[ENTITY_A]["alt_fires"], ScriptValue::Int(3));
    assert_eq!(s5.entity_vars[ENTITY_B]["alt_fires"], ScriptValue::Int(2));
    assert_eq!(
        eng.checkpoint().unwrap().checksum,
        restored.checkpoint().unwrap().checksum
    );

    // Reject negative interval, empty name, and oversized (>64B) name.
    let mut mock = MockHost::default();
    let oversized = format!("let x = cooldown_ready(\"{}\", 5);", "a".repeat(65));
    for bad in [
        "let x = cooldown_ready(\"dash\", -1);",
        "let x = cooldown_ready(\"\", 5);",
        oversized.as_str(),
    ] {
        let parsed = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&parsed, &mut mock, DEFAULT_SCRIPT_FUEL).unwrap_err();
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
fn wave46_script_vm_v12_visual_hud_and_ray_builtins() {
    use crate::UI;
    use crate::ui::{UiElement, UiState};
    use crate::ui_text::{UI_TEXT, UiText};
    use engine_core::{Material, Shape, Sprite};
    use engine_model::SHAPE;
    const MATERIAL: &str = "engine.material@1";
    const SPRITE: &str = "engine.sprite@1";

    const SCENE_ID: &str = "e9460000-0000-4000-8000-000000000000";
    const MESH_ENT: &str = "e9460000-0000-4000-8000-000000000001";
    const SPRITE_ENT: &str = "e9460000-0000-4000-8000-000000000002";
    const HUD_ENT: &str = "e9460000-0000-4000-8000-000000000003";
    const RICH_HUD_ENT: &str = "e9460000-0000-4000-8000-000000000004";
    const INACTIVE_HUD_ENT: &str = "e9460000-0000-4000-8000-000000000005";
    const MISSING_ENT: &str = "e9460000-0000-4000-8000-000000000099";

    let mesh_script = format!(
        r#"
        fn on_tick() {{
            set_var("color_ok", set_color(1.5, -0.2, 0.4));
            set_var("emissive_ok", set_emissive(15.0, -1.0, 2.5));
            set_var("sprite_missing", set_sprite_tint(0.5, 0.5, 0.5, 1.0));
            set_var("hud_ok", set_ui_text("{HUD_ENT}", "SCORE: 42"));
            set_var("rich_hud_ok", set_ui_text("{RICH_HUD_ENT}", "HP: 100"));
            set_var("inactive_hud_ok", set_ui_text("{INACTIVE_HUD_ENT}", "NOPE"));
            set_var("missing_hud_ok", set_ui_text("{MISSING_ENT}", "NOPE"));

            // ray_hits_sphere cases (normalized direction)
            set_var("sph_hit", ray_hits_sphere(0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 5.0, 0.0, 0.0, 1.0));
            set_var("sph_inside", ray_hits_sphere(5.2, 0.0, 0.0, 1.0, 0.0, 0.0, 5.0, 0.0, 0.0, 1.0));
            set_var("sph_surface", ray_hits_sphere(4.0, 0.0, 0.0, 1.0, 0.0, 0.0, 5.0, 0.0, 0.0, 1.0));
            set_var("sph_tangent", ray_hits_sphere(0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 5.0, 0.0, 0.0, 1.0));
            set_var("sph_miss", ray_hits_sphere(0.0, 2.0, 0.0, 1.0, 0.0, 0.0, 5.0, 0.0, 0.0, 1.0));
            set_var("sph_behind", ray_hits_sphere(0.0, 0.0, 0.0, -1.0, 0.0, 0.0, 5.0, 0.0, 0.0, 1.0));
            set_var("sph_r0_hit", ray_hits_sphere(0.0, 0.0, 0.0, 0.0, 3.0, 0.0, 0.0, 7.0, 0.0, 0.0));
            set_var("sph_r0_miss", ray_hits_sphere(0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 7.0, 0.0, 0.0));

            // ray_hits_aabb_2d cases
            set_var("box_axis_hit", ray_hits_aabb_2d(0.0, 2.0, 5.0, 0.0, 3.0, 1.0, 6.0, 4.0));
            set_var("box_diag_hit", ray_hits_aabb_2d(0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 4.0, 4.0));
            set_var("box_inside", ray_hits_aabb_2d(4.0, 2.0, 1.0, 0.0, 3.0, 1.0, 6.0, 4.0));
            set_var("box_graze", ray_hits_aabb_2d(0.0, 1.0, 1.0, 0.0, 3.0, 1.0, 6.0, 4.0));
            set_var("box_parallel_miss", ray_hits_aabb_2d(0.0, 5.0, 1.0, 0.0, 3.0, 1.0, 6.0, 4.0));
            set_var("box_behind", ray_hits_aabb_2d(0.0, 2.0, -1.0, 0.0, 3.0, 1.0, 6.0, 4.0));
            set_var("box_miss", ray_hits_aabb_2d(0.0, 0.0, 1.0, 3.0, 3.0, 1.0, 6.0, 4.0));
        }}
        "#
    );

    let sprite_script = r#"
        fn on_tick() {
            set_var("tint_ok", set_sprite_tint(1.2, -0.5, 0.25, 0.75));
            set_var("color_missing", set_color(0.2, 0.3, 0.4));
            set_var("emissive_missing", set_emissive(1.0, 1.0, 1.0));
        }
    "#;

    let mut builder = EngineBuilder::new();
    builder.add_plugin(crate::FeaturesPlugin).unwrap();
    builder.add_plugin(ScriptPlugin).unwrap();

    let texture_hash = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let scene: Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": SCENE_ID,
        "label": "Wave 46 Script VM v12",
        "entities": {
            MESH_ENT: {
                "label": "Crystal",
                "parent": null,
                "components": {
                    engine_model::TRANSFORM: {
                        "translation": [0.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    },
                    SHAPE: { "kind": "box", "color": [0.1, 0.1, 0.1] },
                    MATERIAL: { "color": [0.1, 0.1, 0.1], "roughness": 0.4, "metallic": 0.0 },
                    SCRIPT: { "source": mesh_script }
                }
            },
            SPRITE_ENT: {
                "label": "Ship",
                "parent": null,
                "components": {
                    engine_model::TRANSFORM: {
                        "translation": [1.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    },
                    SPRITE: { "texture": texture_hash, "tint": [1.0, 1.0, 1.0, 1.0] },
                    SCRIPT: { "source": sprite_script }
                }
            },
            HUD_ENT: {
                "label": "HudScore",
                "parent": null,
                "components": {
                    UI: { "kind": "text", "text": "SCORE: 0", "rect": [10.0, 10.0, 200.0, 32.0] },
                    UI_TEXT: { "spans": [] }
                }
            },
            RICH_HUD_ENT: {
                "label": "HudHp",
                "parent": null,
                "components": {
                    UI: { "kind": "text", "text": "HP: 0", "rect": [10.0, 50.0, 200.0, 32.0] },
                    UI_TEXT: {
                        "spans": [
                            { "text": "HP: 0", "color": null, "font_size": null, "bold": true, "italic": false, "underline": false },
                            { "text": " / 100", "color": null, "font_size": null, "bold": false, "italic": false, "underline": false }
                        ]
                    }
                }
            },
            INACTIVE_HUD_ENT: {
                "label": "HudHidden",
                "parent": null,
                "components": {
                    UI: { "kind": "text", "text": "KEEP", "rect": [10.0, 90.0, 200.0, 32.0] },
                    engine_core::activation::ACTIVATION: { "enabled": false }
                }
            }
        }
    }))
    .unwrap();

    // 1) Live Engine + FeaturesPlugin + ScriptPlugin run + checkpoint/restore parity.
    let mut eng = builder.build(scene, 46).unwrap();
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
    let mvars = &state.entity_vars[MESH_ENT];
    let svars = &state.entity_vars[SPRITE_ENT];

    assert_eq!(mvars["color_ok"], ScriptValue::Bool(true));
    assert_eq!(mvars["emissive_ok"], ScriptValue::Bool(true));
    assert_eq!(mvars["sprite_missing"], ScriptValue::Bool(false));
    assert_eq!(mvars["hud_ok"], ScriptValue::Bool(true));
    assert_eq!(mvars["rich_hud_ok"], ScriptValue::Bool(true));
    assert_eq!(mvars["inactive_hud_ok"], ScriptValue::Bool(false));
    assert_eq!(mvars["missing_hud_ok"], ScriptValue::Bool(false));
    assert_eq!(svars["tint_ok"], ScriptValue::Bool(true));
    assert_eq!(svars["color_missing"], ScriptValue::Bool(false));
    assert_eq!(svars["emissive_missing"], ScriptValue::Bool(false));

    // Visual & HUD component state updated and clamped cleanly.
    assert_eq!(
        restored.world().get::<Shape>(MESH_ENT).unwrap().color,
        [1.0, 0.0, 0.4]
    );
    assert_eq!(
        restored.world().get::<Material>(MESH_ENT).unwrap().color,
        [1.0, 0.0, 0.4]
    );
    assert_eq!(
        restored.world().get::<Material>(MESH_ENT).unwrap().emissive,
        [10.0, 0.0, 2.5]
    );
    assert_eq!(
        restored.world().get::<Sprite>(SPRITE_ENT).unwrap().tint,
        [1.0, 0.0, 0.25, 0.75]
    );
    assert_eq!(
        restored.world().get::<UiElement>(HUD_ENT).unwrap().text,
        "SCORE: 42"
    );
    assert_eq!(
        restored.world().get::<UiState>(HUD_ENT).unwrap().text,
        "SCORE: 42"
    );
    let rich = restored.world().get::<UiText>(RICH_HUD_ENT).unwrap();
    assert_eq!(rich.spans.len(), 1);
    assert_eq!(rich.spans[0].text, "HP: 100");
    assert_eq!(
        restored
            .world()
            .get::<UiElement>(INACTIVE_HUD_ENT)
            .unwrap()
            .text,
        "KEEP"
    );

    // Analytical ray-sphere assertions.
    assert!((mvars["sph_hit"].as_f64().unwrap() - 4.0).abs() < 1e-12);
    assert_eq!(
        mvars["sph_inside"].as_f64().unwrap().to_bits(),
        0.0_f64.to_bits()
    );
    assert_eq!(
        mvars["sph_surface"].as_f64().unwrap().to_bits(),
        0.0_f64.to_bits()
    );
    assert!((mvars["sph_tangent"].as_f64().unwrap() - 5.0).abs() < 1e-12);
    assert_eq!(mvars["sph_miss"], ScriptValue::Float(-1.0));
    assert_eq!(mvars["sph_behind"], ScriptValue::Float(-1.0));
    assert!((mvars["sph_r0_hit"].as_f64().unwrap() - 7.0).abs() < 1e-12);
    assert_eq!(mvars["sph_r0_miss"], ScriptValue::Float(-1.0));

    // Analytical ray-AABB 2D assertions.
    assert!((mvars["box_axis_hit"].as_f64().unwrap() - 3.0).abs() < 1e-12);
    assert!((mvars["box_diag_hit"].as_f64().unwrap() - libm::sqrt(8.0)).abs() < 1e-12);
    assert_eq!(
        mvars["box_inside"].as_f64().unwrap().to_bits(),
        0.0_f64.to_bits()
    );
    assert!((mvars["box_graze"].as_f64().unwrap() - 3.0).abs() < 1e-12);
    assert_eq!(mvars["box_parallel_miss"], ScriptValue::Float(-1.0));
    assert_eq!(mvars["box_behind"], ScriptValue::Float(-1.0));
    assert_eq!(mvars["box_miss"], ScriptValue::Float(-1.0));

    // 2) Validation error paths: non-finite, type/domain, and arity.
    let mut host = MockHost::default();
    host.vars.insert("nan".into(), ScriptValue::Float(f64::NAN));
    host.vars
        .insert("inf".into(), ScriptValue::Float(f64::INFINITY));
    host.vars.insert("huge".into(), ScriptValue::Float(1e308));
    host.vars.insert(
        "long_str".into(),
        ScriptValue::Str("a".repeat(MAX_SCRIPT_STRING_BYTES + 1)),
    );
    host.vars.insert(
        "ctrl_str".into(),
        ScriptValue::Str("bad\u{0000}text".into()),
    );

    for bad in [
        "let x = set_color(get_var(\"nan\"), 0.0, 0.0);",
        "let x = set_emissive(0.0, get_var(\"inf\"), 0.0);",
        "let x = set_sprite_tint(0.0, 0.0, 0.0, get_var(\"nan\"));",
        "let x = ray_hits_sphere(get_var(\"nan\"), 0.0, 0.0, 1.0, 0.0, 0.0, 2.0, 0.0, 0.0, 1.0);",
        "let x = ray_hits_sphere(0.0, 0.0, 0.0, get_var(\"huge\"), 0.0, 0.0, 2.0, 0.0, 0.0, 1.0);",
        "let x = ray_hits_aabb_2d(get_var(\"inf\"), 0.0, 1.0, 0.0, 1.0, 1.0, 2.0, 2.0);",
        "let x = ray_hits_aabb_2d(0.0, 0.0, get_var(\"huge\"), 0.0, 1.0, 1.0, 2.0, 2.0);",
    ] {
        let p = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&p, &mut host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_non_finite", "bad={bad} err={err:?}");
        assert!(used > 0);
    }

    for bad in [
        "let x = set_color(\"r\", 0.0, 0.0);",
        "let x = set_emissive(0.0, false, 0.0);",
        "let x = set_sprite_tint(0.0, 0.0, 0.0, null);",
        "let x = set_ui_text(123, \"hi\");",
        "let x = set_ui_text(\"id\", 456);",
        "let x = set_ui_text(\"id\", get_var(\"long_str\"));",
        "let x = set_ui_text(\"id\", get_var(\"ctrl_str\"));",
        "let x = ray_hits_sphere(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0);",
        "let x = ray_hits_sphere(0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, -0.5);",
        "let x = ray_hits_aabb_2d(0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 2.0, 2.0);",
        "let x = ray_hits_aabb_2d(0.0, 0.0, 1.0, 0.0, 5.0, 1.0, 2.0, 2.0);",
        "let x = ray_hits_aabb_2d(0.0, 0.0, 1.0, 0.0, 1.0, 5.0, 2.0, 2.0);",
    ] {
        let p = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&p, &mut host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_type_error", "bad={bad} err={err:?}");
        assert!(used > 0);
    }

    for bad in [
        "let x = set_color(1.0, 1.0);",
        "let x = set_emissive(1.0);",
        "let x = set_sprite_tint(1.0, 1.0, 1.0);",
        "let x = set_ui_text(\"id\");",
        "let x = ray_hits_sphere(0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0);",
        "let x = ray_hits_aabb_2d(0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 2.0);",
    ] {
        let p = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&p, &mut host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_arity_error", "bad={bad} err={err:?}");
        assert!(used > 0);
    }
}

#[test]
fn wave47_script_vm_v13_trigger_camera_shake_2d_3d_and_errors() {
    use crate::{CAMERA_SHAKE2D, CAMERA_SHAKE3D, CameraShake2d, CameraShake3d};

    const SCENE_ID: &str = "e9470000-0000-4000-8000-000000000000";
    const CAM_2D: &str = "e9470000-0000-4000-8000-000000000001";
    const CAM_3D: &str = "e9470000-0000-4000-8000-000000000002";
    const CAM_INACTIVE: &str = "e9470000-0000-4000-8000-000000000003";
    const DRIVER: &str = "e9470000-0000-4000-8000-000000000004";

    let script_src = r#"
        fn on_tick() {
            if tick() == 0 {
                set_var("zero_hit", trigger_camera_shake(0.0));
                set_var("hit_a", trigger_camera_shake(0.6));
                set_var("hit_clamped", trigger_camera_shake(2.5));
            }
        }
    "#;

    let make_engine = || {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(crate::FeaturesPlugin).unwrap();
        builder.add_plugin(ScriptPlugin).unwrap();
        let scene: Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": SCENE_ID,
            "label": "Wave 47 Trigger Camera Shake",
            "entities": {
                CAM_2D: {
                    "label": "Cam2D",
                    "parent": null,
                    "components": {
                        engine_model::TRANSFORM: {
                            "translation": [0.0, 0.0, 10.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.camera2d@1": { "height": 10.0 },
                        CAMERA_SHAKE2D: { "trauma": 0.0, "decay": 0.0, "seed": 11 }
                    }
                },
                CAM_3D: {
                    "label": "Cam3D",
                    "parent": null,
                    "components": {
                        engine_model::TRANSFORM: {
                            "translation": [0.0, 4.0, 8.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        CAMERA_SHAKE3D: { "trauma": 0.0, "decay": 0.0, "seed": 22 }
                    }
                },
                CAM_INACTIVE: {
                    "label": "CamInactive",
                    "parent": null,
                    "components": {
                        engine_model::TRANSFORM: {
                            "translation": [0.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        CAMERA_SHAKE3D: { "trauma": 0.0, "decay": 0.0, "seed": 33 },
                        engine_core::activation::ACTIVATION: { "enabled": false }
                    }
                },
                DRIVER: {
                    "label": "Driver",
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
        builder.build(scene, 47).unwrap()
    };

    let mut eng = make_engine();
    eng.step(InputState::default()).unwrap();
    let state = eng.world().resource::<ScriptState>().unwrap();
    assert!(state.last_errors.is_empty(), "{:?}", state.last_errors);
    let vars = &state.entity_vars[DRIVER];
    assert_eq!(vars["zero_hit"], ScriptValue::Bool(false));
    assert_eq!(vars["hit_a"], ScriptValue::Bool(true));
    assert_eq!(vars["hit_clamped"], ScriptValue::Bool(true));
    assert_eq!(
        eng.world().get::<CameraShake2d>(CAM_2D).unwrap().trauma,
        1.0
    );
    assert_eq!(
        eng.world().get::<CameraShake3d>(CAM_3D).unwrap().trauma,
        1.0
    );
    assert_eq!(
        eng.world()
            .get::<CameraShake3d>(CAM_INACTIVE)
            .unwrap()
            .trauma,
        0.0
    );

    // Scene with no camera shake components returns false cleanly.
    let mut empty_b = EngineBuilder::new();
    empty_b.add_plugin(ScriptPlugin).unwrap();
    let empty_scene: Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "e9470000-0000-4000-8000-000000000010",
        "label": "No Shake",
        "entities": {
            DRIVER: {
                "label": "Driver",
                "parent": null,
                "components": {
                    engine_model::TRANSFORM: {
                        "translation": [0.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    },
                    SCRIPT: { "source": "set_var(\"none\", trigger_camera_shake(0.5));" }
                }
            }
        }
    }))
    .unwrap();
    let mut empty_eng = empty_b.build(empty_scene, 1).unwrap();
    empty_eng.step(InputState::default()).unwrap();
    assert_eq!(
        empty_eng
            .world()
            .resource::<ScriptState>()
            .unwrap()
            .entity_vars[DRIVER]["none"],
        ScriptValue::Bool(false)
    );

    // Validation error paths via MockHost.
    let mut host = MockHost::default();
    host.vars.insert("nan".into(), ScriptValue::Float(f64::NAN));
    host.vars
        .insert("inf".into(), ScriptValue::Float(f64::INFINITY));
    for (src, code) in [
        (
            "let x = trigger_camera_shake(get_var(\"nan\"));",
            "script_non_finite",
        ),
        (
            "let x = trigger_camera_shake(get_var(\"inf\"));",
            "script_non_finite",
        ),
        ("let x = trigger_camera_shake(-0.1);", "script_type_error"),
        (
            "let x = trigger_camera_shake(\"hard\");",
            "script_type_error",
        ),
        ("let x = trigger_camera_shake();", "script_arity_error"),
        (
            "let x = trigger_camera_shake(0.5, 1.0);",
            "script_arity_error",
        ),
    ] {
        let p = parse_program(src).unwrap();
        let (err, used) = evaluate_program(&p, &mut host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, code, "src={src} err={err:?}");
        assert!(used > 0);
    }
}

#[test]
fn wave50_script_host_inplace_mutations_error_atomicity_and_bounded_scratch() {
    const DRIVER_A: &str = "e9500000-0000-4000-8000-000000000001";
    const DRIVER_B: &str = "e9500000-0000-4000-8000-000000000002";
    const TARGET: &str = "e9500000-0000-4000-8000-000000000003";
    const ERR_ENT: &str = "e9500000-0000-4000-8000-000000000004";

    let build_scene = || -> Scene {
        serde_json::from_value(json!({
            "schema_version": 1,
            "id": "e9500000-0000-4000-8000-000000000000",
            "label": "Wave50 Script Host Perf",
            "entities": {
                DRIVER_A: {
                    "label": "Runner_A",
                    "parent": null,
                    "components": {
                        engine_model::TRANSFORM: {
                            "translation": [0.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.material@1": {
                            "color": [0.2, 0.3, 0.4],
                            "roughness": 0.5,
                            "metallic": 0.0,
                            "emissive": [0.0, 0.0, 0.0]
                        },
                        "engine.sprite@1": {
                            "texture": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                            "size": [1.0, 1.0],
                            "tint": [1.0, 1.0, 1.0, 1.0]
                        },
                        SCRIPT: {
                            "source": r#"
                                let n = tick();
                                translate(0.25, 0.0, 0.0);
                                set_rotation(0.1 * n);
                                set_rotation_euler(0.05, 0.1 * n, 0.0);
                                set_scale(1.0 + 0.01 * n, 1.0, 1.0);
                                set_color(0.5, 0.6, 0.7);
                                set_emissive(0.1, 0.2, 0.3);
                                set_sprite_tint(0.9, 0.8, 0.7, 1.0);
                                set_entity_pos("e9500000-0000-4000-8000-000000000003", 5.0, 0.0, 0.0);
                                look_at(5.0, 0.0, 0.0);
                                set_var("cnt", entity_count());
                                set_var("near", find_nearest_entity("Target_", 20.0));
                                set_var("in_rad", count_entities_in_radius(5.0, 0.0, 0.0, 1.0));
                                set_var("found", find_entity_in_radius(5.0, 0.0, 0.0, 1.0, 0));
                                set_var("with_mat", find_nearest_with_component("engine.material@1", 20.0));
                            "#
                        }
                    }
                },
                DRIVER_B: {
                    "label": "Runner_B",
                    "parent": null,
                    "components": {
                        engine_model::TRANSFORM: {
                            "translation": [2.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        SCRIPT: {
                            "source": r#"
                                let t = tick();
                                set_pos(2.0 + 0.1 * t, 0.0, 0.0);
                                if t >= 3 {
                                    despawn_self();
                                }
                            "#
                        }
                    }
                },
                TARGET: {
                    "label": "Target_One",
                    "parent": null,
                    "components": {
                        engine_model::TRANSFORM: {
                            "translation": [4.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.material@1": {
                            "color": [0.8, 0.2, 0.2],
                            "roughness": 0.5,
                            "metallic": 0.0,
                            "emissive": [0.0, 0.0, 0.0]
                        }
                    }
                },
                ERR_ENT: {
                    "label": "ErrorGuard",
                    "parent": null,
                    "components": {
                        engine_model::TRANSFORM: {
                            "translation": [1.0, 2.0, 3.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        SCRIPT: {
                            "source": "translate(1000000.0, 0.0, 0.0);"
                        }
                    }
                }
            }
        }))
        .unwrap()
    };

    let run_once = || -> (String, ScriptState, Transform, Transform) {
        let mut b = EngineBuilder::new();
        b.add_plugin(FeaturesPlugin).unwrap();
        b.add_plugin(ScriptPlugin).unwrap();
        let mut eng = b.build(build_scene(), 1).unwrap();
        // Warmup 2 ticks so steady-state scratch stabilizes, then advance through despawn and beyond.
        eng.advance(2, InputState::default()).unwrap();
        let caps_after_warmup = host::script_step_scratch_caps();
        eng.advance(8, InputState::default()).unwrap();
        let caps_after_steady = host::script_step_scratch_caps();
        assert_eq!(caps_after_steady, caps_after_warmup);

        let state = eng.world().resource::<ScriptState>().unwrap().clone();
        let driver_a_tf = eng.world().get::<Transform>(DRIVER_A).unwrap().clone();
        let err_ent_tf = eng.world().get::<Transform>(ERR_ENT).unwrap().clone();
        (eng.state_hash().unwrap(), state, driver_a_tf, err_ent_tf)
    };

    let (hash1, state1, driver_tf1, err_tf1) = run_once();
    let (hash2, state2, driver_tf2, err_tf2) = run_once();

    // Bit-exact determinism across independent runs.
    assert_eq!(hash1, hash2);
    assert_eq!(state1, state2);
    assert_eq!(driver_tf1, driver_tf2);
    assert_eq!(err_tf1, err_tf2);

    // Error atomicity: invalid translate left ERR_ENT's Transform completely untouched.
    assert_eq!(err_tf1.translation, [1.0, 2.0, 3.0]);
    assert!(
        state1.last_errors.iter().any(|e| e.entity_id == ERR_ENT),
        "expected error recorded for ERR_ENT: {:?}",
        state1.last_errors
    );

    // DRIVER_B despawned on tick 3 => pruned from steady-state last_fuel_used.
    assert!(state1.last_fuel_used.contains_key(DRIVER_A));
    assert!(!state1.last_fuel_used.contains_key(DRIVER_B));

    // Spatial queries & in-place mutations took effect cleanly.
    assert!(
        !state1.last_errors.iter().any(|e| e.entity_id == DRIVER_A),
        "unexpected DRIVER_A errors: {:?}",
        state1.last_errors
    );
    let vars = &state1.entity_vars[DRIVER_A];
    assert_eq!(vars["cnt"], ScriptValue::Int(3));
    assert_eq!(vars["near"], ScriptValue::Str(TARGET.into()));
    assert_eq!(vars["in_rad"], ScriptValue::Int(1));
    assert_eq!(vars["found"], ScriptValue::Str(TARGET.into()));
    assert_eq!(vars["with_mat"], ScriptValue::Str(TARGET.into()));
    assert!((driver_tf1.translation[0] - 2.5).abs() < 1e-4);
}
