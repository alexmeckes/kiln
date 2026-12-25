//! Mirror sync tests that drive the real loop against a real hub through a small HTTP
//! proxy, so single hub requests can be failed or interleaved with commits.

use super::host::{MAX_MIRROR_ATTEMPTS, MirrorLoopConfig, run_mirror_loop};
use super::{CollabJoinArgs, CollabPlayArgs, run_join_until, run_play_until};
use engine_cli_core::digest;
use engine_cli_network::collab::{
    ActorIdentity, ActorKind, ApplyCollabRequest, CollabClient, CollabServer, CollabServerConfig,
    CollabTicket, MAX_EVENT_LOG, PresenceUpdateRequest, now_ms,
};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use uuid::Uuid;

const SCENE_A: &str = "scenes/a.scene.json";
const SCENE_B: &str = "scenes/b.scene.json";

fn actor(actor_id: &str) -> ActorIdentity {
    ActorIdentity {
        actor_id: actor_id.to_owned(),
        display_name: actor_id.to_owned(),
        kind: ActorKind::Agent,
        owner: None,
    }
}

/// A hub serving two empty scenes, plus a directory for the mirror under test.
struct Hub {
    dir: tempfile::TempDir,
    server: CollabServer,
    ticket: CollabTicket,
}

impl Hub {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("host/scenes")).unwrap();
        fs::create_dir_all(dir.path().join("mirror")).unwrap();
        for path in [SCENE_A, SCENE_B] {
            let scene = json!({
                "schema_version": 1,
                "id": Uuid::new_v4().to_string(),
                "label": "Mirror Test Scene",
                "entities": {}
            });
            fs::write(
                dir.path().join("host").join(path),
                serde_json::to_vec_pretty(&scene).unwrap(),
            )
            .unwrap();
        }
        let ticket = CollabTicket::generate();
        let server = CollabServer::start(CollabServerConfig {
            project_root: dir.path().join("host"),
            bind: "127.0.0.1:0".parse().unwrap(),
            ticket: ticket.clone(),
            room_code: "mirror-room".to_owned(),
            entry_scene: Some(SCENE_A.to_owned()),
            allow_non_loopback: false,
        })
        .unwrap();
        Self {
            dir,
            server,
            ticket,
        }
    }

    fn mirror_root(&self) -> PathBuf {
        self.dir.path().join("mirror")
    }

    fn committer(&self) -> Committer {
        Committer {
            client: CollabClient::new(&self.server.url(), self.ticket.clone()).unwrap(),
            host_root: self.dir.path().join("host"),
        }
    }

    /// Run the mirror loop on its own thread, talking to the hub through `hub_url`.
    fn spawn_mirror(&self, hub_url: &str, initial_seq: u64) -> Mirror {
        let stop = Arc::new(AtomicBool::new(false));
        let cfg = MirrorLoopConfig {
            client: CollabClient::new(hub_url, self.ticket.clone()).unwrap(),
            mirror_root: self.mirror_root(),
            actor: actor("mirror"),
            active_scene: None,
            filter_scene: None,
            poll_ms: 200,
            initial_seq,
            presence_intent: "Testing",
            error_backoff: Duration::from_millis(5),
        };
        let loop_stop = Arc::clone(&stop);
        Mirror {
            stop,
            handle: thread::spawn(move || run_mirror_loop(cfg, loop_stop)),
        }
    }
}

struct Mirror {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<(u64, u64)>,
}

impl Mirror {
    fn finish(self) -> (u64, u64) {
        self.stop.store(true, Ordering::Release);
        self.handle.join().unwrap()
    }
}

struct Committer {
    client: CollabClient,
    host_root: PathBuf,
}

impl Committer {
    /// Commit a new entity to `path` on the hub and return `(seq, after_revision)`.
    fn commit(&self, path: &str) -> (u64, String) {
        let bytes = fs::read(self.host_root.join(path)).unwrap();
        let scene: Value = serde_json::from_slice(&bytes).unwrap();
        let scene_id = scene["id"].as_str().unwrap();
        let request = serde_json::from_value(json!({
            "protocol_version": "1.0",
            "request_id": Uuid::new_v4().to_string(),
            "method": "project.apply",
            "params": {
                "documents": { scene_id: digest(&bytes) },
                "operations": [{
                    "op": "entity.create",
                    "document_id": scene_id,
                    "entity_id": Uuid::new_v4().to_string(),
                    "entity": {
                        "label": "Added",
                        "parent": null,
                        "components": {
                            "engine.transform3d@1": {
                                "translation": [0.0, 0.0, 0.0],
                                "rotation": [0.0, 0.0, 0.0, 1.0],
                                "scale": [1.0, 1.0, 1.0]
                            }
                        }
                    }
                }],
                "dry_run": false
            }
        }))
        .unwrap();
        let response = self
            .client
            .apply(&ApplyCollabRequest {
                path: path.to_owned(),
                actor: actor("committer"),
                request,
                summary: None,
            })
            .unwrap();
        (response.seq, response.after_revision)
    }
}

/// Forward requests to `upstream`, answering 500 whenever `reject` returns true for the
/// request line. The accept thread lives until the test process exits.
fn start_proxy(
    upstream: SocketAddr,
    reject: impl Fn(&str) -> bool + Send + Sync + 'static,
) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let reject = Arc::new(reject);
    thread::spawn(move || {
        for stream in listener.incoming() {
            let reject = Arc::clone(&reject);
            thread::spawn(move || proxy_request(stream.unwrap(), upstream, &*reject));
        }
    });
    url
}

fn proxy_request(stream: TcpStream, upstream: SocketAddr, reject: &dyn Fn(&str) -> bool) {
    let mut reader = BufReader::new(stream);
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        if reader.read_line(&mut head).unwrap() == 0 {
            return;
        }
    }
    let body_len = head
        .lines()
        .find_map(|line| line.strip_prefix("Content-Length: "))
        .map_or(0, |len| len.parse().unwrap());
    let mut body = vec![0_u8; body_len];
    reader.read_exact(&mut body).unwrap();
    let mut client = reader.into_inner();

    if reject(head.lines().next().unwrap()) {
        let error = r#"{"ok":false,"error":{"code":"injected","message":"","details":{}}}"#;
        let _ = write!(
            client,
            "HTTP/1.1 500 Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{error}",
            error.len()
        );
        return;
    }
    let Ok(mut hub) = TcpStream::connect(upstream) else {
        return;
    };
    hub.write_all(head.as_bytes()).unwrap();
    hub.write_all(&body).unwrap();
    let _ = std::io::copy(&mut hub, &mut client);
}

fn is_snapshot_of(request_line: &str, scene: &str) -> bool {
    let name = scene.rsplit('/').next().unwrap();
    request_line.contains("/collab/v1/snapshot") && request_line.contains(name)
}

fn mirror_has(mirror_root: &Path, path: &str, revision: &str) -> bool {
    fs::read(mirror_root.join(path)).is_ok_and(|bytes| digest(&bytes) == revision)
}

fn wait_for_mirror(mirror_root: &Path, path: &str, revision: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if mirror_has(mirror_root, path, revision) {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    false
}

#[test]
fn mirror_loop_retries_an_event_whose_apply_failed() {
    let hub = Hub::start();
    let failures = AtomicU32::new(0);
    let proxy = start_proxy(hub.server.addr(), move |line| {
        is_snapshot_of(line, SCENE_A) && failures.fetch_add(1, Ordering::Relaxed) < 2
    });
    let (seq, revision) = hub.committer().commit(SCENE_A);

    let mirror = hub.spawn_mirror(&proxy, 0);
    let converged = wait_for_mirror(&hub.mirror_root(), SCENE_A, &revision);
    let (final_seq, events_applied) = mirror.finish();
    assert!(converged, "a transiently failed commit must be retried");
    assert_eq!((final_seq, events_applied), (seq, 1));
}

#[test]
fn mirror_loop_skips_a_permanently_failing_event_after_bounded_attempts() {
    let hub = Hub::start();
    let attempts = Arc::new(AtomicU32::new(0));
    let seen = Arc::clone(&attempts);
    let proxy = start_proxy(hub.server.addr(), move |line| {
        let reject = is_snapshot_of(line, SCENE_A);
        seen.fetch_add(u32::from(reject), Ordering::Relaxed);
        reject
    });
    let committer = hub.committer();
    committer.commit(SCENE_A);
    let (seq, revision) = committer.commit(SCENE_B);

    let mirror = hub.spawn_mirror(&proxy, 0);
    let converged = wait_for_mirror(&hub.mirror_root(), SCENE_B, &revision);
    let (final_seq, events_applied) = mirror.finish();
    assert!(converged, "a bad event must not block later ones");
    assert_eq!((final_seq, events_applied), (seq, 1));
    assert_eq!(attempts.load(Ordering::Relaxed), MAX_MIRROR_ATTEMPTS);
}

#[test]
fn mirror_loop_retries_a_failed_resync_after_truncation() {
    let hub = Hub::start();
    let (_, revision) = hub.committer().commit(SCENE_A);
    // Push the commit out of the bounded event log so only a resync can deliver it.
    for _ in 0..=MAX_EVENT_LOG {
        hub.server
            .state()
            .upsert_presence(
                PresenceUpdateRequest {
                    actor: actor("noisy"),
                    active_scene: None,
                    intent: None,
                    leaving: false,
                },
                now_ms(),
            )
            .unwrap();
    }
    let (status_failed, snapshot_failed) = (AtomicBool::new(false), AtomicBool::new(false));
    let proxy = start_proxy(hub.server.addr(), move |line| {
        (line.contains("/collab/v1/status") && !status_failed.swap(true, Ordering::Relaxed))
            || (is_snapshot_of(line, SCENE_A) && !snapshot_failed.swap(true, Ordering::Relaxed))
    });

    let mirror = hub.spawn_mirror(&proxy, 0);
    let converged = wait_for_mirror(&hub.mirror_root(), SCENE_A, &revision);
    let (final_seq, _) = mirror.finish();
    assert!(converged, "a failed resync must be retried");
    assert!(final_seq > MAX_EVENT_LOG as u64);
}

#[test]
fn mirror_loop_resyncs_once_when_the_hub_restarted_with_a_lower_seq() {
    let hub = Hub::start();
    let committer = hub.committer();
    let (_, resync_revision) = committer.commit(SCENE_A);
    let resyncs = Arc::new(AtomicU32::new(0));
    let seen = Arc::clone(&resyncs);
    let proxy = start_proxy(hub.server.addr(), move |line| {
        seen.fetch_add(
            u32::from(line.contains("/collab/v1/status")),
            Ordering::Relaxed,
        );
        false
    });

    // The cursor comes from an earlier hub run that had counted much further.
    let mirror = hub.spawn_mirror(&proxy, 1_000);
    let resynced = wait_for_mirror(&hub.mirror_root(), SCENE_A, &resync_revision);
    // Later commits arrive as ordinary events, without another resync.
    thread::sleep(Duration::from_millis(300));
    let (seq, revision) = committer.commit(SCENE_A);
    let converged = wait_for_mirror(&hub.mirror_root(), SCENE_A, &revision);
    let (final_seq, events_applied) = mirror.finish();
    assert!(resynced, "a cursor ahead of the hub must trigger a resync");
    assert!(converged);
    assert_eq!((final_seq, events_applied), (seq, 1));
    assert_eq!(resyncs.load(Ordering::Relaxed), 1);
}

/// Run `session` against a hub that commits to scene A right after A was snapshotted and
/// before B is, and assert that the mirror still receives the commit.
fn assert_commit_between_snapshots_is_mirrored(
    session: impl FnOnce(String, PathBuf, PathBuf, Arc<AtomicBool>) -> Value + Send + 'static,
) {
    let hub = Hub::start();
    let ticket_file = hub.dir.path().join("collab.ticket");
    fs::write(&ticket_file, hub.ticket.as_str()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&ticket_file, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let committer = hub.committer();
    let (revision_tx, revision_rx) = std::sync::mpsc::channel();
    let committed = AtomicBool::new(false);
    let proxy = start_proxy(hub.server.addr(), move |line| {
        if is_snapshot_of(line, SCENE_B) && !committed.swap(true, Ordering::Relaxed) {
            revision_tx.send(committer.commit(SCENE_A).1).unwrap();
        }
        false
    });

    let stop = Arc::new(AtomicBool::new(false));
    let session_stop = Arc::clone(&stop);
    let mirror_root = hub.mirror_root();
    let handle = thread::spawn(move || session(proxy, ticket_file, mirror_root, session_stop));
    let revision = revision_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let converged = wait_for_mirror(&hub.mirror_root(), SCENE_A, &revision);
    stop.store(true, Ordering::Release);
    let result = handle.join().unwrap();
    assert!(
        converged,
        "commit made during initial sync must be replayed"
    );
    // Replaying our own presence events must not count as mirror updates.
    assert_eq!(result["events_applied"], 1);
}

#[test]
fn join_replays_a_commit_made_between_initial_snapshots() {
    assert_commit_between_snapshots_is_mirrored(|url, ticket_file, project, stop| {
        run_join_until(
            CollabJoinArgs {
                url: Some(url),
                relay: None,
                room_code: None,
                ticket_file,
                project,
                actor: "guest".to_owned(),
                display_name: None,
                agent: false,
                owner: None,
                scene: None,
                once: false,
                poll_ms: 200,
            },
            stop,
        )
        .unwrap()
    });
}

#[test]
fn play_replays_a_commit_made_between_initial_snapshots() {
    assert_commit_between_snapshots_is_mirrored(|url, ticket_file, project, stop| {
        run_play_until(
            CollabPlayArgs {
                url: Some(url),
                relay: None,
                room_code: None,
                coop_join: "127.0.0.1:9".to_owned(),
                ticket_file,
                project,
                actor: "guest".to_owned(),
                scene: None,
                poll_ms: 200,
                no_play: true,
                once: false,
            },
            stop,
        )
        .unwrap()
    });
}
