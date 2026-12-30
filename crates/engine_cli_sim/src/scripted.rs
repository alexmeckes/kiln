//! Authored input bindings and literal script references. These are static
//! observations, not a claim that a particular code path will execute.
use engine_features::script_vm::{Expr, Stmt, parse_program};
use engine_model::Scene;
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Default)]
pub struct ScriptReferences {
    pub bindings: BTreeSet<String>,
    pub reads: BTreeSet<String>,
    pub globals: BTreeSet<String>,
}

impl ScriptReferences {
    pub fn for_scene(scene: &Scene) -> Self {
        let mut result = Self::default();
        for entity in scene.entities.values() {
            result.observe(
                entity.components.get(engine_features::INPUT_MAP),
                entity.components.get(engine_features::SCRIPT),
            );
        }
        result
    }

    pub fn observe(&mut self, input: Option<&Value>, script: Option<&Value>) {
        if let Some(bindings) = input.and_then(|map| map.get("bindings")?.as_array()) {
            for name in bindings.iter().filter_map(|b| b.get("action")?.as_str()) {
                if !name.is_empty() && name.len() <= 96 {
                    self.bindings.insert(name.to_owned());
                }
            }
        }
        // Keep context useful even if a script is currently being edited.
        let Some(source) = script.and_then(|s| s.get("source")?.as_str()) else {
            return;
        };
        if source.len() > engine_features::script_vm::MAX_SCRIPT_SOURCE_BYTES {
            return;
        }
        let Ok(program) = parse_program(source) else {
            return;
        };
        let mut statements: Vec<_> = program
            .statements
            .iter()
            .chain(program.functions.iter().flat_map(|function| &function.body))
            .collect();
        let mut expressions = Vec::new();
        while let Some(statement) = statements.pop() {
            match statement {
                Stmt::Let { value, .. }
                | Stmt::Assign { value, .. }
                | Stmt::Expr(value, _)
                | Stmt::Return(Some(value), _) => expressions.push(value),
                Stmt::If {
                    cond,
                    then_branch,
                    else_branch,
                    ..
                } => {
                    expressions.push(cond);
                    statements.extend(then_branch);
                    statements.extend(else_branch.iter().flatten());
                }
                Stmt::While { cond, body, .. } => {
                    expressions.push(cond);
                    statements.extend(body);
                }
                Stmt::ForRange {
                    start, end, body, ..
                } => {
                    expressions.extend([start, end]);
                    statements.extend(body);
                }
                Stmt::Break(_) | Stmt::Continue(_) | Stmt::Return(None, _) => {}
            }
        }
        while let Some(expr) = expressions.pop() {
            match expr {
                Expr::Unary { expr, .. } | Expr::Field { target: expr, .. } => {
                    expressions.push(expr)
                }
                Expr::Binary { left, right, .. } => {
                    expressions.push(left);
                    expressions.push(right);
                }
                Expr::Call { callee, args, .. } => {
                    expressions.extend(args);
                    let (set, count) = match callee.as_str() {
                        "game_set" | "set_global" | "game_add" => (&mut self.globals, 1),
                        "input_axis" | "get_input_axis" => (&mut self.reads, 2),
                        "input_down" | "input_pressed" | "action_pressed" | "is_pressed"
                        | "action_value" => (&mut self.reads, 1),
                        _ => continue,
                    };
                    for arg in args.iter().take(count) {
                        if let Expr::Str(name, _) = arg
                            && !name.is_empty()
                            && name.len() <= 96
                        {
                            set.insert(name.clone());
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

#[test]
fn references_follow_calls_in_functions_and_ignore_comments_and_dynamic_names() {
    let mut refs = ScriptReferences::default();
    let script = serde_json::json!({"source":r#"
        // input_pressed("unused") and game_set("never", 1)
        fn steering() { return input_axis ("west", "east"); }
        let key = "dynamic";
        if input_down(key) || input_pressed ("go") {
            set_global("direction", steering() + action_value("trim"));
        }
    "#});
    let input = serde_json::json!({"bindings":[{"action":"go"},{"action":"bound"}]});
    refs.observe(Some(&input), Some(&script));
    assert_eq!(refs.bindings, ["bound", "go"].map(String::from).into());
    assert_eq!(
        refs.reads,
        ["east", "go", "trim", "west"].map(String::from).into()
    );
    assert_eq!(refs.globals, ["direction".into()].into());
}
