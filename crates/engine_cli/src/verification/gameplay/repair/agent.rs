//! Deterministic, local repair proposals. External agents can provide values
//! through the same queue. A rejected attempt may produce a new counterexample,
//! so keep learning from the candidate that actually generated each failure.
use super::*;
use std::collections::{BTreeSet, VecDeque};

pub(super) struct Agent<'a> {
    target: &'a Target,
    queue: VecDeque<(&'static str, Value)>,
    seen: BTreeSet<String>,
}

impl<'a> Agent<'a> {
    pub fn new(repair: &'a Repair, original: &Value, detail: &Value) -> Result<Self, CliError> {
        let mut agent = Self {
            target: &repair.target,
            queue: VecDeque::new(),
            seen: BTreeSet::from([json_digest(original)?]),
        };
        for value in &repair.proposals {
            agent.offer("proposal", value.clone())?;
        }
        agent.learn(original, detail)?;
        Ok(agent)
    }

    fn offer(&mut self, origin: &'static str, value: Value) -> Result<(), CliError> {
        if self.queue.len() < 32
            && json_byte_len(&value)? <= MAX_VALUE
            && self.seen.insert(json_digest(&value)?)
        {
            self.queue.push_back((origin, value));
        }
        Ok(())
    }

    pub fn next(&mut self) -> Option<(&'static str, Value)> {
        self.queue.pop_front()
    }

    pub fn learn(&mut self, candidate: &Value, detail: &Value) -> Result<(), CliError> {
        let row = &detail["assertion"];
        let (Some(path), Some(op), Some(expected), Some(actual)) = (
            row["path"].as_str(),
            row["op"].as_str(),
            row.get("expected"),
            row.get("actual"),
        ) else {
            return Ok(());
        };
        if row["actual_exists"] != true || row["other_exists"] == false || !row["numeric"].is_null()
        {
            return Ok(());
        }
        if self.target.is_script() {
            if let (Some(source), Some(global)) = (
                candidate.as_str(),
                path.strip_prefix("/resources/engine.script_state@1/globals/"),
            ) {
                self.script(source, global, op, expected, actual)?;
            }
        } else if candidate.is_number() {
            // Prefer an exact authored value for the field itself. Computing
            // a delta from its f32 snapshot can introduce rounding noise into
            // the scene even though both proposals pass the same simulation.
            if matches!(op, "eq" | "gte" | "lte")
                && expected.is_number()
                && path == self.target.snapshot_path()
            {
                self.offer("numeric", expected.clone())?;
            }
            if let (Some(before), Some(now), Some(goal)) =
                (candidate.as_f64(), actual.as_f64(), goal(op, expected))
            {
                for value in [before + (goal - now), goal] {
                    if let Some(number) = number(value) {
                        self.offer("numeric", number)?;
                    }
                }
            }
        } else if op == "eq"
            && ((candidate.is_boolean() && expected.is_boolean())
                || (candidate.is_string() && expected.is_string()))
        {
            self.offer("expected", expected.clone())?;
        }
        Ok(())
    }

    /// A renderer check may justify restoring a hidden label or a minimum
    /// size. Leave aesthetic choices and arbitrary script changes to proposals.
    pub fn screen(&mut self, current: &Value, failure: &Value) -> Result<(), CliError> {
        if self.target.component != "engine.ui@1" {
            return Ok(());
        }
        for point in failure["checkpoints"].as_array().into_iter().flatten() {
            for check in point["checks"].as_array().into_iter().flatten() {
                let rule = &check["rule"];
                if check["passed"] == true || rule["entity"] != self.target.entity {
                    continue;
                }
                match self.target.pointer.as_str() {
                    "/visible" if current == false && check["visible_pixels"] == 0 => {
                        self.offer("visibility", json!(true))?;
                    }
                    "/font_size"
                        if rule["kind"] == "readable"
                            && current.is_number()
                            && current.as_f64() < rule["min_font_px"].as_f64() =>
                    {
                        self.offer("font_size", rule["min_font_px"].clone())?;
                    }
                    _ => (),
                }
            }
        }
        Ok(())
    }

    // Only consider standalone calls with a literal global and a numeric
    // literal operand. Do not try to parse arbitrary expressions or comments.
    fn script(
        &mut self,
        source: &str,
        name: &str,
        op: &str,
        expected: &Value,
        actual: &Value,
    ) -> Result<(), CliError> {
        if name.is_empty() || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
            return Ok(());
        }
        let (Some(bound), Some(now), Some(goal_value)) =
            (goal(op, expected), actual.as_f64(), expected.as_f64())
        else {
            return Ok(());
        };
        let Some(limit) = number(bound) else {
            return Ok(());
        };
        let mut offset = 0;
        for line in source.split_inclusive('\n') {
            let trimmed = line.trim();
            let start = offset + line.len() - line.trim_start().len();
            offset += line.len();
            let (call, add) = if let Some(call) = trimmed.strip_prefix("game_add(") {
                (call, true)
            } else if let Some(call) = trimmed.strip_prefix("game_set(") {
                (call, false)
            } else {
                continue;
            };
            let Some((key, operand)) = call.strip_suffix(");").and_then(|s| s.split_once(','))
            else {
                continue;
            };
            if key.trim() != format!("\"{name}\"") {
                continue;
            }
            let Ok(delta) = operand.trim().parse::<f64>() else {
                continue;
            };
            if !delta.is_finite() {
                continue;
            }
            // Spend a small attempt budget on the offending write first.
            // Preserve valid initializers and updates toward the allowed range.
            let already_safe = match (op, add) {
                ("gt" | "gte", true) => delta >= 0.0,
                ("lt" | "lte", true) => delta <= 0.0,
                ("gte", false) => delta >= goal_value,
                ("gt", false) => delta > goal_value,
                ("lte", false) => delta <= goal_value,
                ("lt", false) => delta < goal_value,
                _ => false,
            };
            if already_safe {
                continue;
            }
            let replace = |text: String| {
                let mut proposal = source.to_owned();
                proposal.replace_range(start..start + trimmed.len(), &text);
                Value::String(proposal)
            };
            if add && op != "eq" {
                let clamp = if matches!(op, "gt" | "gte") {
                    "max"
                } else {
                    "min"
                };
                let update = format!("game_get({key}, 0) + ({})", operand.trim());
                self.offer(
                    "bounded_update",
                    replace(format!("game_set({key}, {clamp}({limit}, {update}));")),
                )?;
            }
            if let Some(value) = number(if add { delta + (bound - now) } else { bound }) {
                let function = if add { "game_add" } else { "game_set" };
                self.offer(
                    "script_literal",
                    replace(format!("{function}({key}, {value});")),
                )?;
            }
            if self.queue.len() >= 32 {
                break;
            }
        }
        Ok(())
    }
}

fn goal(op: &str, expected: &Value) -> Option<f64> {
    let n = expected.as_f64()?;
    match op {
        "gt" => Some(n + 1.0),
        "lt" => Some(n - 1.0),
        "eq" | "gte" | "lte" => Some(n),
        _ => None,
    }
}

fn number(n: f64) -> Option<Value> {
    if !n.is_finite() || n.abs() > 9_007_199_254_740_991.0 {
        return None;
    }
    Some(if n.fract() == 0.0 {
        json!(n as i64)
    } else {
        json!(n)
    })
}
