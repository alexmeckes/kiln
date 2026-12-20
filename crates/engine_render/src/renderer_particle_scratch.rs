//! A scoped lease keeps borrowed particle records within their originating view.
use super::{empty_vec, particles, sprites};
use serde_json::{Value, json};
use std::ops::{Deref, DerefMut};

const LIMIT_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Pool {
    // Always empty between leases. 'static describes no live reference here.
    available: Vec<particles::ParticleQuad<'static>>,
    available_xy: Vec<sprites::Quad<'static>>,
    chunks: Vec<particles::ParticleChunk<'static>>,
    growth_views: u64,
    trims: u64,
    last_billboards: usize,
}
impl Pool {
    pub fn lease<'pool, 'frame>(&'pool mut self) -> Lease<'pool, 'frame> {
        let billboards = std::mem::take(&mut self.available);
        let xy = std::mem::take(&mut self.available_xy);
        let chunks = std::mem::take(&mut self.chunks)
            .into_iter()
            .map(|c| particles::ParticleChunk {
                xy: empty_vec::clear_as(c.xy),
                billboards: empty_vec::clear_as(c.billboards),
                culled: 0,
                frustum_culled: 0,
                hidden: 0,
                error: None,
            })
            .collect();
        let initial_capacity = billboards.capacity();
        Lease {
            frame: particles::Frame {
                xy: empty_vec::clear_as(xy),
                billboards: empty_vec::clear_as(billboards),
                chunks,
                culled: 0,
                frustum_culled: 0,
                hidden: 0,
            },
            pool: self,
            initial_capacity,
        }
    }
    pub fn receipt(&self) -> Value {
        json!({"retained_bytes":self.available.capacity()*std::mem::size_of::<particles::ParticleQuad<'_>>(),"limit_bytes":LIMIT_BYTES,"length":self.available.len(),"growth_views":self.growth_views,"trims":self.trims,"last_billboards":self.last_billboards})
    }
}

pub(super) struct Lease<'pool, 'frame> {
    pool: &'pool mut Pool,
    frame: particles::Frame<'frame>,
    initial_capacity: usize,
}
impl<'frame> Deref for Lease<'_, 'frame> {
    type Target = particles::Frame<'frame>;
    fn deref(&self) -> &Self::Target {
        &self.frame
    }
}
impl DerefMut for Lease<'_, '_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.frame
    }
}
impl Drop for Lease<'_, '_> {
    fn drop(&mut self) {
        let billboards = std::mem::take(&mut self.frame.billboards);
        let xy = std::mem::take(&mut self.frame.xy);
        let chunks = std::mem::take(&mut self.frame.chunks);
        self.pool.last_billboards = billboards.len();
        if billboards.capacity() > self.initial_capacity {
            self.pool.growth_views = self.pool.growth_views.saturating_add(1);
        }
        if billboards.capacity() * std::mem::size_of::<particles::ParticleQuad<'_>>() > LIMIT_BYTES
        {
            self.pool.trims = self.pool.trims.saturating_add(1);
            // Dropping a large view releases its records and allocation together.
        } else {
            self.pool.available = empty_vec::clear_as(billboards);
        }
        if xy.capacity() * std::mem::size_of::<sprites::Quad<'_>>() <= LIMIT_BYTES {
            self.pool.available_xy = empty_vec::clear_as(xy);
        }
        let mut retained_chunk_bytes = 0usize;
        self.pool.chunks = chunks
            .into_iter()
            .map(|mut chunk| {
                chunk.xy.clear();
                chunk.billboards.clear();
                let xy_bytes = chunk.xy.capacity() * std::mem::size_of::<sprites::Quad<'_>>();
                let bb_bytes = chunk.billboards.capacity()
                    * std::mem::size_of::<particles::ParticleQuad<'_>>();
                let xy_kept = if retained_chunk_bytes + xy_bytes <= LIMIT_BYTES {
                    retained_chunk_bytes += xy_bytes;
                    empty_vec::clear_as(chunk.xy)
                } else {
                    Vec::new()
                };
                let bb_kept = if retained_chunk_bytes + bb_bytes <= LIMIT_BYTES {
                    retained_chunk_bytes += bb_bytes;
                    empty_vec::clear_as(chunk.billboards)
                } else {
                    Vec::new()
                };
                particles::ParticleChunk {
                    xy: xy_kept,
                    billboards: bb_kept,
                    culled: 0,
                    frustum_culled: 0,
                    hidden: 0,
                    error: None,
                }
            })
            .collect();
    }
}

#[cfg(test)]
mod tests {
    use super::super::sprites;
    use super::*;
    fn quad(owner: &str) -> particles::ParticleQuad<'_> {
        particles::ParticleQuad {
            depth: 1.,
            quad: sprites::Quad {
                entity: owner,
                texture: Some(owner),
                surface: None,
                normal_texture: None,
                emissive_texture: None,
                receiver_material: sprites::SpriteReceiverMaterial::default(),
                additive: false,
                linear: true,
                layer: 0,
                depth: 1.,
                index: 0,
                instance: sprites::Instance {
                    model: glam::Mat4::IDENTITY.to_cols_array_2d(),
                    uv_rect: [0., 0., 1., 1.],
                    tint: [1.; 4],
                    lighting: [0.; 4],
                    triangle_uv01: [0.; 4],
                    triangle_uv2: [0.; 4],
                    pixel: [0.; 4],
                },
            },
        }
    }
    #[test]
    fn success_and_error_return_empty_storage_after_source_destruction() {
        let mut pool = Pool::default();
        let pointer = {
            let owner = String::from("first");
            let mut lease = pool.lease();
            lease.billboards.push(quad(&owner));
            lease.billboards.as_ptr().cast::<u8>()
        };
        assert_eq!(pool.receipt()["length"], 0);
        let failed = |pool: &mut Pool| -> Result<(), ()> {
            let owner = String::from("failed");
            let mut lease = pool.lease();
            assert!(lease.billboards.is_empty());
            assert_eq!(lease.billboards.as_ptr().cast::<u8>(), pointer);
            lease.billboards.push(quad(&owner));
            Err(())
        };
        assert!(failed(&mut pool).is_err());
        assert_eq!(pool.receipt()["length"], 0);
        let empty = pool.lease();
        assert_eq!(empty.billboards.as_ptr().cast::<u8>(), pointer);
        drop(empty);
        assert_eq!(pool.receipt()["last_billboards"], 0);
    }
    #[test]
    fn oversized_storage_is_released_on_error() {
        let mut pool = Pool::default();
        let failed = |pool: &mut Pool| -> Result<(), ()> {
            let mut lease = pool.lease();
            lease.billboards.reserve_exact(
                LIMIT_BYTES / std::mem::size_of::<particles::ParticleQuad<'_>>() + 1,
            );
            Err(())
        };
        assert!(failed(&mut pool).is_err());
        assert_eq!(pool.receipt()["retained_bytes"], 0);
        assert_eq!(pool.receipt()["length"], 0);
        assert_eq!(pool.receipt()["trims"], 1);
    }
}
