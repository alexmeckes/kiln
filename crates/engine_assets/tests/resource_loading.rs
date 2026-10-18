use engine_assets::resource_loading::{Budget, Request, ResourceLedger};
fn request(n: u8, encoded: u64, decoded: u64) -> Request {
    Request {
        id: format!("{n:064x}"),
        encoded,
        decoded,
    }
}
fn ledger() -> ResourceLedger {
    ResourceLedger::new(Budget {
        encoded: 100,
        decoded: 200,
        concurrent: 2,
    })
    .unwrap()
}
#[test]
fn shared_owners_pin_once_and_last_release_cancels_until_settlement() {
    let mut pool = ledger();
    let a = request(1, 60, 100);
    pool.own("active", vec![a.clone()], 0).unwrap();
    pool.own("candidate", vec![a.clone()], 1).unwrap();
    let ticket = pool.reserve_next().unwrap().unwrap();
    assert!(pool.reserve_next().unwrap().is_none());
    pool.release("candidate");
    assert!(!pool.cancelled(&ticket));
    pool.release("active");
    assert!(pool.cancelled(&ticket));
    assert_eq!(pool.status().reserved_encoded, 60);
    pool.own("replacement", vec![a], 0).unwrap();
    assert!(pool.reserve_next().unwrap().is_none());
    assert!(!pool.settle(&ticket, Ok((20, 40))).unwrap());
    assert_eq!(pool.status().reserved_encoded, 0);
    let fresh = pool.reserve_next().unwrap().unwrap();
    assert_ne!(fresh.serial, ticket.serial);
    assert!(!pool.settle(&ticket, Ok((20, 40))).unwrap());
    assert_eq!(pool.status().reserved_encoded, 60);
    assert!(pool.settle(&fresh, Ok((20, 40))).unwrap());
    assert!(pool.ready("replacement"));
}
#[test]
fn budgets_cover_inflight_and_residency_and_evict_only_unowned() {
    let mut pool = ledger();
    pool.own("active", vec![request(1, 60, 100)], 0).unwrap();
    let a = pool.reserve_next().unwrap().unwrap();
    pool.settle(&a, Ok((60, 100))).unwrap();
    pool.own("warm", vec![request(2, 50, 120)], 2).unwrap();
    assert!(pool.reserve_next().unwrap().is_none());
    pool.release("active");
    let b = pool.reserve_next().unwrap().unwrap();
    assert!(pool.retained().is_empty());
    assert_eq!(pool.status().evicted, 1);
    assert_eq!(pool.status().reserved_decoded, 120);
    pool.settle(&b, Ok((40, 90))).unwrap();
    assert!(pool.ready("warm"));
    pool.release("warm");
    pool.trim();
    assert_eq!(pool.status().resident_decoded, 0);
}
#[test]
fn over_budget_results_and_failed_loads_require_explicit_retry() {
    let mut pool = ledger();
    pool.own("active", vec![request(1, 60, 100)], 0).unwrap();
    let a = pool.reserve_next().unwrap().unwrap();
    assert!(!pool.settle(&a, Ok((61, 100))).unwrap());
    assert!(!pool.ready("active"));
    assert_eq!(pool.status().reserved_encoded, 0);
    assert!(pool.reserve_next().unwrap().is_none());
    pool.retry(&a.request.id).unwrap();
    let b = pool.reserve_next().unwrap().unwrap();
    pool.settle(&b, Err("broken".repeat(1000))).unwrap();
    assert_eq!(
        pool.status().entries[0]
            .error
            .as_ref()
            .unwrap()
            .chars()
            .count(),
        600
    );
}
#[test]
fn invalid_owner_replacement_is_atomic_and_clear_does_not_reclaim_live_jobs() {
    let mut pool = ledger();
    let a = request(1, 60, 100);
    pool.own("active", vec![a.clone()], 0).unwrap();
    assert!(pool.own("active", vec![request(1, 61, 100)], 0).is_err());
    assert_eq!(pool.ids("active"), [a.id].into());
    let ticket = pool.reserve_next().unwrap().unwrap();
    pool.clear();
    assert_eq!(pool.status().in_flight, 1);
    assert_eq!(pool.status().reserved_decoded, 100);
    pool.settle(&ticket, Err("cancelled".into())).unwrap();
    assert!(pool.status().entries.is_empty());
}
#[test]
fn three_scene_cycle_reuses_shared_content_and_remains_bounded() {
    let mut pool = ledger();
    let shared = request(1, 10, 10);
    let mut started = 0;
    for scene in [2, 3, 4, 2, 3, 4] {
        pool.own("candidate", vec![shared.clone(), request(scene, 30, 50)], 1)
            .unwrap();
        while let Some(ticket) = pool.reserve_next().unwrap() {
            started += 1;
            let r = &ticket.request;
            pool.settle(&ticket, Ok((r.encoded, r.decoded))).unwrap();
        }
        assert!(pool.ready("candidate"));
        pool.own("active", vec![shared.clone(), request(scene, 30, 50)], 0)
            .unwrap();
        pool.release("candidate");
        pool.trim();
        assert_eq!(pool.status().resident_encoded, 40);
        assert_eq!(pool.status().resident_decoded, 60);
        assert_eq!(pool.retained().len(), 2);
    }
    assert_eq!(started, 7);
}
