//! Deterministic work/allocation gates; no device or timing assumptions.
#[path = "../examples/support/thread_allocations.rs"]
mod allocations;
#[path = "../src/renderer_decal_clip.rs"]
mod clip;
#[path = "../src/renderer_decal_receivers.rs"]
mod receivers;
#[global_allocator]
static ALLOCATOR: allocations::Allocator = allocations::Allocator;
use engine_core::RenderEntity;
use glam::Vec3;
use serde_json::json;

// Frozen pre-optimization clipping, including operation and emission order.
fn reference_clip(mut polygon: Vec<Vec3>, half: Vec3) -> Vec<Vec3> {
    for axis in 0..3 {
        for sign in [-1., 1.] {
            let input = std::mem::take(&mut polygon);
            if input.is_empty() {
                return polygon;
            }
            let mut previous = *input.last().unwrap();
            let mut a = half[axis] - sign * previous[axis];
            for current in input {
                let b = half[axis] - sign * current[axis];
                if (a >= 0.) != (b >= 0.) {
                    polygon.push(previous + (current - previous) * (a / (a - b)));
                }
                if b >= 0. {
                    polygon.push(current);
                }
                previous = current;
                a = b;
            }
        }
    }
    polygon
}
fn cases() -> Vec<([Vec3; 3], Vec3)> {
    let mut cases = vec![
        ([Vec3::ZERO, Vec3::X, Vec3::Y], Vec3::ONE),
        (
            [Vec3::splat(-2.), Vec3::splat(2.), Vec3::new(0., 2., -2.)],
            Vec3::splat(0.5),
        ),
        ([Vec3::new(-0., 0., 0.); 3], Vec3::ZERO),
        ([Vec3::ONE; 3], Vec3::ONE),
        (
            [Vec3::splat(2.), Vec3::splat(3.), Vec3::splat(4.)],
            Vec3::ONE,
        ),
        (
            [Vec3::splat(1e-30), Vec3::splat(-1e-30), Vec3::ZERO],
            Vec3::splat(1e-31),
        ),
    ];
    let mut state = 19u32;
    let mut sample = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        (state >> 8) as f32 / (1u32 << 24) as f32
    };
    for i in 0..10_000 {
        let scale = [0.0005, 0.5, 500., 1e7][i % 4];
        let half = Vec3::from_array(std::array::from_fn(|_| sample() * scale));
        let triangle = std::array::from_fn(|_| {
            Vec3::from_array(std::array::from_fn(|_| (sample() * 6. - 3.) * scale))
        });
        cases.push((triangle, half));
    }
    cases
}
fn checksum(points: &[Vec3]) -> u64 {
    points
        .iter()
        .flat_map(|p| p.to_array())
        .fold(points.len() as u64, |sum, v| {
            sum.rotate_left(7) ^ u64::from(v.to_bits())
        })
}
#[test]
fn clipping_matches_original_bits_and_eliminates_temporary_allocations() {
    let cases = cases();
    let mut scratch = clip::Scratch::default();
    for (triangle, half) in &cases {
        let old = reference_clip(triangle.to_vec(), *half);
        let new = scratch.clip(*triangle, *half);
        assert_eq!(old.len(), new.len());
        for (a, b) in old.iter().zip(new) {
            assert_eq!(
                a.to_array().map(f32::to_bits),
                b.to_array().map(f32::to_bits)
            );
        }
    }
    let (old, old_calls, old_bytes) = allocations::measure(|| {
        cases.iter().fold(0, |sum, (t, h)| {
            sum ^ checksum(&reference_clip(t.to_vec(), *h))
        })
    });
    let (new, new_calls, new_bytes) = allocations::measure(|| {
        cases
            .iter()
            .fold(0, |sum, (t, h)| sum ^ checksum(scratch.clip(*t, *h)))
    });
    assert_eq!(old, new);
    assert!(old_calls > 0);
    assert_eq!((new_calls, new_bytes), (0, 0));
    println!(
        "{}",
        json!({"triangles":cases.len(),"old_calls":old_calls,"old_requested_bytes":old_bytes,"new_calls":new_calls,"new_requested_bytes":new_bytes,"exact_vertex_bits":true})
    );
}
fn entity(n: usize, receiver: Option<usize>) -> RenderEntity {
    let id = |n| format!("e7700000-0000-4000-8000-{n:012}");
    let mut value = json!({"id":id(n),"label":"Entity","kind":"box","translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1],"color":[1,1,1],"role":"object","active":true});
    if let Some(r) = receiver {
        value["decal"] = json!({"receiver":id(r),"texture":"a".repeat(64),"size":[1,1,1],"color":[1,1,1,1],"normal_cos":0.2,"offset":0.002});
    }
    serde_json::from_value(value).unwrap()
}
#[test]
fn receivers_scan_once_and_preserve_missing_duplicates_and_owner_order() {
    let mut entities: Vec<_> = (0..2048).map(|n| entity(n, None)).collect();
    entities.extend((0..64).map(|n| entity(3000 + n, Some(1984 + n))));
    let index = receivers::Receivers::collect(&entities).unwrap();
    assert_eq!(index.owners.len(), 64);
    assert_eq!(index.visited, 2048);
    let mut old_visits = 0;
    for owner in &index.owners {
        let id = &owner.decal.as_ref().unwrap().receiver;
        let old = entities
            .iter()
            .find(|e| {
                old_visits += 1;
                e.id == *id
            })
            .unwrap();
        assert!(std::ptr::eq(index.get(id).unwrap(), old));
    }
    println!(
        "{}",
        json!({"receiver_queries":64,"old_entity_visits":old_visits,"new_entity_visits":index.visited})
    );
    let mut duplicate = entity(2047, None);
    duplicate.label = "First duplicate".into();
    entities.insert(0, duplicate);
    let index = receivers::Receivers::collect(&entities).unwrap();
    assert_eq!(index.get(&entities[0].id).unwrap().label, "First duplicate");
    assert_eq!(index.owners[0].id, entities[2049].id);
    entities
        .last_mut()
        .unwrap()
        .decal
        .as_mut()
        .unwrap()
        .receiver = entity(9999, None).id;
    let index = receivers::Receivers::collect(&entities).unwrap();
    assert!(index.get(&entity(9999, None).id).is_none());
    assert_eq!(index.visited, entities.len());
    entities.push(entity(4000, Some(0)));
    assert!(
        receivers::Receivers::collect(&entities)
            .err()
            .unwrap()
            .contains("64 decals")
    );
    let empty = receivers::Receivers::collect(&entities[..2049]).unwrap();
    assert!(empty.owners.is_empty());
    assert_eq!(empty.visited, 0);
}
