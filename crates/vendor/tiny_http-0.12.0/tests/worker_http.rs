//! Verify the patched dependency handles parallel persistent browser connections.
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Barrier, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tiny_http::{Response, Server};

#[test]
fn parallel_keep_alive_requests_complete_before_any_client_closes() {
    const CLIENTS: usize = 8;
    let server = Server::http(("127.0.0.1", 0)).unwrap();
    let address = server.server_addr().to_ip().unwrap();
    let start = Arc::new(Barrier::new(CLIENTS + 1));
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let sockets: Vec<_> = (0..CLIENTS)
        .map(|_| TcpStream::connect_timeout(&address, Duration::from_secs(5)).unwrap())
        .collect();
    let mut clients = Vec::new();
    for (index, mut stream) in sockets.into_iter().enumerate() {
        let start = start.clone();
        let release = release.clone();
        clients.push(thread::spawn(move || {
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            start.wait();
            let request = format!(
                "GET /module-{index}.js HTTP/1.1\r\nHost: {address}\r\nConnection: keep-alive\r\n\r\n"
            );
            stream.write_all(request.as_bytes()).unwrap();
            let mut body = Vec::new();
            let expected = format!("module-{index}");
            let result = loop {
                let mut chunk = [0; 1024];
                match stream.read(&mut chunk) {
                    Ok(0) => break Err("connection closed before complete response".to_owned()),
                    Ok(count) => {
                        body.extend_from_slice(&chunk[..count]);
                        if body.ends_with(expected.as_bytes()) {
                            break Ok(());
                        }
                        if body.len() > 4096 {
                            break Err("unexpected response size".to_owned());
                        }
                    }
                    Err(error) => break Err(error.to_string()),
                }
            };
            // Keep each connection open even after its response, matching a
            // browser pool. Cleanup releases all clients even if admission fails.
            let (lock, ready) = &*release;
            let mut can_close = lock.lock().unwrap();
            while !*can_close {
                can_close = ready.wait(can_close).unwrap();
            }
            let _ = stream.shutdown(Shutdown::Both);
            result
        }));
    }
    start.wait();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut served = 0;
    while served < CLIENTS {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let Some(request) = server.recv_timeout(remaining).unwrap() else {
            break;
        };
        let body = request
            .url()
            .trim_start_matches('/')
            .trim_end_matches(".js")
            .to_owned();
        request.respond(Response::from_string(body)).unwrap();
        served += 1;
    }
    let (lock, ready) = &*release;
    *lock.lock().unwrap() = true;
    ready.notify_all();
    let results: Vec<_> = clients
        .into_iter()
        .map(|child| child.join().unwrap())
        .collect();
    assert_eq!(
        served, CLIENTS,
        "all persistent connections must be admitted"
    );
    for result in results {
        result.unwrap();
    }
}
