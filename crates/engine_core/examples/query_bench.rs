//! Repeated allocation and selected-row comparison; no simulation/FPS claim.
#[path = "support/allocation_counter.rs"]
mod allocation_counter;
#[path = "support/query_fixture.rs"]
mod fixture;
use engine_core::{
    EngineWorld, Transform,
    typed_queries::{Exclude, OptionalRead, Read, TypedQuery},
};
use serde_json::{Value, json};
#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;
type Moving = (
    Read<Transform>,
    Read<fixture::Velocity>,
    OptionalRead<fixture::Boost>,
);
type Filter = Exclude<fixture::Sleeping>;
const BOUNDARIES: usize = 100;

// Existing allocation-free API still scans every UUID; include it so the
// comparison does not imply every pre-existing query path allocates.
fn legacy_iter(world: &EngineWorld) -> f32 {
    world
        .iter_pair::<fixture::Velocity, Transform>()
        .filter(|(id, _, _)| world.get::<fixture::Sleeping>(id).is_none())
        .map(|(id, velocity, transform)| {
            transform.translation[0]
                + velocity.0 * world.get::<fixture::Boost>(id).map_or(1., |v| v.0)
        })
        .sum()
}
fn cached_read(world: &mut EngineWorld) -> (f32, usize) {
    let mut sum = 0.;
    let report = world
        .for_each_cached_typed::<Moving, Filter>(|_, (transform, velocity, boost)| {
            sum += transform.translation[0] + velocity.0 * boost.map_or(1., |b| b.0);
            Ok(())
        })
        .unwrap();
    (sum, report.candidates_visited)
}
fn measure(mut read: impl FnMut() -> (f32, usize), expected: f32) -> Value {
    let start = std::time::Instant::now();
    let ((sum, visits), calls, bytes) = allocation_counter::measure(|| {
        let mut sum = 0.;
        let mut visits = 0;
        for _ in 0..BOUNDARIES {
            let (value, count) = std::hint::black_box(read());
            sum += value;
            visits += count;
        }
        (sum, visits)
    });
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.;
    assert_eq!(sum, expected * BOUNDARIES as f32);
    json!({"elapsed_ms":elapsed_ms,"allocated_calls":calls,"allocated_bytes":bytes,"candidates_visited":visits,"checksum":sum})
}
fn run() -> Result<Value, String> {
    let e = fixture::builder()?.build(fixture::scene(512), 7)?;
    let mut pairs = vec![];
    // Candidate construction is outside measured intervals and never published.
    e.edited_candidate(|world| {
        let mut query = TypedQuery::<Moving,Filter>::new();
        let expected = fixture::legacy_read(world);
        assert_eq!(legacy_iter(world), expected);
        let mut typed = |w: &mut EngineWorld| {
            let mut sum = 0.;
            let report = query.for_each(w, |_, (transform, velocity, boost)| {
                sum += transform.translation[0] + velocity.0 * boost.map_or(1., |b| b.0);
                Ok(())
            }).unwrap();
            (sum, report.candidates_visited)
        };
        assert_eq!(typed(world), (expected, 48));
        assert_eq!(cached_read(world), (expected, 48));
        for trial in 0..5 {
            let (legacy, iter, selected, cached) = if trial % 2 == 0 {
                let legacy = measure(|| (fixture::legacy_read(std::hint::black_box(&*world)), 512), expected);
                let iter = measure(|| (legacy_iter(std::hint::black_box(&*world)), 512), expected);
                let selected = measure(|| typed(std::hint::black_box(&mut *world)), expected);
                let cached = measure(|| cached_read(std::hint::black_box(&mut *world)), expected);
                (legacy, iter, selected, cached)
            } else {
                let cached = measure(|| cached_read(std::hint::black_box(&mut *world)), expected);
                let selected = measure(|| typed(std::hint::black_box(&mut *world)), expected);
                let iter = measure(|| (legacy_iter(std::hint::black_box(&*world)), 512), expected);
                let legacy = measure(|| (fixture::legacy_read(std::hint::black_box(&*world)), 512), expected);
                (legacy, iter, selected, cached)
            };
            assert_eq!(selected["allocated_calls"], 0);
            assert_eq!(cached["allocated_calls"], 0);
            assert_eq!(selected["candidates_visited"], 48 * BOUNDARIES);
            pairs.push(json!({"trial":trial,"legacy_uuid_query":legacy,"legacy_borrowed_iter":iter,"typed_retained":selected,"typed_world_cached":cached}));
        }
        Ok(())
    })?;
    Ok(
        json!({"passed":true,"entities":512,"boundaries":BOUNDARIES,"trials":pairs,"scope":"Warmed release same-process equivalent read-only selection. Five alternating-order trials; allocator calls and requested bytes include only query loops. Legacy candidate counts derived from full-map implementations; typed counts from QueryReport. No full-game, mutation/journal, build, rendering or FPS claim."}),
    )
}
fn main() {
    println!("{}", run().unwrap());
}
