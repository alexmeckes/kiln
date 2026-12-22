//! Statement/expression evaluation, operator dispatch, user function calls,
//! enum-dispatched builtin routing, and argument validation helpers for `engine.script@1`.

use super::{EvalError, Evaluator, Flow, ScriptHost, VmValue};
use crate::script_vm::compiler::{CallTarget, CompiledFn, ExprId, FieldKind, IRExpr, IRStmt};
use crate::script_vm::parser::{BinOp, Span, UnaryOp};
use crate::script_vm::{MAX_CALL_DEPTH, MAX_SCRIPT_STRING_BYTES};

impl<'a, 'b, H: ScriptHost> Evaluator<'a, 'b, H> {
    #[inline]
    pub(super) fn exec_stmts(&mut self, stmts: &'a [IRStmt]) -> Result<Flow, EvalError> {
        for stmt in stmts {
            let flow = self.exec_stmt(stmt)?;
            if !matches!(flow, Flow::None) {
                return Ok(flow);
            }
        }
        Ok(Flow::None)
    }

    fn exec_stmt(&mut self, stmt: &'a IRStmt) -> Result<Flow, EvalError> {
        match stmt {
            IRStmt::Let { slot, value, span } => {
                self.consume_fuel(1, Some(*span))?;
                let val = self.eval_expr(*value)?;
                self.set_slot(*slot, val);
                Ok(Flow::None)
            }
            IRStmt::Assign { slot, value, span } => {
                self.consume_fuel(1, Some(*span))?;
                let val = self.eval_expr(*value)?;
                self.set_slot(*slot, val);
                Ok(Flow::None)
            }
            IRStmt::AssignUnknown {
                name_str,
                value,
                span,
            } => {
                self.consume_fuel(1, Some(*span))?;
                let _ = self.eval_expr(*value)?;
                Err(EvalError::new(
                    "script_unknown_ident",
                    format!(
                        "cannot assign to undeclared variable '{}'",
                        self.program.str_at(*name_str)
                    ),
                    Some(*span),
                ))
            }
            IRStmt::If {
                cond,
                then_branch,
                else_branch,
                span,
            } => {
                self.consume_fuel(1, Some(*span))?;
                let cond_val = self.eval_expr(*cond)?;
                let truthy = cond_val.as_bool().ok_or_else(|| {
                    EvalError::type_error(
                        format!("'if' condition must be bool, got {}", cond_val.type_name()),
                        Some(self.program.expr_span(*cond)),
                    )
                })?;
                if truthy {
                    self.exec_stmts(then_branch)
                } else if let Some(else_stmts) = else_branch {
                    self.exec_stmts(else_stmts)
                } else {
                    Ok(Flow::None)
                }
            }
            IRStmt::While { cond, body, span } => {
                self.consume_fuel(1, Some(*span))?;
                self.loop_depth += 1;
                let result = (|| {
                    loop {
                        self.consume_fuel(1, Some(*span))?;
                        let cond_val = self.eval_expr(*cond)?;
                        let truthy = cond_val.as_bool().ok_or_else(|| {
                            EvalError::type_error(
                                format!(
                                    "'while' condition must be bool, got {}",
                                    cond_val.type_name()
                                ),
                                Some(self.program.expr_span(*cond)),
                            )
                        })?;
                        if !truthy {
                            break;
                        }
                        match self.exec_stmts(body)? {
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
            IRStmt::ForRange {
                slot,
                start,
                end,
                inclusive,
                body,
                span,
            } => {
                self.consume_fuel(1, Some(*span))?;
                let start_val = self.eval_expr(*start)?;
                let end_val = self.eval_expr(*end)?;
                let start_i = start_val.as_i64().ok_or_else(|| {
                    EvalError::type_error(
                        format!(
                            "'for' range start must be int, got {}",
                            start_val.type_name()
                        ),
                        Some(self.program.expr_span(*start)),
                    )
                })?;
                let end_i = end_val.as_i64().ok_or_else(|| {
                    EvalError::type_error(
                        format!("'for' range end must be int, got {}", end_val.type_name()),
                        Some(self.program.expr_span(*end)),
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
                        self.set_slot(*slot, VmValue::Int(current));
                        match self.exec_stmts(body)? {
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
            IRStmt::Break(span) => {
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
            IRStmt::Continue(span) => {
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
            IRStmt::Return(expr, span) => {
                self.consume_fuel(1, Some(*span))?;
                let val = match expr {
                    Some(e) => self.eval_expr(*e)?,
                    None => VmValue::Null,
                };
                Ok(Flow::Return(val))
            }
            IRStmt::Expr(expr, span) => {
                self.consume_fuel(1, Some(*span))?;
                self.eval_expr(*expr)?;
                Ok(Flow::None)
            }
        }
    }

    fn eval_expr(&mut self, expr_id: ExprId) -> Result<VmValue, EvalError> {
        match &self.program.exprs[expr_id.0 as usize] {
            IRExpr::Null => Ok(VmValue::Null),
            &IRExpr::Bool(b) => Ok(VmValue::Bool(b)),
            &IRExpr::Int(i) => Ok(VmValue::Int(i)),
            &IRExpr::Float(f) => Ok(VmValue::Float(f)),
            &IRExpr::Str(idx) => Ok(VmValue::LitStr(idx)),
            &IRExpr::Local { slot, span } => {
                self.consume_fuel(1, Some(span))?;
                Ok(self.get_slot(slot))
            }
            &IRExpr::UnknownIdent { name_str, span } => {
                self.consume_fuel(1, Some(span))?;
                Err(EvalError::new(
                    "script_unknown_ident",
                    format!("unknown variable '{}'", self.program.str_at(name_str)),
                    Some(span),
                ))
            }
            &IRExpr::NegLitInt { value, span } => {
                self.consume_fuel(1, Some(span))?;
                Ok(VmValue::Int(value))
            }
            &IRExpr::NegLitFloat { value, span } => {
                self.consume_fuel(1, Some(span))?;
                Ok(VmValue::Float(value))
            }
            &IRExpr::NotLitBool { value, span } => {
                self.consume_fuel(1, Some(span))?;
                Ok(VmValue::Bool(value))
            }
            &IRExpr::Unary { op, expr, span } => {
                self.consume_fuel(1, Some(span))?;
                let val = self.eval_expr(expr)?;
                match op {
                    UnaryOp::Neg => match val {
                        VmValue::Int(i) => Ok(VmValue::Int(Self::checked_i64(
                            i.checked_neg(),
                            Some(span),
                        )?)),
                        VmValue::Float(f) => Ok(VmValue::Float(Self::checked_f64(-f, Some(span))?)),
                        VmValue::Vec2([x, y]) => Ok(VmValue::Vec2([
                            Self::checked_f64(-x, Some(span))?,
                            Self::checked_f64(-y, Some(span))?,
                        ])),
                        VmValue::Vec3([x, y, z]) => Ok(VmValue::Vec3([
                            Self::checked_f64(-x, Some(span))?,
                            Self::checked_f64(-y, Some(span))?,
                            Self::checked_f64(-z, Some(span))?,
                        ])),
                        other => Err(EvalError::type_error(
                            format!("cannot negate value of type {}", other.type_name()),
                            Some(span),
                        )),
                    },
                    UnaryOp::Not => match val {
                        VmValue::Bool(b) => Ok(VmValue::Bool(!b)),
                        other => Err(EvalError::type_error(
                            format!("operator '!' requires bool, got {}", other.type_name()),
                            Some(span),
                        )),
                    },
                }
            }
            &IRExpr::Binary {
                op,
                left,
                right,
                span,
            } => {
                self.consume_fuel(1, Some(span))?;
                match op {
                    BinOp::And => {
                        let lhs = self.eval_expr(left)?;
                        let lhs_b = lhs.as_bool().ok_or_else(|| {
                            EvalError::type_error(
                                format!("operator '&&' requires bool, got {}", lhs.type_name()),
                                Some(self.program.expr_span(left)),
                            )
                        })?;
                        if !lhs_b {
                            return Ok(VmValue::Bool(false));
                        }
                        let rhs = self.eval_expr(right)?;
                        let rhs_b = rhs.as_bool().ok_or_else(|| {
                            EvalError::type_error(
                                format!("operator '&&' requires bool, got {}", rhs.type_name()),
                                Some(self.program.expr_span(right)),
                            )
                        })?;
                        Ok(VmValue::Bool(rhs_b))
                    }
                    BinOp::Or => {
                        let lhs = self.eval_expr(left)?;
                        let lhs_b = lhs.as_bool().ok_or_else(|| {
                            EvalError::type_error(
                                format!("operator '||' requires bool, got {}", lhs.type_name()),
                                Some(self.program.expr_span(left)),
                            )
                        })?;
                        if lhs_b {
                            return Ok(VmValue::Bool(true));
                        }
                        let rhs = self.eval_expr(right)?;
                        let rhs_b = rhs.as_bool().ok_or_else(|| {
                            EvalError::type_error(
                                format!("operator '||' requires bool, got {}", rhs.type_name()),
                                Some(self.program.expr_span(right)),
                            )
                        })?;
                        Ok(VmValue::Bool(rhs_b))
                    }
                    _ => {
                        let lhs = self.eval_expr(left)?;
                        let rhs = self.eval_expr(right)?;
                        self.eval_binary(op, lhs, rhs, span)
                    }
                }
            }
            &IRExpr::Field {
                target,
                field,
                span,
            } => {
                self.consume_fuel(1, Some(span))?;
                let val = self.eval_expr(target)?;
                match (&val, field) {
                    (VmValue::Vec2([x, _]), FieldKind::X) => Ok(VmValue::Float(*x)),
                    (VmValue::Vec2([_, y]), FieldKind::Y) => Ok(VmValue::Float(*y)),
                    (VmValue::Vec3([x, _, _]), FieldKind::X) => Ok(VmValue::Float(*x)),
                    (VmValue::Vec3([_, y, _]), FieldKind::Y) => Ok(VmValue::Float(*y)),
                    (VmValue::Vec3([_, _, z]), FieldKind::Z) => Ok(VmValue::Float(*z)),
                    _ => {
                        let field_name = match field {
                            FieldKind::X => "x",
                            FieldKind::Y => "y",
                            FieldKind::Z => "z",
                            FieldKind::Unknown(idx) => self.program.str_at(idx),
                        };
                        Err(EvalError::type_error(
                            format!(
                                "value of type {} has no field '.{field_name}'",
                                val.type_name()
                            ),
                            Some(span),
                        ))
                    }
                }
            }
            &IRExpr::Call {
                target,
                arg_start,
                arg_len,
                span,
            } => {
                self.consume_fuel(1, Some(span))?;
                let arg_base = self.scratch.arg_stack.len();
                let start = arg_start as usize;
                let end = start + arg_len as usize;
                for idx in start..end {
                    let arg_expr = self.program.call_args[idx];
                    let val = match self.eval_expr(arg_expr) {
                        Ok(v) => v,
                        Err(err) => {
                            self.scratch.arg_stack.truncate(arg_base);
                            return Err(err);
                        }
                    };
                    self.scratch.arg_stack.push(val);
                }
                let res = self.eval_call(target, arg_base, span);
                self.scratch.arg_stack.truncate(arg_base);
                res
            }
        }
    }

    fn eval_binary(
        &self,
        op: BinOp,
        lhs: VmValue,
        rhs: VmValue,
        span: Span,
    ) -> Result<VmValue, EvalError> {
        let strings = &self.program.strings;
        match op {
            BinOp::Eq => Ok(VmValue::Bool(values_equal(&lhs, &rhs, strings))),
            BinOp::Ne => Ok(VmValue::Bool(!values_equal(&lhs, &rhs, strings))),
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let ord = compare_values(&lhs, &rhs, strings, span)?;
                let matched = match op {
                    BinOp::Lt => ord.is_lt(),
                    BinOp::Le => ord.is_le(),
                    BinOp::Gt => ord.is_gt(),
                    BinOp::Ge => ord.is_ge(),
                    _ => unreachable!(),
                };
                Ok(VmValue::Bool(matched))
            }
            BinOp::Add => match (lhs, rhs) {
                (VmValue::Int(a), VmValue::Int(b)) => Ok(VmValue::Int(Self::checked_i64(
                    a.checked_add(b),
                    Some(span),
                )?)),
                (VmValue::Float(a), VmValue::Float(b)) => {
                    Ok(VmValue::Float(Self::checked_f64(a + b, Some(span))?))
                }
                (VmValue::Int(a), VmValue::Float(b)) => Ok(VmValue::Float(Self::checked_f64(
                    (a as f64) + b,
                    Some(span),
                )?)),
                (VmValue::Float(a), VmValue::Int(b)) => Ok(VmValue::Float(Self::checked_f64(
                    a + (b as f64),
                    Some(span),
                )?)),
                (VmValue::OwnedStr(mut a), b) if b.as_str(strings).is_some() => {
                    let b_str = b.as_str(strings).unwrap();
                    if a.len() + b_str.len() > MAX_SCRIPT_STRING_BYTES {
                        return Err(EvalError::host_error(
                            format!("string concatenation exceeds {MAX_SCRIPT_STRING_BYTES} bytes"),
                            Some(span),
                        ));
                    }
                    a.push_str(b_str);
                    Ok(VmValue::OwnedStr(a))
                }
                (a, b) if a.as_str(strings).is_some() && b.as_str(strings).is_some() => {
                    let a_str = a.as_str(strings).unwrap();
                    let b_str = b.as_str(strings).unwrap();
                    let total = a_str.len() + b_str.len();
                    if total > MAX_SCRIPT_STRING_BYTES {
                        return Err(EvalError::host_error(
                            format!("string concatenation exceeds {MAX_SCRIPT_STRING_BYTES} bytes"),
                            Some(span),
                        ));
                    }
                    let mut out = String::with_capacity(total);
                    out.push_str(a_str);
                    out.push_str(b_str);
                    Ok(VmValue::OwnedStr(out))
                }
                (VmValue::Vec2([ax, ay]), VmValue::Vec2([bx, by])) => Ok(VmValue::Vec2([
                    Self::checked_f64(ax + bx, Some(span))?,
                    Self::checked_f64(ay + by, Some(span))?,
                ])),
                (VmValue::Vec3([ax, ay, az]), VmValue::Vec3([bx, by, bz])) => Ok(VmValue::Vec3([
                    Self::checked_f64(ax + bx, Some(span))?,
                    Self::checked_f64(ay + by, Some(span))?,
                    Self::checked_f64(az + bz, Some(span))?,
                ])),
                (a, b) => Err(EvalError::type_error(
                    format!("cannot add {} and {}", a.type_name(), b.type_name()),
                    Some(span),
                )),
            },
            BinOp::Sub => match (lhs, rhs) {
                (VmValue::Int(a), VmValue::Int(b)) => Ok(VmValue::Int(Self::checked_i64(
                    a.checked_sub(b),
                    Some(span),
                )?)),
                (VmValue::Float(a), VmValue::Float(b)) => {
                    Ok(VmValue::Float(Self::checked_f64(a - b, Some(span))?))
                }
                (VmValue::Int(a), VmValue::Float(b)) => Ok(VmValue::Float(Self::checked_f64(
                    (a as f64) - b,
                    Some(span),
                )?)),
                (VmValue::Float(a), VmValue::Int(b)) => Ok(VmValue::Float(Self::checked_f64(
                    a - (b as f64),
                    Some(span),
                )?)),
                (VmValue::Vec2([ax, ay]), VmValue::Vec2([bx, by])) => Ok(VmValue::Vec2([
                    Self::checked_f64(ax - bx, Some(span))?,
                    Self::checked_f64(ay - by, Some(span))?,
                ])),
                (VmValue::Vec3([ax, ay, az]), VmValue::Vec3([bx, by, bz])) => Ok(VmValue::Vec3([
                    Self::checked_f64(ax - bx, Some(span))?,
                    Self::checked_f64(ay - by, Some(span))?,
                    Self::checked_f64(az - bz, Some(span))?,
                ])),
                (a, b) => Err(EvalError::type_error(
                    format!("cannot subtract {} and {}", a.type_name(), b.type_name()),
                    Some(span),
                )),
            },
            BinOp::Mul => match (lhs, rhs) {
                (VmValue::Int(a), VmValue::Int(b)) => Ok(VmValue::Int(Self::checked_i64(
                    a.checked_mul(b),
                    Some(span),
                )?)),
                (VmValue::Float(a), VmValue::Float(b)) => {
                    Ok(VmValue::Float(Self::checked_f64(a * b, Some(span))?))
                }
                (VmValue::Int(a), VmValue::Float(b)) => Ok(VmValue::Float(Self::checked_f64(
                    (a as f64) * b,
                    Some(span),
                )?)),
                (VmValue::Float(a), VmValue::Int(b)) => Ok(VmValue::Float(Self::checked_f64(
                    a * (b as f64),
                    Some(span),
                )?)),
                (VmValue::Vec2([ax, ay]), VmValue::Vec2([bx, by])) => Ok(VmValue::Vec2([
                    Self::checked_f64(ax * bx, Some(span))?,
                    Self::checked_f64(ay * by, Some(span))?,
                ])),
                (VmValue::Vec2([ax, ay]), scalar) | (scalar, VmValue::Vec2([ax, ay]))
                    if scalar.as_f64().is_some() =>
                {
                    let s = scalar.as_f64().unwrap();
                    Ok(VmValue::Vec2([
                        Self::checked_f64(ax * s, Some(span))?,
                        Self::checked_f64(ay * s, Some(span))?,
                    ]))
                }
                (VmValue::Vec3([ax, ay, az]), VmValue::Vec3([bx, by, bz])) => Ok(VmValue::Vec3([
                    Self::checked_f64(ax * bx, Some(span))?,
                    Self::checked_f64(ay * by, Some(span))?,
                    Self::checked_f64(az * bz, Some(span))?,
                ])),
                (VmValue::Vec3([ax, ay, az]), scalar) | (scalar, VmValue::Vec3([ax, ay, az]))
                    if scalar.as_f64().is_some() =>
                {
                    let s = scalar.as_f64().unwrap();
                    Ok(VmValue::Vec3([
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
                (VmValue::Int(a), VmValue::Int(b)) => {
                    if b == 0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(VmValue::Int(Self::checked_i64(
                        a.checked_div(b),
                        Some(span),
                    )?))
                }
                (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
                    let denom = b.as_f64().unwrap();
                    if denom == 0.0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(VmValue::Float(Self::checked_f64(
                        a.as_f64().unwrap() / denom,
                        Some(span),
                    )?))
                }
                (VmValue::Vec2([ax, ay]), VmValue::Vec2([bx, by])) => {
                    if bx == 0.0 || by == 0.0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(VmValue::Vec2([
                        Self::checked_f64(ax / bx, Some(span))?,
                        Self::checked_f64(ay / by, Some(span))?,
                    ]))
                }
                (VmValue::Vec2([ax, ay]), scalar) if scalar.as_f64().is_some() => {
                    let denom = scalar.as_f64().unwrap();
                    if denom == 0.0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(VmValue::Vec2([
                        Self::checked_f64(ax / denom, Some(span))?,
                        Self::checked_f64(ay / denom, Some(span))?,
                    ]))
                }
                (VmValue::Vec3([ax, ay, az]), VmValue::Vec3([bx, by, bz])) => {
                    if bx == 0.0 || by == 0.0 || bz == 0.0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(VmValue::Vec3([
                        Self::checked_f64(ax / bx, Some(span))?,
                        Self::checked_f64(ay / by, Some(span))?,
                        Self::checked_f64(az / bz, Some(span))?,
                    ]))
                }
                (VmValue::Vec3([ax, ay, az]), scalar) if scalar.as_f64().is_some() => {
                    let denom = scalar.as_f64().unwrap();
                    if denom == 0.0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(VmValue::Vec3([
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
                (VmValue::Int(a), VmValue::Int(b)) => {
                    if b == 0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(VmValue::Int(Self::checked_i64(
                        a.checked_rem(b),
                        Some(span),
                    )?))
                }
                (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
                    let denom = b.as_f64().unwrap();
                    if denom == 0.0 {
                        return Err(EvalError::div_by_zero(Some(span)));
                    }
                    Ok(VmValue::Float(Self::checked_f64(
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

    #[inline]
    fn eval_call(
        &mut self,
        target: CallTarget,
        arg_base: usize,
        span: Span,
    ) -> Result<VmValue, EvalError> {
        match target {
            CallTarget::UserFn(fn_idx) => {
                let func = &self.program.functions[fn_idx as usize];
                self.call_user_fn(func, arg_base, span)
            }
            CallTarget::Math(builtin) => self.call_math_builtin(builtin, arg_base, span),
            CallTarget::Geometry(builtin) => self.call_geometry_builtin(builtin, arg_base, span),
            CallTarget::Entity(builtin) => self.call_entity_builtin(builtin, arg_base, span),
            CallTarget::World(builtin) => self.call_world_builtin(builtin, arg_base, span),
            CallTarget::Unknown(name_str) => Err(EvalError::new(
                "script_unknown_ident",
                format!(
                    "unknown function or builtin '{}'",
                    self.program.str_at(name_str)
                ),
                Some(span),
            )),
        }
    }

    pub(super) fn call_user_fn(
        &mut self,
        func: &'a CompiledFn,
        arg_base: usize,
        span: Span,
    ) -> Result<VmValue, EvalError> {
        let arg_count = self.scratch.arg_stack.len() - arg_base;
        let param_count = func.param_count as usize;
        if arg_count != param_count {
            return Err(EvalError::arity_error(
                self.program.str_at(func.name_str),
                &param_count.to_string(),
                arg_count,
                Some(span),
            ));
        }
        if self.call_depth >= MAX_CALL_DEPTH {
            return Err(EvalError::call_depth(Some(span)));
        }
        let saved_call_frame_base = self.call_frame_base;
        let saved_vars_len = self.scratch.var_values.len();
        let saved_loop_depth = self.loop_depth;

        self.call_depth += 1;
        self.loop_depth = 0;
        self.call_frame_base = saved_vars_len;
        self.scratch
            .var_values
            .resize(saved_vars_len + func.slot_count as usize, VmValue::Null);

        for i in 0..param_count {
            let val = std::mem::replace(&mut self.scratch.arg_stack[arg_base + i], VmValue::Null);
            self.scratch.var_values[saved_vars_len + i] = val;
        }
        self.scratch.arg_stack.truncate(arg_base);

        let outcome = self.exec_stmts(&func.body);

        self.scratch.var_values.truncate(saved_vars_len);
        self.call_frame_base = saved_call_frame_base;
        self.loop_depth = saved_loop_depth;
        self.call_depth -= 1;

        match outcome? {
            Flow::Return(val) => Ok(val),
            Flow::None => Ok(VmValue::Null),
            Flow::Break(s) | Flow::Continue(s) => Err(EvalError::new(
                "script_control_flow",
                "break/continue escaped loop",
                Some(s),
            )),
        }
    }
}

pub(super) fn values_equal(a: &VmValue, b: &VmValue, strings: &[Box<str>]) -> bool {
    match (a, b) {
        (VmValue::Null, VmValue::Null) => true,
        (VmValue::Bool(x), VmValue::Bool(y)) => x == y,
        (VmValue::Int(x), VmValue::Int(y)) => x == y,
        (VmValue::Float(x), VmValue::Float(y)) => x == y,
        (VmValue::Int(x), VmValue::Float(y)) => (*x as f64) == *y,
        (VmValue::Float(x), VmValue::Int(y)) => *x == (*y as f64),
        (VmValue::LitStr(x), VmValue::LitStr(y)) => x == y,
        (a, b) if a.as_str(strings).is_some() && b.as_str(strings).is_some() => {
            a.as_str(strings) == b.as_str(strings)
        }
        (VmValue::Vec2(x), VmValue::Vec2(y)) => x == y,
        (VmValue::Vec3(x), VmValue::Vec3(y)) => x == y,
        _ => false,
    }
}

pub(super) fn compare_values(
    a: &VmValue,
    b: &VmValue,
    strings: &[Box<str>],
    span: Span,
) -> Result<std::cmp::Ordering, EvalError> {
    match (a, b) {
        (VmValue::Int(x), VmValue::Int(y)) => Ok(x.cmp(y)),
        (x, y) if x.as_f64().is_some() && y.as_f64().is_some() => {
            Ok(x.as_f64().unwrap().total_cmp(&y.as_f64().unwrap()))
        }
        (x, y) if x.as_str(strings).is_some() && y.as_str(strings).is_some() => {
            Ok(x.as_str(strings).unwrap().cmp(y.as_str(strings).unwrap()))
        }
        _ => Err(EvalError::type_error(
            format!("cannot compare {} and {}", a.type_name(), b.type_name()),
            Some(span),
        )),
    }
}

#[inline]
pub(super) fn expect_0(name: &str, args: &[VmValue], span: Span) -> Result<(), EvalError> {
    if args.is_empty() {
        Ok(())
    } else {
        Err(EvalError::arity_error(name, "0", args.len(), Some(span)))
    }
}

#[inline]
pub(super) fn expect_1_num(name: &str, args: &[VmValue], span: Span) -> Result<f64, EvalError> {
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

#[inline]
pub(super) fn expect_2_nums(
    name: &str,
    args: &[VmValue],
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

#[inline]
pub(super) fn expect_3_nums(
    name: &str,
    args: &[VmValue],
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

#[inline]
pub(super) fn expect_4_nums(
    name: &str,
    args: &[VmValue],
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

#[inline]
pub(super) fn expect_5_nums(
    name: &str,
    args: &[VmValue],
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

#[inline]
pub(super) fn expect_n_nums<const N: usize>(
    name: &str,
    args: &[VmValue],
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

#[inline]
pub(super) fn expect_vec3_or_3_nums(
    name: &str,
    args: &[VmValue],
    span: Span,
) -> Result<[f64; 3], EvalError> {
    if args.len() == 1 {
        if let VmValue::Vec3(v) = args[0] {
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

#[inline]
pub(super) fn expect_1_str<'a>(
    name: &str,
    args: &'a [VmValue],
    strings: &'a [Box<str>],
    span: Span,
) -> Result<&'a str, EvalError> {
    if args.len() != 1 {
        return Err(EvalError::arity_error(name, "1", args.len(), Some(span)));
    }
    args[0].as_str(strings).ok_or_else(|| {
        EvalError::type_error(
            format!(
                "{name}() requires str argument, got {}",
                args[0].type_name()
            ),
            Some(span),
        )
    })
}

#[inline]
pub(super) fn expect_opt_1_str_or_self<'a>(
    name: &str,
    args: &'a [VmValue],
    strings: &'a [Box<str>],
    self_id: &'a str,
    span: Span,
) -> Result<&'a str, EvalError> {
    match args.len() {
        0 => Ok(self_id),
        1 => args[0].as_str(strings).ok_or_else(|| {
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

#[inline]
pub(super) fn expect_key_arg<'a>(
    name: &str,
    args: &'a [VmValue],
    strings: &'a [Box<str>],
    span: Span,
) -> Result<&'a str, EvalError> {
    if args.is_empty() || args.len() > 2 {
        return Err(EvalError::arity_error(
            name,
            "1 or 2",
            args.len(),
            Some(span),
        ));
    }
    args[0].as_str(strings).ok_or_else(|| {
        EvalError::type_error(
            format!("{name}() key must be str, got {}", args[0].type_name()),
            Some(span),
        )
    })
}
