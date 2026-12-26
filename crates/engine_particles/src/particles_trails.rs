//! Bounded histories keyed by birth serial, independent of pooled particle slots.
//! Sampling owns simulation-space points; projection reuses the shared ribbon renderer.
use super::*;
use crate::{
    TrailColorKey, TrailDimension, TrailEmitter, TrailRenderPoint, TrailRenderStrip, TrailWidthKey,
};
use engine_core::EngineWorld;
use glam::{Mat4, Vec3};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ParticleTrail {
    /// Live and detached histories share this reservation. Overflow drops trails, not particles.
    pub capacity: u32,
    pub points_per_trail: u32,
    pub lifetime_ticks: u32,
    pub retain_after_death: bool,
    pub break_distance: f32,
    pub width: Vec<TrailWidthKey>,
    pub color: Vec<TrailColorKey>,
    pub texture: Option<String>,
    #[serde(default, skip_serializing_if = "crate::trails::zero_soft_distance")]
    pub soft_distance: f32,
}
impl Default for ParticleTrail {
    fn default() -> Self {
        let style = TrailEmitter::default();
        Self {
            capacity: 32,
            points_per_trail: 16,
            lifetime_ticks: 30,
            retain_after_death: true,
            break_distance: 10.,
            width: style.width,
            color: style.color,
            texture: None,
            soft_distance: 0.,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ParticleTrailPoint {
    /// Particle age at sampling, unique within its history even after prefix eviction.
    pub age_ticks: u32,
    pub strip_age_ticks: u32,
    pub position: [f32; 3],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ParticleTrailHistory {
    pub particle_serial: u32,
    pub born_elapsed_ticks: u64,
    pub died_elapsed_ticks: Option<u64>,
    pub points: Vec<ParticleTrailPoint>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ParticleTrails {
    pub dropped: u64,
    pub retired: u64,
    pub histories: Vec<ParticleTrailHistory>,
}

pub(super) fn validate_source(source: &ParticleTrail) -> Result<(), String> {
    if !(1..=256).contains(&source.capacity) || !(2..=64).contains(&source.points_per_trail) {
        return Err("Particle trails require 1..256 histories and 2..64 points per history".into());
    }
    // Share the existing curve, image and lifetime contract instead of inventing a second style.
    crate::validate_trail_emitter(&TrailEmitter {
        capacity: source.points_per_trail,
        lifetime_ticks: source.lifetime_ticks,
        min_distance: 0.,
        break_distance: source.break_distance,
        width: source.width.clone(),
        color: source.color.clone(),
        texture: source.texture.clone(),
        soft_distance: source.soft_distance,
        ..Default::default()
    })
}
pub(crate) fn reserved(source: &ParticleEmitter) -> u64 {
    source.trail.as_ref().map_or(0, |t| {
        (u64::from(t.capacity) * u64::from(t.points_per_trail))
            .min(u64::from(crate::MAX_WORLD_TRAIL_POINTS) + 1)
    })
}
pub(crate) fn world_capacity(world: &EngineWorld) -> u64 {
    world
        .query::<ParticleEmitter>()
        .iter()
        .map(|id| reserved(world.get::<ParticleEmitter>(id).unwrap()))
        .sum()
}

pub(super) fn validate_state(state: &ParticleState) -> Result<(), String> {
    let Some(tails) = &state.trails else {
        return Ok(());
    };
    if tails.histories.len() > 256
        || tails
            .dropped
            .checked_add(tails.retired)
            .and_then(|n| n.checked_add(tails.histories.len() as u64))
            != Some(state.emitted)
    {
        return Err("Particle trail population accounting is invalid".into());
    }
    let mut prior_serial = None;
    for history in &tails.histories {
        if history.particle_serial >= state.next_serial
            || prior_serial.is_some_and(|p| p >= history.particle_serial)
            || history.born_elapsed_ticks == 0
            || history.born_elapsed_ticks > state.elapsed_ticks
            || history.points.len() > 64
            || history
                .died_elapsed_ticks
                .is_some_and(|t| t <= history.born_elapsed_ticks || t > state.elapsed_ticks)
        {
            return Err("Particle trail identity or clock is invalid".into());
        }
        let age =
            history.died_elapsed_ticks.unwrap_or(state.elapsed_ticks) - history.born_elapsed_ticks;
        let mut previous: Option<&ParticleTrailPoint> = None;
        for point in &history.points {
            if u64::from(point.age_ticks) > age
                || point.age_ticks > MAX_PARTICLE_LIFETIME
                || point.strip_age_ticks > point.age_ticks
                || point
                    .position
                    .iter()
                    .any(|v| !v.is_finite() || v.abs() > 10_000_000.)
                || previous.is_some_and(|p| {
                    p.age_ticks >= point.age_ticks
                        || (p.strip_age_ticks != point.strip_age_ticks
                            && point.strip_age_ticks != point.age_ticks)
                })
            {
                return Err("Particle trail point order, strip, age or position is invalid".into());
            }
            previous = Some(point);
        }
        prior_serial = Some(history.particle_serial);
    }
    Ok(())
}
pub(super) fn validate_source_state(
    source: &ParticleEmitter,
    state: &ParticleState,
) -> Result<(), String> {
    validate_state(state)?;
    let (style, tails) = match (&source.trail, &state.trails) {
        (None, None) => return Ok(()),
        (Some(style), Some(tails)) => (style, tails),
        _ => {
            return Err(
                "Particle trail source and retained state disagree; restart required".into(),
            );
        }
    };
    validate_particle_emitter(source)?;
    validate_particle_state(state)?;
    if state.source_hash != particle_source_hash(source)? {
        return Err("Particle trail source changed without restart".into());
    }
    if tails.histories.len() > style.capacity as usize {
        return Err("Particle tail pool exceeds its reservation".into());
    }
    let mut live_histories = 0;
    for history in &tails.histories {
        let parent = state
            .particles
            .serials()
            .binary_search(&history.particle_serial)
            .ok();
        match (parent, history.died_elapsed_ticks) {
            (Some(i), None)
                if state.particles.cohort_of(i).born_elapsed_ticks
                    == history.born_elapsed_ticks =>
            {
                live_histories += 1;
            }
            (None, Some(death)) if style.retain_after_death && !history.points.is_empty() => {
                let age = death - history.born_elapsed_ticks;
                let natural = u64::from(runtime::lifetime(source, history.particle_serial));
                if age > natural || (source.collision.is_none() && age != natural) {
                    return Err("Particle trail death disagrees with source lifetime".into());
                }
            }
            _ => return Err("Particle trail parent lifetime is inconsistent".into()),
        }
        if history.points.len() > style.points_per_trail as usize
            || history.points.iter().any(|p| {
                state.elapsed_ticks - history.born_elapsed_ticks - u64::from(p.age_ticks)
                    >= u64::from(style.lifetime_ticks)
            })
        {
            return Err("Particle trail retained points exceed capacity or lifetime".into());
        }
    }
    if state.particles.len() as u64 - live_histories > tails.dropped {
        return Err("Particles missing trails exceed recorded trail drops".into());
    }
    Ok(())
}

pub(super) fn expire(source: &ParticleEmitter, state: &mut ParticleState) {
    let (Some(style), Some(tails)) = (&source.trail, &mut state.trails) else {
        return;
    };
    for history in &mut tails.histories {
        history.points.retain(|point| {
            state.elapsed_ticks - history.born_elapsed_ticks - u64::from(point.age_ticks)
                < u64::from(style.lifetime_ticks)
        });
    }
    let before = tails.histories.len();
    tails
        .histories
        .retain(|h| h.died_elapsed_ticks.is_none() || !h.points.is_empty());
    tails.retired += (before - tails.histories.len()) as u64;
}
fn record(style: &ParticleTrail, history: &mut ParticleTrailHistory, age: u32, position: Vec3) {
    let strip = if let Some(last) = history.points.last() {
        let distance = Vec3::from_array(last.position).distance(position);
        if distance == 0. {
            return;
        }
        if distance > style.break_distance {
            age
        } else {
            last.strip_age_ticks
        }
    } else {
        age
    };
    if history.points.len() == style.points_per_trail as usize {
        history.points.remove(0);
    }
    history.points.push(ParticleTrailPoint {
        age_ticks: age,
        strip_age_ticks: strip,
        position: position.to_array(),
    });
}
pub(super) fn sample_existing(
    source: &ParticleEmitter,
    state: &mut ParticleState,
) -> Result<(), String> {
    let (Some(style), Some(tails)) = (&source.trail, &mut state.trails) else {
        return Ok(());
    };
    for i in 0..state.particles.len() {
        let serial = state.particles.serial[i];
        let Ok(index) = tails
            .histories
            .binary_search_by_key(&serial, |h| h.particle_serial)
        else {
            continue;
        };
        let history = &mut tails.histories[index];
        // A kill marks age as lifetime, but its completed position belongs to this accepted tick.
        let age = (state.elapsed_ticks - history.born_elapsed_ticks) as u32;
        record(
            style,
            history,
            age,
            presentation::particle_position_at(source, &state.particles, i, Mat4::IDENTITY)?,
        );
        if state.particles.age_ticks[i] >= state.particles.lifetime_ticks[i] {
            history.died_elapsed_ticks = Some(state.elapsed_ticks);
        }
    }
    let before = tails.histories.len();
    tails.histories.retain(|h| {
        h.died_elapsed_ticks.is_none() || (style.retain_after_death && !h.points.is_empty())
    });
    tails.retired += (before - tails.histories.len()) as u64;
    Ok(())
}
pub(super) fn admit(
    source: &ParticleEmitter,
    state: &mut ParticleState,
    count: usize,
) -> Result<(), String> {
    let (Some(style), Some(tails)) = (&source.trail, &mut state.trails) else {
        return Ok(());
    };
    let start = state.particles.len() - count;
    for i in start..state.particles.len() {
        if tails.histories.len() == style.capacity as usize {
            tails.dropped += 1;
            continue;
        }
        let mut history = ParticleTrailHistory {
            particle_serial: state.particles.serial[i],
            born_elapsed_ticks: state.elapsed_ticks,
            died_elapsed_ticks: None,
            points: Vec::new(),
        };
        record(
            style,
            &mut history,
            0,
            presentation::particle_position_at(source, &state.particles, i, Mat4::IDENTITY)?,
        );
        tails.histories.push(history);
    }
    Ok(())
}

struct AttachedTrailJob<'a> {
    id: &'a str,
    source: &'a ParticleEmitter,
    state: &'a ParticleState,
    style: &'a ParticleTrail,
    tails: &'a ParticleTrails,
    local_frame: Option<Mat4>,
    strips: Vec<TrailRenderStrip>,
}

fn extract_attached_emitter_into(
    id: &str,
    source: &ParticleEmitter,
    state: &ParticleState,
    style: &ParticleTrail,
    tails: &ParticleTrails,
    local_frame: Option<Mat4>,
    cursor: &mut crate::trails::presentation::TrailStripCursor<'_>,
) -> Result<(), String> {
    let dimension = match source.dimension {
        ParticleDimension::Xy => TrailDimension::Xy,
        ParticleDimension::Billboard => TrailDimension::Billboard,
    };
    for history in &tails.histories {
        let mut point_cursor = 0;
        while point_cursor < history.points.len() {
            let strip_serial = history.points[point_cursor].strip_age_ticks;
            let slot = cursor.next_slot_mut();
            let mut length = 0.;
            while point_cursor < history.points.len()
                && history.points[point_cursor].strip_age_ticks == strip_serial
            {
                let point = &history.points[point_cursor];
                point_cursor += 1;
                let raw_pos = Vec3::from_array(point.position);
                let position = match local_frame {
                    Some(frame) => frame.transform_point3(raw_pos),
                    None => raw_pos + Vec3::ZERO,
                };
                if !position.is_finite() || position.abs().max_element() > 10_000_000. {
                    return Err("Particle trail exceeds presentation bounds".into());
                }
                if let Some(last) = slot.points.last() {
                    let distance = position.distance(Vec3::from_array(last.position));
                    if distance == 0. {
                        continue;
                    }
                    length += distance;
                }
                let phase = (state.elapsed_ticks
                    - history.born_elapsed_ticks
                    - u64::from(point.age_ticks)) as f32
                    / style.lifetime_ticks as f32;
                slot.points.push(TrailRenderPoint {
                    serial: point.age_ticks,
                    position: position.to_array(),
                    width: crate::trails::presentation::width_at(&style.width, phase),
                    color: crate::trails::presentation::color_at(&style.color, phase),
                    u: length,
                });
            }
            if slot.points.len() < 2 {
                continue;
            }
            for point in &mut slot.points {
                point.u /= length;
            }
            crate::trails::presentation::write_string_slot(&mut slot.emitter, id);
            slot.particle_serial = Some(history.particle_serial);
            slot.strip_serial = strip_serial;
            slot.dimension = dimension;
            crate::trails::presentation::write_opt_string_slot(
                &mut slot.texture,
                style.texture.as_deref(),
            );
            slot.soft_distance = style.soft_distance;
            slot.blend = source.blend;
            slot.layer = source.layer;
            cursor.commit_slot();
        }
    }
    Ok(())
}

pub(crate) fn extract_into(
    world: &EngineWorld,
    cursor: &mut crate::trails::presentation::TrailStripCursor<'_>,
    allow_parallel: bool,
) -> Result<(), String> {
    let mut jobs: Vec<AttachedTrailJob<'_>> = Vec::new();
    let mut total_points = 0usize;
    for (id, source) in world.iter::<ParticleEmitter>() {
        let Some(state) = world.get::<ParticleState>(id) else {
            continue;
        };
        validate_source_state(source, state)?;
        let (Some(style), Some(tails)) = (&source.trail, &state.trails) else {
            continue;
        };
        let local_frame = if source.space == ParticleSpace::Local {
            Some(world.world_matrix(id)?)
        } else {
            None
        };
        let emitter_points: usize = tails.histories.iter().map(|h| h.points.len()).sum();
        if emitter_points == 0 {
            continue;
        }
        total_points += emitter_points;
        jobs.push(AttachedTrailJob {
            id,
            source,
            state,
            style,
            tails,
            local_frame,
            strips: Vec::new(),
        });
    }
    if allow_parallel
        && total_points >= crate::trails::presentation::PARALLEL_TRAIL_EXTRACT_THRESHOLD
        && jobs.len() > 1
        && crate::parallel::worker_count() > 1
    {
        crate::parallel::try_for_each_chunk_mut(&mut jobs, 1, |_, batch| {
            for job in batch.iter_mut() {
                let mut local = crate::trails::presentation::TrailStripCursor::new(&mut job.strips);
                extract_attached_emitter_into(
                    job.id,
                    job.source,
                    job.state,
                    job.style,
                    job.tails,
                    job.local_frame,
                    &mut local,
                )?;
                local.finish();
            }
            Ok::<(), String>(())
        })?;
        let batches = jobs.into_iter().map(|job| job.strips).collect();
        cursor.append_batches(batches);
    } else {
        for job in &jobs {
            extract_attached_emitter_into(
                job.id,
                job.source,
                job.state,
                job.style,
                job.tails,
                job.local_frame,
                cursor,
            )?;
        }
    }
    Ok(())
}
