use private_fixture::base as fixture;
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::TcpStream,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
fn request(port: u16, method: &str, path: &str, body: &str, origin: &str) -> (u16, Value) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(stream,"{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: {origin}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
    let mut bytes = vec![];
    stream.read_to_end(&mut bytes).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    let (status, body) = text.split_once("\r\n\r\n").unwrap();
    let code = status.split_whitespace().nth(1).unwrap().parse().unwrap();
    (code, serde_json::from_str(body).unwrap())
}
#[test]
fn real_loopback_authentication_bounds_and_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let web = dir.path().join("web");
    std::fs::create_dir(&web).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let service = engine_cli::network::NetworkHttpService::bind(
            fixture::server().unwrap(),
            fixture::scene(),
            &web,
            None,
            0,
        )
        .unwrap();
        tx.send(service.port()).unwrap();
        service.run(worker_stop, Some(600)).unwrap()
    });
    let port = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let origin = format!("http://127.0.0.1:{port}");
    // Always stop/join even when assertions panic, retaining no background service.
    let checked = std::panic::catch_unwind(|| {
        let (code, boot) = request(port, "GET", "/net/bootstrap", "", &origin);
        assert_eq!(code, 200);
        assert!(!boot.to_string().contains(&fixture::ticket("alice")));
        let join = json!({"action":"join","peer":"alice","ticket":fixture::ticket("alice"),"identity":boot["result"]["identity"]});
        assert_eq!(
            request(
                port,
                "POST",
                "/net",
                &join.to_string(),
                "https://untrusted.example"
            )
            .0,
            400
        );
        let (code, welcome) = request(port, "POST", "/net", &join.to_string(), &origin);
        assert_eq!(code, 200, "{welcome}");
        let generation = welcome["result"]["generation"].clone();
        let initial: engine_runtime::network::ServerFrame =
            serde_json::from_value(welcome["result"].clone()).unwrap();
        let ack = engine_runtime::network::frame_revision(&initial).unwrap();
        let delta_request = json!({"action":"poll_update","peer":"alice","ticket":fixture::ticket("alice"),"generation":generation,"acknowledged":ack});
        let (code, reply) = request(port, "POST", "/net", &delta_request.to_string(), &origin);
        assert_eq!(code, 200, "{reply}");
        let update: engine_runtime::network::FrameUpdate =
            serde_json::from_value(reply["result"].clone()).unwrap();
        assert!(matches!(
            update,
            engine_runtime::network::FrameUpdate::Delta { .. }
        ));
        let admitted = update.reconstruct(Some(&initial)).unwrap();
        assert!(admitted.checkpoint.tick >= initial.checkpoint.tick);
        let mut fresh_request = delta_request.clone();
        fresh_request["acknowledged"] = Value::Null;
        let (code, reply) = request(port, "POST", "/net", &fresh_request.to_string(), &origin);
        assert_eq!(code, 200);
        assert_eq!(reply["result"]["kind"], "full");

        let poll = json!({"action":"poll","peer":"alice","ticket":fixture::ticket("alice"),"generation":generation});
        assert_eq!(
            request(port, "POST", "/net", &poll.to_string(), &origin).0,
            200
        );
        let mut bad = poll.clone();
        bad["ticket"] = json!(fixture::ticket("bob"));
        assert_eq!(
            request(port, "POST", "/net", &bad.to_string(), &origin).0,
            400
        );
        let huge = json!({"padding":"x".repeat(17000)}).to_string();
        assert_eq!(request(port, "POST", "/net", &huge, &origin).0, 400);
        assert_eq!(request(port, "GET", "/../private.json", "", &origin).0, 400);
        let mut disconnect = poll.clone();
        disconnect["action"] = json!("disconnect");
        assert_eq!(
            request(port, "POST", "/net", &disconnect.to_string(), &origin).0,
            200
        );
        assert_eq!(
            request(port, "POST", "/net", &poll.to_string(), &origin).0,
            400
        );
    });
    stop.store(true, Ordering::Relaxed);
    let report = worker.join().unwrap();
    assert_eq!(report["passed"], true);
    if let Err(error) = checked {
        std::panic::resume_unwind(error)
    }
}

#[allow(dead_code)]
#[path = "../../engine_runtime/examples/support/network_view_fixture.rs"]
mod private_fixture;
#[test]
fn private_transport_bootstrap_and_every_checkpoint_route_fail_closed() {
    let dir = tempfile::tempdir().unwrap();
    let web = dir.path().to_path_buf();
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let service = engine_cli::network::NetworkHttpService::bind(
            private_fixture::server().unwrap(),
            private_fixture::scene(),
            &web,
            None,
            0,
        )
        .unwrap();
        tx.send(service.port()).unwrap();
        service.run(worker_stop, Some(600)).unwrap()
    });
    let port = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let origin = format!("http://127.0.0.1:{port}");
    let checked = std::panic::catch_unwind(|| {
        let (code, boot) = request(port, "GET", "/net/bootstrap", "", &origin);
        assert_eq!(code, 200);
        assert_eq!(boot["result"]["mode"], "view");
        assert!(boot["result"].get("source").is_none());
        assert!(!boot.to_string().contains("DO_NOT_SHIP"));
        let join = json!({"action":"join_view","peer":"alice","ticket":private_fixture::ticket("alice"),"identity":boot["result"]["identity"]});
        let (code, welcome) = request(port, "POST", "/net", &join.to_string(), &origin);
        assert_eq!(code, 200, "{welcome}");
        let text = welcome.to_string();
        assert!(!text.contains("DO_NOT_SHIP"));
        assert!(!text.contains("BOB_INVENTORY"));
        assert!(!text.contains(private_fixture::PRIVATE));
        assert!(welcome["result"].get("checkpoint").is_none());
        for action in ["poll", "poll_update"] {
            let poll = json!({"action":action,"peer":"alice","ticket":private_fixture::ticket("alice"),"generation":welcome["result"]["generation"]});
            let (code, body) = request(port, "POST", "/net", &poll.to_string(), &origin);
            assert_eq!(code, 400);
            assert!(!body.to_string().contains("DO_NOT_SHIP"));
        }
        let poll = json!({"action":"poll_view","peer":"alice","ticket":private_fixture::ticket("alice"),"generation":welcome["result"]["generation"]});
        assert_eq!(
            request(port, "POST", "/net", &poll.to_string(), &origin).0,
            200
        );
        assert_eq!(
            request(
                port,
                "GET",
                &format!("/assets/{}", "0".repeat(64)),
                "",
                &origin
            )
            .0,
            400
        );
        let mut impostor = poll;
        impostor["peer"] = json!("bob");
        assert_eq!(
            request(port, "POST", "/net", &impostor.to_string(), &origin).0,
            400
        );
    });
    stop.store(true, Ordering::Relaxed);
    worker.join().unwrap();
    if let Err(error) = checked {
        std::panic::resume_unwind(error);
    }
}
