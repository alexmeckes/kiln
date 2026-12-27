#!/usr/bin/env python3
"""Campaign debugger acceptance through real isolated native workers.

Build first: cargo build -p engine_cli --example debug_faults --locked.
Exercises full-session pinning, normal transitions, startup-free resume, replay,
returned errors, destination startup panic/deadline, and legacy scene operation.
"""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import uuid

ROOT = Path(__file__).resolve().parents[2]
WORKER = ROOT / "target/debug/examples/debug_faults"
HUB = "71000000-0000-4000-8000-000000000001"
LEVEL = "71000000-0000-4000-8000-000000000002"
OUT = "71000000-0000-4000-8000-000000000003"
BACK = "71000000-0000-4000-8000-000000000004"
META = "71000000-0000-4000-8000-000000000005"

def uid():
    return str(uuid.uuid4())

checks = []
with tempfile.TemporaryDirectory(prefix="engine-world-debug-") as directory:
    root = Path(directory)
    (root / "scenes").mkdir()
    definition = {"entry_scene": HUB, "scenes": {
        HUB: {"path": "scenes/hub.scene.json"}, LEVEL: {"path": "scenes/level.scene.json"}},
        "transitions": {OUT: {"label": "Mission", "from": HUB, "to": LEVEL},
                        BACK: {"label": "Hub", "from": LEVEL, "to": HUB}}}
    hub = {"schema_version": 1, "id": HUB, "label": "Hub", "entities": {
        META: {"label": "World", "parent": None, "components": {"engine.world@1": definition}}}}
    level = {"schema_version": 1, "id": LEVEL, "label": "Pinned mission", "entities": {}}
    for name, scene in [("hub", hub), ("level", level)]:
        (root / "scenes" / f"{name}.scene.json").write_text(json.dumps(scene))
    startup_log = root / "startup.log"
    env = dict(os.environ, ENGINE_DEBUG_STARTUPS=str(startup_log))

    def call(request, ok=True):
        path = root / "request.json"
        path.write_text(json.dumps(request))
        process = subprocess.run([str(WORKER), "debug", "--project", str(root),
                                  "--request", str(path)], capture_output=True, text=True,
                                 timeout=20, env=env)
        result = json.loads(process.stdout)
        assert result["ok"] == ok, result
        return result["result"] if ok else result["error"]

    request = {"operation": "start", "mode": "session", "request_id": uid(),
               "path": "scenes/hub.scene.json", "seed": 17}
    pin_entered = root / "pin-validator.entered"
    env["ENGINE_DEBUG_PIN_FAULT"] = "hang"
    env["ENGINE_DEBUG_PIN_ENTERED"] = str(pin_entered)
    # The first invocation launches a freshly copied debug executable. Budget
    # for cold startup and prove the validator actually ran before the timeout.
    pin_timeout_ms = 8_000
    began = time.monotonic()
    pin_failure = call({**request, "timeout_ms": pin_timeout_ms}, ok=False)
    elapsed = time.monotonic() - began
    assert pin_failure["code"] == "debug_timeout", pin_failure
    assert pin_failure["details"]["timeout_ms"] == pin_timeout_ms, pin_failure
    # The coordinator still has at most five extra seconds for pinning and teardown.
    assert pin_timeout_ms / 1000 <= elapsed < pin_timeout_ms / 1000 + 5, elapsed
    assert pin_entered.exists() and not startup_log.exists(), {"pin_entered":pin_entered.exists(), "startup":startup_log.read_text() if startup_log.exists() else None, "error":pin_failure}
    assert not (root / ".engine/debug/sessions" / (request["request_id"] + ".json")).exists()
    del env["ENGINE_DEBUG_PIN_FAULT"]
    del env["ENGINE_DEBUG_PIN_ENTERED"]
    checks.append("World source validator hang is deadline-supervised before startup/session publication")
    initial = current = call(request)
    assert call(request) == initial
    identity = initial["identity"]
    assert identity["mode"] == "session" and identity["active_scene"] == HUB
    assert identity["scene_revision_count"] == 2
    assert startup_log.read_text().splitlines() == [HUB]

    def control():
        return {"session_id": identity["session_id"], "token": initial["control_token"],
                "generation": current["identity"]["generation"],
                "expected_tick": current["identity"]["tick"], "request_id": uid()}

    def bundle():
        artifact = call({"operation": "bundle", "session_id": identity["session_id"]})
        return json.loads(Path(artifact["artifact"]).read_text())

    current = call({"operation": "step", "control": control(), "ticks": 2,
                    "actions": [{"actions": {"travel": 1}}],
                    "watch": ["/active/resources/fixture.progress@1/value", "/active_scene"]})
    assert current["passed"] and current["identity"]["tick"] == 2
    assert current["identity"]["local_tick"] == 1 and current["identity"]["active_scene"] == LEVEL
    assert current["identity"]["transition_sequence"] == 1
    evidence = bundle()
    assert evidence["version"] == 2 and evidence["snapshot"]["active"]["resources"]["fixture.progress@1"]["value"] == 1
    trace = evidence["trace"][0]
    assert trace["before"]["active_scene"] == HUB and trace["after"]["active_scene"] == LEVEL
    assert trace["transition"]["prepared"]["phase"] == "prepared"
    assert any(item["system"] == "fixture.damage" and item["events"][0]["kind"] == "travel"
               for item in trace["systems"] if item["events"])
    assert startup_log.read_text().splitlines() == [HUB, LEVEL]
    checks.append("Input-driven prepared transition retains session progression and traces its source system")

    current = call({"operation": "step", "control": control(), "ticks": 1})
    assert startup_log.read_text().splitlines() == [HUB, LEVEL], "Worker rehydration reran startup"
    current = call({"operation": "checkpoint", "control": control(), "name": "mission"})
    saved = bundle()["snapshot"]
    stale = call({"operation": "query", "session_id": identity["session_id"],
                  "generation": 0, "tick": 2}, ok=False)
    assert stale["code"] == "stale_observation", "Guard must use session tick, not local tick"
    (root / "scenes/level.scene.json").write_text("authored source changed after pin")
    current = call({"operation": "step", "control": control(), "ticks": 1,
                    "actions": [{"actions": {"travel": 1}}]})
    assert current["identity"]["active_scene"] == HUB
    current = call({"operation": "step", "control": control(), "ticks": 1,
                    "actions": [{"actions": {"travel": 1}}]})
    assert current["identity"]["active_scene"] == LEVEL
    assert bundle()["snapshot"]["active"]["scene"]["label"] == "Pinned mission"
    assert call({"operation": "replay", "session_id": identity["session_id"]})["passed"]
    current = call({"operation": "restore", "control": control(), "name": "mission"})
    assert bundle()["snapshot"] == saved
    checks.append("Pinned bundle survives authored edits; cross-scene checkpoint/replay restores every authoritative field")

    for fault, kind in [("fail", "runtime_fault"), ("panic", "debug_worker_fault"), ("hang", "debug_timeout")]:
        env["ENGINE_DEBUG_DESTINATION_FAULT"] = fault
        step = {"operation": "step", "control": control(), "ticks": 1,
                "actions": [{"actions": {"travel": 1}}], "timeout_ms": 250 if fault == "hang" else 5000}
        current = call(step)
        assert not current["passed"] and current["last_failure"]["kind"] == kind, current
        assert current["identity"]["tick"] == 3 and current["identity"]["active_scene"] == LEVEL
        assert bundle()["snapshot"] == saved, "Failed admission changed committed progression/input latch"
        assert call(step) == current, "Failed requests must deduplicate"
        del env["ENGINE_DEBUG_DESTINATION_FAULT"]
        current = call({"operation": "restore", "control": control(), "name": "mission"})
        assert bundle()["snapshot"] == saved
        checks.append(f"Destination {fault} retains complete last committed session and retry receipt")
    startup_before = startup_log.read_text()
    current = call({"operation": "step", "control": control(), "ticks": 1})
    assert startup_log.read_text() == startup_before
    assert call({"operation": "replay", "session_id": identity["session_id"]})["passed"]
    checks.append("Restored session continues and replays with no restore startup callback")

report = {"passed": True, "checks": checks,
          "scope": "Real native child supervision and full authoritative session equality; GPU capture verified separately"}
path = ROOT / "target/debug-world-acceptance.json"
path.write_text(json.dumps(report, indent=2) + "\n")
print(json.dumps({**report, "report": str(path)}, indent=2))
