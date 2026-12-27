use crate::{Result, SaveStore, StorageRequest, VerifiedPackage};
use serde_json::json;
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_BODY_BYTES: usize = 9 * 1024 * 1024;
const REQUEST_DEADLINE: Duration = Duration::from_secs(3);
const RESPONSE_DEADLINE: Duration = Duration::from_secs(5);
const CSP: &str = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'; media-src 'self' blob:; font-src 'self'; frame-src 'none'; frame-ancestors 'none'; object-src 'none'; base-uri 'none'; form-action 'none'";

pub struct DesktopServer {
    pub origin: String,
    pub player_url: String,
    pub storage_url: String,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for DesktopServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// The server exposes only an immutable package and bounded save operations.
/// A random per-launch capability path keeps unrelated loopback pages away from
/// the game; exact Host/Origin checks also reject browser DNS-rebinding requests.
pub fn serve(package: VerifiedPackage, data_root: &Path) -> Result<DesktopServer> {
    let saves = SaveStore::open(data_root, &package.config.app_id)?;
    let listener =
        TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let host = listener
        .local_addr()
        .map_err(|e| e.to_string())?
        .to_string();
    let origin = format!("http://{host}");
    // Two independent UUIDs supply more than 128 random bits even after their
    // fixed version/variant fields; the digest gives a full 128-bit path token.
    let entropy = format!("{}{}", uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let token = crate::digest(entropy.as_bytes())[..32].to_owned();
    let prefix = format!("/{token}/");
    let player_url = format!(
        "{origin}{prefix}index.html?backend={}",
        package.config.backend.as_str()
    );
    let storage_url = format!("{origin}{prefix}__desktop/saves");
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let state = Arc::new(ServerState {
        package,
        saves,
        host,
        origin: origin.clone(),
        prefix,
    });
    let worker = thread::spawn(move || {
        let (send, receive) = mpsc::sync_channel::<Connection>(8);
        let receive = Arc::new(Mutex::new(receive));
        let workers: Vec<_> = (0..4)
            .map(|_| {
                let receive = receive.clone();
                let stopped = stopped.clone();
                let state = state.clone();
                thread::spawn(move || {
                    while !stopped.load(Ordering::Relaxed) {
                        let connection = receive
                            .lock()
                            .expect("Connection queue mutex")
                            .recv_timeout(Duration::from_millis(25));
                        match connection {
                            Ok(connection) => handle_connection(connection, &state),
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                            Err(mpsc::RecvTimeoutError::Timeout) => {}
                        }
                    }
                })
            })
            .collect();
        while !stopped.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => {
                    // Accepted sockets inherit nonblocking mode on some hosts.
                    // Worker deadlines use blocking I/O with bounded timeouts.
                    if stream.set_nonblocking(false).is_err() {
                        continue;
                    }
                    // Fixed workers and a bounded queue handle browser speculative
                    // connections without serially delaying the next asset. A full
                    // queue closes excess sockets instead of spawning more threads.
                    let _ = send.try_send(Connection {
                        stream,
                        deadline: Instant::now() + REQUEST_DEADLINE,
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5))
                }
                Err(_) => break,
            }
        }
        drop(send);
        for worker in workers {
            let _ = worker.join();
        }
    });
    Ok(DesktopServer {
        origin,
        player_url,
        storage_url,
        stop,
        worker: Some(worker),
    })
}

struct Connection {
    stream: TcpStream,
    deadline: Instant,
}
struct ServerState {
    package: VerifiedPackage,
    saves: SaveStore,
    host: String,
    origin: String,
    prefix: String,
}

fn handle_connection(mut connection: Connection, state: &ServerState) {
    let response = read_request(&mut connection.stream, connection.deadline)
        .and_then(|request| {
            route(
                &request,
                &state.host,
                &state.origin,
                &state.prefix,
                &state.package,
                &state.saves,
            )
        })
        .unwrap_or_else(|error| Response::error(400, &error));
    let _ = write_response(&mut connection.stream, response);
}

struct Request {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

fn read_request(stream: &mut TcpStream, deadline: Instant) -> Result<Request> {
    // Bytewise header reads avoid consuming a body before its declared size is
    // validated. The small header cap and socket deadline bound malformed peers.
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() == MAX_HEADER_BYTES {
            return Err("HTTP headers exceed 16 KiB".into());
        }
        let mut byte = [0u8; 1];
        read_exact_before(stream, &mut byte, deadline).map_err(|e| e.to_string())?;
        head.push(byte[0]);
    }
    let head = std::str::from_utf8(&head).map_err(|_| "HTTP headers must be UTF-8")?;
    let mut lines = head.split("\r\n");
    let parts: Vec<_> = lines.next().unwrap_or("").split(' ').collect();
    if parts.len() != 3
        || !matches!(parts[2], "HTTP/1.1" | "HTTP/1.0")
        || !parts[1].starts_with('/')
        || parts[1].contains(['#', '\\', '%'])
    {
        return Err("Unsupported HTTP request line".into());
    }
    let mut headers = BTreeMap::new();
    for line in lines.filter(|line| !line.is_empty()) {
        let (key, value) = line.split_once(':').ok_or("Malformed HTTP header")?;
        if key.is_empty()
            || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || headers
                .insert(key.to_ascii_lowercase(), value.trim().to_owned())
                .is_some()
        {
            return Err("Invalid or duplicate HTTP header".into());
        }
    }
    if headers.contains_key("transfer-encoding") {
        return Err("Chunked requests are unsupported".into());
    }
    let length = headers
        .get("content-length")
        .map(|length| length.parse::<usize>())
        .transpose()
        .map_err(|_| "Invalid Content-Length")?
        .unwrap_or(0);
    if length > MAX_BODY_BYTES {
        return Err("Desktop request exceeds 9 MiB".into());
    }
    if parts[0] != "POST" && length != 0 {
        return Err("Only storage POST accepts a request body".into());
    }
    let mut body = vec![0; length];
    read_exact_before(stream, &mut body, deadline).map_err(|e| e.to_string())?;
    Ok(Request {
        method: parts[0].into(),
        path: parts[1].into(),
        headers,
        body,
    })
}

fn remaining(deadline: Instant) -> std::io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|duration| !duration.is_zero())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "Desktop HTTP deadline exceeded",
            )
        })
}

fn read_exact_before(
    stream: &mut TcpStream,
    mut bytes: &mut [u8],
    deadline: Instant,
) -> std::io::Result<()> {
    while !bytes.is_empty() {
        stream.set_read_timeout(Some(remaining(deadline)?))?;
        let count = stream.read(bytes)?;
        if count == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        bytes = &mut bytes[count..];
    }
    Ok(())
}

fn write_all_before(
    stream: &mut TcpStream,
    mut bytes: &[u8],
    deadline: Instant,
) -> std::io::Result<()> {
    while !bytes.is_empty() {
        stream.set_write_timeout(Some(remaining(deadline)?))?;
        let count = stream.write(bytes)?;
        if count == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        bytes = &bytes[count..];
    }
    Ok(())
}

struct Response {
    status: u16,
    mime: &'static str,
    body: Arc<[u8]>,
    head: bool,
}
impl Response {
    fn json(value: &serde_json::Value) -> Self {
        Self {
            status: 200,
            mime: "application/json; charset=utf-8",
            body: Arc::from(serde_json::to_vec(value).expect("JSON serializes")),
            head: false,
        }
    }
    fn error(status: u16, message: &str) -> Self {
        let mut response =
            Self::json(&json!({"ok":false,"error":{"code":"desktop_storage","message":message}}));
        response.status = status;
        response
    }
}

fn route(
    request: &Request,
    host: &str,
    origin: &str,
    prefix: &str,
    package: &VerifiedPackage,
    saves: &SaveStore,
) -> Result<Response> {
    if request.headers.get("host").map(String::as_str) != Some(host)
        || request
            .headers
            .get("origin")
            .is_some_and(|value| value != origin)
        || request
            .headers
            .get("sec-fetch-site")
            .is_some_and(|value| !matches!(value.as_str(), "same-origin" | "none"))
    {
        return Ok(Response::error(403, "Desktop request origin is forbidden"));
    }
    let path = request.path.split('?').next().unwrap_or("");
    let Some(relative) = path.strip_prefix(prefix) else {
        return Ok(Response::error(404, "Unknown desktop resource"));
    };
    if relative == "__desktop/saves" {
        if request.method != "POST"
            || request.path.contains('?')
            || request.headers.get("origin").map(String::as_str) != Some(origin)
            || request
                .headers
                .get("content-type")
                .map(|value| value.split(';').next().unwrap_or("").trim())
                != Some("application/json")
        {
            return Ok(Response::error(
                403,
                "Storage requires a same-origin JSON POST",
            ));
        }
        let operation: StorageRequest =
            serde_json::from_slice(&request.body).map_err(|e| e.to_string())?;
        return Ok(match saves.execute(operation) {
            Ok(result) => Response::json(&json!({"ok":true,"result":result})),
            Err(error) => Response::error(400, &error),
        });
    }
    if !matches!(request.method.as_str(), "GET" | "HEAD") {
        return Ok(Response::error(405, "Player resources are read-only"));
    }
    let Some(bytes) = package.files.get(relative) else {
        return Ok(Response::error(404, "Unknown player resource"));
    };
    Ok(Response {
        status: 200,
        mime: mime(relative),
        body: bytes.clone(),
        head: request.method == "HEAD",
    })
}

fn mime(path: &str) -> &'static str {
    if path.ends_with(".html") {
        "text/html; charset=utf-8"
    } else if path.ends_with(".js") {
        "text/javascript; charset=utf-8"
    } else if path.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if path.ends_with(".json") {
        "application/json; charset=utf-8"
    } else if path.ends_with(".wasm") {
        "application/wasm"
    } else if path.ends_with(".png") {
        "image/png"
    } else if path.ends_with(".jpg") || path.ends_with(".jpeg") {
        "image/jpeg"
    } else if path.ends_with(".wav") {
        "audio/wav"
    } else if path.ends_with(".glb") {
        "model/gltf-binary"
    } else if path.ends_with(".md") {
        "text/plain; charset=utf-8"
    } else {
        "application/octet-stream"
    }
}

fn write_response(stream: &mut TcpStream, response: Response) -> std::io::Result<()> {
    let deadline = Instant::now() + RESPONSE_DEADLINE;
    let headers = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nCross-Origin-Resource-Policy: same-origin\r\nContent-Security-Policy: {}\r\n\r\n",
        response.status,
        if response.status == 200 {
            "OK"
        } else {
            "Error"
        },
        response.mime,
        response.body.len(),
        CSP
    );
    write_all_before(stream, headers.as_bytes(), deadline)?;
    if !response.head {
        write_all_before(stream, &response.body, deadline)?;
    }
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{package::test_package, storage::test_item};
    use serde_json::Value;

    fn exchange(server: &DesktopServer, request: &str) -> String {
        let address = server.origin.strip_prefix("http://").unwrap();
        let mut stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).unwrap();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn loopback_transport_serves_only_immutable_allowlisted_resources() {
        let (_temp, root, package) = test_package();
        let server = serve(package, &root.join("saves")).unwrap();
        let address = server.origin.strip_prefix("http://").unwrap();
        let path = server.player_url.strip_prefix(&server.origin).unwrap();
        let response = exchange(
            &server,
            &format!("GET {path} HTTP/1.1\r\nHost: {address}\r\n\r\n"),
        );
        assert!(response.starts_with("HTTP/1.1 200"));
        assert!(response.contains("Content-Security-Policy:"));
        assert!(response.ends_with("fixture index.html"));
        let head = exchange(
            &server,
            &format!("HEAD {path} HTTP/1.1\r\nHost: {address}\r\n\r\n"),
        );
        assert!(head.starts_with("HTTP/1.1 200"));
        assert!(head.ends_with("\r\n\r\n"));
        for forbidden in [
            "/index.html",
            "/api/project",
            "/TOKEN/index.html",
            "/../desktop.json",
        ] {
            let response = exchange(
                &server,
                &format!("GET {forbidden} HTTP/1.1\r\nHost: {address}\r\n\r\n"),
            );
            assert!(
                response.starts_with("HTTP/1.1 404"),
                "{forbidden}: {response}"
            );
        }
        for headers in [
            "Host: attacker.example\r\n".to_owned(),
            format!("Host: {address}\r\nOrigin: https://attacker.example\r\n"),
            format!("Host: {address}\r\nSec-Fetch-Site: cross-site\r\n"),
        ] {
            assert!(
                exchange(&server, &format!("GET {path} HTTP/1.1\r\n{headers}\r\n"))
                    .starts_with("HTTP/1.1 403")
            );
        }
    }

    #[test]
    fn native_storage_http_requires_same_origin_json_and_returns_bounded_metadata() {
        let (_temp, root, package) = test_package();
        let server = serve(package, &root.join("saves")).unwrap();
        let address = server.origin.strip_prefix("http://").unwrap();
        let path = server.storage_url.strip_prefix(&server.origin).unwrap();
        let send = |body: Value| {
            let body = body.to_string();
            exchange(
                &server,
                &format!(
                    "POST {path} HTTP/1.1\r\nHost: {address}\r\nOrigin: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    server.origin,
                    body.len()
                ),
            )
        };
        let id = "desktop:com.example.game:scene:quick";
        let put = send(json!({"action":"put","item":test_item(id,42)}));
        assert!(put.starts_with("HTTP/1.1 200"));
        let list = send(json!({"action":"get_all"}));
        let body: Value = serde_json::from_str(list.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(body["result"][0]["tick"], 42);
        assert!(body["result"][0].get("json").is_none());
        let get = send(json!({"action":"get","id":id}));
        assert!(get.contains("\\\"checkpoint\\\""));
        let bad = exchange(
            &server,
            &format!(
                "POST {path} HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}"
            ),
        );
        assert!(bad.starts_with("HTTP/1.1 403"));
        let bad = send(json!({"action":"get","id":"desktop:com.other.game:scene:quick"}));
        assert!(bad.starts_with("HTTP/1.1 400"));
    }

    #[test]
    fn speculative_idle_connection_does_not_block_player_assets() {
        let (_temp, root, package) = test_package();
        let server = serve(package, &root.join("saves")).unwrap();
        let address = server.origin.strip_prefix("http://").unwrap();
        let idle = TcpStream::connect(address).unwrap();
        let started = Instant::now();
        let path = server.player_url.strip_prefix(&server.origin).unwrap();
        let response = exchange(
            &server,
            &format!("GET {path} HTTP/1.1\r\nHost: {address}\r\n\r\n"),
        );
        assert!(response.starts_with("HTTP/1.1 200"));
        assert!(started.elapsed() < Duration::from_secs(1));
        drop(idle);
    }

    #[test]
    fn trickled_headers_cannot_extend_the_absolute_request_deadline() {
        let (_temp, root, package) = test_package();
        let server = serve(package, &root.join("saves")).unwrap();
        let address = server.origin.strip_prefix("http://").unwrap();
        // The server starts the deadline at accept. It can accept before
        // connect returns, especially when the client thread is descheduled.
        let started = Instant::now();
        let mut stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut writer = stream.try_clone().unwrap();
        let trickle = thread::spawn(move || {
            for byte in b"GET /a-very-long-path-that-never-finishes-the-header HTTP/1.1\r\n" {
                if writer.write_all(&[*byte]).is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(80));
            }
        });
        let mut response = String::new();
        let _ = stream.read_to_string(&mut response);
        let elapsed = started.elapsed();
        assert!(response.starts_with("HTTP/1.1 400"));
        assert!(
            elapsed >= REQUEST_DEADLINE,
            "Early response after {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "Late response after {elapsed:?}"
        );
        trickle.join().unwrap();
    }

    #[test]
    fn malformed_duplicate_chunked_and_oversized_requests_fail_before_body_read() {
        let (_temp, root, package) = test_package();
        let server = serve(package, &root.join("saves")).unwrap();
        for request in [
            "POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 999999999\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n",
            "POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n",
            "GET /%2e%2e/file HTTP/1.1\r\nHost: a\r\n\r\n",
        ] {
            assert!(exchange(&server, request).starts_with("HTTP/1.1 400"));
        }
    }
}
