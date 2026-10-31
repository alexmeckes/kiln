//! Stable-order oracle and allocation/work checks for guarded draw sorting.
#[path = "../examples/support/thread_allocations.rs"]
mod allocations;
#[path = "../src/renderer_sort.rs"]
mod sort;

#[global_allocator]
static ALLOCATOR: allocations::Allocator = allocations::Allocator;

#[test]
fn exhaustive_duplicate_keys_match_stable_sort() {
    for length in 0..=8 {
        for mut encoding in 0..3usize.pow(length) {
            let mut values: Vec<_> = (0..length)
                .map(|ordinal| {
                    let key = encoding % 3;
                    encoding /= 3;
                    (key, ordinal)
                })
                .collect();
            let mut expected = values.clone();
            expected.sort_by_key(|v| v.0);
            sort::stable_by(&mut values, |a, b| a.0.cmp(&b.0));
            assert_eq!(values, expected);
        }
    }
}

#[test]
fn long_patterns_and_float_ties_match_stable_sort() {
    for pattern in 0..5 {
        let mut values: Vec<_> = (0..4096)
            .map(|i| {
                let key = match pattern {
                    0 => i,
                    1 => 4096 - i,
                    2 => i % 7,
                    3 => (i * 3191) % 4096,
                    _ => (i / 128) % 4,
                };
                (key, i)
            })
            .collect();
        let mut expected = values.clone();
        expected.sort_by_key(|v| v.0);
        sort::stable_by(&mut values, |a, b| a.0.cmp(&b.0));
        assert_eq!(values, expected);
    }
    let keys = [f32::NAN, 0., -0., f32::NEG_INFINITY, 1., f32::INFINITY];
    let mut values: Vec<_> = (0..256).map(|i| (keys[i % keys.len()], i)).collect();
    let mut expected = values.clone();
    expected.sort_by(|a, b| a.0.total_cmp(&b.0));
    sort::stable_by(&mut values, |a, b| a.0.total_cmp(&b.0));
    assert_eq!(
        values
            .iter()
            .map(|v| (v.0.to_bits(), v.1))
            .collect::<Vec<_>>(),
        expected
            .iter()
            .map(|v| (v.0.to_bits(), v.1))
            .collect::<Vec<_>>()
    );
}

#[test]
fn ordered_streams_allocate_nothing_and_use_linear_work() {
    // Payload size models draw records rather than cheap integer keys.
    let mut values: Vec<_> = (0..4096).map(|i| (i / 4, i, [0.; 36])).collect();
    let (_, calls, bytes) = allocations::measure(|| {
        for length in [4096, 1024, 128, 2, 1, 0] {
            let mut comparisons = 0;
            sort::stable_by(&mut values[..length], |a, b| {
                comparisons += 1;
                a.0.cmp(&b.0)
            });
            assert_eq!(comparisons, length.saturating_sub(1));
        }
    });
    assert_eq!((calls, bytes), (0, 0));
    assert!(values.iter().enumerate().all(|(i, v)| v.1 == i));
}

#[test]
fn removing_presort_preserves_equal_keys_across_appended_streams() {
    // A sprite and an appended XY particle can share all comparator fields.
    let sprites = [(2, 0), (0, 1), (1, 2), (0, 3), (2, 4)];
    let particles = [(0, 5), (2, 6), (1, 7), (0, 8)];
    let mut old = sprites.to_vec();
    old.sort_by_key(|v| v.0);
    old.extend_from_slice(&particles);
    old.sort_by_key(|v| v.0);
    let mut new = sprites.to_vec();
    new.extend_from_slice(&particles);
    sort::stable_by(&mut new, |a, b| a.0.cmp(&b.0));
    assert_eq!(old, new);
}

#[test]
fn overlapping_sprite_work_decreases_without_changing_order() {
    let mut source: Vec<_> = (0..128).map(|i| ((i % 7 - 3, i, i), [0.; 36])).collect();
    source.extend((0..512).map(|i| ((0, 2000 + i / 32, i % 32), [0.; 36])));
    let mut old = source.clone();
    let mut new = source;
    let mut old_comparisons = 0;
    let (_, old_calls, old_bytes) = allocations::measure(|| {
        old[..128].sort_by(|a, b| {
            old_comparisons += 1;
            a.0.cmp(&b.0)
        });
        old.sort_by(|a, b| {
            old_comparisons += 1;
            a.0.cmp(&b.0)
        });
    });
    let mut new_comparisons = 0;
    let (_, new_calls, new_bytes) = allocations::measure(|| {
        sort::stable_by(&mut new, |a, b| {
            new_comparisons += 1;
            a.0.cmp(&b.0)
        });
    });
    assert_eq!(old, new);
    assert!(new_calls < old_calls);
    assert!(new_bytes < old_bytes);
    assert!(new_comparisons < old_comparisons);
}
