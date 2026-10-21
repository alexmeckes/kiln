#[path = "support/allocation_counter.rs"]
mod allocation_counter;
#[path = "support/query_fixture.rs"]
mod fixture;
#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;
fn main() {
    let e = fixture::builder()
        .unwrap()
        .build(fixture::scene(512), 7)
        .unwrap();
    let warm = fixture::legacy_read(e.world());
    let start = std::time::Instant::now();
    let (sum, calls, bytes) = allocation_counter::measure(|| {
        let mut sum = 0.;
        for _ in 0..100 {
            sum += std::hint::black_box(fixture::legacy_read(e.world()));
        }
        sum
    });
    assert_eq!(sum, warm * 100.);
    println!(
        "{}",
        serde_json::json!({"passed":true,"entities":512,"boundaries":100,"selected_per_boundary":48,"entities_scanned_per_boundary":512,"allocated_calls":calls,"allocated_bytes":bytes,"elapsed_ms":start.elapsed().as_secs_f64()*1000.,"checksum":sum,"scope":"Existing query<Velocity> plus optional/excluded component lookups; warmed release, single local sample, scans derived from existing query implementation. Allocations measured only during the query loop; excludes build, stepping and validation."})
    );
}
