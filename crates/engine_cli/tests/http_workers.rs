//! Exercise the exact vendored connection pool in normal workspace verification.
// The included upstream module is otherwise a separately linted dependency.
#[allow(dead_code, clippy::all)]
#[path = "../../vendor/tiny_http-0.12.0/src/util/task_pool.rs"]
mod connection_pool;

#[path = "../../vendor/tiny_http-0.12.0/tests/worker_http.rs"]
mod http_connections;
