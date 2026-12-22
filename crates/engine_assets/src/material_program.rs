//! Immutable, bounded fragment programs shared by project validation and GPU
//! admission. Authored code cannot declare resources, entry points or loops.
mod compiler;
mod source;

pub use compiler::{CompiledMaterialProgram, default_surface_program_wgsl};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const MATERIAL_PROGRAM_FORMAT: &str = "engine-material-program";
pub const MAX_MATERIAL_PROGRAM_BYTES: usize = 64 * 1024;
pub const MAX_MATERIAL_SOURCE_BYTES: usize = 16 * 1024;
pub const MAX_PROGRAM_PARAMETERS: usize = 16;
pub const MAX_PROGRAM_TEXTURES: usize = 4;
pub const MAX_PROGRAM_FUNCTIONS: usize = 16;
pub const MAX_PROGRAM_EXPRESSIONS: usize = 4096;
pub const MAX_PROGRAM_EXPANDED_COST: usize = 8192;
pub const MAX_PROGRAM_TEXTURE_SAMPLES: usize = 32;
pub const STDLIB_FUNCTION_NAMES: &[&str] = &[
    "engine_hash21",
    "engine_value_noise2d",
    "engine_fbm2d",
    "engine_sdf_circle",
    "engine_sdf_box",
    "engine_hsv_to_rgb",
    "engine_rgb_to_hsv",
    "engine_fresnel",
    "engine_remap",
    "engine_palette_cos",
    "engine_dither_bayer4",
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProgramSourceLocation {
    /// One-based line and UTF-8 byte column in the authored `source` field.
    pub line: u32,
    pub column: u32,
    pub offset: usize,
    pub length: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MaterialProgramDiagnostic {
    pub code: String,
    pub path: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<ProgramSourceLocation>,
}
impl MaterialProgramDiagnostic {
    #[cold]
    #[inline(never)]
    fn new(code: &str, path: &str, message: &str) -> Self {
        Self {
            code: code.into(),
            path: path.into(),
            message: message.into(),
            location: None,
        }
    }
    #[cold]
    #[inline(never)]
    fn with_path(code: &str, path: String, message: &str) -> Self {
        Self {
            code: code.into(),
            path,
            message: message.into(),
            location: None,
        }
    }
    #[cold]
    #[inline(never)]
    fn with_message(code: &str, path: &str, message: String) -> Self {
        Self {
            code: code.into(),
            path: path.into(),
            message,
            location: None,
        }
    }
    #[cold]
    #[inline(never)]
    fn owned(code: &str, path: String, message: String) -> Self {
        Self {
            code: code.into(),
            path,
            message,
            location: None,
        }
    }
    #[cfg(feature = "shader-compiler")]
    #[cold]
    #[inline(never)]
    fn source(code: &str, message: &str, text: &str, offset: usize, length: usize) -> Self {
        Self::source_owned(code, message.into(), text, offset, length)
    }
    #[cfg(feature = "shader-compiler")]
    #[cold]
    #[inline(never)]
    fn source_owned(code: &str, message: String, text: &str, offset: usize, length: usize) -> Self {
        // Compiler spans are byte offsets. Clamp defensively so diagnostics for
        // malformed Unicode never panic while slicing the original source.
        let mut offset = offset.min(text.len());
        while !text.is_char_boundary(offset) {
            offset -= 1;
        }
        let mut end = offset.saturating_add(length).min(text.len());
        while !text.is_char_boundary(end) {
            end += 1;
        }
        let prefix = &text[..offset];
        Self {
            code: code.into(),
            path: "/source".into(),
            message,
            location: Some(ProgramSourceLocation {
                line: prefix.bytes().filter(|b| *b == b'\n').count() as u32 + 1,
                column: (offset - prefix.rfind('\n').map_or(0, |i| i + 1)) as u32 + 1,
                offset,
                length: end - offset,
            }),
        }
    }
}
pub type MaterialProgramResult<T> = Result<T, Vec<MaterialProgramDiagnostic>>;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProgramParameterKind {
    Float,
    Vec2,
    Vec3,
    Vec4,
}
impl ProgramParameterKind {
    pub fn width(self) -> usize {
        match self {
            Self::Float => 1,
            Self::Vec2 => 2,
            Self::Vec3 => 3,
            Self::Vec4 => 4,
        }
    }
    #[cfg(feature = "shader-compiler")]
    fn wgsl(self) -> &'static str {
        match self {
            Self::Float => "f32",
            Self::Vec2 => "vec2<f32>",
            Self::Vec3 => "vec3<f32>",
            Self::Vec4 => "vec4<f32>",
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProgramParameter {
    #[serde(rename = "type")]
    pub kind: ProgramParameterKind,
    pub default: Value,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProgramTextureRole {
    #[default]
    Color,
    Data,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProgramTexture {
    pub asset: String,
    #[serde(default)]
    pub role: ProgramTextureRole,
}
/// Selects the engine-owned shader interface. Omission preserves surface assets.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProgramDomain {
    #[default]
    Surface,
    Post,
    Sprite,
}
impl ProgramDomain {
    pub fn is_surface(&self) -> bool {
        *self == Self::Surface
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MaterialProgram {
    #[serde(default, skip_serializing_if = "ProgramDomain::is_surface")]
    pub domain: ProgramDomain,
    pub format: String,
    pub version: u32,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub parameters: BTreeMap<String, ProgramParameter>,
    #[serde(default)]
    pub textures: BTreeMap<String, ProgramTexture>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vertex: Option<VertexProgram>,
    pub source: String,
}
/// Conservative mesh-local displacement radius, enforced by the generated hook.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct VertexProgram {
    pub max_displacement: f32,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProgramParameterBinding {
    pub name: String,
    pub slot: u32,
    pub kind: ProgramParameterKind,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProgramTextureBinding {
    pub name: String,
    pub slot: u32,
    pub asset: String,
    pub role: ProgramTextureRole,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProgramStats {
    pub source_bytes: usize,
    pub functions: usize,
    pub expressions: usize,
    pub expanded_cost: usize,
    pub texture_samples: usize,
}
impl MaterialProgram {
    pub fn parse(bytes: &[u8]) -> MaterialProgramResult<Self> {
        if bytes.len() > MAX_MATERIAL_PROGRAM_BYTES {
            return Err(vec![MaterialProgramDiagnostic::new(
                "material_program_bytes",
                "",
                "Material program JSON exceeds 64 KiB",
            )]);
        }
        let unique: source::UniqueJson = serde_json::from_slice(bytes).map_err(|e| {
            vec![MaterialProgramDiagnostic::with_message(
                "material_program_json",
                "",
                e.to_string(),
            )]
        })?;
        let program: Self = serde_json::from_value(unique.0).map_err(|e| {
            vec![MaterialProgramDiagnostic::with_message(
                "material_program_contract",
                "",
                e.to_string(),
            )]
        })?;
        program.compile()?;
        Ok(program)
    }
    /// Validate authored source and generate the exact resource/accessor prelude
    /// used by renderer pipelines. The result deliberately has no entry point.
    pub fn compile(&self) -> MaterialProgramResult<CompiledMaterialProgram> {
        self.validate_contract()?;
        compiler::compile(self).map_err(|e| vec![e])
    }
    pub fn validate_parameters(
        &self,
        overrides: &BTreeMap<String, Value>,
    ) -> MaterialProgramResult<()> {
        self.resolve_parameters(overrides).map(|_| ())
    }
    /// Slot order is lexicographic parameter-name order. Every slot occupies a
    /// vec4 to keep uniform alignment identical on WebGPU and WebGL2.
    pub fn resolve_parameters(
        &self,
        overrides: &BTreeMap<String, Value>,
    ) -> MaterialProgramResult<[[f32; 4]; 16]> {
        self.validate_contract()?;
        self.resolve_parameters_validated(overrides)
    }
    /// Resolve parameter overrides for a program whose contract has already been
    /// admitted (e.g. compiled and cached by `SceneRenderer`).
    pub fn resolve_parameters_validated(
        &self,
        overrides: &BTreeMap<String, Value>,
    ) -> MaterialProgramResult<[[f32; 4]; 16]> {
        let mut errors = Vec::new();
        if overrides.len() > MAX_PROGRAM_PARAMETERS {
            errors.push(MaterialProgramDiagnostic::new(
                "material_parameter_budget",
                "/parameters",
                "At most 16 overrides are permitted",
            ));
        }
        for name in overrides.keys() {
            if !self.parameters.contains_key(name) {
                errors.push(MaterialProgramDiagnostic::with_path(
                    "material_parameter_unknown",
                    format!("/parameters/{name}"),
                    "Parameter is not declared by this material program",
                ));
            }
        }
        let mut packed = [[0.; 4]; 16];
        for (index, (name, parameter)) in self.parameters.iter().enumerate() {
            match parameter_values(
                parameter.kind,
                overrides.get(name).unwrap_or(&parameter.default),
            ) {
                Some(value) => packed[index] = value,
                None => errors.push(MaterialProgramDiagnostic::owned(
                    "material_parameter_type",
                    format!("/parameters/{name}"),
                    format!("Expected {:?}, finite within +/-10000", parameter.kind),
                )),
            }
        }
        if errors.is_empty() {
            Ok(packed)
        } else {
            Err(errors)
        }
    }
    pub fn texture_dependencies(&self) -> Vec<String> {
        let mut deps: Vec<String> = self.textures.values().map(|t| t.asset.clone()).collect();
        deps.sort_unstable();
        deps.dedup();
        deps
    }
    fn validate_contract(&self) -> MaterialProgramResult<()> {
        let mut errors = Vec::new();
        if self.domain == ProgramDomain::Post && self.vertex.is_some() {
            errors.push(MaterialProgramDiagnostic::new(
                "post_vertex_contract",
                "/vertex",
                "Post effects cannot declare vertex deformation",
            ));
        }
        if self.domain == ProgramDomain::Sprite && self.vertex.is_some() {
            errors.push(MaterialProgramDiagnostic::new(
                "sprite_vertex_contract",
                "/vertex",
                "Sprite effects cannot declare vertex deformation",
            ));
        }
        if self.format != MATERIAL_PROGRAM_FORMAT || self.version != 1 {
            errors.push(MaterialProgramDiagnostic::new(
                "material_program_format",
                "/format",
                "Expected engine-material-program version 1",
            ));
        }
        if self.vertex.as_ref().is_some_and(|v| {
            !v.max_displacement.is_finite()
                || v.max_displacement <= 0.
                || v.max_displacement > 10000.
        }) {
            errors.push(MaterialProgramDiagnostic::new(
                "vertex_bounds",
                "/vertex/max_displacement",
                "Expected finite displacement radius in (0,10000]",
            ));
        }
        if self.label.len() > 96 || self.label.chars().any(char::is_control) {
            errors.push(MaterialProgramDiagnostic::new(
                "material_program_label",
                "/label",
                "Label allows at most 96 bytes without controls",
            ));
        }
        if self.source.is_empty() || self.source.len() > MAX_MATERIAL_SOURCE_BYTES {
            errors.push(MaterialProgramDiagnostic::new(
                "material_source_bytes",
                "/source",
                "WGSL source requires 1..16384 bytes",
            ));
        }
        if self.parameters.len() > MAX_PROGRAM_PARAMETERS
            || self.textures.len() > MAX_PROGRAM_TEXTURES
        {
            errors.push(MaterialProgramDiagnostic::new(
                "material_program_budget",
                "",
                "Programs allow at most 16 parameters and four textures",
            ));
        }
        for (name, parameter) in &self.parameters {
            if !identifier(name) || parameter_values(parameter.kind, &parameter.default).is_none() {
                errors.push(MaterialProgramDiagnostic::with_path("material_parameter", format!("/parameters/{name}"), "Parameters need 1..32 ASCII identifier names and a matching finite scalar/vector default within +/-10000"));
            }
        }
        for (name, texture) in &self.textures {
            if !identifier(name) || !crate::is_lowercase_sha256(&texture.asset) {
                errors.push(MaterialProgramDiagnostic::with_path("material_texture", format!("/textures/{name}"), "Textures need 1..32 ASCII identifier names and lowercase SHA256 image asset IDs"));
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}
fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name.as_bytes()[0].is_ascii_alphabetic()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
fn parameter_values(kind: ProgramParameterKind, value: &Value) -> Option<[f32; 4]> {
    let values: &[Value] = if kind == ProgramParameterKind::Float {
        std::slice::from_ref(value)
    } else {
        value.as_array()?.as_slice()
    };
    if values.len() != kind.width() {
        return None;
    }
    let mut result = [0.; 4];
    for (dst, value) in result.iter_mut().zip(values) {
        let number = value.as_f64()?;
        if !number.is_finite() || number.abs() > 10000. {
            return None;
        }
        *dst = number as f32;
    }
    Some(result)
}

#[cfg(all(test, feature = "shader-compiler"))]
mod parameter_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn resolve_parameters_validated_matches_resolve_parameters() {
        let source = json!({
            "format": MATERIAL_PROGRAM_FORMAT,
            "version": 1,
            "parameters": {
                "amount": { "type": "float", "default": 0.25 },
                "tint": { "type": "vec3", "default": [1.0, 0.5, 0.25] }
            },
            "source": "fn material_effect(input: MaterialInput) -> MaterialOutput { return material_default(input); }"
        })
        .to_string();
        let program = MaterialProgram::parse(source.as_bytes()).unwrap();
        let valid = BTreeMap::from([("amount".into(), json!(0.75))]);
        assert_eq!(
            program.resolve_parameters_validated(&valid),
            program.resolve_parameters(&valid)
        );
        let invalid = BTreeMap::from([
            ("amount".into(), json!([1.0, 2.0])),
            ("unknown".into(), json!(1.0)),
        ]);
        assert_eq!(
            program.resolve_parameters_validated(&invalid),
            program.resolve_parameters(&invalid)
        );
    }

    #[test]
    fn default_surface_program_wgsl_matches_compiler_output_exactly() {
        let compiled = MaterialProgram {
            domain: ProgramDomain::Surface,
            format: MATERIAL_PROGRAM_FORMAT.into(),
            version: 1,
            label: String::new(),
            parameters: Default::default(),
            textures: Default::default(),
            vertex: None,
            source: "fn material_effect(input: MaterialInput) -> MaterialOutput { return material_default(input); }".into(),
        }
        .compile()
        .expect("default surface program compiles");
        assert_eq!(default_surface_program_wgsl(), compiled.wgsl);
    }
}

#[cfg(all(test, not(feature = "shader-compiler")))]
mod disabled_compiler_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shader_compiler_disabled_returns_clean_diagnostic() {
        let source = json!({
            "format": MATERIAL_PROGRAM_FORMAT,
            "version": 1,
            "source": "fn material_effect(input: MaterialInput) -> MaterialOutput { return material_default(input); }"
        })
        .to_string();
        let err = MaterialProgram::parse(source.as_bytes()).unwrap_err();
        assert_eq!(err.len(), 1);
        assert_eq!(err[0].code, "feature_disabled");
        assert_eq!(err[0].message, "Shader compiler is disabled in this build");

        let sprite_source = json!({
            "format": MATERIAL_PROGRAM_FORMAT,
            "version": 1,
            "domain": "sprite",
            "source": "fn sprite_effect(input: SpriteInput) -> SpriteOutput { return sprite_default(input); }"
        })
        .to_string();
        let sprite_err = MaterialProgram::parse(sprite_source.as_bytes()).unwrap_err();
        assert_eq!(sprite_err.len(), 1);
        assert_eq!(sprite_err[0].code, "feature_disabled");
        assert_eq!(
            sprite_err[0].message,
            "Shader compiler is disabled in this build"
        );
    }

    #[test]
    fn default_surface_program_wgsl_works_without_shader_compiler() {
        let wgsl = default_surface_program_wgsl();
        assert!(wgsl.contains("fn vertex_effect("));
        assert!(wgsl.contains("fn material_effect("));
        assert!(wgsl.contains("const _engine_vertex_radius: f32 = 0.0;"));
    }
}
