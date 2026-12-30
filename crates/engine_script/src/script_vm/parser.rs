//! Zero-dependency lexer and recursive-descent parser for `engine.script@1`.
//!
//! Produces a compact AST with 1-based `(line, col)` spans and strict nesting
//! depth limits (`MAX_AST_DEPTH`, `MAX_EXPR_DEPTH`) so malformed or adversarial scripts fail cleanly
//! during scene validation.

use super::bytecode::{BytecodeProgram, compile_bytecode};
use super::compiler::compile_program;
use super::{
    MAX_AST_DEPTH, MAX_CALL_ARGS, MAX_EXPR_DEPTH, MAX_SAFE_INT, MAX_SCRIPT_SOURCE_BYTES,
    MAX_SCRIPT_STRING_BYTES,
};
use engine_core::effects::Effects;
use std::fmt;

/// 1-based source position recorded on AST nodes and syntax diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub line: u32,
    pub col: u32,
}

/// Syntax diagnostic with exact 1-based line and column coordinates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub line: u32,
    pub col: u32,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "script syntax error at {}:{}: {}",
            self.line, self.col, self.message
        )
    }
}

impl std::error::Error for ParseError {}

/// Parsed script module: hoisted top-level functions plus ordered top-level statements.
#[derive(Clone, Debug)]
pub struct Program {
    pub functions: Vec<FnDef>,
    pub statements: Vec<Stmt>,
    pub(crate) bytecode: BytecodeProgram,
}

impl PartialEq for Program {
    fn eq(&self, other: &Self) -> bool {
        self.functions == other.functions && self.statements == other.statements
    }
}

/// User-defined function declaration (`fn name(a, b) { ... }`).
#[derive(Clone, Debug, PartialEq)]
pub struct FnDef {
    pub name: String,
    pub params: Vec<String>,
    pub body: Vec<Stmt>,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stmt {
    Let {
        name: String,
        value: Expr,
        span: Span,
    },
    Assign {
        name: String,
        value: Expr,
        span: Span,
    },
    If {
        cond: Expr,
        then_branch: Vec<Stmt>,
        else_branch: Option<Vec<Stmt>>,
        span: Span,
    },
    While {
        cond: Expr,
        body: Vec<Stmt>,
        span: Span,
    },
    ForRange {
        var: String,
        start: Expr,
        end: Expr,
        inclusive: bool,
        body: Vec<Stmt>,
        span: Span,
    },
    Break(Span),
    Continue(Span),
    Return(Option<Expr>, Span),
    Expr(Expr, Span),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Null(Span),
    Bool(bool, Span),
    Int(i64, Span),
    Float(f64, Span),
    Str(String, Span),
    Ident(String, Span),
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
        span: Span,
    },
    Binary {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
        span: Span,
    },
    Field {
        target: Box<Expr>,
        field: String,
        span: Span,
    },
    Call {
        callee: String,
        args: Vec<Expr>,
        span: Span,
    },
}

impl Expr {
    pub fn span(&self) -> Span {
        match self {
            Self::Null(s)
            | Self::Bool(_, s)
            | Self::Int(_, s)
            | Self::Float(_, s)
            | Self::Str(_, s)
            | Self::Ident(_, s)
            | Self::Unary { span: s, .. }
            | Self::Binary { span: s, .. }
            | Self::Field { span: s, .. }
            | Self::Call { span: s, .. } => *s,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum TokenKind {
    // Keywords
    Let,
    If,
    Else,
    While,
    For,
    In,
    Fn,
    Return,
    Break,
    Continue,
    True,
    False,
    Null,
    // Literals & identifiers
    Ident(String),
    Int(i64),
    Float(f64),
    Str(String),
    // Delimiters & punctuation
    LParen,
    RParen,
    LBrace,
    RBrace,
    Comma,
    Semicolon,
    Dot,
    DotDot,
    DotDotEq,
    // Operators
    Assign,
    PlusAssign,
    MinusAssign,
    StarAssign,
    SlashAssign,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    EqEq,
    BangEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    AndAnd,
    OrOr,
    Bang,
    Eof,
}

#[derive(Clone, Debug)]
struct Token {
    kind: TokenKind,
    span: Span,
}

fn lex(source: &str, policy: &mut Option<Effects>) -> Result<Vec<Token>, ParseError> {
    if source.len() > MAX_SCRIPT_SOURCE_BYTES {
        return Err(ParseError {
            line: 1,
            col: 1,
            message: format!("script source exceeds maximum of {MAX_SCRIPT_SOURCE_BYTES} bytes"),
        });
    }
    let bytes = source.as_bytes();
    let mut i = 0usize;
    let mut line = 1u32;
    let mut col = 1u32;
    let mut tokens = Vec::new();

    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b' ' | b'\t' | b'\r' => {
                i += 1;
                col += 1;
            }
            b'\n' => {
                i += 1;
                line += 1;
                col = 1;
            }
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'/' => {
                let start = i + 2;
                let column = col;
                i += 2;
                col += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                    col += 1;
                }
                if let Some(raw) = source[start..i].trim().strip_prefix("@kiln-effects") {
                    if policy.is_some() {
                        return Err(ParseError {
                            line,
                            col: column,
                            message: "duplicate @kiln-effects declaration".into(),
                        });
                    }
                    *policy =
                        Some(
                            serde_json::from_str(raw.trim()).map_err(|error| ParseError {
                                line,
                                col: column,
                                message: format!("invalid @kiln-effects declaration: {error}"),
                            })?,
                        );
                }
            }
            b'(' => {
                tokens.push(Token {
                    kind: TokenKind::LParen,
                    span: Span { line, col },
                });
                i += 1;
                col += 1;
            }
            b')' => {
                tokens.push(Token {
                    kind: TokenKind::RParen,
                    span: Span { line, col },
                });
                i += 1;
                col += 1;
            }
            b'{' => {
                tokens.push(Token {
                    kind: TokenKind::LBrace,
                    span: Span { line, col },
                });
                i += 1;
                col += 1;
            }
            b'}' => {
                tokens.push(Token {
                    kind: TokenKind::RBrace,
                    span: Span { line, col },
                });
                i += 1;
                col += 1;
            }
            b',' => {
                tokens.push(Token {
                    kind: TokenKind::Comma,
                    span: Span { line, col },
                });
                i += 1;
                col += 1;
            }
            b';' => {
                tokens.push(Token {
                    kind: TokenKind::Semicolon,
                    span: Span { line, col },
                });
                i += 1;
                col += 1;
            }
            b'%' => {
                tokens.push(Token {
                    kind: TokenKind::Percent,
                    span: Span { line, col },
                });
                i += 1;
                col += 1;
            }
            b'.' => {
                let span = Span { line, col };
                if i + 2 < bytes.len() && bytes[i + 1] == b'.' && bytes[i + 2] == b'=' {
                    tokens.push(Token {
                        kind: TokenKind::DotDotEq,
                        span,
                    });
                    i += 3;
                    col += 3;
                } else if i + 1 < bytes.len() && bytes[i + 1] == b'.' {
                    tokens.push(Token {
                        kind: TokenKind::DotDot,
                        span,
                    });
                    i += 2;
                    col += 2;
                } else {
                    tokens.push(Token {
                        kind: TokenKind::Dot,
                        span,
                    });
                    i += 1;
                    col += 1;
                }
            }
            b'+' => {
                let span = Span { line, col };
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    tokens.push(Token {
                        kind: TokenKind::PlusAssign,
                        span,
                    });
                    i += 2;
                    col += 2;
                } else {
                    tokens.push(Token {
                        kind: TokenKind::Plus,
                        span,
                    });
                    i += 1;
                    col += 1;
                }
            }
            b'-' => {
                let span = Span { line, col };
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    tokens.push(Token {
                        kind: TokenKind::MinusAssign,
                        span,
                    });
                    i += 2;
                    col += 2;
                } else {
                    tokens.push(Token {
                        kind: TokenKind::Minus,
                        span,
                    });
                    i += 1;
                    col += 1;
                }
            }
            b'*' => {
                let span = Span { line, col };
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    tokens.push(Token {
                        kind: TokenKind::StarAssign,
                        span,
                    });
                    i += 2;
                    col += 2;
                } else {
                    tokens.push(Token {
                        kind: TokenKind::Star,
                        span,
                    });
                    i += 1;
                    col += 1;
                }
            }
            b'/' => {
                let span = Span { line, col };
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    tokens.push(Token {
                        kind: TokenKind::SlashAssign,
                        span,
                    });
                    i += 2;
                    col += 2;
                } else {
                    tokens.push(Token {
                        kind: TokenKind::Slash,
                        span,
                    });
                    i += 1;
                    col += 1;
                }
            }
            b'=' => {
                let span = Span { line, col };
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    tokens.push(Token {
                        kind: TokenKind::EqEq,
                        span,
                    });
                    i += 2;
                    col += 2;
                } else {
                    tokens.push(Token {
                        kind: TokenKind::Assign,
                        span,
                    });
                    i += 1;
                    col += 1;
                }
            }
            b'!' => {
                let span = Span { line, col };
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    tokens.push(Token {
                        kind: TokenKind::BangEq,
                        span,
                    });
                    i += 2;
                    col += 2;
                } else {
                    tokens.push(Token {
                        kind: TokenKind::Bang,
                        span,
                    });
                    i += 1;
                    col += 1;
                }
            }
            b'<' => {
                let span = Span { line, col };
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    tokens.push(Token {
                        kind: TokenKind::LtEq,
                        span,
                    });
                    i += 2;
                    col += 2;
                } else {
                    tokens.push(Token {
                        kind: TokenKind::Lt,
                        span,
                    });
                    i += 1;
                    col += 1;
                }
            }
            b'>' => {
                let span = Span { line, col };
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    tokens.push(Token {
                        kind: TokenKind::GtEq,
                        span,
                    });
                    i += 2;
                    col += 2;
                } else {
                    tokens.push(Token {
                        kind: TokenKind::Gt,
                        span,
                    });
                    i += 1;
                    col += 1;
                }
            }
            b'&' if i + 1 < bytes.len() && bytes[i + 1] == b'&' => {
                tokens.push(Token {
                    kind: TokenKind::AndAnd,
                    span: Span { line, col },
                });
                i += 2;
                col += 2;
            }
            b'|' if i + 1 < bytes.len() && bytes[i + 1] == b'|' => {
                tokens.push(Token {
                    kind: TokenKind::OrOr,
                    span: Span { line, col },
                });
                i += 2;
                col += 2;
            }
            b'"' => {
                let span = Span { line, col };
                i += 1;
                col += 1;
                let mut value = String::new();
                let mut closed = false;
                while i < bytes.len() {
                    let ch = source[i..].chars().next().unwrap();
                    let ch_len = ch.len_utf8();
                    if ch == '"' {
                        i += ch_len;
                        col += 1;
                        closed = true;
                        break;
                    }
                    if ch == '\n' || ch == '\r' || ch.is_control() {
                        return Err(ParseError {
                            line,
                            col,
                            message: "unterminated or control-character string literal".into(),
                        });
                    }
                    if ch == '\\' {
                        i += 1;
                        col += 1;
                        if i >= bytes.len() {
                            return Err(ParseError {
                                line,
                                col,
                                message: "unterminated escape sequence in string literal".into(),
                            });
                        }
                        let esc = bytes[i];
                        match esc {
                            b'"' => value.push('"'),
                            b'\\' => value.push('\\'),
                            b'n' => value.push(' '),
                            b't' => value.push(' '),
                            _ => {
                                return Err(ParseError {
                                    line,
                                    col,
                                    message: format!(
                                        "unsupported escape '\\{}' in string literal",
                                        esc as char
                                    ),
                                });
                            }
                        }
                        i += 1;
                        col += 1;
                    } else {
                        value.push(ch);
                        i += ch_len;
                        col += 1;
                    }
                    if value.len() > MAX_SCRIPT_STRING_BYTES {
                        return Err(ParseError {
                            line: span.line,
                            col: span.col,
                            message: format!(
                                "string literal exceeds {MAX_SCRIPT_STRING_BYTES} bytes"
                            ),
                        });
                    }
                }
                if !closed {
                    return Err(ParseError {
                        line: span.line,
                        col: span.col,
                        message: "unterminated string literal".into(),
                    });
                }
                tokens.push(Token {
                    kind: TokenKind::Str(value),
                    span,
                });
            }
            b'0'..=b'9' => {
                let span = Span { line, col };
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                    col += 1;
                }
                let mut is_float = false;
                if i < bytes.len()
                    && bytes[i] == b'.'
                    && i + 1 < bytes.len()
                    && bytes[i + 1].is_ascii_digit()
                {
                    is_float = true;
                    i += 1;
                    col += 1;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                        col += 1;
                    }
                }
                if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
                    is_float = true;
                    i += 1;
                    col += 1;
                    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
                        i += 1;
                        col += 1;
                    }
                    let exp_start = i;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                        col += 1;
                    }
                    if i == exp_start {
                        return Err(ParseError {
                            line: span.line,
                            col: span.col,
                            message: "invalid exponent in float literal".into(),
                        });
                    }
                }
                let text = &source[start..i];
                if is_float {
                    let parsed: f64 = text.parse().map_err(|_| ParseError {
                        line: span.line,
                        col: span.col,
                        message: format!("invalid float literal '{text}'"),
                    })?;
                    if !parsed.is_finite() || parsed.abs() > MAX_SAFE_INT as f64 {
                        return Err(ParseError {
                            line: span.line,
                            col: span.col,
                            message: format!(
                                "float literal '{text}' is non-finite or out of range"
                            ),
                        });
                    }
                    tokens.push(Token {
                        kind: TokenKind::Float(super::canonical_f64(parsed)),
                        span,
                    });
                } else {
                    let parsed: i64 = text.parse().map_err(|_| ParseError {
                        line: span.line,
                        col: span.col,
                        message: format!("integer literal '{text}' overflows i64"),
                    })?;
                    if !(-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&parsed) {
                        return Err(ParseError {
                            line: span.line,
                            col: span.col,
                            message: format!(
                                "integer literal '{text}' exceeds JS-safe range +/-{MAX_SAFE_INT}"
                            ),
                        });
                    }
                    tokens.push(Token {
                        kind: TokenKind::Int(parsed),
                        span,
                    });
                }
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                let span = Span { line, col };
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                    col += 1;
                }
                let text = &source[start..i];
                let kind = match text {
                    "let" => TokenKind::Let,
                    "if" => TokenKind::If,
                    "else" => TokenKind::Else,
                    "while" => TokenKind::While,
                    "for" => TokenKind::For,
                    "in" => TokenKind::In,
                    "fn" => TokenKind::Fn,
                    "return" => TokenKind::Return,
                    "break" => TokenKind::Break,
                    "continue" => TokenKind::Continue,
                    "true" => TokenKind::True,
                    "false" => TokenKind::False,
                    "null" => TokenKind::Null,
                    _ => TokenKind::Ident(text.to_owned()),
                };
                tokens.push(Token { kind, span });
            }
            _ => {
                let ch = source[i..].chars().next().unwrap_or('?');
                return Err(ParseError {
                    line,
                    col,
                    message: format!("unexpected character '{ch}'"),
                });
            }
        }
    }

    tokens.push(Token {
        kind: TokenKind::Eof,
        span: Span { line, col },
    });
    Ok(tokens)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
    /// Tree height of the expression most recently returned by a `parse_*` expression method.
    expr_height: usize,
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            pos: 0,
            depth: 0,
            expr_height: 0,
        }
    }

    fn peek(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn peek_next(&self) -> &Token {
        &self.tokens[(self.pos + 1).min(self.tokens.len() - 1)]
    }

    fn advance(&mut self) -> Token {
        let tok = self.peek().clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn error_at(&self, span: Span, message: impl Into<String>) -> ParseError {
        ParseError {
            line: span.line,
            col: span.col,
            message: message.into(),
        }
    }

    fn expect(&mut self, expected: TokenKind, label: &str) -> Result<Span, ParseError> {
        let tok = self.peek();
        if tok.kind == expected {
            let span = tok.span;
            self.advance();
            Ok(span)
        } else {
            Err(self.error_at(tok.span, format!("expected {label}")))
        }
    }

    fn expect_ident(&mut self, label: &str) -> Result<(String, Span), ParseError> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Ident(name) => {
                self.advance();
                Ok((name, tok.span))
            }
            _ => Err(self.error_at(tok.span, format!("expected {label}"))),
        }
    }

    fn enter_depth(&mut self, span: Span) -> Result<(), ParseError> {
        self.depth += 1;
        if self.depth > MAX_AST_DEPTH {
            return Err(self.error_at(
                span,
                format!("nesting depth exceeds maximum of {MAX_AST_DEPTH}"),
            ));
        }
        Ok(())
    }

    fn leave_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// Record a new expression node whose tallest child has `child_height`. Operator and field
    /// chains are parsed iteratively, so `enter_depth` alone does not bound the resulting tree.
    fn grow_expr(&mut self, child_height: usize, span: Span) -> Result<(), ParseError> {
        self.expr_height = child_height + 1;
        if self.expr_height > MAX_EXPR_DEPTH {
            return Err(self.error_at(
                span,
                format!("expression nesting depth exceeds maximum of {MAX_EXPR_DEPTH}"),
            ));
        }
        Ok(())
    }

    fn parse_ir(&mut self) -> Result<(Vec<FnDef>, Vec<Stmt>), ParseError> {
        let mut functions = Vec::new();
        let mut statements = Vec::new();
        let mut seen_fns = std::collections::BTreeSet::new();
        while self.peek().kind != TokenKind::Eof {
            if self.peek().kind == TokenKind::Fn {
                let func = self.parse_fn_def()?;
                if !seen_fns.insert(func.name.clone()) {
                    return Err(self.error_at(
                        func.span,
                        format!("duplicate function declaration '{}'", func.name),
                    ));
                }
                functions.push(func);
            } else {
                statements.push(self.parse_stmt()?);
            }
        }
        Ok((functions, statements))
    }

    fn parse_fn_def(&mut self) -> Result<FnDef, ParseError> {
        let span = self.expect(TokenKind::Fn, "'fn'")?;
        self.enter_depth(span)?;
        let (name, _) = self.expect_ident("function name")?;
        self.expect(TokenKind::LParen, "'(' after function name")?;
        let mut params = Vec::new();
        let mut seen_params = std::collections::BTreeSet::new();
        if self.peek().kind != TokenKind::RParen {
            loop {
                let (param, param_span) = self.expect_ident("parameter name")?;
                if !seen_params.insert(param.clone()) {
                    return Err(self.error_at(
                        param_span,
                        format!("duplicate parameter '{param}' in function '{name}'"),
                    ));
                }
                params.push(param);
                if self.peek().kind == TokenKind::Comma {
                    self.advance();
                    if self.peek().kind == TokenKind::RParen {
                        break;
                    }
                } else {
                    break;
                }
            }
        }
        self.expect(TokenKind::RParen, "')' after function parameters")?;
        let body = self.parse_block()?;
        self.leave_depth();
        Ok(FnDef {
            name,
            params,
            body,
            span,
        })
    }

    fn parse_block(&mut self) -> Result<Vec<Stmt>, ParseError> {
        let span = self.expect(TokenKind::LBrace, "'{'")?;
        self.enter_depth(span)?;
        let mut stmts = Vec::new();
        while self.peek().kind != TokenKind::RBrace {
            if self.peek().kind == TokenKind::Eof {
                return Err(self.error_at(self.peek().span, "unclosed '{' block"));
            }
            if self.peek().kind == TokenKind::Fn {
                return Err(self.error_at(
                    self.peek().span,
                    "nested function declarations are not allowed; declare 'fn' at top level",
                ));
            }
            stmts.push(self.parse_stmt()?);
        }
        self.expect(TokenKind::RBrace, "'}'")?;
        self.leave_depth();
        Ok(stmts)
    }

    fn parse_stmt(&mut self) -> Result<Stmt, ParseError> {
        match &self.peek().kind {
            TokenKind::Let => {
                let span = self.advance().span;
                let (name, _) = self.expect_ident("variable name after 'let'")?;
                self.expect(TokenKind::Assign, "'=' after variable name")?;
                let value = self.parse_expr()?;
                self.expect(TokenKind::Semicolon, "';' after 'let' statement")?;
                Ok(Stmt::Let { name, value, span })
            }
            TokenKind::If => self.parse_if(),
            TokenKind::While => {
                let span = self.advance().span;
                let cond = self.parse_expr()?;
                let body = self.parse_block()?;
                Ok(Stmt::While { cond, body, span })
            }
            TokenKind::For => {
                let span = self.advance().span;
                let (var, _) = self.expect_ident("loop variable name after 'for'")?;
                self.expect(TokenKind::In, "'in' after loop variable")?;
                let start = self.parse_expr()?;
                let inclusive = match self.peek().kind {
                    TokenKind::DotDot => {
                        self.advance();
                        false
                    }
                    TokenKind::DotDotEq => {
                        self.advance();
                        true
                    }
                    _ => {
                        return Err(self
                            .error_at(self.peek().span, "expected '..' or '..=' in 'for' range"));
                    }
                };
                let end = self.parse_expr()?;
                let body = self.parse_block()?;
                Ok(Stmt::ForRange {
                    var,
                    start,
                    end,
                    inclusive,
                    body,
                    span,
                })
            }
            TokenKind::Break => {
                let span = self.advance().span;
                self.expect(TokenKind::Semicolon, "';' after 'break'")?;
                Ok(Stmt::Break(span))
            }
            TokenKind::Continue => {
                let span = self.advance().span;
                self.expect(TokenKind::Semicolon, "';' after 'continue'")?;
                Ok(Stmt::Continue(span))
            }
            TokenKind::Return => {
                let span = self.advance().span;
                if self.peek().kind == TokenKind::Semicolon {
                    self.advance();
                    Ok(Stmt::Return(None, span))
                } else {
                    let value = self.parse_expr()?;
                    self.expect(TokenKind::Semicolon, "';' after 'return' value")?;
                    Ok(Stmt::Return(Some(value), span))
                }
            }
            TokenKind::Ident(_) => {
                let next_kind = self.peek_next().kind.clone();
                if matches!(
                    next_kind,
                    TokenKind::Assign
                        | TokenKind::PlusAssign
                        | TokenKind::MinusAssign
                        | TokenKind::StarAssign
                        | TokenKind::SlashAssign
                ) {
                    let (name, span) = self.expect_ident("identifier")?;
                    let op_tok = self.advance();
                    let rhs = self.parse_expr()?;
                    self.expect(TokenKind::Semicolon, "';' after assignment")?;
                    if op_tok.kind != TokenKind::Assign {
                        self.grow_expr(self.expr_height, op_tok.span)?;
                    }
                    let value = match op_tok.kind {
                        TokenKind::Assign => rhs,
                        TokenKind::PlusAssign => Expr::Binary {
                            op: BinOp::Add,
                            left: Box::new(Expr::Ident(name.clone(), span)),
                            right: Box::new(rhs),
                            span: op_tok.span,
                        },
                        TokenKind::MinusAssign => Expr::Binary {
                            op: BinOp::Sub,
                            left: Box::new(Expr::Ident(name.clone(), span)),
                            right: Box::new(rhs),
                            span: op_tok.span,
                        },
                        TokenKind::StarAssign => Expr::Binary {
                            op: BinOp::Mul,
                            left: Box::new(Expr::Ident(name.clone(), span)),
                            right: Box::new(rhs),
                            span: op_tok.span,
                        },
                        TokenKind::SlashAssign => Expr::Binary {
                            op: BinOp::Div,
                            left: Box::new(Expr::Ident(name.clone(), span)),
                            right: Box::new(rhs),
                            span: op_tok.span,
                        },
                        _ => unreachable!(),
                    };
                    return Ok(Stmt::Assign { name, value, span });
                }
                let expr = self.parse_expr()?;
                let span = expr.span();
                self.expect(TokenKind::Semicolon, "';' after expression")?;
                Ok(Stmt::Expr(expr, span))
            }
            _ => {
                let expr = self.parse_expr()?;
                let span = expr.span();
                self.expect(TokenKind::Semicolon, "';' after expression")?;
                Ok(Stmt::Expr(expr, span))
            }
        }
    }

    fn parse_if(&mut self) -> Result<Stmt, ParseError> {
        let span = self.expect(TokenKind::If, "'if'")?;
        self.enter_depth(span)?;
        let cond = self.parse_expr()?;
        let then_branch = self.parse_block()?;
        let else_branch = if self.peek().kind == TokenKind::Else {
            self.advance();
            if self.peek().kind == TokenKind::If {
                Some(vec![self.parse_if()?])
            } else {
                Some(self.parse_block()?)
            }
        } else {
            None
        };
        self.leave_depth();
        Ok(Stmt::If {
            cond,
            then_branch,
            else_branch,
            span,
        })
    }

    fn parse_expr(&mut self) -> Result<Expr, ParseError> {
        self.parse_or()
    }

    fn parse_or(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_and()?;
        while self.peek().kind == TokenKind::OrOr {
            let left_height = self.expr_height;
            let span = self.advance().span;
            let right = self.parse_and()?;
            self.grow_expr(left_height.max(self.expr_height), span)?;
            left = Expr::Binary {
                op: BinOp::Or,
                left: Box::new(left),
                right: Box::new(right),
                span,
            };
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_equality()?;
        while self.peek().kind == TokenKind::AndAnd {
            let left_height = self.expr_height;
            let span = self.advance().span;
            let right = self.parse_equality()?;
            self.grow_expr(left_height.max(self.expr_height), span)?;
            left = Expr::Binary {
                op: BinOp::And,
                left: Box::new(left),
                right: Box::new(right),
                span,
            };
        }
        Ok(left)
    }

    fn parse_equality(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_comparison()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::EqEq => BinOp::Eq,
                TokenKind::BangEq => BinOp::Ne,
                _ => break,
            };
            let left_height = self.expr_height;
            let span = self.advance().span;
            let right = self.parse_comparison()?;
            self.grow_expr(left_height.max(self.expr_height), span)?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
                span,
            };
        }
        Ok(left)
    }

    fn parse_comparison(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_term()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Lt => BinOp::Lt,
                TokenKind::LtEq => BinOp::Le,
                TokenKind::Gt => BinOp::Gt,
                TokenKind::GtEq => BinOp::Ge,
                _ => break,
            };
            let left_height = self.expr_height;
            let span = self.advance().span;
            let right = self.parse_term()?;
            self.grow_expr(left_height.max(self.expr_height), span)?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
                span,
            };
        }
        Ok(left)
    }

    fn parse_term(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_factor()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Plus => BinOp::Add,
                TokenKind::Minus => BinOp::Sub,
                _ => break,
            };
            let left_height = self.expr_height;
            let span = self.advance().span;
            let right = self.parse_factor()?;
            self.grow_expr(left_height.max(self.expr_height), span)?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
                span,
            };
        }
        Ok(left)
    }

    fn parse_factor(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_unary()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Star => BinOp::Mul,
                TokenKind::Slash => BinOp::Div,
                TokenKind::Percent => BinOp::Rem,
                _ => break,
            };
            let left_height = self.expr_height;
            let span = self.advance().span;
            let right = self.parse_unary()?;
            self.grow_expr(left_height.max(self.expr_height), span)?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
                span,
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, ParseError> {
        let op = match self.peek().kind {
            TokenKind::Minus => Some(UnaryOp::Neg),
            TokenKind::Bang => Some(UnaryOp::Not),
            _ => None,
        };
        if let Some(op) = op {
            let span = self.advance().span;
            self.enter_depth(span)?;
            let expr = self.parse_unary()?;
            self.leave_depth();
            self.grow_expr(self.expr_height, span)?;
            return Ok(Expr::Unary {
                op,
                expr: Box::new(expr),
                span,
            });
        }
        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> Result<Expr, ParseError> {
        let mut expr = self.parse_primary()?;
        while self.peek().kind == TokenKind::Dot {
            let span = self.advance().span;
            let (field, _) = self.expect_ident("field name after '.'")?;
            self.grow_expr(self.expr_height, span)?;
            expr = Expr::Field {
                target: Box::new(expr),
                field,
                span,
            };
        }
        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<Expr, ParseError> {
        let tok = self.peek().clone();
        self.expr_height = 1;
        match tok.kind {
            TokenKind::Null => {
                self.advance();
                Ok(Expr::Null(tok.span))
            }
            TokenKind::True => {
                self.advance();
                Ok(Expr::Bool(true, tok.span))
            }
            TokenKind::False => {
                self.advance();
                Ok(Expr::Bool(false, tok.span))
            }
            TokenKind::Int(v) => {
                self.advance();
                Ok(Expr::Int(v, tok.span))
            }
            TokenKind::Float(v) => {
                self.advance();
                Ok(Expr::Float(v, tok.span))
            }
            TokenKind::Str(s) => {
                self.advance();
                Ok(Expr::Str(s, tok.span))
            }
            TokenKind::Ident(name) => {
                self.advance();
                if self.peek().kind == TokenKind::LParen {
                    self.advance();
                    self.enter_depth(tok.span)?;
                    let mut args = Vec::new();
                    let mut args_height = 0;
                    if self.peek().kind != TokenKind::RParen {
                        loop {
                            if args.len() == MAX_CALL_ARGS {
                                return Err(self.error_at(
                                    self.peek().span,
                                    format!(
                                        "call to '{name}' exceeds maximum of {MAX_CALL_ARGS} arguments"
                                    ),
                                ));
                            }
                            args.push(self.parse_expr()?);
                            args_height = args_height.max(self.expr_height);
                            if self.peek().kind == TokenKind::Comma {
                                self.advance();
                                if self.peek().kind == TokenKind::RParen {
                                    break;
                                }
                            } else {
                                break;
                            }
                        }
                    }
                    self.expect(TokenKind::RParen, "')' after call arguments")?;
                    self.leave_depth();
                    self.grow_expr(args_height, tok.span)?;
                    Ok(Expr::Call {
                        callee: name,
                        args,
                        span: tok.span,
                    })
                } else {
                    Ok(Expr::Ident(name, tok.span))
                }
            }
            TokenKind::LParen => {
                self.advance();
                self.enter_depth(tok.span)?;
                let inner = self.parse_expr()?;
                self.expect(TokenKind::RParen, "')' after grouped expression")?;
                self.leave_depth();
                Ok(inner)
            }
            _ => Err(self.error_at(tok.span, "expected expression")),
        }
    }
}

/// Lex and parse a complete `engine.script@1` program into a validated AST.
pub fn parse_program(source: &str) -> Result<Program, ParseError> {
    let mut policy = None;
    let tokens = lex(source, &mut policy)?;
    let (functions, statements) = Parser::new(tokens).parse_ir()?;
    let compiled = compile_program(&functions, &statements);
    if policy.is_some() {
        super::effects::analyze(&compiled, policy.as_ref())?;
    }
    let bytecode = compile_bytecode(&compiled);
    Ok(Program {
        functions,
        statements,
        bytecode,
    })
}

/// Inspect resolved host calls without executing the program or allocating a world.
pub fn analyze_effects(source: &str) -> Result<Effects, ParseError> {
    let mut policy = None;
    let tokens = lex(source, &mut policy)?;
    let (functions, statements) = Parser::new(tokens).parse_ir()?;
    super::effects::analyze(&compile_program(&functions, &statements), policy.as_ref())
}
