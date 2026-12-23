//! Staging lifecycle and bounded retention without a GPU or timing assumptions.
#[path = "../examples/support/thread_allocations.rs"]
mod allocations;
#[path = "../src/renderer_staging.rs"]
mod staging;
#[global_allocator]
static ALLOCATOR: allocations::Allocator = allocations::Allocator;
use serde_json::json;
#[test]
fn warm_storage_is_empty_reusable_and_allocation_free_after_success_or_error() {
    let mut pool = staging::Pool::<[u8; 144], [u8; 144]>::default();
    let mut data = pool.take();
    data.meshes.resize(256, [1; 144]);
    data.sprites.resize(128, [2; 144]);
    data.billboards.resize(1024, [3; 144]);
    pool.finish(data, true);
    let before = pool.receipt();
    let (_, calls, bytes) = allocations::measure(|| {
        for success in [true, false, true, false] {
            let mut data = pool.take();
            assert!(
                data.meshes.is_empty() && data.sprites.is_empty() && data.billboards.is_empty()
            );
            data.meshes.resize(256, [4; 144]);
            data.sprites.resize(128, [5; 144]);
            data.billboards.resize(1024, [6; 144]);
            pool.finish(data, success);
        }
    });
    assert_eq!((calls, bytes), (0, 0));
    let after = pool.receipt();
    assert_eq!(before["retained_bytes"], after["retained_bytes"]);
    assert_eq!(before["growth_views"], after["growth_views"]);
    assert_eq!(after["lengths"], json!([0, 0, 0]));
    assert_eq!(after["last_view_success"], false);
    let mut small = pool.take();
    small.meshes.push([9; 144]);
    pool.finish(small, true);
    assert_eq!(pool.receipt()["last_view_lengths"], json!([1, 0, 0]));
    let empty = pool.take();
    pool.finish(empty, true);
    assert_eq!(pool.receipt()["last_view_lengths"], json!([0, 0, 0]));
    println!(
        "{}",
        json!({"warm_rounds":4,"allocation_calls":calls,"requested_bytes":bytes,"success_and_error_cleared":true})
    );
}
#[test]
fn oversized_capacity_is_released_even_after_rejection() {
    let mut pool = staging::Pool::<u8, u8>::default();
    for success in [true, false] {
        let mut data = pool.take();
        data.meshes.reserve_exact(staging::PER_BUFFER_LIMIT + 1);
        data.sprites.reserve_exact(staging::PER_BUFFER_LIMIT + 1);
        data.billboards.reserve_exact(staging::PER_BUFFER_LIMIT + 1);
        data.meshes.push(1);
        data.sprites.push(2);
        data.billboards.push(3);
        pool.finish(data, success);
        let receipt = pool.receipt();
        assert_eq!(receipt["retained_bytes"], json!([0, 0, 0]));
        assert_eq!(receipt["lengths"], json!([0, 0, 0]));
        assert_eq!(receipt["last_view_success"], success);
    }
    assert_eq!(pool.receipt()["trims"], json!([2, 2, 2]));
}
#[test]
fn preserved_meshes_survive_between_views_and_clear_cleanly() {
    let mut pool = staging::Pool::<u32, u32>::default();
    let mut data = pool.take();
    data.meshes.extend_from_slice(&[10, 20, 30, 40]);
    data.sprites.push(1);
    data.billboards.push(2);
    pool.finish_preserving_meshes(data, 3, true);
    let next = pool.take();
    assert_eq!(next.meshes, vec![10, 20, 30]);
    assert!(next.sprites.is_empty());
    assert!(next.billboards.is_empty());
    pool.finish_preserving_meshes(next, 2, true);
    pool.clear_preserved_meshes();
    let fresh = pool.take();
    assert!(fresh.meshes.is_empty());
    pool.finish(fresh, true);
}
