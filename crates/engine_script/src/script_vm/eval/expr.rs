//! Statement/expression evaluation, operator dispatch, user function calls,
//! builtin routing, and argument validation helpers for `engine.script@1`.

use super::{EvalError, Evaluator, Flow, ScriptHost};
use crate::script_vm::parser::{BinOp, Expr, FnDef, Span, Stmt, UnaryOp};
use crate::script_vm::{MAX_CALL_DEPTH, MAX_SCRIPT_STRING_BYTES, ScriptValue, canonical_f64};

impl<'a, 'b, H: ScriptHost> Evaluator<'a, 'b, H> {
    fn exec_block(&mut self, stmts: &'a [Stmt]) -> Result<Flow, EvalError> {
        self.push_scope();
        let outcome = self.exec_stmts(stmts);
        self.pop_scope();
        outcome
    }

    pub(super) fn exec_stmts(&mut self, stmts: &'a [Stmt]) -> Result<Flow, EvalError> {
        for stmt in stmts {
            let flow = self.exec_stmt(stmt)?;
            if !matches!(flow, Flow::None) {
                return Ok(flow);
            }
        }
        Ok(Flow::None)
    }

    fn exec_stmt(&mut self, stmt: &'a Stmt) -> Result<Flow, EvalError> {
        match stmt {
            Stmt::Let { name, value, span } => {
                self.consume_fuel(1, Some(*span))?;
                let val = self.eval_expr(value)?;
                self.define_var(name.as_str(), val);
                Ok(Flow::None)
            }
            Stmt::Assign { name, value, span } => {
                self.consume_fuel(1, Some(*span))?;
                let val = self.eval_expr(value)?;
                self.assign_var(name, val, *span)?;
                Ok(Flow::None)
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
                span,
            } => {
                self.consume_fuel(1, Some(*span))?;
                let cond_val = self.eval_expr(cond)?;
                let truthy = cond_val.as_bool().ok_or_else(|| {
                    EvalError::type_error(
                        format!("'if' condition must be bool, got {}", cond_val.type_name()),
                        Some(cond.span()),
                    )
                })?;
                if truthy {
                    self.exec_block(then_branch)
                } else if let Some(else_stmts) = else_branch {
                    self.exec_block(else_stmts)
                } else {
                    Ok(Flow::None)
                }
            }
            Stmt::While { cond, body, span } => {
                self.consume_fuel(1, Some(*span))?;
                self.loop_depth += 1;
                let result = (|| {
                    loop {
                        self.consume_fuel(1, Some(*span))?;
                        let cond_val = self.eval_expr(cond)?;
                        let truthy = cond_val.as_bool().ok_or_else(|| {
                            EvalError::type_error(
                                format!(
                                    "'while' condition must be bool, got {}",
                                    cond_val.type_name()
                                ),
                                Some(cond.span()),
                            )
                        })?;
                        if !truthy {
                            break;
                        }
                        match self.exec_block(body)? {
                            Flow::None | Flow::Continue(_) => {}
                            Flow::Break(_) => break,
                            Flow::Return(v) => return Ok(Flow::Return(v)),
                        }
                    }
                    Ok(Flow::None)
                })();
                self.loop_depth -= 1;
                result
            }
            Stmt::ForRange {
                var,
                start,
                end,
                inclusive,
                body,
                span,
            } => {
                self.consume_fuel(1, Some(*span))?;
                let start_val = self.eval_expr(start)?;
                let end_val = self.eval_expr(end)?;
                let start_i = start_val.as_i64().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "'for' range start must be int, got {}",
                            start_val.type_name()
                        ),
                        Some(start.span()),
                    )
                })?;
                let end_i = end_val.as_i64().ok_or_else(|| {
                    EvalError::type_error(
                        format!("'for' range end must be int, got {}", end_val.type_name()),
                        Some(end.span()),
                    )
                })?;
                self.loop_depth += 1;
                let result = (|| {
                    let mut current = start_i;
                    loop {
                        let in_range = if *inclusive {
                            current <= end_i
                        } else {
                            current < end_i
                        };
                        if !in_range {
                            break;
                        }
                        self.consume_fuel(1, Some(*span))?;
                        self.push_scope();
                        self.define_var(var.as_str(), ScriptValue::Int(current));
                        let flow = self.exec_stmts(body);
                        self.pop_scope();
                        match flow? {
                            Flow::None | Flow::Continue(_) => {}
                            Flow::Break(_) => break,
                            Flow::Return(v) => return Ok(Flow::Return(v)),
                        }
                        if current == end_i {
                            break;
                        }
                        current = Self::checked_i64(current.checked_add(1), Some(*span))?;
                    }
                    Ok(Flow::None)
                })();
                self.loop_depth -= 1;
                result
            }
            Stmt::Break(span) => {
                self.consume_fuel(1, Some(*span))?;
                if self.loop_depth == 0 {
                    return Err(EvalError::new(
                        "script_control_flow",
                        "'break' used outside of a loop",
                        Some(*span),
                    ));
                }
                Ok(Flow::Break(*span))
            }
            Stmt::Continue(span) => {
                self.consume_fuel(1, Some(*span))?;
                if self.loop_depth == 0 {
                    return Err(EvalError::new(
                        "script_control_flow",
                        "'continue' used outside of a loop",
                        Some(*span),
                    ));
                }
                Ok(Flow::Continue(*span))
            }
            Stmt::Return(expr, span) => {
                self.consume_fuel(1, Some(*span))?;
                let val = match expr {
                    Some(e) => self.eval_expr(e)?,
                    None => ScriptValue::Null,
                };
                Ok(Flow::Return(val))
            }
            Stmt::Expr(expr, span) => {
                self.consume_fuel(1, Some(*span))?;
                self.eval_expr(expr)?;
                Ok(Flow::None)
            }
        }
    }

    fn eval_expr(&mut self, expr: &'a Expr) -> Result<ScriptValue, EvalError> {
        match expr {
            Expr::Null(_) => Ok(ScriptValue::Null),
            Expr::Bool(b, _) => Ok(ScriptValue::Bool(*b)),
            Expr::Int(i, _) => Ok(ScriptValue::Int(*i)),
            Expr::Float(f, _) => Ok(ScriptValue::Float(canonical_f64(*f))),
            Expr::Str(s, _) => Ok(ScriptValue::Str(s.clone())),
            Expr::Ident(name, span) => {
                self.consume_fuel(1, Some(*span))?;
                self.lookup_var(name, *span)
            }
            Expr::Unary { op, expr, span } => {
                self.consume_fuel(1, Some(*span))?;
                let val = self.eval_expr(expr)?;
                match op {
                    UnaryOp::Neg => match val {
                        ScriptValue::Int(i) => Ok(ScriptValue::Int(Self::checked_i64(
                            i.checked_neg(),
                            Some(*span),
                        )?)),
                        ScriptValue::Float(f) => {
                            Ok(ScriptValue::Float(Self::checked_f64(-f, Some(*span))?))
                        }
                        ScriptValue::Vec2([x, y]) => Ok(ScriptValue::Vec2([
                            Self::checked_f64(-x, Some(*span))?,
                            Self::checked_f64(-y, Some(*span))?,
                        ])),
                        ScriptValue::Vec3([x, y, z]) => Ok(ScriptValue::Vec3([
                            Self::checked_f64(-x, Some(*span))?,
                            Self::checked_f64(-y, Some(*span))?,
                            Self::checked_f64(-z, Some(*span))?,
                        ])),
                        other => Err(EvalError::type_error(
                            format!("cannot negate value of type {}", other.type_name()),
                            Some(*span),
                        )),
                    },
                    UnaryOp::Not => match val {
                        ScriptValue::Bool(b) => Ok(ScriptValue::Bool(!b)),
                        other => Err(EvalError::type_error(
                            format!("operator '!' requires bool, got {}", other.type_name()),
                            Some(*span),
                        )),
                    },
                }
            }
            Expr::Binary {
                op,
                left,
                right,
                span,
            } => {
                self.consume_fuel(1, Some(*span))?;
                match op {
                    BinOp::And => {
                        let lhs = self.eval_expr(left)?;
                        let lhs_b = lhs.as_bool().ok_or_else(|| {
                            EvalError::type_error(
                                format!("operator '&&' requires bool, got {}", lhs.type_name()),
                                Some(left.span()),
                            )
                        })?;
                        if !lhs_b {
                            return Ok(ScriptValue::Bool(false));
                        }
                        let rhs = self.eval_expr(right)?;
                        let rhs_b = rhs.as_bool().ok_or_else(|| {
                            EvalError::type_error(
                                format!("operator '&&' requires bool, got {}", rhs.type_name()),
                                Some(right.span()),
                            )
                        })?;
                        Ok(ScriptValue::Bool(rhs_b))
                    }
                    BinOp::Or => {
                        let lhs = self.eval_expr(left)?;
                        let lhs_b = lhs.as_bool().ok_or_else(|| {
                            EvalError::type_error(
                                format!("operator '||' requires bool, got {}", lhs.type_name()),
                                Some(left.span()),
                            )
                        })?;
                        if lhs_b {
                            return Ok(ScriptValue::Bool(true));
                        }
                        let rhs = self.eval_expr(right)?;
                        let rhs_b = rhs.as_bool().ok_or_else(|| {
                            EvalError::type_error(
                                format!("operator '||' requires bool, got {}", rhs.type_name()),
                                Some(right.span()),
                            )
                        })?;
                        Ok(ScriptValue::Bool(rhs_b))
                    }
                    _ => {
                        let lhs = self.eval_expr(left)?;
                        let rhs = self.eval_expr(right)?;
                        self.eval_binary(*op, lhs, rhs, *span)
                    }
                }
            }
            Expr::Field {
                target,
                field,
                span,
            } => {
                self.consume_fuel(1, Some(*span))?;
                let val = self.eval_expr(target)?;
                match (&val, field.as_str()) {
                    (ScriptValue::Vec2([x, _]), "x") => Ok(ScriptValue::Float(*x)),
                    (ScriptValue::Vec2([_, y]), "y") => Ok(ScriptValue::Float(*y)),
                    (ScriptValue::Vec3([x, _, _]), "x") => Ok(ScriptValue::Float(*x)),
                    (ScriptValue::Vec3([_, y, _]), "y") => Ok(ScriptValue::Float(*y)),
                    (ScriptValue::Vec3([_, _, z]), "z") => Ok(ScriptValue::Float(*z)),
                    _ => Err(EvalError::type_error(
                        format!("value of type {} has no field '.{field}'", val.type_name()),
                        Some(*span),
                    )),
                }
            }
            Expr::Call { callee, args, span } => {
                self.consume_fuel(1, Some(*span))?;
                let arg_base = self.scratch.arg_stack.len();
                for arg in args {
                    let val = match self.eval_expr(arg) {
                        Ok(v) => v,
                        Err(err) => {
                            self.scratch.arg_stack.truncate(arg_base);
                            return Err(err);
                        }
                    };
                    self.scratch.arg_stack.push(val);
                }
                let res = self.eval_call(callee, arg_base, *span);
                self.scratch.arg_stack.truncate(arg_base);
                res
            }
        }
    }

    fn eval_binary(
        &self,
        op: BinOp,
        lhs: ScriptValue,
        rhs: ScriptValue,
        span: Span,
    ) -> Result<ScriptValue, EvalError> {
        match op {
            BinOp::Eq => Ok(ScriptValue::Bool(values_equal(&lhs, &rhs))),
            BinOp::Ne => Ok(ScriptValue::Bool(!values_equal(&lhs, &rhs))),
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let ord = compare_values(&lhs, &rhs, span)?;
                let matched = match op {
                    BinOp::Lt => ord.is_lt(),
                    BinOp::Le => ord.is_le(),
                    BinOp::Gt => ord.is_gt(),
                    BinOp::Ge => ord.is_ge(),
                    _ => unreachable!(),
                };
                Ok(ScriptValue::Bool(matched))
            }
            BinOp::Add => match (lhs, rhs) {
                (ScriptValue::Int(a), ScriptValue::Int(b)) => Ok(ScriptValue::Int(
                    Self::checked_i64(a.checked_add(b), Some(span))?,
                )),
                (ScriptValue::Float(a), ScriptValue::Float(b)) => {
                    Ok(ScriptValue::Float(Self::checked_f64(a + b, Some(span))?))
                }
                (ScriptValue::Int(a), ScriptValue::Float(b)) => Ok(ScriptValue::Float(
                    Self::checked_f64((a as f64) + b, Some(span))?,
                )),
                (ScriptValue::Float(a), ScriptValue::Int(b)) => Ok(ScriptValue::Float(
                    Self::checked_f64(a + (b as f64), Some(span))?,
                )),
                (ScriptValue::Str(mut a), ScriptValue::Str(b)) => {
                    if a.len() + b.len() > MAX_SCRIPT_STRING_BYTES {
                        return Err(EvalError::host_error(
                            format!("string concatenation exceeds {MAX_SCRIPT_STRING_BYTES} bytes"),
                            Some(span),
                        ));
                    }
                    a.push_str(&b);
                    Ok(ScriptValue::Str(a))
                }
                (ScriptValue::Vec2([ax, ay]), ScriptValue::Vec2([bx, by])) => {
                    Ok(ScriptValue::Vec2([
                        Self::checked_f64(ax + bx, Some(span))?,
                        Self::checked_f64(ay + by, Some(span))?,
                    ]))
                }
                (ScriptValue::Vec3([ax, ay, az]), ScriptValue::Vec3([bx, by, bz])) => {
                    Ok(ScriptValue::Vec3([
                        Self::checked_f64(ax + bx, Some(span))?,
                        Self::checked_f64(ay + by, Some(span))?,
                        Self::checked_f64(az + bz, Some(span))?,
                    ]))
                }
                (a, b) => Err(EvalError::type_error(
                    format!("cannot add {} and {}", a.type_name(), b.type_name()),
                    Some(span),
                )),
            },
            BinOp::Sub => match (lhs, rhs) {
                (ScriptValue::Int(a), ScriptValue::Int(b)) => Ok(ScriptValue::Int(
                    Self::checked_i64(a.checked_sub(b), Some(span))?,
                )),
                (ScriptValue::Float(a), ScriptValue::Float(b)) => {
                    Ok(ScriptValue::Float(Self::checked_f64(a - b, Some(span))?))
                }
                (ScriptValue::Int(a), ScriptValue::Float(b)) => Ok(ScriptValue::Float(
                    Self::checked_f64((a as f64) - b, Some(span))?,
                )),
                (ScriptValue::Float(a), ScriptValue::Int(b)) => Ok(ScriptValue::Float(
                    Self::checked_f64(a - (b as f64), Some(span))?,
                )),
                (ScriptValue::Vec2([ax, ay]), ScriptValue::Vec2([bx, by])) => {
                    Ok(ScriptValue::Vec2([
                        Self::checked_f64(ax - bx, Some(span))?,
                        Self::checked_f64(ay - by, Some(span))?,
                    ]))
                }
                (ScriptValue::Vec3([ax, ay, az]), ScriptValue::Vec3([bx, by, bz])) => {
                    Ok(ScriptValue::Vec3([
                        Self::checked_f64(ax - bx, Some(span))?,
                        Self::checked_f64(ay - by, Some(span))?,
                        Self::checked_f64(az - bz, Some(span))?,
                    ]))
                }
                (a, b) => Err(EvalError::type_error(
                    format!("cannot subtract {} and {}", a.type_name(), b.type_name()),
                    Some(span),
                )),
            },
            BinOp::Mul => match (lhs, rhs) {
                (ScriptValue::Int(a), ScriptValue::Int(b)) => Ok(ScriptValue::Int(
                    Self::checked_i64(a.checked_mul(b), Some(span))?,
                )),
                (ScriptValue::Float(a), ScriptValue::Float(b)) => {
                    Ok(ScriptValue::Float(Self::checked_f64(a * b, Some(span))?))
                }
                (ScriptValue::Int(a), ScriptValue::Float(b)) => Ok(ScriptValue::Float(
                    Self::checked_f64((a as f64) * b, Some(span))?,
                )),
                (ScriptValue::Float(a), ScriptValue::Int(b)) => Ok(ScriptValue::Float(
                    Self::checked_f64(a * (b as f64), Some(span))?,
                )),
                (ScriptValue::Vec2([ax, ay]), ScriptValue::Vec2([bx, by])) => {
                    Ok(ScriptValue::Vec2([
                        Self::checked_f64(ax * bx, Some(span))?,
                        Self::checked_f64(ay * by, Some(span))?,
                    ]))
                }
                (ScriptValue::Vec2([ax, ay]), scalar) | (scalar, ScriptValue::Vec2([ax, ay]))
                    if scalar.as_f64().is_some() =>
                {
                    let s = scalar.as_f64().unwrap();
                    Ok(ScriptValue::Vec2([
                        Self::checked_f64(ax * s, Some(span))?,
                        Self::checked_f64(ay * s, Some(span))?,
                    ]))
                }
                (ScriptValue::Vec3([ax, ay, az]), ScriptValue::Vec3([bx, by, bz])) => {
                    Ok(ScriptValue::Vec3([
                        Self::checked_f64(ax * bx, Some(span))?,
                        Self::checked_f64(ay * by, Some(span))?,
                        Self::checked_f64(az * bz, Some(span))?,
                    ]))
                }
                (ScriptValue::Vec3([ax, ay, az]), scalar)
                | (scalar, ScriptValue::Vec3([ax, ay, az]))
                    if scalar.as_f64().is_some() =>
                {
                    let s = scalar.as_f64().unwrap();
                    Ok(ScriptValue::Vec3([
                        Self::checked_f64(ax * s, Some(span))?,
                        Self::checked_f64(ay * s, Some(span))?,
                        Self::checked_f64(az * s, Some(span))?,
                    ]))
                }
                (a, b) => Err(EvalError::type_error(
                    format!("cannot multiply {} and {}", a.type_name(), b.type_name()),
                    Some(span),
                )),
            },
            BinOp::Div => match (lhs, rhs) {
                (ScriptValue::Int(a), ScriptValue::Int(b)) => {
                    if b == 0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(ScriptValue::Int(Self::checked_i64(
                        a.checked_div(b),
                        Some(span),
                    )?))
                }
                (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
                    let denom = b.as_f64().unwrap();
                    if denom == 0.0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(ScriptValue::Float(Self::checked_f64(
                        a.as_f64().unwrap() / denom,
                        Some(span),
                    )?))
                }
                (ScriptValue::Vec2([ax, ay]), ScriptValue::Vec2([bx, by])) => {
                    if bx == 0.0 || by == 0.0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(ScriptValue::Vec2([
                        Self::checked_f64(ax / bx, Some(span))?,
                        Self::checked_f64(ay / by, Some(span))?,
                    ]))
                }
                (ScriptValue::Vec2([ax, ay]), scalar) if scalar.as_f64().is_some() => {
                    let denom = scalar.as_f64().unwrap();
                    if denom == 0.0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(ScriptValue::Vec2([
                        Self::checked_f64(ax / denom, Some(span))?,
                        Self::checked_f64(ay / denom, Some(span))?,
                    ]))
                }
                (ScriptValue::Vec3([ax, ay, az]), ScriptValue::Vec3([bx, by, bz])) => {
                    if bx == 0.0 || by == 0.0 || bz == 0.0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(ScriptValue::Vec3([
                        Self::checked_f64(ax / bx, Some(span))?,
                        Self::checked_f64(ay / by, Some(span))?,
                        Self::checked_f64(az / bz, Some(span))?,
                    ]))
                }
                (ScriptValue::Vec3([ax, ay, az]), scalar) if scalar.as_f64().is_some() => {
                    let denom = scalar.as_f64().unwrap();
                    if denom == 0.0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(ScriptValue::Vec3([
                        Self::checked_f64(ax / denom, Some(span))?,
                        Self::checked_f64(ay / denom, Some(span))?,
                        Self::checked_f64(az / denom, Some(span))?,
                    ]))
                }
                (a, b) => Err(EvalError::type_error(
                    format!("cannot divide {} by {}", a.type_name(), b.type_name()),
                    Some(span),
                )),
            },
            BinOp::Rem => match (lhs, rhs) {
                (ScriptValue::Int(a), ScriptValue::Int(b)) => {
                    if b == 0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(ScriptValue::Int(Self::checked_i64(
                        a.checked_rem(b),
                        Some(span),
                    )?))
                }
                (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
                    let denom = b.as_f64().unwrap();
                    if denom == 0.0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(ScriptValue::Float(Self::checked_f64(
                        libm::fmod(a.as_f64().unwrap(), denom),
                        Some(span),
                    )?))
                }
                (a, b) => Err(EvalError::type_error(
                    format!(
                        "cannot compute remainder of {} and {}",
                        a.type_name(),
                        b.type_name()
                    ),
                    Some(span),
                )),
            },
            BinOp::And | BinOp::Or => unreachable!(),
        }
    }

    fn eval_call(
        &mut self,
        callee: &str,
        arg_base: usize,
        span: Span,
    ) -> Result<ScriptValue, EvalError> {
        if let Some(func) = self.functions.get(callee) {
            return self.call_user_fn(func, arg_base, span);
        }
        self.call_builtin(callee, arg_base, span)
    }

    pub(super) fn call_user_fn(
        &mut self,
        func: &'a FnDef,
        arg_base: usize,
        span: Span,
    ) -> Result<ScriptValue, EvalError> {
        let arg_count = self.scratch.arg_stack.len() - arg_base;
        if arg_count != func.params.len() {
            return Err(EvalError::arity_error(
                &func.name,
                &func.params.len().to_string(),
                arg_count,
                Some(span),
            ));
        }
        if self.call_depth >= MAX_CALL_DEPTH {
            return Err(EvalError::call_depth(Some(span)));
        }
        let saved_call_frame_base = self.call_frame_base;
        let saved_scope_marks_len = self.scratch.scope_marks.len();
        let saved_vars_len = self.var_names.len();
        let saved_loop_depth = self.loop_depth;

        self.call_depth += 1;
        self.loop_depth = 0;
        self.call_frame_base = saved_vars_len;
        self.scratch.scope_marks.push(saved_vars_len);

        for (i, param) in func.params.iter().enumerate() {
            let val =
                std::mem::replace(&mut self.scratch.arg_stack[arg_base + i], ScriptValue::Null);
            self.define_var(param.as_str(), val);
        }
        self.scratch.arg_stack.truncate(arg_base);

        let outcome = self.exec_stmts(&func.body);

        self.var_names.truncate(saved_vars_len);
        self.scratch.var_values.truncate(saved_vars_len);
        self.scratch.scope_marks.truncate(saved_scope_marks_len);
        self.call_frame_base = saved_call_frame_base;
        self.loop_depth = saved_loop_depth;
        self.call_depth -= 1;

        match outcome? {
            Flow::Return(val) => Ok(val),
            Flow::None => Ok(ScriptValue::Null),
            Flow::Break(s) | Flow::Continue(s) => Err(EvalError::new(
                "script_control_flow",
                "break/continue escaped loop",
                Some(s),
            )),
        }
    }

    pub(super) fn call_builtin(
        &mut self,
        name: &str,
        arg_base: usize,
        span: Span,
    ) -> Result<ScriptValue, EvalError> {
        if let Some(res) = self.try_call_math_builtin(name, arg_base, span) {
            return res;
        }
        if let Some(res) = self.try_call_geometry_builtin(name, arg_base, span) {
            return res;
        }
        if let Some(res) = self.try_call_entity_builtin(name, arg_base, span) {
            return res;
        }
        if let Some(res) = self.try_call_world_builtin(name, arg_base, span) {
            return res;
        }
        Err(EvalError::new(
            "script_unknown_ident",
            format!("unknown function or builtin '{name}'"),
            Some(span),
        ))
    }
}

pub(super) fn values_equal(a: &ScriptValue, b: &ScriptValue) -> bool {
    match (a, b) {
        (ScriptValue::Null, ScriptValue::Null) => true,
        (ScriptValue::Bool(x), ScriptValue::Bool(y)) => x == y,
        (ScriptValue::Int(x), ScriptValue::Int(y)) => x == y,
        (ScriptValue::Float(x), ScriptValue::Float(y)) => x == y,
        (ScriptValue::Int(x), ScriptValue::Float(y)) => (*x as f64) == *y,
        (ScriptValue::Float(x), ScriptValue::Int(y)) => *x == (*y as f64),
        (ScriptValue::Str(x), ScriptValue::Str(y)) => x == y,
        (ScriptValue::Vec2(x), ScriptValue::Vec2(y)) => x == y,
        (ScriptValue::Vec3(x), ScriptValue::Vec3(y)) => x == y,
        _ => false,
    }
}

pub(super) fn compare_values(
    a: &ScriptValue,
    b: &ScriptValue,
    span: Span,
) -> Result<std::cmp::Ordering, EvalError> {
    match (a, b) {
        (ScriptValue::Int(x), ScriptValue::Int(y)) => Ok(x.cmp(y)),
        (x, y) if x.as_f64().is_some() && y.as_f64().is_some() => {
            Ok(x.as_f64().unwrap().total_cmp(&y.as_f64().unwrap()))
        }
        (ScriptValue::Str(x), ScriptValue::Str(y)) => Ok(x.cmp(y)),
        _ => Err(EvalError::type_error(
            format!("cannot compare {} and {}", a.type_name(), b.type_name()),
            Some(span),
        )),
    }
}

pub(super) fn expect_0(name: &str, args: &[ScriptValue], span: Span) -> Result<(), EvalError> {
    if args.is_empty() {
        Ok(())
    } else {
        Err(EvalError::arity_error(name, "0", args.len(), Some(span)))
    }
}

pub(super) fn expect_1_num(name: &str, args: &[ScriptValue], span: Span) -> Result<f64, EvalError> {
    if args.len() != 1 {
        return Err(EvalError::arity_error(name, "1", args.len(), Some(span)));
    }
    args[0].as_f64().ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() requires numeric argument, got {}",
                args[0].type_name()
            ),
            Some(span),
        )
    })
}

pub(super) fn expect_2_nums(
    name: &str,
    args: &[ScriptValue],
    span: Span,
) -> Result<(f64, f64), EvalError> {
    if args.len() != 2 {
        return Err(EvalError::arity_error(name, "2", args.len(), Some(span)));
    }
    let a = args[0].as_f64().ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() arg 1 must be numeric, got {}",
                args[0].type_name()
            ),
            Some(span),
        )
    })?;
    let b = args[1].as_f64().ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() arg 2 must be numeric, got {}",
                args[1].type_name()
            ),
            Some(span),
        )
    })?;
    Ok((a, b))
}

pub(super) fn expect_3_nums(
    name: &str,
    args: &[ScriptValue],
    span: Span,
) -> Result<(f64, f64, f64), EvalError> {
    if args.len() != 3 {
        return Err(EvalError::arity_error(name, "3", args.len(), Some(span)));
    }
    let a = args[0].as_f64().ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() arg 1 must be numeric, got {}",
                args[0].type_name()
            ),
            Some(span),
        )
    })?;
    let b = args[1].as_f64().ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() arg 2 must be numeric, got {}",
                args[1].type_name()
            ),
            Some(span),
        )
    })?;
    let c = args[2].as_f64().ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() arg 3 must be numeric, got {}",
                args[2].type_name()
            ),
            Some(span),
        )
    })?;
    Ok((a, b, c))
}

pub(super) fn expect_4_nums(
    name: &str,
    args: &[ScriptValue],
    span: Span,
) -> Result<(f64, f64, f64, f64), EvalError> {
    if args.len() != 4 {
        return Err(EvalError::arity_error(name, "4", args.len(), Some(span)));
    }
    let mut out = [0.0; 4];
    for (idx, slot) in out.iter_mut().enumerate() {
        *slot = args[idx].as_f64().ok_or_else(|| {
            EvalError::type_error(
                format!(
                    "{name}() arg {} must be numeric, got {}",
                    idx + 1,
                    args[idx].type_name()
                ),
                Some(span),
            )
        })?;
    }
    Ok((out[0], out[1], out[2], out[3]))
}

pub(super) fn expect_5_nums(
    name: &str,
    args: &[ScriptValue],
    span: Span,
) -> Result<(f64, f64, f64, f64, f64), EvalError> {
    if args.len() != 5 {
        return Err(EvalError::arity_error(name, "5", args.len(), Some(span)));
    }
    let mut out = [0.0; 5];
    for (idx, slot) in out.iter_mut().enumerate() {
        *slot = args[idx].as_f64().ok_or_else(|| {
            EvalError::type_error(
                format!(
                    "{name}() arg {} must be numeric, got {}",
                    idx + 1,
                    args[idx].type_name()
                ),
                Some(span),
            )
        })?;
    }
    Ok((out[0], out[1], out[2], out[3], out[4]))
}

pub(super) fn expect_n_nums<const N: usize>(
    name: &str,
    args: &[ScriptValue],
    span: Span,
) -> Result<[f64; N], EvalError> {
    if args.len() != N {
        return Err(EvalError::arity_error(
            name,
            &N.to_string(),
            args.len(),
            Some(span),
        ));
    }
    let mut out = [0.0; N];
    for (idx, slot) in out.iter_mut().enumerate() {
        *slot = args[idx].as_f64().ok_or_else(|| {
            EvalError::type_error(
                format!(
                    "{name}() arg {} must be numeric, got {}",
                    idx + 1,
                    args[idx].type_name()
                ),
                Some(span),
            )
        })?;
    }
    Ok(out)
}

pub(super) fn shortest_angle_delta(
    current: f64,
    target: f64,
    name: &str,
    span: Span,
) -> Result<f64, EvalError> {
    const PI: f64 = std::f64::consts::PI;
    const TAU: f64 = std::f64::consts::TAU;
    let raw = target - current;
    if !raw.is_finite() {
        return Err(EvalError::non_finite(
            format!("{name}() angle difference overflowed finite f64"),
            Some(span),
        ));
    }
    let mut diff = raw - libm::floor((raw + PI) / TAU) * TAU;
    if diff <= -PI {
        diff += TAU;
    }
    if diff > PI {
        diff -= TAU;
    }
    Ok(diff)
}

pub(super) fn expect_vec3_or_3_nums(
    name: &str,
    args: &[ScriptValue],
    span: Span,
) -> Result<[f64; 3], EvalError> {
    if args.len() == 1 {
        if let ScriptValue::Vec3(v) = args[0] {
            return Ok(v);
        }
        return Err(EvalError::type_error(
            format!(
                "{name}() single argument must be vec3, got {}",
                args[0].type_name()
            ),
            Some(span),
        ));
    }
    let (x, y, z) = expect_3_nums(name, args, span)?;
    Ok([x, y, z])
}

pub(super) fn expect_1_str<'a>(
    name: &str,
    args: &'a [ScriptValue],
    span: Span,
) -> Result<&'a str, EvalError> {
    if args.len() != 1 {
        return Err(EvalError::arity_error(name, "1", args.len(), Some(span)));
    }
    args[0].as_str().ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() requires str argument, got {}",
                args[0].type_name()
            ),
            Some(span),
        )
    })
}

pub(super) fn expect_opt_1_str_or_self<'a>(
    name: &str,
    args: &'a [ScriptValue],
    self_id: &'a str,
    span: Span,
) -> Result<&'a str, EvalError> {
    match args.len() {
        0 => Ok(self_id),
        1 => args[0].as_str().ok_or_else(|| {
            EvalError::type_error(
                format!(
                    "{name}() entity_id must be str, got {}",
                    args[0].type_name()
                ),
                Some(span),
            )
        }),
        got => Err(EvalError::arity_error(name, "0 or 1", got, Some(span))),
    }
}

pub(super) fn expect_key_and_opt_default<'a>(
    name: &str,
    args: &'a [ScriptValue],
    span: Span,
) -> Result<(&'a str, ScriptValue), EvalError> {
    if args.is_empty() || args.len() > 2 {
        return Err(EvalError::arity_error(
            name,
            "1 or 2",
            args.len(),
            Some(span),
        ));
    }
    let key = args[0].as_str().ok_or_else(|| {
        EvalError::type_error(
            format!("{name}() key must be str, got {}", args[0].type_name()),
            Some(span),
        )
    })?;
    let default = args.get(1).cloned().unwrap_or(ScriptValue::Null);
    Ok((key, default))
}
