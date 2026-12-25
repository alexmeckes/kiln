//! Zero-dependency TOML 1.0 subset parser for slim `engine-feedback-worker` builds
//! (`not(feature = "full")`), removing `toml`, `toml_parser`, `toml_writer`,
//! `toml_datetime`, and `winnow` from the per-game native worker dependency graph.

use super::{BuildSettings, LimitsPreset, LimitsSettings, Manifest, ManifestRuntime};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Table(BTreeMap<String, Value>),
    Array(Vec<Value>),
    String(String),
    Integer(i64),
    Float(f64),
    Boolean(bool),
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Self::Table(map) => map.get(key),
            _ => None,
        }
    }

    pub fn as_table(&self) -> Option<&BTreeMap<String, Value>> {
        match self {
            Self::Table(map) => Some(map),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&Vec<Value>> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Boolean(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_integer(&self) -> Option<i64> {
        match self {
            Self::Integer(i) => Some(*i),
            _ => None,
        }
    }
}

pub trait FromMiniToml: Sized {
    fn from_mini_toml(value: Value) -> Result<Self, String>;
}

impl FromMiniToml for Value {
    fn from_mini_toml(value: Value) -> Result<Self, String> {
        Ok(value)
    }
}

pub fn from_str<T: FromMiniToml>(input: &str) -> Result<T, String> {
    let mut parser = Parser::new(input);
    let root = parser.parse_document()?;
    T::from_mini_toml(Value::Table(root))
}

pub fn parse_rust_channel(input: &str) -> Result<String, String> {
    let doc: Value = from_str(input)?;
    doc.get("toolchain")
        .and_then(|t| t.get("channel"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "Missing [toolchain].channel in rust-toolchain.toml".into())
}

pub fn parse_manifest(input: &str) -> Result<Manifest, String> {
    let doc: Value = from_str(input)?;
    let table = doc
        .as_table()
        .ok_or_else(|| "engine.toml root must be a table".to_owned())?;
    let mut format_version: Option<u32> = None;
    let mut name: Option<String> = None;
    let mut runtime = ManifestRuntime::default();
    let mut entry_scene: Option<String> = None;
    let mut game_crate = String::new();
    let mut engine_path = PathBuf::new();
    let mut engine_git: Option<String> = None;
    let mut tests: Vec<String> = Vec::new();
    let mut build = BuildSettings::default();
    let mut limits = LimitsSettings::default();

    for (key, value) in table {
        match key.as_str() {
            "format_version" => {
                let n = value
                    .as_integer()
                    .ok_or_else(|| "format_version must be an integer".to_owned())?;
                let n =
                    u32::try_from(n).map_err(|_| "format_version out of u32 range".to_owned())?;
                format_version = Some(n);
            }
            "name" => {
                name = Some(
                    value
                        .as_str()
                        .ok_or_else(|| "name must be a string".to_owned())?
                        .to_owned(),
                );
            }
            "runtime" => {
                let s = value
                    .as_str()
                    .ok_or_else(|| "runtime must be a string".to_owned())?;
                runtime = match s {
                    "rust" => ManifestRuntime::Rust,
                    "scripted" => ManifestRuntime::Scripted,
                    other => return Err(format!("unknown runtime `{other}`")),
                };
            }
            "entry_scene" => {
                entry_scene = Some(
                    value
                        .as_str()
                        .ok_or_else(|| "entry_scene must be a string".to_owned())?
                        .to_owned(),
                );
            }
            "game_crate" => {
                game_crate = value
                    .as_str()
                    .ok_or_else(|| "game_crate must be a string".to_owned())?
                    .to_owned();
            }
            "engine_path" => {
                engine_path = PathBuf::from(
                    value
                        .as_str()
                        .ok_or_else(|| "engine_path must be a string".to_owned())?,
                );
            }
            "engine_git" => {
                engine_git = Some(
                    value
                        .as_str()
                        .ok_or_else(|| "engine_git must be a string".to_owned())?
                        .to_owned(),
                );
            }
            "tests" => {
                let arr = value
                    .as_array()
                    .ok_or_else(|| "tests must be an array of strings".to_owned())?;
                tests = Vec::with_capacity(arr.len());
                for item in arr {
                    let s = item
                        .as_str()
                        .ok_or_else(|| "tests entries must be strings".to_owned())?;
                    tests.push(s.to_owned());
                }
            }
            "build" => {
                let build_table = value
                    .as_table()
                    .ok_or_else(|| "[build] must be a table".to_owned())?;
                for (bkey, bval) in build_table {
                    match bkey.as_str() {
                        "jobs" => {
                            let n = bval
                                .as_integer()
                                .ok_or_else(|| "build.jobs must be an integer".to_owned())?;
                            let n = u16::try_from(n)
                                .map_err(|_| "build.jobs out of u16 range".to_owned())?;
                            build.jobs = Some(n);
                        }
                        "physics2d" => {
                            build.physics2d = bval
                                .as_bool()
                                .ok_or_else(|| "build.physics2d must be a boolean".to_owned())?;
                        }
                        "physics3d" => {
                            build.physics3d = bval
                                .as_bool()
                                .ok_or_else(|| "build.physics3d must be a boolean".to_owned())?;
                        }
                        "dylib" => {
                            build.dylib = bval
                                .as_bool()
                                .ok_or_else(|| "build.dylib must be a boolean".to_owned())?;
                        }
                        unknown => {
                            return Err(format!("unknown field `{unknown}` in [build]"));
                        }
                    }
                }
            }
            "limits" => {
                let limits_table = value
                    .as_table()
                    .ok_or_else(|| "[limits] must be a table".to_owned())?;
                let parse_u32 = |field: &str, v: &Value| -> Result<u32, String> {
                    let n = v
                        .as_integer()
                        .ok_or_else(|| format!("limits.{field} must be an integer"))?;
                    u32::try_from(n).map_err(|_| format!("limits.{field} out of u32 range"))
                };
                for (lkey, lval) in limits_table {
                    match lkey.as_str() {
                        "preset" => {
                            let s = lval
                                .as_str()
                                .ok_or_else(|| "limits.preset must be a string".to_owned())?;
                            limits.preset = Some(LimitsPreset::parse_name(s)?);
                        }
                        "texture_cache_mb" => {
                            limits.texture_cache_mb = Some(parse_u32("texture_cache_mb", lval)?);
                        }
                        "mesh_cache_mb" => {
                            limits.mesh_cache_mb = Some(parse_u32("mesh_cache_mb", lval)?);
                        }
                        "max_texture_dimension" => {
                            limits.max_texture_dimension =
                                Some(parse_u32("max_texture_dimension", lval)?);
                        }
                        "max_decoded_texture_mb" => {
                            limits.max_decoded_texture_mb =
                                Some(parse_u32("max_decoded_texture_mb", lval)?);
                        }
                        "max_material_bindings" => {
                            limits.max_material_bindings =
                                Some(parse_u32("max_material_bindings", lval)?);
                        }
                        "max_mesh_parts" => {
                            limits.max_mesh_parts = Some(parse_u32("max_mesh_parts", lval)?);
                        }
                        "lru_evict_textures" => {
                            limits.lru_evict_textures = Some(lval.as_bool().ok_or_else(|| {
                                "limits.lru_evict_textures must be a boolean".to_owned()
                            })?);
                        }
                        "max_rig_clips" => {
                            limits.max_rig_clips = Some(parse_u32("max_rig_clips", lval)?);
                        }
                        "max_rig_joints" => {
                            limits.max_rig_joints = Some(parse_u32("max_rig_joints", lval)?);
                        }
                        "max_rig_keys" => {
                            limits.max_rig_keys = Some(parse_u32("max_rig_keys", lval)?);
                        }
                        "max_entities" => {
                            limits.max_entities = Some(parse_u32("max_entities", lval)?);
                        }
                        "max_glb_mb" => {
                            limits.max_glb_mb = Some(parse_u32("max_glb_mb", lval)?);
                        }
                        "max_export_mb" => {
                            limits.max_export_mb = Some(parse_u32("max_export_mb", lval)?);
                        }
                        unknown => {
                            return Err(format!("unknown field `{unknown}` in [limits]"));
                        }
                    }
                }
            }
            unknown => {
                return Err(format!("unknown field `{unknown}` in engine.toml"));
            }
        }
    }

    Ok(Manifest {
        format_version: format_version
            .ok_or_else(|| "missing required field `format_version`".to_owned())?,
        name: name.ok_or_else(|| "missing required field `name`".to_owned())?,
        runtime,
        entry_scene: entry_scene
            .ok_or_else(|| "missing required field `entry_scene`".to_owned())?,
        game_crate,
        engine_path,
        engine_git,
        tests,
        build,
        limits,
    })
}

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        let src = src.strip_prefix('\u{feff}').unwrap_or(src);
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn starts_with(&self, needle: &str) -> bool {
        self.src[self.pos..].starts_with(needle)
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if b == b' ' || b == b'\t' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn skip_ws_and_comments(&mut self) {
        loop {
            self.skip_ws();
            match self.peek() {
                Some(b'#') => {
                    while let Some(b) = self.peek() {
                        self.pos += 1;
                        if b == b'\n' {
                            break;
                        }
                    }
                }
                Some(b'\r') => {
                    self.pos += 1;
                    if self.peek() == Some(b'\n') {
                        self.pos += 1;
                    }
                }
                Some(b'\n') => {
                    self.pos += 1;
                }
                _ => break,
            }
        }
    }

    fn skip_line_tail(&mut self) -> Result<(), String> {
        self.skip_ws();
        match self.peek() {
            None => Ok(()),
            Some(b'#') => {
                while let Some(b) = self.peek() {
                    self.pos += 1;
                    if b == b'\n' {
                        break;
                    }
                }
                Ok(())
            }
            Some(b'\r') => {
                self.pos += 1;
                if self.peek() == Some(b'\n') {
                    self.pos += 1;
                }
                Ok(())
            }
            Some(b'\n') => {
                self.pos += 1;
                Ok(())
            }
            Some(other) => Err(format!(
                "unexpected trailing character `{}` at byte {}",
                other as char, self.pos
            )),
        }
    }

    fn parse_document(&mut self) -> Result<BTreeMap<String, Value>, String> {
        let mut root = BTreeMap::new();
        let mut current_path: Vec<String> = Vec::new();
        let mut current_array_item = false;

        loop {
            self.skip_ws_and_comments();
            let Some(b) = self.peek() else {
                break;
            };
            if b == b'[' {
                let is_array = self.starts_with("[[");
                self.pos += if is_array { 2 } else { 1 };
                let keys = self.parse_dotted_key()?;
                self.skip_ws();
                if is_array {
                    if !self.starts_with("]]") {
                        return Err(format!("expected `]]` at byte {}", self.pos));
                    }
                    self.pos += 2;
                } else {
                    if self.peek() != Some(b']') {
                        return Err(format!("expected `]` at byte {}", self.pos));
                    }
                    self.pos += 1;
                }
                self.skip_line_tail()?;
                if is_array {
                    ensure_array_table(&mut root, &keys)?;
                } else {
                    ensure_table(&mut root, &keys)?;
                }
                current_path = keys;
                current_array_item = is_array;
            } else {
                let keys = self.parse_dotted_key()?;
                self.skip_ws();
                if self.peek() != Some(b'=') {
                    return Err(format!("expected `=` after key at byte {}", self.pos));
                }
                self.pos += 1;
                self.skip_ws();
                let value = self.parse_value()?;
                self.skip_line_tail()?;
                let target =
                    resolve_active_table_mut(&mut root, &current_path, current_array_item)?;
                insert_dotted(target, &keys, value)?;
            }
        }
        Ok(root)
    }

    fn parse_dotted_key(&mut self) -> Result<Vec<String>, String> {
        let mut keys = Vec::new();
        loop {
            self.skip_ws();
            let key = self.parse_key_segment()?;
            keys.push(key);
            self.skip_ws();
            if self.peek() == Some(b'.') {
                self.pos += 1;
            } else {
                break;
            }
        }
        if keys.is_empty() {
            return Err(format!("empty key at byte {}", self.pos));
        }
        Ok(keys)
    }

    fn parse_key_segment(&mut self) -> Result<String, String> {
        match self.peek() {
            Some(b'"') => self.parse_basic_string(),
            Some(b'\'') => self.parse_literal_string(),
            Some(_) => {
                let start = self.pos;
                while let Some(b) = self.peek() {
                    if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                if self.pos == start {
                    return Err(format!("expected key at byte {}", self.pos));
                }
                Ok(self.src[start..self.pos].to_owned())
            }
            None => Err("unexpected EOF while reading key".into()),
        }
    }

    fn parse_value(&mut self) -> Result<Value, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'"') => {
                if self.starts_with("\"\"\"") {
                    self.parse_multiline_basic_string().map(Value::String)
                } else {
                    self.parse_basic_string().map(Value::String)
                }
            }
            Some(b'\'') => {
                if self.starts_with("'''") {
                    self.parse_multiline_literal_string().map(Value::String)
                } else {
                    self.parse_literal_string().map(Value::String)
                }
            }
            Some(b'[') => self.parse_array(),
            Some(b'{') => self.parse_inline_table(),
            Some(_) => self.parse_scalar(),
            None => Err("unexpected EOF while reading value".into()),
        }
    }

    fn parse_basic_string(&mut self) -> Result<String, String> {
        self.pos += 1; // opening `"`
        let mut out = String::new();
        while let Some(b) = self.peek() {
            match b {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.pos += 1;
                    out.push(self.parse_escape()?);
                }
                b'\n' | b'\r' => {
                    return Err(format!("unterminated string at byte {}", self.pos));
                }
                _ => {
                    let ch = self.next_char()?;
                    out.push(ch);
                }
            }
        }
        Err("unterminated basic string".into())
    }

    fn parse_multiline_basic_string(&mut self) -> Result<String, String> {
        self.pos += 3; // opening `"""`
        if self.peek() == Some(b'\r') {
            self.pos += 1;
            if self.peek() == Some(b'\n') {
                self.pos += 1;
            }
        } else if self.peek() == Some(b'\n') {
            self.pos += 1;
        }
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            if self.starts_with("\"\"\"") {
                let mut quotes = 0usize;
                while self.peek() == Some(b'"') {
                    self.pos += 1;
                    quotes += 1;
                }
                if quotes > 5 {
                    return Err("too many closing quotes in multiline string".into());
                }
                for _ in 0..(quotes - 3) {
                    out.push('"');
                }
                return Ok(out);
            }
            if self.peek() == Some(b'\\') {
                self.pos += 1;
                let saved = self.pos;
                self.skip_ws();
                if matches!(self.peek(), Some(b'\n' | b'\r')) {
                    while let Some(b) = self.peek() {
                        if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                            self.pos += 1;
                        } else {
                            break;
                        }
                    }
                } else {
                    self.pos = saved;
                    out.push(self.parse_escape()?);
                }
            } else {
                let ch = self.next_char()?;
                out.push(ch);
            }
        }
        Err("unterminated multiline basic string".into())
    }

    fn parse_literal_string(&mut self) -> Result<String, String> {
        self.pos += 1; // opening `'`
        let start = self.pos;
        while let Some(b) = self.peek() {
            match b {
                b'\'' => {
                    let s = self.src[start..self.pos].to_owned();
                    self.pos += 1;
                    return Ok(s);
                }
                b'\n' | b'\r' => {
                    return Err(format!("unterminated literal string at byte {}", self.pos));
                }
                _ => self.pos += 1,
            }
        }
        Err("unterminated literal string".into())
    }

    fn parse_multiline_literal_string(&mut self) -> Result<String, String> {
        self.pos += 3; // opening `'''`
        if self.peek() == Some(b'\r') {
            self.pos += 1;
            if self.peek() == Some(b'\n') {
                self.pos += 1;
            }
        } else if self.peek() == Some(b'\n') {
            self.pos += 1;
        }
        let start = self.pos;
        while self.pos < self.bytes.len() {
            if self.starts_with("'''") {
                let end = self.pos;
                let mut quotes = 0usize;
                while self.peek() == Some(b'\'') {
                    self.pos += 1;
                    quotes += 1;
                }
                if quotes > 5 {
                    return Err("too many closing quotes in multiline literal string".into());
                }
                let mut out = self.src[start..end].to_owned();
                for _ in 0..(quotes - 3) {
                    out.push('\'');
                }
                return Ok(out);
            }
            self.pos += 1;
        }
        Err("unterminated multiline literal string".into())
    }

    fn parse_escape(&mut self) -> Result<char, String> {
        let Some(esc) = self.peek() else {
            return Err("unterminated string escape".into());
        };
        self.pos += 1;
        match esc {
            b'b' => Ok('\u{0008}'),
            b't' => Ok('\t'),
            b'n' => Ok('\n'),
            b'f' => Ok('\u{000C}'),
            b'r' => Ok('\r'),
            b'"' => Ok('"'),
            b'\\' => Ok('\\'),
            b'u' => self.parse_unicode_escape(4),
            b'U' => self.parse_unicode_escape(8),
            other => Err(format!("invalid escape `\\{}`", other as char)),
        }
    }

    fn parse_unicode_escape(&mut self, len: usize) -> Result<char, String> {
        if self.pos + len > self.bytes.len() {
            return Err("truncated unicode escape".into());
        }
        let hex = &self.src[self.pos..self.pos + len];
        self.pos += len;
        let code =
            u32::from_str_radix(hex, 16).map_err(|_| format!("invalid unicode escape `{hex}`"))?;
        char::from_u32(code).ok_or_else(|| format!("invalid unicode scalar `{hex}`"))
    }

    fn next_char(&mut self) -> Result<char, String> {
        let ch = self.src[self.pos..]
            .chars()
            .next()
            .ok_or_else(|| "unexpected EOF".to_owned())?;
        self.pos += ch.len_utf8();
        Ok(ch)
    }

    fn parse_array(&mut self) -> Result<Value, String> {
        self.pos += 1; // `[`
        let mut items = Vec::new();
        loop {
            self.skip_ws_and_comments();
            if self.peek() == Some(b']') {
                self.pos += 1;
                return Ok(Value::Array(items));
            }
            let item = self.parse_value()?;
            items.push(item);
            self.skip_ws_and_comments();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Value::Array(items));
                }
                _ => return Err(format!("expected `,` or `]` in array at byte {}", self.pos)),
            }
        }
    }

    fn parse_inline_table(&mut self) -> Result<Value, String> {
        self.pos += 1; // `{`
        let mut map = BTreeMap::new();
        loop {
            self.skip_ws_and_comments();
            if self.peek() == Some(b'}') {
                self.pos += 1;
                return Ok(Value::Table(map));
            }
            let keys = self.parse_dotted_key()?;
            self.skip_ws();
            if self.peek() != Some(b'=') {
                return Err(format!("expected `=` in inline table at byte {}", self.pos));
            }
            self.pos += 1;
            self.skip_ws();
            let value = self.parse_value()?;
            insert_dotted(&mut map, &keys, value)?;
            self.skip_ws_and_comments();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Value::Table(map));
                }
                _ => {
                    return Err(format!(
                        "expected `,` or `}}` in inline table at byte {}",
                        self.pos
                    ));
                }
            }
        }
    }

    fn parse_scalar(&mut self) -> Result<Value, String> {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'#' | b',' | b']' | b'}') {
                break;
            }
            self.pos += 1;
        }
        let raw = &self.src[start..self.pos];
        if raw.is_empty() {
            return Err(format!("expected value at byte {}", self.pos));
        }
        match raw {
            "true" => return Ok(Value::Boolean(true)),
            "false" => return Ok(Value::Boolean(false)),
            "inf" | "+inf" => return Ok(Value::Float(f64::INFINITY)),
            "-inf" => return Ok(Value::Float(f64::NEG_INFINITY)),
            "nan" | "+nan" | "-nan" => return Ok(Value::Float(f64::NAN)),
            _ => {}
        }
        let clean = raw.replace('_', "");
        if let Some(hex) = clean.strip_prefix("0x") {
            return i64::from_str_radix(hex, 16)
                .map(Value::Integer)
                .map_err(|_| format!("invalid integer `{raw}`"));
        }
        if let Some(oct) = clean.strip_prefix("0o") {
            return i64::from_str_radix(oct, 8)
                .map(Value::Integer)
                .map_err(|_| format!("invalid integer `{raw}`"));
        }
        if let Some(bin) = clean.strip_prefix("0b") {
            return i64::from_str_radix(bin, 2)
                .map(Value::Integer)
                .map_err(|_| format!("invalid integer `{raw}`"));
        }
        if clean.contains('.') || clean.contains('e') || clean.contains('E') {
            return clean
                .parse::<f64>()
                .map(Value::Float)
                .map_err(|_| format!("invalid float `{raw}`"));
        }
        clean
            .parse::<i64>()
            .map(Value::Integer)
            .map_err(|_| format!("invalid scalar `{raw}`"))
    }
}

fn navigate_table_mut<'a>(
    mut current: &'a mut BTreeMap<String, Value>,
    keys: &[String],
) -> Result<&'a mut BTreeMap<String, Value>, String> {
    for key in keys {
        let entry = current
            .entry(key.clone())
            .or_insert_with(|| Value::Table(BTreeMap::new()));
        current = match entry {
            Value::Table(map) => map,
            Value::Array(items) => match items.last_mut() {
                Some(Value::Table(map)) => map,
                _ => return Err(format!("key `{key}` is not a table")),
            },
            _ => return Err(format!("key `{key}` is not a table")),
        };
    }
    Ok(current)
}

fn ensure_table(root: &mut BTreeMap<String, Value>, keys: &[String]) -> Result<(), String> {
    let _ = navigate_table_mut(root, keys)?;
    Ok(())
}

fn ensure_array_table(root: &mut BTreeMap<String, Value>, keys: &[String]) -> Result<(), String> {
    let (last, prefix) = keys
        .split_last()
        .ok_or_else(|| "empty array table header".to_owned())?;
    let parent = navigate_table_mut(root, prefix)?;
    let entry = parent
        .entry(last.clone())
        .or_insert_with(|| Value::Array(Vec::new()));
    match entry {
        Value::Array(items) => {
            items.push(Value::Table(BTreeMap::new()));
            Ok(())
        }
        _ => Err(format!("key `{last}` is not an array of tables")),
    }
}

fn resolve_active_table_mut<'a>(
    root: &'a mut BTreeMap<String, Value>,
    path: &[String],
    is_array_item: bool,
) -> Result<&'a mut BTreeMap<String, Value>, String> {
    if path.is_empty() {
        return Ok(root);
    }
    if is_array_item {
        let (last, prefix) = path.split_last().unwrap();
        let parent = navigate_table_mut(root, prefix)?;
        match parent.get_mut(last) {
            Some(Value::Array(items)) => match items.last_mut() {
                Some(Value::Table(map)) => Ok(map),
                _ => Err(format!("array table `{last}` has no active table")),
            },
            _ => Err(format!("array table `{last}` missing")),
        }
    } else {
        navigate_table_mut(root, path)
    }
}

fn insert_dotted(
    root: &mut BTreeMap<String, Value>,
    keys: &[String],
    value: Value,
) -> Result<(), String> {
    let (last, prefix) = keys
        .split_last()
        .ok_or_else(|| "empty dotted key".to_owned())?;
    let parent = navigate_table_mut(root, prefix)?;
    if parent.contains_key(last) {
        return Err(format!("duplicate key `{last}`"));
    }
    parent.insert(last.clone(), value);
    Ok(())
}

#[cfg(all(test, feature = "full"))]
mod tests {
    use super::*;
    use std::path::Path;

    fn toml_eq(a: &Value, b: &::toml::Value) -> bool {
        match (a, b) {
            (Value::Table(am), ::toml::Value::Table(bm)) => {
                am.len() == bm.len()
                    && am
                        .iter()
                        .all(|(k, av)| bm.get(k).is_some_and(|bv| toml_eq(av, bv)))
            }
            (Value::Array(aa), ::toml::Value::Array(ba)) => {
                aa.len() == ba.len() && aa.iter().zip(ba.iter()).all(|(av, bv)| toml_eq(av, bv))
            }
            (Value::String(as_), ::toml::Value::String(bs)) => as_ == bs,
            (Value::Integer(ai), ::toml::Value::Integer(bi)) => ai == bi,
            (Value::Float(af), ::toml::Value::Float(bf)) => {
                (af.is_nan() && bf.is_nan()) || af == bf
            }
            (Value::Boolean(ab), ::toml::Value::Boolean(bb)) => ab == bb,
            _ => false,
        }
    }

    #[test]
    fn parses_engine_toml_and_rejects_unknown_or_invalid_fields() {
        let manifest = parse_manifest(
            r#"
# Engine manifest
format_version = 1
name = "Sky Citadel"
entry_scene = "scenes/main.scene.json"
game_crate = "game"
engine_path = "../.."
tests = ["tests/smoke.scenario.json", "tests/boss.scenario.json"]

[build]
jobs = 4
physics2d = false
physics3d = true
"#,
        )
        .unwrap();
        assert_eq!(manifest.format_version, 1);
        assert_eq!(manifest.name, "Sky Citadel");
        assert_eq!(manifest.runtime, ManifestRuntime::Rust);
        assert_eq!(manifest.entry_scene, "scenes/main.scene.json");
        assert_eq!(manifest.game_crate, "game");
        assert_eq!(manifest.engine_path, PathBuf::from("../.."));
        assert_eq!(manifest.tests.len(), 2);
        assert_eq!(manifest.build.jobs, Some(4));
        assert!(!manifest.build.physics2d);
        assert!(manifest.build.physics3d);
        assert!(manifest.limits.is_default());

        let with_limits = parse_manifest(
            r#"
format_version = 1
name = "Big World"
entry_scene = "scenes/main.scene.json"
game_crate = "game"
engine_path = "../.."

[limits]
preset = "high"
texture_cache_mb = 2048
mesh_cache_mb = 1024
max_rig_clips = 256
lru_evict_textures = false
"#,
        )
        .unwrap();
        assert!(with_limits.limits.validate().is_ok());
        let resolved = with_limits.limits.resolve();
        assert_eq!(resolved.preset, LimitsPreset::High);
        assert_eq!(resolved.texture_cache_mb, 2048);
        assert_eq!(resolved.mesh_cache_mb, 1024);
        assert_eq!(resolved.max_rig_clips, 256);
        assert!(!resolved.lru_evict_textures);

        let scripted = parse_manifest(
            "format_version = 1\nname = 'Ember'\nruntime = 'scripted'\nentry_scene = 'scenes/main.scene.json'\n",
        )
        .unwrap();
        assert_eq!(scripted.runtime, ManifestRuntime::Scripted);

        assert!(
            parse_manifest("format_version = 1\nname = 'X'\nentry_scene = 'a'\nunknown = 1\n")
                .is_err()
        );
        assert!(
            parse_manifest(
                "format_version = 1\nname = 'X'\nentry_scene = 'a'\n[build]\nbogus = true\n"
            )
            .is_err()
        );
        assert!(
            parse_manifest(
                "format_version = 1\nname = 'X'\nentry_scene = 'a'\n[build]\nphysics2d = 'false'\n"
            )
            .is_err()
        );
    }

    #[test]
    fn parses_sdk_rust_toolchain_channel() {
        let raw = include_str!("../../../rust-toolchain.toml");
        let parsed = parse_rust_channel(raw).unwrap();
        let oracle: ::toml::Value = ::toml::from_str(raw).unwrap();
        assert_eq!(parsed, oracle["toolchain"]["channel"].as_str().unwrap());
    }

    #[test]
    fn matches_real_toml_crate_across_all_workspace_and_example_manifests() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut manifests = vec![
            repo_root.join("Cargo.toml"),
            repo_root.join("rust-toolchain.toml"),
        ];
        for sub in ["crates", "examples"] {
            let dir = repo_root.join(sub);
            if !dir.is_dir() {
                continue;
            }
            let mut stack = vec![dir];
            while let Some(cur) = stack.pop() {
                let Ok(entries) = std::fs::read_dir(&cur) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    if name.starts_with('.') || name == "target" || name == "vendor" {
                        continue;
                    }
                    if path.is_dir() {
                        stack.push(path);
                    } else if matches!(name.as_ref(), "Cargo.toml" | "engine.toml") {
                        manifests.push(path);
                    }
                }
            }
        }
        assert!(manifests.len() >= 30, "expected >=30 workspace manifests");
        for path in manifests {
            let raw = std::fs::read_to_string(&path).unwrap();
            let mini: Value = from_str(&raw)
                .unwrap_or_else(|e| panic!("mini_toml failed on {}: {e}", path.display()));
            let oracle: ::toml::Value = ::toml::from_str(&raw).unwrap();
            assert!(
                toml_eq(&mini, &oracle),
                "mini_toml diverged from toml::Value on {}",
                path.display()
            );
        }
    }
}
