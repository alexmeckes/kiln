//! Pinned-toolchain allocation reuse when an empty buffer changes borrow lifetime.
#[path = "../examples/support/thread_allocations.rs"]
mod allocations;
#[path = "../src/renderer_empty_vec.rs"]
mod empty_vec;
#[global_allocator]
static ALLOCATOR: allocations::Allocator = allocations::Allocator;

#[test]
fn clearing_and_rebinding_empty_storage_allocates_nothing() {
    type Record<'a> = (&'a str, Option<&'a str>, [f32; 36]);
    let mut retained: Vec<Record<'static>> = Vec::with_capacity(1024);
    let pointer = retained.as_ptr();
    let (_, calls, bytes) = allocations::measure(|| {
        for _ in 0..8 {
            let owner = "source";
            let mut view: Vec<Record<'_>> = std::mem::take(&mut retained);
            view.resize(1024, (owner, Some(owner), [1.; 36]));
            retained = empty_vec::clear_as(view);
            assert!(retained.is_empty());
            assert_eq!(retained.as_ptr(), pointer);
        }
    });
    assert_eq!((calls, bytes), (0, 0));
    // A genuinely shorter-lived source also expires before reuse.
    {
        let owner = String::from("temporary");
        let mut view: Vec<Record<'_>> = std::mem::take(&mut retained);
        view.push((&owner, Some(&owner), [2.; 36]));
        retained = empty_vec::clear_as(view);
    }
    assert!(retained.is_empty());
    assert_eq!(retained.as_ptr(), pointer);
}
