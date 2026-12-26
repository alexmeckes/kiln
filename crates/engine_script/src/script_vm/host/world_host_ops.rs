//! Spatial query helpers, transform mutations, presentation/UI updates, and entity
//! spawn/despawn operations for [`super::world_host::WorldScriptHost`].

use super::canonical_f32;
use super::world_host::WorldScriptHost;
use crate::script_vm::eval::ScriptHost;
use crate::script_vm::{
    MAX_SCRIPT_POSITION_ABS, MAX_SCRIPT_SCALE, MAX_SCRIPT_SPAWN_ENTITIES, MAX_SCRIPT_STRING_BYTES,
    MIN_SCRIPT_SCALE, ScriptValue,
};
use engine_core::{
    EntityHandle, Material, Presentation, Shape, Sprite, Transform, activation::Activation,
};
use engine_model::EntityDef;
use engine_ui::ui::{UiElement, UiState};
use engine_ui::ui_text::{UiText, UiTextSpan};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

fn deterministic_spawn_uuid(seed: u64, seq: u64) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"kiln-script-spawn-v1");
    hasher.update(seed.to_le_bytes());
    hasher.update(seq.to_le_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    // Set RFC 4122 v4 version and variant bits so `is_canonical_uuid` always passes.
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    uuid::Uuid::from_bytes(bytes).to_string()
}

fn normalize_primitive_kind(kind: &str) -> Result<&'static str, String> {
    match kind {
        "box" | "cube" => Ok("box"),
        "sphere" => Ok("sphere"),
        "capsule" => Ok("capsule"),
        "cylinder" => Ok("cylinder"),
        "ring" => Ok("ring"),
        other => Err(format!(
            "Unsupported primitive kind '{other}'; expected box, sphere, capsule, cylinder, or ring"
        )),
    }
}

impl WorldScriptHost<'_> {
    #[inline]
    pub(super) fn is_entity_active_fast(&self, id: &str) -> bool {
        !self.has_activation || self.world.is_entity_active(id)
    }

    #[inline]
    pub(super) fn is_handle_active_fast(&self, handle: EntityHandle) -> bool {
        if !self.has_activation {
            return true;
        }
        if self
            .world
            .get_by_handle::<Activation>(handle)
            .is_some_and(|a| !a.enabled)
        {
            return false;
        }
        if self.world.parent_by_handle(handle).is_none() {
            return true;
        }
        self.world
            .entity_id(handle)
            .is_some_and(|id| self.world.is_entity_active(id))
    }

    #[inline]
    pub(super) fn find_nearest_entity_handle(
        &self,
        name_prefix: &str,
        max_radius: f64,
    ) -> Option<EntityHandle> {
        if !max_radius.is_finite() || max_radius < 0.0 {
            return None;
        }
        let origin = self.get_pos();
        let [ox, oy, oz] = origin;
        let mut spatial = self.spatial_index.borrow_mut();
        spatial.ensure_built(self.world, max_radius);
        let mut best: Option<(f64, EntityHandle)> = None;
        spatial.for_each_in_radius(origin, max_radius, |handle, pos| {
            if handle == self.entity_handle {
                return;
            }
            let dx = f64::from(pos[0]) - ox;
            if dx.abs() > max_radius {
                return;
            }
            let dy = f64::from(pos[1]) - oy;
            if dy.abs() > max_radius {
                return;
            }
            let dz = f64::from(pos[2]) - oz;
            if dz.abs() > max_radius {
                return;
            }
            if !name_prefix.is_empty() {
                let label_match = self
                    .world
                    .label_by_handle(handle)
                    .is_some_and(|label| label.starts_with(name_prefix));
                if !label_match
                    && !self
                        .world
                        .entity_id(handle)
                        .is_some_and(|id| id.starts_with(name_prefix))
                {
                    return;
                }
            }
            if !self.is_handle_active_fast(handle) {
                return;
            }
            let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
            if !dist.is_finite() || dist > max_radius {
                return;
            }
            // Bit-exact ascending-UUID tie-breaking matching linear `iter_handles::<Transform>()`.
            let is_closer = match best {
                None => true,
                Some((best_dist, best_h)) => {
                    dist < best_dist
                        || (dist == best_dist
                            && self.world.entity_id(handle).unwrap_or("")
                                < self.world.entity_id(best_h).unwrap_or(""))
                }
            };
            if is_closer {
                best = Some((dist, handle));
            }
        });
        best.map(|(_, h)| h)
    }

    #[inline]
    pub(super) fn find_entity_by_label_handle(&self, label: &str) -> Option<EntityHandle> {
        if label.is_empty() {
            return None;
        }
        self.label_index.borrow_mut().get(self.world, label)
    }

    pub(super) fn find_nearest_with_component_handle(
        &self,
        kind: &str,
        max_dist: Option<f64>,
    ) -> Option<EntityHandle> {
        if kind.is_empty() {
            return None;
        }
        if let Some(limit) = max_dist
            && (!limit.is_finite() || limit < 0.0)
        {
            return None;
        }
        let origin = self.get_pos();
        let [ox, oy, oz] = origin;
        let mut spatial = self.spatial_index.borrow_mut();
        spatial.ensure_built(self.world, max_dist.unwrap_or(8.0));
        let mut best: Option<(f64, EntityHandle)> = None;
        let consider = |handle: EntityHandle, pos: [f32; 3]| {
            if handle == self.entity_handle {
                return;
            }
            let dx = f64::from(pos[0]) - ox;
            let dy = f64::from(pos[1]) - oy;
            let dz = f64::from(pos[2]) - oz;
            if let Some(limit) = max_dist
                && (dx.abs() > limit || dy.abs() > limit || dz.abs() > limit)
            {
                return;
            }
            let Some(id) = self.world.entity_id(handle) else {
                return;
            };
            if !self.world.has_component_named(id, kind) || !self.is_handle_active_fast(handle) {
                return;
            }
            let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
            if !dist.is_finite() || max_dist.is_some_and(|limit| dist > limit) {
                return;
            }
            let is_closer = match best {
                None => true,
                Some((best_dist, best_h)) => {
                    dist < best_dist
                        || (dist == best_dist && id < self.world.entity_id(best_h).unwrap_or(""))
                }
            };
            if is_closer {
                best = Some((dist, handle));
            }
        };
        if let Some(limit) = max_dist {
            spatial.for_each_in_radius(origin, limit, consider);
        } else {
            spatial.for_each_all(consider);
        }
        best.map(|(_, h)| h)
    }

    pub(super) fn count_entities_in_radius_impl(&self, center: [f64; 3], radius: f64) -> usize {
        if !radius.is_finite() || radius < 0.0 {
            return 0;
        }
        let mut spatial = self.spatial_index.borrow_mut();
        spatial.ensure_built(self.world, radius);
        let mut count = 0usize;
        spatial.for_each_in_radius(center, radius, |handle, pos| {
            if handle == self.entity_handle {
                return;
            }
            let dx = f64::from(pos[0]) - center[0];
            if dx.abs() > radius {
                return;
            }
            let dy = f64::from(pos[1]) - center[1];
            if dy.abs() > radius {
                return;
            }
            let dz = f64::from(pos[2]) - center[2];
            if dz.abs() > radius {
                return;
            }
            if !self.is_handle_active_fast(handle) {
                return;
            }
            let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
            if dist.is_finite() && dist <= radius {
                count += 1;
            }
        });
        count
    }

    pub(super) fn find_entity_in_radius_handle(
        &self,
        center: [f64; 3],
        radius: f64,
        index: usize,
    ) -> Option<EntityHandle> {
        if !radius.is_finite() || radius < 0.0 {
            return None;
        }
        let mut spatial = self.spatial_index.borrow_mut();
        spatial.ensure_built(self.world, radius);
        let mut matches = self.radius_matches.borrow_mut();
        matches.clear();
        spatial.for_each_in_radius(center, radius, |handle, pos| {
            if handle == self.entity_handle {
                return;
            }
            let dx = f64::from(pos[0]) - center[0];
            if dx.abs() > radius {
                return;
            }
            let dy = f64::from(pos[1]) - center[1];
            if dy.abs() > radius {
                return;
            }
            let dz = f64::from(pos[2]) - center[2];
            if dz.abs() > radius {
                return;
            }
            if !self.is_handle_active_fast(handle) {
                return;
            }
            let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
            if dist.is_finite() && dist <= radius && self.world.entity_id(handle).is_some() {
                matches.push((dist, handle));
            }
        });
        matches.sort_by(|(da, ha), (db, hb)| {
            da.total_cmp(db).then_with(|| {
                self.world
                    .entity_id(*ha)
                    .unwrap_or("")
                    .cmp(self.world.entity_id(*hb).unwrap_or(""))
            })
        });
        matches.get(index).map(|(_, h)| *h)
    }

    #[inline]
    pub(super) fn resolve_handle(&self, id: &str) -> Option<EntityHandle> {
        if id == self.entity_id {
            Some(self.entity_handle)
        } else {
            self.world.entity_handle(id)
        }
    }

    pub(super) fn get_cd_global_fallback(&self, key: &str) -> Option<ScriptValue> {
        if self.dense_globals.loaded
            && let Some(rest) = key.strip_prefix("__cd:")
            && let Some((uuid, cd_name)) = rest.split_once(':')
            && let Some(handle) = self.world.entity_handle(uuid)
            && let Some(cd_id) = self.interner.get(cd_name)
            && let Some(list) = self.dense_globals.cooldowns_by_handle.get(handle.index())
            && let Some(&(_, last)) = list.iter().find(|(id, _)| *id == cd_id)
        {
            return Some(ScriptValue::Int(last));
        }
        self.state.globals.get(key).cloned()
    }

    #[inline]
    pub(super) fn set_pos_impl(&mut self, pos: [f64; 3]) -> Result<(), String> {
        if !pos
            .iter()
            .all(|v| v.is_finite() && v.abs() <= MAX_SCRIPT_POSITION_ABS)
        {
            return Err(format!(
                "set_pos coordinates must be finite within +/-{MAX_SCRIPT_POSITION_ABS}"
            ));
        }
        let next = [
            canonical_f32(pos[0] as f32),
            canonical_f32(pos[1] as f32),
            canonical_f32(pos[2] as f32),
        ];
        let Some(transform) = self.cached_transform.as_mut() else {
            return Err(format!(
                "set_pos requires {} on entity {}",
                engine_model::TRANSFORM,
                self.entity_id
            ));
        };
        if transform.translation.map(f32::to_bits) == next.map(f32::to_bits) {
            return Ok(());
        }
        transform.translation = next;
        self.transform_dirty = true;
        self.translation_dirty = true;
        Ok(())
    }

    #[inline]
    pub(super) fn translate_impl(&mut self, delta: [f64; 3]) -> Result<(), String> {
        if !delta
            .iter()
            .all(|v| v.is_finite() && v.abs() <= MAX_SCRIPT_POSITION_ABS)
        {
            return Err(format!(
                "translate delta must be finite within +/-{MAX_SCRIPT_POSITION_ABS}"
            ));
        }
        let Some(transform) = self.cached_transform.as_mut() else {
            return Err(format!(
                "translate requires {} on entity {}",
                engine_model::TRANSFORM,
                self.entity_id
            ));
        };
        let mut next = [0.0_f32; 3];
        for ((dst, cur), d) in next.iter_mut().zip(transform.translation).zip(delta) {
            let val = f64::from(cur) + d;
            if !val.is_finite() || val.abs() > MAX_SCRIPT_POSITION_ABS {
                return Err(format!(
                    "translate produced out-of-bounds transform (limit +/-{MAX_SCRIPT_POSITION_ABS})"
                ));
            }
            *dst = canonical_f32(val as f32);
        }
        if transform.translation.map(f32::to_bits) == next.map(f32::to_bits) {
            return Ok(());
        }
        transform.translation = next;
        self.transform_dirty = true;
        self.translation_dirty = true;
        Ok(())
    }

    #[inline]
    pub(super) fn set_entity_pos_impl(&mut self, id: &str, pos: [f64; 3]) -> Result<bool, String> {
        if !pos
            .iter()
            .all(|v| v.is_finite() && v.abs() <= MAX_SCRIPT_POSITION_ABS)
        {
            return Err(format!(
                "set_entity_pos coordinates must be finite within +/-{MAX_SCRIPT_POSITION_ABS}"
            ));
        }
        let next = [
            canonical_f32(pos[0] as f32),
            canonical_f32(pos[1] as f32),
            canonical_f32(pos[2] as f32),
        ];
        if id == self.entity_id {
            let Some(transform) = self.cached_transform.as_mut() else {
                return Ok(false);
            };
            if transform.translation.map(f32::to_bits) != next.map(f32::to_bits) {
                transform.translation = next;
                self.transform_dirty = true;
                self.translation_dirty = true;
            }
            return Ok(true);
        }
        let Some(handle) = self.world.entity_handle(id) else {
            return Ok(false);
        };
        let Some(existing) = self.world.get_by_handle::<Transform>(handle) else {
            return Ok(false);
        };
        if existing.translation.map(f32::to_bits) == next.map(f32::to_bits) {
            return Ok(true);
        }
        if let Some(transform) = self.world.get_mut_by_handle::<Transform>(handle) {
            transform.translation = next;
        }
        self.spatial_index.borrow_mut().update_pos(handle, next);
        Ok(true)
    }

    #[inline]
    pub(super) fn set_rotation_impl(&mut self, yaw_rad: f64) -> Result<(), String> {
        if !yaw_rad.is_finite() {
            return Err("set_rotation yaw must be finite".into());
        }
        let half = yaw_rad * 0.5;
        let next = [
            0.0,
            canonical_f32(libm::sin(half) as f32),
            0.0,
            canonical_f32(libm::cos(half) as f32),
        ];
        let Some(transform) = self.cached_transform.as_mut() else {
            return Err(format!(
                "set_rotation requires {} on entity {}",
                engine_model::TRANSFORM,
                self.entity_id
            ));
        };
        if transform.rotation.map(f32::to_bits) == next.map(f32::to_bits) {
            return Ok(());
        }
        transform.rotation = next;
        self.transform_dirty = true;
        Ok(())
    }

    #[inline]
    pub(super) fn set_rotation_euler_impl(
        &mut self,
        rx: f64,
        ry: f64,
        rz: f64,
    ) -> Result<(), String> {
        if !rx.is_finite() || !ry.is_finite() || !rz.is_finite() {
            return Err("set_rotation_euler angles must be finite".into());
        }
        if self.cached_transform.is_none() {
            return Err(format!(
                "set_rotation_euler requires {} on entity {}",
                engine_model::TRANSFORM,
                self.entity_id
            ));
        }
        let (sx, cx) = (libm::sin(rx * 0.5), libm::cos(rx * 0.5));
        let (sy, cy) = (libm::sin(ry * 0.5), libm::cos(ry * 0.5));
        let (sz, cz) = (libm::sin(rz * 0.5), libm::cos(rz * 0.5));
        let qx = sx * cy * cz - cx * sy * sz;
        let qy = cx * sy * cz + sx * cy * sz;
        let qz = cx * cy * sz - sx * sy * cz;
        let qw = cx * cy * cz + sx * sy * sz;
        let norm = libm::sqrt(qx * qx + qy * qy + qz * qz + qw * qw);
        if norm == 0.0 || !norm.is_finite() {
            return Err("set_rotation_euler produced degenerate quaternion".into());
        }
        let next = [
            canonical_f32((qx / norm) as f32),
            canonical_f32((qy / norm) as f32),
            canonical_f32((qz / norm) as f32),
            canonical_f32((qw / norm) as f32),
        ];
        if let Some(transform) = self.cached_transform.as_mut() {
            transform.rotation = next;
            self.transform_dirty = true;
        }
        Ok(())
    }

    #[inline]
    pub(super) fn look_at_impl(&mut self, target: [f64; 3]) -> Result<(), String> {
        if !target
            .iter()
            .all(|v| v.is_finite() && v.abs() <= MAX_SCRIPT_POSITION_ABS)
        {
            return Err(format!(
                "look_at target coordinates must be finite within +/-{MAX_SCRIPT_POSITION_ABS}"
            ));
        }
        let translation = self
            .cached_transform
            .as_ref()
            .ok_or_else(|| {
                format!(
                    "look_at requires {} on entity {}",
                    engine_model::TRANSFORM,
                    self.entity_id
                )
            })?
            .translation;
        let dx = target[0] - f64::from(translation[0]);
        let dy = target[1] - f64::from(translation[1]);
        let dz = target[2] - f64::from(translation[2]);
        let dist_sq = dx * dx + dy * dy + dz * dz;
        if !dist_sq.is_finite() || dist_sq < 1e-12 {
            // Zero-distance or degenerate target: leave rotation unchanged cleanly.
            return Ok(());
        }
        let inv_dist = 1.0 / libm::sqrt(dist_sq);
        let fwd = [dx * inv_dist, dy * inv_dist, dz * inv_dist];
        // Right-handed -Z forward basis: local +Z opposes target direction.
        let z_axis = [-fwd[0], -fwd[1], -fwd[2]];
        let up_ref = if libm::fabs(fwd[1]) > 0.9999 {
            [0.0, 0.0, 1.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        let rx = up_ref[1] * z_axis[2] - up_ref[2] * z_axis[1];
        let ry = up_ref[2] * z_axis[0] - up_ref[0] * z_axis[2];
        let rz = up_ref[0] * z_axis[1] - up_ref[1] * z_axis[0];
        let r_len = libm::sqrt(rx * rx + ry * ry + rz * rz);
        if !r_len.is_finite() || r_len < 1e-12 {
            return Ok(());
        }
        let x_axis = [rx / r_len, ry / r_len, rz / r_len];
        let y_axis = [
            z_axis[1] * x_axis[2] - z_axis[2] * x_axis[1],
            z_axis[2] * x_axis[0] - z_axis[0] * x_axis[2],
            z_axis[0] * x_axis[1] - z_axis[1] * x_axis[0],
        ];

        // Columns: x_axis = (m00, m10, m20), y_axis = (m01, m11, m21), z_axis = (m02, m12, m22).
        let (m00, m10, m20) = (x_axis[0], x_axis[1], x_axis[2]);
        let (m01, m11, m21) = (y_axis[0], y_axis[1], y_axis[2]);
        let (m02, m12, m22) = (z_axis[0], z_axis[1], z_axis[2]);
        let trace = m00 + m11 + m22;
        let (qx, qy, qz, qw) = if trace > 0.0 {
            let s = 2.0 * libm::sqrt(trace + 1.0);
            ((m21 - m12) / s, (m02 - m20) / s, (m10 - m01) / s, 0.25 * s)
        } else if m00 > m11 && m00 > m22 {
            let s = 2.0 * libm::sqrt(1.0 + m00 - m11 - m22);
            (0.25 * s, (m01 + m10) / s, (m02 + m20) / s, (m21 - m12) / s)
        } else if m11 > m22 {
            let s = 2.0 * libm::sqrt(1.0 + m11 - m00 - m22);
            ((m01 + m10) / s, 0.25 * s, (m12 + m21) / s, (m02 - m20) / s)
        } else {
            let s = 2.0 * libm::sqrt(1.0 + m22 - m00 - m11);
            ((m02 + m20) / s, (m12 + m21) / s, 0.25 * s, (m10 - m01) / s)
        };
        let norm = libm::sqrt(qx * qx + qy * qy + qz * qz + qw * qw);
        if !norm.is_finite() || norm < 1e-12 {
            return Ok(());
        }
        let next = [
            canonical_f32((qx / norm) as f32),
            canonical_f32((qy / norm) as f32),
            canonical_f32((qz / norm) as f32),
            canonical_f32((qw / norm) as f32),
        ];
        if let Some(transform) = self.cached_transform.as_mut() {
            transform.rotation = next;
            self.transform_dirty = true;
        }
        Ok(())
    }

    #[inline]
    pub(super) fn set_scale_impl(&mut self, scale: [f64; 3]) -> Result<(), String> {
        if !scale
            .iter()
            .all(|v| v.is_finite() && (MIN_SCRIPT_SCALE..=MAX_SCRIPT_SCALE).contains(v))
        {
            return Err(format!(
                "set_scale components must be finite within {MIN_SCRIPT_SCALE}..={MAX_SCRIPT_SCALE}"
            ));
        }
        let next = [
            canonical_f32(scale[0] as f32),
            canonical_f32(scale[1] as f32),
            canonical_f32(scale[2] as f32),
        ];
        let Some(transform) = self.cached_transform.as_mut() else {
            return Err(format!(
                "set_scale requires {} on entity {}",
                engine_model::TRANSFORM,
                self.entity_id
            ));
        };
        if transform.scale.map(f32::to_bits) == next.map(f32::to_bits) {
            return Ok(());
        }
        transform.scale = next;
        self.transform_dirty = true;
        Ok(())
    }

    #[inline]
    pub(super) fn set_color_impl(&mut self, color: [f64; 3]) -> Result<bool, String> {
        if !color.iter().all(|v| v.is_finite()) {
            return Err("set_color RGB components must be finite".into());
        }
        let rgb = [
            canonical_f32(color[0].clamp(0.0, 1.0) as f32),
            canonical_f32(color[1].clamp(0.0, 1.0) as f32),
            canonical_f32(color[2].clamp(0.0, 1.0) as f32),
        ];
        let rgb_bits = rgb.map(f32::to_bits);
        let mut updated = false;
        if let Some(existing) = self.world.get_by_handle::<Shape>(self.entity_handle) {
            if existing.color.map(f32::to_bits) != rgb_bits
                && let Some(shape) = self.world.get_mut_by_handle::<Shape>(self.entity_handle)
            {
                shape.color = rgb;
            }
            updated = true;
        }
        if let Some(existing) = self.world.get_by_handle::<Material>(self.entity_handle) {
            if existing.color.map(f32::to_bits) != rgb_bits
                && let Some(material) = self.world.get_mut_by_handle::<Material>(self.entity_handle)
            {
                material.color = rgb;
            }
            updated = true;
        }
        Ok(updated)
    }

    #[inline]
    pub(super) fn set_emissive_impl(&mut self, emissive: [f64; 3]) -> Result<bool, String> {
        if !emissive.iter().all(|v| v.is_finite()) {
            return Err("set_emissive RGB components must be finite".into());
        }
        let rgb = [
            canonical_f32(emissive[0].clamp(0.0, 10.0) as f32),
            canonical_f32(emissive[1].clamp(0.0, 10.0) as f32),
            canonical_f32(emissive[2].clamp(0.0, 10.0) as f32),
        ];
        if let Some(existing) = self.world.get_by_handle::<Material>(self.entity_handle) {
            if existing.emissive.map(f32::to_bits) == rgb.map(f32::to_bits) {
                return Ok(true);
            }
            if let Some(material) = self.world.get_mut_by_handle::<Material>(self.entity_handle) {
                material.emissive = rgb;
            }
            return Ok(true);
        }
        Ok(false)
    }

    #[inline]
    pub(super) fn set_sprite_tint_impl(&mut self, tint: [f64; 4]) -> Result<bool, String> {
        if !tint.iter().all(|v| v.is_finite()) {
            return Err("set_sprite_tint RGBA components must be finite".into());
        }
        let rgba = [
            canonical_f32(tint[0].clamp(0.0, 1.0) as f32),
            canonical_f32(tint[1].clamp(0.0, 1.0) as f32),
            canonical_f32(tint[2].clamp(0.0, 1.0) as f32),
            canonical_f32(tint[3].clamp(0.0, 1.0) as f32),
        ];
        if let Some(existing) = self.world.get_by_handle::<Sprite>(self.entity_handle) {
            if existing.tint.map(f32::to_bits) == rgba.map(f32::to_bits) {
                return Ok(true);
            }
            if let Some(sprite) = self.world.get_mut_by_handle::<Sprite>(self.entity_handle) {
                sprite.tint = rgba;
            }
            return Ok(true);
        }
        Ok(false)
    }

    #[inline]
    pub(super) fn set_ui_text_impl(&mut self, entity_id: &str, text: &str) -> Result<bool, String> {
        if text.len() > MAX_SCRIPT_STRING_BYTES
            || text
                .chars()
                .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t'))
        {
            return Err(format!(
                "set_ui_text content must be <= {MAX_SCRIPT_STRING_BYTES} bytes of valid text"
            ));
        }
        let Some(handle) = (!entity_id.is_empty())
            .then(|| self.resolve_handle(entity_id))
            .flatten()
        else {
            return Ok(false);
        };
        if !self.is_handle_active_fast(handle) {
            return Ok(false);
        }
        let mut updated = false;
        let has_ui_element = self.world.has_component_type::<UiElement>()
            && self.world.get_by_handle::<UiElement>(handle).is_some();
        if self.world.has_component_type::<UiText>()
            && let Some(existing) = self.world.get_by_handle::<UiText>(handle)
        {
            if let Some(first) = existing.spans.first() {
                if existing.spans.len() == 1 && first.binding.is_none() && first.text == text {
                    updated = true;
                } else if let Some(ui_text) = self.world.get_mut_by_handle::<UiText>(handle)
                    && let Some(first_mut) = ui_text.spans.first_mut()
                {
                    first_mut.text.clear();
                    first_mut.text.push_str(text);
                    first_mut.binding = None;
                    ui_text.spans.truncate(1);
                    updated = true;
                }
            } else if !has_ui_element
                && let Some(ui_text) = self.world.get_mut_by_handle::<UiText>(handle)
            {
                ui_text.spans.push(UiTextSpan {
                    text: text.to_owned(),
                    binding: None,
                    color: None,
                    font_size: None,
                    bold: false,
                    italic: false,
                    underline: false,
                });
                updated = true;
            }
        }
        if has_ui_element && let Some(existing) = self.world.get_by_handle::<UiElement>(handle) {
            if existing.text != text
                && let Some(element) = self.world.get_mut_by_handle::<UiElement>(handle)
            {
                element.text.clear();
                element.text.push_str(text);
            }
            if self.world.has_component_type::<UiState>()
                && let Some(existing_state) = self.world.get_by_handle::<UiState>(handle)
                && existing_state.text != text
                && let Some(state) = self.world.get_mut_by_handle::<UiState>(handle)
            {
                state.text.clear();
                state.text.push_str(text);
            }
            updated = true;
        }
        Ok(updated)
    }

    #[inline]
    pub(super) fn set_visible_impl(
        &mut self,
        entity_id: &str,
        visible: bool,
    ) -> Result<bool, String> {
        let Some(handle) = (!entity_id.is_empty())
            .then(|| self.resolve_handle(entity_id))
            .flatten()
        else {
            return Ok(false);
        };
        if let Some(existing) = self.world.get_by_handle::<Presentation>(handle) {
            if existing.active != visible
                && let Some(pres) = self.world.get_mut_by_handle::<Presentation>(handle)
            {
                pres.active = visible;
            }
        } else {
            self.world.insert(
                entity_id,
                Presentation {
                    active: visible,
                    role: "object".into(),
                },
            )?;
        }
        if self.world.has_component_type::<UiElement>()
            && let Some(existing) = self.world.get_by_handle::<UiElement>(handle)
        {
            if existing.visible != visible
                && let Some(element) = self.world.get_mut_by_handle::<UiElement>(handle)
            {
                element.visible = visible;
            }
            if self.world.has_component_type::<UiState>()
                && let Some(existing_state) = self.world.get_by_handle::<UiState>(handle)
                && existing_state.visible != visible
                && let Some(state) = self.world.get_mut_by_handle::<UiState>(handle)
            {
                state.visible = visible;
            }
        }
        Ok(true)
    }

    #[inline]
    pub(super) fn spawn_primitive_impl(
        &mut self,
        kind: &str,
        pos: [f64; 3],
        label: Option<&str>,
        color: Option<[f64; 3]>,
        scale: Option<[f64; 3]>,
    ) -> Result<String, String> {
        let shape_kind = normalize_primitive_kind(kind)?;
        if !pos
            .iter()
            .all(|v| v.is_finite() && v.abs() <= MAX_SCRIPT_POSITION_ABS)
        {
            return Err(format!(
                "spawn_primitive coordinates must be finite within +/-{MAX_SCRIPT_POSITION_ABS}"
            ));
        }
        let rgb = match color {
            Some(c) => {
                if !c.iter().all(|v| v.is_finite()) {
                    return Err("spawn_primitive color components must be finite".into());
                }
                [
                    canonical_f32(c[0].clamp(0.0, 1.0) as f32),
                    canonical_f32(c[1].clamp(0.0, 1.0) as f32),
                    canonical_f32(c[2].clamp(0.0, 1.0) as f32),
                ]
            }
            None => [0.85, 0.85, 0.9],
        };
        let sc = match scale {
            Some(s) => {
                if !s
                    .iter()
                    .all(|v| v.is_finite() && (MIN_SCRIPT_SCALE..=MAX_SCRIPT_SCALE).contains(v))
                {
                    return Err(format!(
                        "spawn_primitive scale must be finite within {MIN_SCRIPT_SCALE}..={MAX_SCRIPT_SCALE}"
                    ));
                }
                [
                    canonical_f32(s[0] as f32),
                    canonical_f32(s[1] as f32),
                    canonical_f32(s[2] as f32),
                ]
            }
            None => [1.0, 1.0, 1.0],
        };
        let label_str = match label {
            Some(raw) => {
                if raw.len() > engine_model::MAX_LABEL_CHARS || raw.chars().any(char::is_control) {
                    return Err(format!(
                        "spawn_primitive label must be <= {} printable bytes",
                        engine_model::MAX_LABEL_CHARS
                    ));
                }
                raw.to_owned()
            }
            None => format!("spawned_{shape_kind}"),
        };
        if self.world.entity_count() >= engine_model::MAX_ENTITIES
            || self.world.iter_handles::<Transform>().count() >= MAX_SCRIPT_SPAWN_ENTITIES
        {
            return Err(format!(
                "spawn_primitive entity limit ({MAX_SCRIPT_SPAWN_ENTITIES}) exceeded"
            ));
        }
        let seed = self.world.seed();
        let mut uuid = String::new();
        for _ in 0..8 {
            let seq = self.state.spawn_seq;
            self.state.spawn_seq = seq.wrapping_add(1);
            let candidate = deterministic_spawn_uuid(seed, seq);
            if !self.world.contains(&candidate) {
                uuid = candidate;
                break;
            }
        }
        if uuid.is_empty() {
            return Err("spawn_primitive failed to allocate a unique deterministic UUID".into());
        }
        let transform = Transform {
            translation: [
                canonical_f32(pos[0] as f32),
                canonical_f32(pos[1] as f32),
                canonical_f32(pos[2] as f32),
            ],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: sc,
        };
        let shape = Shape {
            kind: shape_kind.to_owned(),
            color: rgb,
        };
        let pres = Presentation {
            active: true,
            role: "object".into(),
        };
        let spawned_label = label_str.clone();
        let spawned_translation = transform.translation;
        let entity = EntityDef {
            label: label_str,
            parent: None,
            components: BTreeMap::from([
                (engine_model::TRANSFORM.into(), json!(transform)),
                (engine_model::SHAPE.into(), json!(shape)),
                ("engine.presentation@1".into(), json!(pres)),
            ]),
        };
        self.world.spawn(&uuid, entity)?;
        if let Some(new_handle) = self.world.entity_handle(&uuid) {
            self.spatial_index
                .borrow_mut()
                .insert(new_handle, spawned_translation);
            self.label_index
                .borrow_mut()
                .on_spawn(self.world, new_handle, &spawned_label);
        }
        Ok(uuid)
    }

    #[inline]
    pub(super) fn despawn_entity_impl(&mut self, entity_id: &str) -> Result<bool, String> {
        if entity_id.is_empty() {
            return Ok(false);
        }
        if entity_id == self.entity_id {
            self.despawn_requested = true;
            return Ok(true);
        }
        let Some(target_handle) = self.world.entity_handle(entity_id) else {
            return Ok(false);
        };
        let old_label = self.world.label_by_handle(target_handle).map(str::to_owned);
        if self.dense_globals.loaded {
            self.dense_globals.flush_cooldowns_for_handle(
                target_handle,
                entity_id,
                self.state,
                self.interner,
            );
        }
        self.world.despawn(entity_id)?;
        self.state
            .entity_vars
            .remove_entity(Some(target_handle), entity_id);
        self.entity_vars_shadow.invalidate_handle(target_handle);
        self.spatial_index.borrow_mut().remove(target_handle);
        self.label_index
            .borrow_mut()
            .on_despawn(self.world, target_handle, old_label.as_deref());
        Ok(true)
    }
}
