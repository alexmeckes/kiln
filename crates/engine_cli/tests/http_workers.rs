//! Exercise the exact vendored connection pool in normal workspace verification.
#[path = "../../vendor/tiny_http-0.12.0/src/util/task_pool.rs"]
mod connection_pool;

#[path = "../../vendor/tiny_http-0.12.0/tests/worker_http.rs"]
mod http_connections;

#[test]
fn task_pool_new_and_spawn_execute_work() {
    let pool = connection_pool::TaskPool::new();
    let (tx, rx) = std::sync::mpsc::channel();
    pool.spawn(Box::new(move || {
        tx.send(42).unwrap();
    }));
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap(),
        42
    );
}
