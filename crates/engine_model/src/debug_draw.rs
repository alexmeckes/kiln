//! Explicit persistent diagnostic geometry, sampled read-only by renderers.
use crate::{ComponentRegistry, Diagnostic, TRANSFORM};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const DEBUG_DRAW: &str = "engine.debug_draw@1";
pub const DEBUG_CIRCLE_SEGMENTS: usize = 32;
pub const MAX_DEBUG_SEGMENTS: usize = 4096;
pub const MAX_DEBUG_LINES_PER_OWNER: usize = 64;
pub const MAX_DEBUG_CIRCLES_PER_OWNER: usize = 16;
fn depth_test() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DebugLine {
    pub start: [f64; 3],
    pub end: [f64; 3],
    pub color: [f64; 3],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DebugCircle {
    pub center: [f64; 3],
    pub normal: [f64; 3],
    pub radius: f64,
    pub color: [f64; 3],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct DebugDraw {
    pub lines: Vec<DebugLine>,
    pub circles: Vec<DebugCircle>,
    /// False means world-space coordinates; true follows the owner's full matrix.
    pub local: bool,
    #[serde(default = "depth_test")]
    pub depth_test: bool,
}
impl Default for DebugDraw {
    fn default() -> Self {
        Self {
            lines: vec![],
            circles: vec![],
            local: false,
            depth_test: true,
        }
    }
}
fn vector(value: &[f64; 3], bound: f64) -> bool {
    value.iter().all(|x| x.is_finite() && x.abs() <= bound)
}
fn color(value: &[f64; 3]) -> bool {
    value
        .iter()
        .all(|x| x.is_finite() && (0. ..=1.).contains(x))
}
impl DebugLine {
    pub fn validate(&self) -> Result<(), String> {
        if !vector(&self.start, 100000.) || !vector(&self.end, 100000.) || !color(&self.color) {
            return Err(
                "Debug line requires finite endpoints within +/-100000 and RGB 0..1".into(),
            );
        }
        Ok(())
    }
}
impl DebugCircle {
    pub fn validate(&self) -> Result<(), String> {
        if !vector(&self.center, 100000.)
            || !vector(&self.normal, 1.)
            || self.normal.iter().map(|x| x * x).sum::<f64>() < 0.000001
            || !self.radius.is_finite()
            || !(0.001..=1000.).contains(&self.radius)
            || !color(&self.color)
        {
            return Err("Debug circle requires finite center within +/-100000, nonzero normal in -1..1, radius 0.001..1000 and RGB 0..1".into());
        }
        Ok(())
    }
}
impl DebugDraw {
    pub fn validate(&self) -> Result<(), String> {
        if self.lines.len() > MAX_DEBUG_LINES_PER_OWNER
            || self.circles.len() > MAX_DEBUG_CIRCLES_PER_OWNER
        {
            return Err("Debug draw allows 64 lines and 16 circles per owner".into());
        }
        for line in &self.lines {
            line.validate()?;
        }
        for circle in &self.circles {
            circle.validate()?;
        }
        Ok(())
    }
    pub fn segment_count(&self) -> usize {
        self.lines
            .len()
            .saturating_add(self.circles.len().saturating_mul(DEBUG_CIRCLE_SEGMENTS))
    }
    /// Clear explicitly; drawing and advancing time never clear this component.
    pub fn clear(&mut self) {
        self.lines.clear();
        self.circles.clear();
    }
    /// Replace geometry atomically, preserving coordinate/depth policy.
    pub fn replace(
        &mut self,
        lines: Vec<DebugLine>,
        circles: Vec<DebugCircle>,
    ) -> Result<(), String> {
        let candidate = Self {
            lines,
            circles,
            local: self.local,
            depth_test: self.depth_test,
        };
        candidate.validate()?;
        *self = candidate;
        Ok(())
    }
    pub fn add_line(&mut self, line: DebugLine) -> Result<(), String> {
        line.validate()?;
        if self.lines.len() >= MAX_DEBUG_LINES_PER_OWNER {
            return Err("Debug line capacity exceeded".into());
        }
        self.lines.push(line);
        Ok(())
    }
    pub fn add_circle(&mut self, circle: DebugCircle) -> Result<(), String> {
        circle.validate()?;
        if self.circles.len() >= MAX_DEBUG_CIRCLES_PER_OWNER {
            return Err("Debug circle capacity exceeded".into());
        }
        self.circles.push(circle);
        Ok(())
    }
}
pub(crate) fn register(registry: &mut ComponentRegistry) {
    registry.register::<DebugDraw>(DEBUG_DRAW,json!({"requires":[TRANSFORM],"description":"Persistent explicit diagnostic lines/circles; game code sets/replaces/clears. Never expires automatically or affects physics/picking. Coordinates world-space by default, local:true follows composed transform. One-pixel opaque RGB lines; optional depth_test:true. 64 lines/16 circles per owner, 4096 generated segments across complete scene including dormant owners.","fields":{"lines":"up to 64 {start:float3 +/-100000,end:float3 +/-100000,color:RGB 0..1}","circles":"up to 16 {center:float3 +/-100000,normal:nonzero float3 -1..1,radius:0.001..1000,color:RGB 0..1}; fixed 32 segments","local":"bool default false","depth_test":"bool default true"}}),DebugDraw::validate).expect("debug draw contract");
    registry
        .register_scene_validator("engine.debug_draw.capacity@1", |scene| {
            let mut segments = 0;
            for entity in scene.entities.values() {
                if let Some(value) = entity.components.get(DEBUG_DRAW)
                    && let Ok(draw) = DebugDraw::deserialize(value)
                    && draw.validate().is_ok()
                {
                    segments += draw.segment_count();
                }
            }
            if segments > MAX_DEBUG_SEGMENTS {
                vec![Diagnostic::new(
                    "debug_draw_capacity",
                    "/entities",
                    "Complete scene exceeds 4096 debug segments, including dormant owners",
                )]
            } else {
                vec![]
            }
        })
        .expect("debug draw capacity validator");
}
