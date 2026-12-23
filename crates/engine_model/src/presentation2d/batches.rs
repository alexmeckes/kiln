use super::{
    MAX_SPRITE_TINT_RGB, center_anchor, full_uv, is_false, is_zero_f32, is_zero_u32, nearest,
    unit_size, validate_common, validate_sprite_geometry, validate_sprite_tint, white,
};
use crate::presentation2d::SpriteBlend;
use serde::{Deserialize, Serialize};

pub const MAX_2D_QUADS: usize = 65_536;
pub const MAX_SPRITE_BATCHES2D: usize = 256;
pub const SPRITE_BATCHES2D: &str = "engine.sprite_batches@1";
pub(super) const PARALLEL_SPRITE_THRESHOLD: usize = 2_048;
pub(super) const PARALLEL_SPRITE_MIN_CHUNK: usize = 512;

/// One sprite quad in a game-owned `SpriteBatch2d`, outside the 4,096-entity cap.
/// When `id != 0`, 2-tick presentation interpolation matches instances by `id` within
/// compatible batches; otherwise instances match positionally when lengths agree.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SpriteInstance2d {
    /// Stable caller-chosen identifier for 2-tick interpolation (`0` = positional).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub id: u32,
    /// World-space `[x, y, z]` position (XY plane plus painter depth Z).
    pub position: [f32; 3],
    /// Z-axis rotation in radians.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub rotation: f32,
    #[serde(default = "unit_size")]
    pub size: [f32; 2],
    #[serde(default = "center_anchor")]
    pub anchor: [f32; 2],
    #[serde(default = "full_uv")]
    pub uv_rect: [f32; 4],
    #[serde(default = "white")]
    pub tint: [f32; 4],
    #[serde(default, skip_serializing_if = "is_false")]
    pub flip_x: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub flip_y: bool,
}

impl Default for SpriteInstance2d {
    fn default() -> Self {
        Self {
            id: 0,
            position: [0.; 3],
            rotation: 0.,
            size: unit_size(),
            anchor: center_anchor(),
            uv_rect: full_uv(),
            tint: white(),
            flip_x: false,
            flip_y: false,
        }
    }
}

impl SpriteInstance2d {
    #[inline]
    fn is_valid_fast(&self) -> bool {
        let [x, y, z] = self.position;
        let [r, g, b, a] = self.tint;
        let [w, h] = self.size;
        let [ax, ay] = self.anchor;
        let [u0, v0, u1, v1] = self.uv_rect;
        let pos_ok = (-100_000.0..=100_000.0).contains(&x)
            & (-100_000.0..=100_000.0).contains(&y)
            & (-100_000.0..=100_000.0).contains(&z)
            & (-100_000.0..=100_000.0).contains(&self.rotation);
        let tint_ok = (0.0..=MAX_SPRITE_TINT_RGB).contains(&r)
            & (0.0..=MAX_SPRITE_TINT_RGB).contains(&g)
            & (0.0..=MAX_SPRITE_TINT_RGB).contains(&b)
            & (0.0..=1.0).contains(&a);
        let geom_ok = (0.001..=1000.0).contains(&w)
            & (0.001..=1000.0).contains(&h)
            & (0.0..=1.0).contains(&ax)
            & (0.0..=1.0).contains(&ay)
            & (0.0..=1.0).contains(&u0)
            & (0.0..=1.0).contains(&v0)
            & (0.0..=1.0).contains(&u1)
            & (0.0..=1.0).contains(&v1)
            & (u0 < u1)
            & (v0 < v1);
        pos_ok & tint_ok & geom_ok
    }

    #[cold]
    #[inline(never)]
    pub(super) fn validate_slow(&self) -> Result<(), String> {
        let [x, y, z] = self.position;
        if !(-100_000.0..=100_000.0).contains(&x)
            || !(-100_000.0..=100_000.0).contains(&y)
            || !(-100_000.0..=100_000.0).contains(&z)
        {
            return Err("Sprite instance position must be finite within [-100000,100000]".into());
        }
        if !(-100_000.0..=100_000.0).contains(&self.rotation) {
            return Err("Sprite instance rotation must be finite within [-100000,100000]".into());
        }
        validate_sprite_tint(&self.tint)?;
        validate_sprite_geometry(&self.size, &self.anchor, &self.uv_rect)
    }

    #[inline]
    pub fn validate(&self) -> Result<(), String> {
        if self.is_valid_fast() {
            return Ok(());
        }
        self.validate_slow()
    }
}

/// Homogeneous batch of 2D sprite instances sharing a texture, filter, layer, and blend mode.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SpriteBatch2d {
    pub texture: String,
    #[serde(default = "nearest")]
    pub filter: String,
    #[serde(default)]
    pub layer: i32,
    #[serde(default, skip_serializing_if = "SpriteBlend::is_default")]
    pub blend: SpriteBlend,
    #[serde(default)]
    pub instances: Vec<SpriteInstance2d>,
}

impl Default for SpriteBatch2d {
    fn default() -> Self {
        Self {
            texture: String::new(),
            filter: nearest(),
            layer: 0,
            blend: SpriteBlend::default(),
            instances: Vec::new(),
        }
    }
}

impl SpriteBatch2d {
    pub fn validate(&self) -> Result<(), String> {
        validate_common(&self.texture, &[1.; 4], self.layer, &self.filter)?;
        if self.instances.len() > MAX_2D_QUADS {
            return Err(format!(
                "Sprite batch exceeds {MAX_2D_QUADS} instance limit"
            ));
        }
        if self.instances.len() >= PARALLEL_SPRITE_THRESHOLD && crate::parallel::worker_count() > 1
        {
            return crate::parallel::try_for_each_chunk(
                self.instances.len(),
                PARALLEL_SPRITE_MIN_CHUNK,
                |range| {
                    for instance in &self.instances[range] {
                        instance.validate()?;
                    }
                    Ok(())
                },
            );
        }
        for instance in &self.instances {
            instance.validate()?;
        }
        Ok(())
    }
}

/// Game-owned collection of 2D sprite batches outside the 4,096-entity cap, sharing the
/// 65,536-quad 2D renderer budget (`MAX_2D_QUADS`).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SpriteBatches2d {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub batches: Vec<SpriteBatch2d>,
}

impl SpriteBatches2d {
    pub fn total_instances(&self) -> usize {
        self.batches.iter().map(|b| b.instances.len()).sum()
    }

    /// Return the existing batch matching `(texture, filter, layer, blend)`, or append a new
    /// empty batch with those parameters and return a mutable reference to it.
    pub fn batch_mut(
        &mut self,
        texture: &str,
        filter: &str,
        layer: i32,
        blend: SpriteBlend,
    ) -> &mut SpriteBatch2d {
        if let Some(pos) = self.batches.iter().position(|b| {
            b.texture == texture && b.filter == filter && b.layer == layer && b.blend == blend
        }) {
            return &mut self.batches[pos];
        }
        self.batches.push(SpriteBatch2d {
            texture: texture.to_owned(),
            filter: filter.to_owned(),
            layer,
            blend,
            instances: Vec::new(),
        });
        self.batches.last_mut().expect("pushed sprite batch")
    }

    /// Push one instance into the batch matching `(texture, filter, layer, blend)`, creating
    /// the batch if it does not already exist.
    pub fn push_instance(
        &mut self,
        texture: &str,
        filter: &str,
        layer: i32,
        blend: SpriteBlend,
        instance: SpriteInstance2d,
    ) {
        self.batch_mut(texture, filter, layer, blend)
            .instances
            .push(instance);
    }

    /// Clear all instances across every batch while retaining batch entries and their
    /// allocated `Vec` capacities for zero-reallocation per-tick rebuilds.
    pub fn clear_instances(&mut self) {
        for batch in &mut self.batches {
            batch.instances.clear();
        }
    }

    /// Retain only instances matching `keep` across every batch, preserving order and
    /// allocated batch capacities.
    pub fn retain_instances(&mut self, mut keep: impl FnMut(&SpriteInstance2d) -> bool) {
        for batch in &mut self.batches {
            batch.instances.retain(&mut keep);
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.batches.len() > MAX_SPRITE_BATCHES2D {
            return Err(format!(
                "Sprite batches exceed {MAX_SPRITE_BATCHES2D}-batch limit"
            ));
        }
        let mut total = 0usize;
        for batch in &self.batches {
            batch.validate()?;
            total = total
                .checked_add(batch.instances.len())
                .ok_or("Sprite batch count overflow")?;
            if total > MAX_2D_QUADS {
                return Err(format!(
                    "Sprite batches exceed {MAX_2D_QUADS} total instances"
                ));
            }
        }
        Ok(())
    }
}
