//! HTTP route dispatch and room-control / peer-forwarding handlers for `CollabRelayServer`.

use super::encoding::{RelayHostToken, base64_decode, base64_encode, validate_relay_room_code};
use super::http::{
    DecodedRelayResponse, build_forwarded_response, optional_unique_header, parse_wait_ms,
    read_request_body_bounded, relay_cli_error_response, relay_error_response, relay_ok_response,
    relay_raw_json_response, single_header,
};
use super::server::{PeerWaitSlot, RelayState, RoomState};
use super::{
    HOST_TOKEN_HEADER, MAX_PENDING_PER_ROOM, MAX_RELAY_BODY_BYTES, MAX_RELAY_JSON_ENVELOPE_BYTES,
    MAX_RELAY_ROOMS, MAX_RELAY_WAIT_MS, PendingRelayRequest, RelayRespondPayload,
};
use serde_json::{Value, json};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tiny_http::{Request, Response};
use uuid::Uuid;

const PEER_RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) fn dispatch_relay_request(
    shared: &Arc<(Mutex<RelayState>, Condvar)>,
    request: &mut Request,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let raw_url = request.url().to_owned();
    let (raw_path, raw_query) = raw_url
        .split_once('?')
        .map_or((raw_url.as_str(), ""), |(p, q)| (p, q));
    let method = request.method().as_str().to_owned();

    if method == "GET" && raw_path == "/relay/v1/health" {
        return handle_relay_health(shared);
    }

    if let Some(after_rooms) = raw_path.strip_prefix("/relay/v1/rooms/") {
        return handle_relay_room_control(shared, request, &method, after_rooms, raw_query);
    }

    if let Some(after_r) = raw_path.strip_prefix("/r/") {
        return handle_relay_peer_forward(shared, request, &method, after_r, raw_query);
    }

    relay_error_response(404, "not_found", "Unknown relay route")
}

fn handle_relay_health(
    shared: &Arc<(Mutex<RelayState>, Condvar)>,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let (lock, _) = &**shared;
    let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    state.reap_idle_rooms(Instant::now());
    let rooms = state.rooms.len();
    relay_raw_json_response(200, &json!({ "ok": true, "rooms": rooms }))
}

fn handle_relay_room_control(
    shared: &Arc<(Mutex<RelayState>, Condvar)>,
    request: &mut Request,
    method: &str,
    after_rooms: &str,
    raw_query: &str,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let Some((room_code, action_rest)) = after_rooms.split_once('/') else {
        return relay_error_response(404, "not_found", "Unknown relay room route");
    };
    if let Err(error) = validate_relay_room_code(room_code) {
        return relay_cli_error_response(&error);
    }

    if method == "POST" && action_rest == "register" {
        return handle_relay_register(shared, room_code);
    }
    if method == "POST" && action_rest == "unregister" {
        return handle_relay_unregister(shared, request, room_code);
    }
    if method == "GET" && action_rest == "pull" {
        return handle_relay_pull(shared, request, room_code, raw_query);
    }
    if method == "POST"
        && let Some(req_id) = action_rest.strip_prefix("respond/")
        && !req_id.is_empty()
        && !req_id.contains('/')
    {
        return handle_relay_respond(shared, request, room_code, req_id);
    }

    relay_error_response(404, "not_found", "Unknown relay room control endpoint")
}

fn handle_relay_register(
    shared: &Arc<(Mutex<RelayState>, Condvar)>,
    room_code: &str,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let (lock, _) = &**shared;
    let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if state.shutting_down {
        return relay_error_response(503, "relay_shutting_down", "Collab relay is shutting down");
    }
    state.reap_idle_rooms(Instant::now());
    if state.rooms.contains_key(room_code) {
        return relay_error_response(
            409,
            "room_already_registered",
            "Relay room code is already registered",
        );
    }
    if state.rooms.len() >= MAX_RELAY_ROOMS {
        return relay_error_response(
            503,
            "relay_capacity_exceeded",
            "Relay has reached its maximum active room capacity",
        );
    }
    let host_token = RelayHostToken::generate();
    let token_str = host_token.as_str().to_owned();
    state
        .rooms
        .insert(room_code.to_owned(), RoomState::new(host_token));
    relay_ok_response(&json!({
        "room_code": room_code,
        "host_token": token_str,
        "join_path": format!("/r/{room_code}"),
    }))
}

fn handle_relay_unregister(
    shared: &Arc<(Mutex<RelayState>, Condvar)>,
    request: &Request,
    room_code: &str,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let Some(token) = single_header(request, HOST_TOKEN_HEADER) else {
        return relay_error_response(401, "unauthorized", "Valid relay host token required");
    };
    let (lock, cv) = &**shared;
    let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    state.reap_idle_rooms(Instant::now());
    let Some(room) = state.rooms.get(room_code) else {
        return relay_error_response(404, "room_not_found", "Relay room not found");
    };
    if !room.host_token.constant_time_eq(token) {
        return relay_error_response(401, "unauthorized", "Valid relay host token required");
    }
    if let Some(mut removed) = state.rooms.remove(room_code) {
        removed.wake_all_peers_unavailable("Host disconnected from relay room");
    }
    cv.notify_all();
    relay_ok_response(&json!({ "unregistered": true }))
}

fn handle_relay_pull(
    shared: &Arc<(Mutex<RelayState>, Condvar)>,
    request: &Request,
    room_code: &str,
    raw_query: &str,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let Some(token) = single_header(request, HOST_TOKEN_HEADER) else {
        return relay_error_response(401, "unauthorized", "Valid relay host token required");
    };
    let wait_ms = match parse_wait_ms(raw_query) {
        Ok(ms) => ms.min(MAX_RELAY_WAIT_MS),
        Err(error) => return relay_cli_error_response(&error),
    };

    let (lock, cv) = &**shared;
    let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let deadline = Instant::now() + Duration::from_millis(wait_ms);

    loop {
        if state.shutting_down {
            return relay_error_response(
                503,
                "relay_shutting_down",
                "Collab relay is shutting down",
            );
        }
        let now = Instant::now();
        let Some(room) = state.rooms.get_mut(room_code) else {
            return relay_error_response(404, "room_not_found", "Relay room not found");
        };
        if !room.host_token.constant_time_eq(token) {
            return relay_error_response(401, "unauthorized", "Valid relay host token required");
        }
        room.last_activity = now;
        if let Some(pending) = room.queue.pop_front() {
            return relay_ok_response(&json!({ "request": pending }));
        }
        if now >= deadline {
            return relay_ok_response(&json!({ "request": Value::Null }));
        }
        let remaining = deadline.saturating_duration_since(now);
        let (next_state, _) = cv
            .wait_timeout(state, remaining)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state = next_state;
    }
}

fn handle_relay_respond(
    shared: &Arc<(Mutex<RelayState>, Condvar)>,
    request: &mut Request,
    room_code: &str,
    req_id: &str,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let Some(token) = single_header(request, HOST_TOKEN_HEADER).map(str::to_owned) else {
        return relay_error_response(401, "unauthorized", "Valid relay host token required");
    };

    {
        let (lock, _) = &**shared;
        let state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(room) = state.rooms.get(room_code) else {
            return relay_error_response(404, "room_not_found", "Relay room not found");
        };
        if !room.host_token.constant_time_eq(&token) {
            return relay_error_response(401, "unauthorized", "Valid relay host token required");
        }
    }

    let raw_bytes = match read_request_body_bounded(request, MAX_RELAY_JSON_ENVELOPE_BYTES as u64) {
        Ok(bytes) => bytes,
        Err(error) => return relay_cli_error_response(&error),
    };
    let payload: RelayRespondPayload = match serde_json::from_slice(&raw_bytes) {
        Ok(parsed) => parsed,
        Err(error) => {
            return relay_error_response(
                400,
                "invalid_request",
                &format!("Invalid relay response JSON: {error}"),
            );
        }
    };
    if !(100..=599).contains(&payload.status)
        || payload.content_type.is_empty()
        || payload.content_type.chars().any(char::is_control)
    {
        return relay_error_response(
            400,
            "invalid_request",
            "Relay response status or Content-Type is invalid",
        );
    }
    let decoded_body = match base64_decode(&payload.body_base64) {
        Ok(bytes) => bytes,
        Err(error) => return relay_cli_error_response(&error),
    };
    if decoded_body.len() > MAX_RELAY_BODY_BYTES {
        return relay_error_response(
            413,
            "size_limit",
            "Decoded relay response body exceeds maximum allowed size",
        );
    }

    let waiter = {
        let (lock, _) = &**shared;
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(room) = state.rooms.get_mut(room_code) else {
            return relay_error_response(404, "room_not_found", "Relay room not found");
        };
        if !room.host_token.constant_time_eq(&token) {
            return relay_error_response(401, "unauthorized", "Valid relay host token required");
        }
        room.last_activity = Instant::now();
        room.waiters.remove(req_id)
    };

    let Some(waiter) = waiter else {
        return relay_error_response(
            404,
            "request_not_found",
            "Pending peer request not found or already timed out",
        );
    };

    let (slot_lock, slot_cv) = &*waiter;
    let mut slot = slot_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *slot = PeerWaitSlot::Ready(DecodedRelayResponse {
        status: payload.status,
        content_type: payload.content_type,
        body: decoded_body,
    });
    slot_cv.notify_one();

    relay_ok_response(&json!({ "delivered": true }))
}

fn handle_relay_peer_forward(
    shared: &Arc<(Mutex<RelayState>, Condvar)>,
    request: &mut Request,
    method: &str,
    after_r: &str,
    raw_query: &str,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let Some((room_code, rest)) = after_r.split_once('/') else {
        return relay_error_response(404, "not_found", "Unknown relay peer path");
    };
    if let Err(error) = validate_relay_room_code(room_code) {
        return relay_cli_error_response(&error);
    }
    let forwarded_path = format!("/{rest}");
    if !forwarded_path.starts_with("/collab/v1/") {
        return relay_error_response(
            404,
            "not_found",
            "Relay only forwards /collab/v1/ endpoints",
        );
    }
    if !matches!(method, "GET" | "POST" | "PUT") {
        return relay_error_response(
            405,
            "method_not_allowed",
            "Relay peer endpoints support GET, POST, and PUT",
        );
    }

    let authorization = match optional_unique_header(request, "Authorization") {
        Ok(value) => value.map(str::to_owned),
        Err(error) => return relay_cli_error_response(&error),
    };
    let content_type = single_header(request, "Content-Type").map(str::to_owned);
    let body_bytes = if matches!(method, "POST" | "PUT") {
        match read_request_body_bounded(request, MAX_RELAY_BODY_BYTES as u64) {
            Ok(bytes) => bytes,
            Err(error) => return relay_cli_error_response(&error),
        }
    } else {
        Vec::new()
    };

    let path_and_query = if raw_query.is_empty() {
        forwarded_path
    } else {
        format!("{forwarded_path}?{raw_query}")
    };
    let req_id = Uuid::new_v4().to_string();
    let pending = PendingRelayRequest {
        req_id: req_id.clone(),
        method: method.to_owned(),
        path_and_query,
        authorization,
        content_type,
        body_base64: base64_encode(&body_bytes),
    };
    let waiter = Arc::new((Mutex::new(PeerWaitSlot::Pending), Condvar::new()));

    {
        let (lock, cv) = &**shared;
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.shutting_down {
            return relay_error_response(
                503,
                "relay_shutting_down",
                "Collab relay is shutting down",
            );
        }
        state.reap_idle_rooms(Instant::now());
        let Some(room) = state.rooms.get_mut(room_code) else {
            return relay_error_response(404, "room_not_found", "Relay room not found");
        };
        if room.queue.len() >= MAX_PENDING_PER_ROOM
            || room.waiters.len() >= MAX_PENDING_PER_ROOM * 2
        {
            return relay_error_response(
                429,
                "relay_queue_full",
                "Relay room pending request queue is full",
            );
        }
        room.last_activity = Instant::now();
        room.queue.push_back(pending);
        room.waiters.insert(req_id.clone(), Arc::clone(&waiter));
        // The condvar is shared by pullers of every room, so waking only one could
        // hand the wakeup to a wrong-room puller that just parks again.
        cv.notify_all();
    }

    let deadline = Instant::now() + PEER_RESPONSE_TIMEOUT;
    let (slot_lock, slot_cv) = &*waiter;
    let mut slot = slot_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    loop {
        match std::mem::replace(&mut *slot, PeerWaitSlot::Pending) {
            PeerWaitSlot::Ready(resp) => {
                return build_forwarded_response(resp);
            }
            PeerWaitSlot::Unavailable(reason) => {
                return relay_error_response(503, "relay_room_unavailable", &reason);
            }
            PeerWaitSlot::Pending => {
                let now = Instant::now();
                if now >= deadline {
                    drop(slot);
                    cleanup_timed_out_request(shared, room_code, &req_id);
                    return relay_error_response(
                        504,
                        "relay_host_timeout",
                        "Host did not respond to relayed request before timeout",
                    );
                }
                let remaining = deadline.saturating_duration_since(now);
                let (next_slot, _) = slot_cv
                    .wait_timeout(slot, remaining)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                slot = next_slot;
            }
        }
    }
}

fn cleanup_timed_out_request(
    shared: &Arc<(Mutex<RelayState>, Condvar)>,
    room_code: &str,
    req_id: &str,
) {
    let (lock, _) = &**shared;
    let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(room) = state.rooms.get_mut(room_code) {
        room.waiters.remove(req_id);
        room.queue.retain(|item| item.req_id != req_id);
    }
}
