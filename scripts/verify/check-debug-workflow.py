#!/usr/bin/env python3
"""Black-box debug acceptance against real faulty Rust systems, CLI and MCP.

Build first: cargo build -p engine_cli --example debug_faults --locked
The fixture intentionally exposes damage, error, panic and infinite-loop inputs.
"""
import json
import os
import pathlib
import subprocess
import tempfile
import time
import uuid

ROOT = pathlib.Path(__file__).resolve().parents[2]
WORKER = ROOT / "target/debug/examples/debug_faults"
REPORT = ROOT / "target/debug-acceptance.json"

def uid():
    return str(uuid.uuid4())

with tempfile.TemporaryDirectory(prefix="engine-debug-acceptance-") as directory:
    project = pathlib.Path(directory)
    scene = {"schema_version": 1, "id": uid(), "label": "Fault isolation", "entities": {}}
    (project / "main.scene.json").write_text(json.dumps(scene))

    counter = project / "worker-attempts.txt"
    environment = dict(os.environ, ENGINE_DEBUG_FIXTURE_COUNTER=str(counter))

    def call(request):
        path = project / "request.json"
        path.write_text(json.dumps(request))
        output = subprocess.run([str(WORKER), "debug", "--project", str(project), "--request", str(path)], capture_output=True, text=True, timeout=15, env=environment)
        response = json.loads(output.stdout)
        assert response["ok"], response
        return response["result"]

    # Allow a cold start for the freshly pinned executable. Only the deliberate
    # hang below should be judged against a subsecond worker deadline.
    start = call({"operation": "start", "request_id": uid(), "path": "main.scene.json", "timeout_ms": 10_000})
    session_id = start["identity"]["session_id"]
    current = start

    def control():
        return {"session_id": session_id, "token": start["control_token"], "generation": current["identity"]["generation"], "expected_tick": current["identity"]["tick"], "request_id": uid()}

    checks = []
    environment["ENGINE_DEBUG_FIXTURE_INITIAL"] = "1"
    divergent = call({"operation": "replay", "session_id": session_id})
    assert divergent["passed"] is False and divergent["replay"]["first_divergence"]["tick"] == 0, divergent
    del environment["ENGINE_DEBUG_FIXTURE_INITIAL"]
    assert call({"operation": "replay", "session_id": session_id})["passed"]
    checks.append({"name": "Replay compares tick-zero startup state even without input history", "passed": True})
    for action, expected_kind in [("hang", "debug_timeout"), ("panic", "debug_worker_fault"), ("fail", "runtime_fault"), ("large_failure", "runtime_fault")]:
        request = {"operation": "step", "control": control(), "ticks": 1, "actions": [{"actions": {action: 1}}],
                   "timeout_ms": 250 if action == "hang" else 5000,
                   "system_watch": {"selectors": [{"kind": "resource", "resource": "fixture.counter@1", "pointer": "/value"}]}}
        began = time.monotonic()
        current = call(request)
        assert current["passed"] is False and current["last_failure"]["kind"] == expected_kind, current
        assert current["identity"]["tick"] == 0
        assert call(request) == current, "Fault receipts must also deduplicate"
        if action == "large_failure":
            assert current["last_failure"]["detail_truncated"]
            assert counter.read_text() == "attempt\n", "Retry must not execute the callback again"
        status = call({"operation": "status", "session_id": session_id})
        assert status["identity"] == current["identity"]
        checks.append({"name": action, "passed": True, "elapsed_seconds": time.monotonic() - began, "last_good_tick": 0})
        current = call({"operation": "restore", "control": control(), "name": "initial"})

    # Kill the coordinator after callback entry but before publication. Its admitted
    # fault receipt prevents a new process from replaying an uncertain attempt.
    interrupted_request = {"operation": "step", "control": control(), "ticks": 1,
                           "actions": [{"actions": {"slow": 1}}]}
    interrupted_path = project / "interrupted-request.json"
    interrupted_path.write_text(json.dumps(interrupted_request))
    coordinator = subprocess.Popen([str(WORKER), "debug", "--project", str(project), "--request", str(interrupted_path)],
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=environment)
    deadline = time.monotonic() + 5
    while "slow" not in counter.read_text():
        assert time.monotonic() < deadline, "Callback failed to enter"
        time.sleep(.01)
    coordinator.kill()
    coordinator.communicate(timeout=5)
    current = call(interrupted_request)
    assert current["last_failure"]["kind"] == "debug_interrupted", current
    assert counter.read_text().count("slow") == 1, "A recovered retry re-executed a callback"
    assert current["identity"]["tick"] == 0
    checks.append({"name": "Coordinator crash leaves a durable interrupted receipt without rerunning callbacks", "passed": True})
    current = call({"operation": "restore", "control": control(), "name": "initial"})

    current = call({"operation": "step", "control": control(), "ticks": 8,
                    "actions": [{"actions": {"damage": 1}}],
                    "assertions": [{"path": "/resources/fixture.counter@1/value", "op": "lte", "value": 1}],
                    "watch": ["/resources/fixture.counter@1/value"],
                    "system_watch": {"selectors": [{"kind": "resource", "resource": "fixture.counter@1", "pointer": "/value"}]}})
    assert current["last_failure"]["first_failing_tick"] == 1, current
    trace = call({"operation": "trace", "session_id": session_id, "generation": current["identity"]["generation"]})
    system = next(item for item in trace["records"][0]["systems"] if item["system"] == "fixture.damage")
    assert system["system"] == "fixture.damage" and system["events"][0]["kind"] == "damage"
    assert system["watched"]["changes"][0]["before"] == {"status": "present", "value": 0}
    assert system["watched"]["changes"][0]["after"] == {"status": "present", "value": 2}
    assert trace["records"][0]["changes"][0]["after"]["value"] == 2
    assert call({"operation": "replay", "session_id": session_id})["passed"]
    bundle = call({"operation": "bundle", "session_id": session_id})
    evidence = json.loads(pathlib.Path(bundle["artifact"]).read_text())
    assert evidence["last_attempt"]["actions"][0]["actions"]["damage"] == 1
    assert evidence["identity"]["state_hash"] == current["identity"]["state_hash"]
    checks.append({"name": "first failure, event provenance, replay and reproduction bundle", "passed": True})

    # A separate MCP process observes exactly the same durable experiment.
    mcp = subprocess.Popen([str(WORKER), "mcp", "--all-tools", "--project", str(project), "--web", str(ROOT / "web")], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    def rpc(message, reply=True):
        mcp.stdin.write(json.dumps(message) + "\n")
        mcp.stdin.flush()
        return json.loads(mcp.stdout.readline()) if reply else None
    try:
        rpc({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25"}})
        rpc({"jsonrpc": "2.0", "method": "notifications/initialized"}, False)
        tools = rpc({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
        assert any(tool["name"] == "kiln_debug" for tool in tools["result"]["tools"])
        result = rpc({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "engine_debug", "arguments": {"request": {"operation": "query", "session_id": session_id, "generation": current["identity"]["generation"], "tick": 1, "paths": ["/resources/fixture.counter@1/value"]}}}})
        assert result["result"]["structuredContent"]["result"]["fields"][0]["value"] == 2, result
        result = rpc({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "engine_debug", "arguments": {"request": {"operation": "trace", "session_id": session_id, "generation": current["identity"]["generation"], "limit": 1}}}})
        records = result["result"]["structuredContent"]["result"]["records"]
        damage = next(item for item in records[0]["systems"] if item["system"] == "fixture.damage")
        assert damage["watched"]["changes"][0]["after"] == {"status": "present", "value": 2}, result
        result = rpc({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "engine_debug", "arguments": {"request": {"operation": "step", "control": control(), "ticks": 1, "system_watch": {"selectors": [{"kind": "resource", "resource": "fixture.counter@1", "pointer": "/value"}]}}}}})
        assert result["result"]["structuredContent"]["result"]["passed"], result
        checks.append({"name": "MCP discovery, bounded query, watched request and trace of CLI experiment", "passed": True})
    finally:
        mcp.terminate()
        mcp.wait(timeout=5)

    REPORT.write_text(json.dumps({"passed": True, "checks": checks, "failure_evidence": evidence,
                                  "scope": "Actual Rust hang/panic/system-error supervision; CLI/MCP and deterministic replay. Browser capture is checked separately."}, indent=2))
    print(json.dumps({"passed": True, "checks": checks, "report": str(REPORT)}, indent=2))
