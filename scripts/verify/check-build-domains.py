#!/usr/bin/env python3
"""Prove dependency-aware build reuse and exact-save boundaries on private sources.

Every run copies the SDK and scaffolds a fresh game. Controlled source edits never
touch the active SDK or a user's game. A forwarding Cargo shim records commands,
so compilation/reuse evidence does not depend on the build planner's own claims.
Node proves native/Wasm state agreement and checkpoint continuation, not rendering.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import time
import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev'))
from build_storage import finish_proof, require_build_space
from proof_process import start_process_group, stop_process_group

ROOT = Path(__file__).resolve().parents[2]
DOMAINS = ("simulation", "authoring", "presentation", "editor", "native", "wasm")


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def save(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n")


def run_logged(command, stdout_path, stderr_path, timeout, environment=None):
    # Write evidence as the command runs; descendants may inherit these files.
    # Stop the entire owned group before returning or unwinding a timeout.
    with stdout_path.open("wb") as stdout, stderr_path.open("wb") as stderr:
        child = start_process_group(command, env=environment, stdout=stdout, stderr=stderr)
        try:
            return child.wait(timeout=timeout)
        finally:
            stop_process_group(child)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def copy_sources(source, destination):
    shutil.copytree(source, destination, ignore=shutil.ignore_patterns(
        ".git", ".engine", "target", "node_modules", "pkg", "exports", "dist", "__pycache__"))


CARGO_SHIM = r'''#!/usr/bin/env python3
import json, os, pathlib, sys, time
arguments = sys.argv[1:]
record = {"arguments": arguments, "cwd": os.getcwd(), "pid": os.getpid(), "caller": os.environ.get("BUILD_PROOF_CALLER"),
          "simulation_identity": os.environ.get("ENGINE_PROJECT_BUILD_ID")}
with open(os.environ["BUILD_PROOF_CARGO_LOG"], "a") as output:
    output.write(json.dumps(record) + "\n")
gate_name = os.environ.get("BUILD_PROOF_CARGO_GATE")
if gate_name and "build" in arguments:
    gate = pathlib.Path(gate_name)
    entered = gate.with_suffix(".entered")
    try:
        with entered.open("x") as output:
            json.dump(record, output)
    except FileExistsError:
        pass
    else:
        deadline = time.monotonic() + 120
        while not gate.exists():
            if time.monotonic() > deadline:
                sys.exit("Proof gate was not released within 120 seconds")
            time.sleep(0.025)
real = os.environ["BUILD_PROOF_REAL_CARGO"]
os.execv(real, [real, *arguments])
'''


WASM_PROOF = r'''
import assert from 'node:assert/strict';
import {readFileSync, writeFileSync, existsSync} from 'node:fs';
import {pathToFileURL} from 'node:url';
const [web, scenePath, requestPath, nativePath, checkpointPath, mode] = process.argv.slice(1);
const {initSync, WasmSimulation} = await import(pathToFileURL(web + '/pkg/engine_web.js'));
initSync({module:readFileSync(web + '/pkg/engine_web_bg.wasm')});
const scene = readFileSync(scenePath, 'utf8');
const request = JSON.parse(readFileSync(requestPath));
const native = JSON.parse(readFileSync(nativePath));
const game = new WasmSimulation(scene, request.seed);
let start = 0;
if (mode === 'continue') {
  game.restore_checkpoint(readFileSync(checkpointPath, 'utf8'));
  start = JSON.parse(game.state_json()).tick;
  assert.equal(start, 30, 'Original checkpoint was not restored');
} else if (mode === 'reject') {
  const before = game.state_json();
  assert.throws(() => game.restore_checkpoint(readFileSync(checkpointPath, 'utf8')),
    /compatible|different|fingerprint|catalog|identity/i);
  assert.equal(game.state_json(), before, 'Rejected restore changed the runtime');
}
for (let tick = start; tick < request.ticks; tick++) {
  game.action_step(1, JSON.stringify(request.actions[tick] || {actions:{}}));
  if (mode === 'create' && tick === 29) {
    assert(!existsSync(checkpointPath), 'Original checkpoint must not be overwritten');
    writeFileSync(checkpointPath, game.checkpoint_json());
  }
}
const actual = JSON.parse(game.state_json());
assert.deepEqual(actual, native.snapshot, 'Native/Wasm complete state differs');
console.log(JSON.stringify({passed:true, checkpoint:mode, tick:actual.tick,
  catalog:JSON.parse(game.catalog_json()), state_hash:native.state_hash}));
game.free();
'''


class Harness:
    def __init__(self, args):
        self.args = args
        self.engine = args.engine.resolve()
        self.output = args.output.resolve()
        require(not self.output.exists(), "Choose a fresh output directory")
        self.output.mkdir(parents=True)
        require_build_space(self.output)
        self.sdk = self.output / "sdk"
        self.project = self.output / "game"
        self.sequence = 0
        self.children = []
        self.cargo_log = self.output / "cargo.jsonl"
        self.cargo_log.touch()
        self.environment = dict(os.environ)
        self.report = {"format":"engine-build-domains-proof-v1", "passed":False,
                       "sdk_source":str(ROOT), "private_sdk":str(self.sdk),
                       "project":str(self.project), "commands":[], "phases":[],
                       "scope":"Private-source builds, measured process invocations, native/Wasm state and exact checkpoints; no GPU/browser evidence"}
        self.write_report()

    def write_report(self):
        save(self.output / "report.json", self.report)

    def clone(self):
        self.sdk.mkdir()
        for name in ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml"):
            shutil.copy2(ROOT / name, self.sdk / name)
        for name in ("crates", "web", "examples", "assets", "test-assets", "scripts", "docs", "hosts", ".tools", ".cargo"):
            if (ROOT / name).exists():
                copy_sources(ROOT / name, self.sdk / name)
        copied = {str(path.relative_to(self.sdk)):digest(path)
                  for path in sorted(self.sdk.rglob("*")) if path.is_file()}
        save(self.output / "sdk-snapshot.json", copied)
        self.report["sdk_snapshot"] = {"files":len(copied), "sha256":digest(self.output / "sdk-snapshot.json"),
                                       "inventory":"sdk-snapshot.json"}
        self.call("new", self.project, "--template", "game")
        for path in [self.project / "engine.toml", *self.project.rglob("Cargo.toml")]:
            text = path.read_text()
            path.write_text(text.replace(str(ROOT), str(self.sdk)))
        shim = self.output / "shim"
        shim.mkdir()
        (shim / "cargo").write_text(CARGO_SHIM)
        (shim / "cargo").chmod(0o755)
        real_cargo = shutil.which("cargo")
        require(real_cargo, "Cargo must be installed")
        self.environment.update({"BUILD_PROOF_REAL_CARGO":real_cargo,
                                 "BUILD_PROOF_CARGO_LOG":str(self.cargo_log),
                                 "PATH":str(shim) + os.pathsep + os.environ.get("PATH", "")})
        self.report["isolation"] = {"private_sdk_copy":True, "private_project_target":True,
                                    "active_sdk_edited":False, "cargo_cache_warmup":False}
        if self.args.cache_from:
            prior_root = self.args.cache_from.resolve()
            require(prior_root.is_relative_to(ROOT / "test-results"), "Cache must come from an owned test-results fixture")
            prior = json.loads((prior_root / "report.json").read_text())
            require(prior.get("passed") is True, "Cache fixture must have passed")
            prior_target = prior_root / "game/.engine/target"
            require(prior_target.is_dir() and not prior_target.is_symlink(), "Cache target must be an owned directory")
            target = self.project / ".engine/target"
            target.parent.mkdir()
            result = subprocess.run(["cp", "-cR", str(prior_target), str(target)],
                                    capture_output=True, text=True, timeout=self.args.timeout)
            require(result.returncode == 0, result.stderr)
            sample = next(prior_target.rglob("*.rlib"))
            require(sample.stat().st_ino != (target / sample.relative_to(prior_target)).stat().st_ino,
                    "Cache clone must have separate inodes")
            self.report["isolation"]["cargo_cache_warmup"] = {
                "source":str(prior_target), "strategy":"APFS copy; separate files, target only",
                "prior_report_sha256":digest(prior_root / "report.json"),
                "copied_selection_or_provenance":False}
        self.write_report()
        # Resolve the complete observed source closure before any compilation;
        # missing copied include fixtures should fail cheaply and read-only.
        self.call("build-status", "--project", self.project)

    def call(self, *arguments, failure=None, environment=None, executable=None):
        self.sequence += 1
        label = f"{self.sequence:03d}-{arguments[0]}"
        observed = {}
        if arguments[0] == "build-status":
            for relative in ("Cargo.lock", ".engine/build-status.json", ".engine/build-status-dev.json"):
                path = self.project / relative
                observed[path] = path.read_bytes() if path.exists() else None
        started = time.monotonic()
        program = executable or self.engine
        stdout_path = self.output / f"{label}.stdout.json"
        returncode = run_logged([str(program), *map(str, arguments)], stdout_path,
                                self.output / f"{label}.stderr.txt", self.args.timeout,
                                environment or self.environment)
        elapsed = round((time.monotonic() - started) * 1000, 3)
        for path, before in observed.items():
            after = path.read_bytes() if path.exists() else None
            require(after == before, f"Read-only build status changed {path}")
        self.report["commands"].append({"sequence":self.sequence, "executable":str(program), "arguments":list(map(str, arguments)),
                                        "elapsed_ms":elapsed, "exit_code":returncode,
                                        "expected_failure":failure})
        self.write_report()
        try:
            envelope = json.loads(stdout_path.read_bytes())
        except ValueError as error:
            raise AssertionError(f"CLI did not return JSON: {label}") from error
        if failure:
            require(returncode != 0 and envelope.get("ok") is False, f"Expected failure {label}")
            require(envelope["error"]["code"] == failure, envelope)
            return envelope["error"]
        require(returncode == 0 and envelope.get("ok") is True, envelope)
        return envelope["result"]

    def request(self, command, payload, failure=None):
        path = self.output / f"request-{self.sequence + 1:03d}.json"
        save(path, payload)
        return self.call(command, "--project", self.project, "--request", path, failure=failure)

    def cargo_records(self):
        return [json.loads(line) for line in self.cargo_log.read_text().splitlines()]

    def assert_plan(self, status, native, wasm, compatible):
        plan = status["rebuild_plan"]
        require(plan["native"] is native and plan["wasm"] is wasm, status)
        require(plan["simulation_compatible"] is compatible, status)
        require(status["stale"] is True, status)

    def build(self, name, native, wasm, previous=None, mode="continue"):
        start = len(self.cargo_records())
        value = self.call("build", "--project", self.project, "--profile", "dev")
        commands = self.cargo_records()[start:]
        builds = [record for record in commands if "build" in record["arguments"]]
        actual_packages = [record["arguments"][record["arguments"].index("-p") + 1]
                           for record in builds]
        expected = (["engine_project_native"] if native else []) + (["engine_project_web"] if wasm else [])
        require(sorted(actual_packages) == sorted(expected), {"phase":name, "expected":expected, "observed":actual_packages})
        require(value["artifact_actions"]["native"] == ("compiled" if native else "reused"), value)
        require(value["artifact_actions"]["wasm"] == ("compiled" if wasm else "reused"), value)
        require(value["artifact_actions"]["web"] == "packaged", value)
        require(value["status"] == "ready" and value["stale"] is False, value)
        require(all(len(value["identities"][domain]) == 64 for domain in DOMAINS), value)
        if previous:
            require(value["build_id"] != previous["build_id"], "Changed source must publish a new bundle")
            if not native:
                require(digest(Path(value["native"])) == digest(Path(previous["native"])), "Reused native bytes changed")
            if not wasm:
                require(digest(Path(value["web"]) / "pkg/engine_web_bg.wasm") ==
                        digest(Path(previous["web"]) / "pkg/engine_web_bg.wasm"), "Reused Wasm bytes changed")
        self.report["phases"].append({"name":name, "build_id":value["build_id"],
            "identities":value["identities"], "artifact_actions":value["artifact_actions"],
            "cargo_commands":commands, "cargo_compile_invocations":len(builds),
            "build_elapsed_ms":self.report["commands"][-1]["elapsed_ms"]})
        self.verify_runtime(value, mode)
        self.write_report()
        print(json.dumps({"phase":name, "passed":True, "cargo_compile_invocations":len(builds)}), flush=True)
        return value

    def verify_runtime(self, build, mode, direct=False):
        request_path = self.project / "tests/advance.scenario.json"
        native = self.call("scenario", "--project", self.project, "--request", request_path,
                           executable=Path(build["native"]) if direct else None)
        require(native["passed"] is True, native)
        native_path = self.output / f"native-{self.sequence:03d}.json"
        save(native_path, native)
        stdout_path = self.output / f"wasm-{self.sequence:03d}.stdout.json"
        stderr_path = self.output / f"wasm-{self.sequence:03d}.stderr.txt"
        returncode = run_logged(
            ["node", "--input-type=module", "-e", WASM_PROOF, build["web"],
             str(self.project / "scenes/main.scene.json"), str(request_path), str(native_path),
             str(self.output / "original-checkpoint.json"), mode],
            stdout_path, stderr_path, 120)
        if returncode:
            raise AssertionError(stderr_path.read_text())
        self.report["phases"][-1]["runtime"] = json.loads(stdout_path.read_bytes())

    def start_build(self, label, gate=None):
        environment = dict(self.environment)
        environment["BUILD_PROOF_CALLER"] = label
        if gate:
            environment["BUILD_PROOF_CARGO_GATE"] = str(gate)
        command = [str(self.engine), "build", "--project", str(self.project), "--profile", "dev"]
        with (self.output / f"{label}.stdout.json").open("wb") as stdout, (
                self.output / f"{label}.stderr.txt").open("wb") as stderr:
            process = start_process_group(command, env=environment, stdout=stdout, stderr=stderr)
        self.children.append(process)
        return {"label":label, "process":process, "started":time.monotonic()}

    def close(self):
        while self.children:
            stop_process_group(self.children[-1])
            self.children.pop()

    def finish_build(self, child, failure=None):
        process = child["process"]
        try:
            process.wait(timeout=self.args.timeout)
        finally:
            stop_process_group(process)
            self.children.remove(process)
        envelope = json.loads((self.output / f"{child['label']}.stdout.json").read_text())
        self.report["commands"].append({"phase":child["label"], "concurrent":True,
            "elapsed_ms":round((time.monotonic() - child["started"]) * 1000, 3),
            "exit_code":process.returncode, "expected_failure":failure})
        self.write_report()
        if failure:
            require(process.returncode != 0 and envelope.get("ok") is False, envelope)
            require(envelope["error"]["code"] == failure, envelope)
            return envelope["error"]
        require(process.returncode == 0 and envelope.get("ok") is True, envelope)
        return envelope["result"]

    def await_gate(self, child, gate):
        entered = gate.with_suffix(".entered")
        deadline = time.monotonic() + 60
        while not entered.exists():
            require(child["process"].poll() is None, "Build exited before reaching its compilation gate")
            require(time.monotonic() < deadline, "Build did not reach its compilation gate within 60 seconds")
            time.sleep(0.025)

    def concurrent_proofs(self, game, original, selected):
        third = original.replace("counter.speed * context.input", "counter.speed * 3.0 * context.input")
        fourth = original.replace("counter.speed * context.input", "counter.speed * 4.0 * context.input")
        game.write_text(third)
        gate = self.output / "mutation-gate.release"
        child = self.start_build("changed-during-compilation", gate)
        try:
            self.await_gate(child, gate)
            game.write_text(fourth)
        finally:
            gate.touch()
        failure = self.finish_build(child, failure="build_failed")
        require(failure["details"]["cause"]["code"] == "build_inputs_changed", failure)
        status = self.call("build-status", "--project", self.project)
        require(status["build_id"] == selected["build_id"], "Mixed source inputs replaced the selected bundle")
        recovered = self.build("coherent_recovery", True, True, selected, mode="reject")

        fifth = original.replace("counter.speed * context.input", "counter.speed * 5.0 * context.input")
        game.write_text(fifth)
        gate = self.output / "concurrent-gate.release"
        before = len(self.cargo_records())
        first = self.start_build("concurrent-first", gate)
        second = None
        try:
            self.await_gate(first, gate)
            second = self.start_build("concurrent-second")
            time.sleep(0.3)
            require(second["process"].poll() is None, "Second build did not wait for the owned build lock")
            require(not any(record["caller"] == "concurrent-second" and "build" in record["arguments"]
                            for record in self.cargo_records()[before:]),
                    "Second caller compiled before the first publication")
        finally:
            gate.touch()
        one = self.finish_build(first)
        require(second is not None, "Second builder was not started")
        two = self.finish_build(second)
        require(one["build_id"] == two["build_id"], "Concurrent builds selected different bundles")
        require(one["identities"] == two["identities"], "Concurrent builds returned different identities")
        require(two["build_reused"] is True and
                two["artifact_actions"] == {"native":"reused", "wasm":"reused", "web":"reused"},
                "Second builder must report reuse in its own attempt")
        commands = self.cargo_records()[before:]
        builds = [record for record in commands if "build" in record["arguments"]]
        compiled = sorted(record["arguments"][record["arguments"].index("-p") + 1] for record in builds)
        require(compiled == ["engine_project_native", "engine_project_web"] and
                all(record["caller"] == "concurrent-first" for record in builds),
                {"expected":"one compile pair owned by the first caller", "observed":builds})
        self.report["phases"].append({"name":"concurrent_publication", "build_id":two["build_id"],
            "identities":two["identities"], "cargo_commands":commands,
            "cargo_compile_invocations":len(builds)})
        self.verify_runtime(two, "reject")
        self.report["concurrency"] = {"mid_build_edit_rejected":"build_inputs_changed",
            "mid_build_edit_kept_selected_bundle":True, "two_callers_one_publication":True,
            "only_one_native_and_wasm_compile_pair":True,
            "recovery_build_id":recovered["build_id"], "concurrent_build_id":two["build_id"]}

    def run(self):
        first = self.build("initial", True, True, mode="create")
        before = len(self.cargo_records())
        repeated = self.call("build", "--project", self.project, "--profile", "dev")
        repeated_commands = self.cargo_records()[before:]
        require(not any("build" in command["arguments"] for command in repeated_commands),
                "Unchanged repeat invoked a Cargo compiler")
        require(repeated["build_id"] == first["build_id"] and repeated["build_reused"] is True,
                "Unchanged repeat did not reuse the selected publication")
        require(repeated["artifact_actions"] == {"native":"reused", "wasm":"reused", "web":"reused"},
                "Repeat result reported historical compilation actions")
        self.report["unchanged_repeat"] = {"build_id":repeated["build_id"], "cargo_commands":repeated_commands,
                                            "artifact_actions":repeated["artifact_actions"],
                                            "elapsed_ms":self.report["commands"][-1]["elapsed_ms"]}
        self.original_observation = self.request("query", {"operation":"entities", "limit":1})["observation"]
        studio = self.sdk / "web/app.js"
        studio.write_text(studio.read_text() + "\n// Private build-domain Studio proof.\n")
        self.assert_plan(self.call("build-status", "--project", self.project), False, False, True)
        editor = self.build("studio_only", False, False, first)
        require(editor["identities"]["simulation"] == first["identities"]["simulation"], editor)
        require(editor["identities"]["authoring"] == first["identities"]["authoring"], editor)
        self.request("query", {"operation":"guards", "observation":self.original_observation})

        player_css = self.sdk / "web/player.css"
        player_css.write_text(player_css.read_text() + "\n/* Private packaged presentation proof. */\n")
        self.assert_plan(self.call("build-status", "--project", self.project), False, False, True)
        styled = self.build("player_style", False, False, editor)
        require(styled["identities"]["presentation"] != editor["identities"]["presentation"] and
                styled["identities"]["authoring"] == editor["identities"]["authoring"], styled)
        self.request("query", {"operation":"guards", "observation":self.original_observation})

        authoring = self.sdk / "crates/engine_cli/src/authoring.rs"
        authoring.write_text(authoring.read_text() + "\n// Private authoring provenance proof.\n")
        status = self.call("build-status", "--project", self.project)
        self.assert_plan(status, True, False, True)
        require(status["rebuild_plan"]["authoring_compatible"] is False, status)
        authored = self.build("authoring_only", True, False, styled)
        require(authored["identities"]["simulation"] == first["identities"]["simulation"], authored)
        self.request("query", {"operation":"guards", "observation":self.original_observation},
                     failure="stale_query_observation")

        # The mobile adapters reach engine_render through engine_desktop. A shader
        # edit crosses the actual simulation boundary of this SDK and fixture.
        current_observation = self.request("query", {"operation":"entities", "limit":1})["observation"]
        shader = self.sdk / "crates/engine_render/src/arena.wgsl"
        shader.write_text(shader.read_text() + "\n// Private build-domain renderer proof.\n")
        self.assert_plan(self.call("build-status", "--project", self.project), True, True, False)
        rendered = self.build("renderer_dependency", True, True, authored, mode="reject")
        require(rendered["identities"]["simulation"] != authored["identities"]["simulation"], rendered)
        self.request("query", {"operation":"guards", "observation":current_observation},
                     failure="stale_query_observation")

        game = self.project / "game/src/lib.rs"
        original = game.read_text()
        changed = original.replace("counter.speed * context.input", "counter.speed * 2.0 * context.input")
        require(changed != original, "Expected generated counter movement code")
        game.write_text(changed)
        self.assert_plan(self.call("build-status", "--project", self.project), True, True, False)
        gameplay = self.build("gameplay", True, True, rendered, mode="reject")
        game.write_text(changed + "\nfn broken( {\n")
        self.call("build", "--project", self.project, "--profile", "dev", failure="build_failed")
        failed = self.call("build-status", "--project", self.project)
        require(failed["build_id"] == gameplay["build_id"] and failed["status"] == "failed", failed)
        require(Path(gameplay["native"]).is_file() and Path(gameplay["web"]).is_dir(), "Last successful bundle disappeared")
        self.report["phases"].append({"name":"last_successful_runtime_after_failure",
                                      "build_id":gameplay["build_id"]})
        self.verify_runtime(gameplay, "reject", direct=True)
        game.write_text(changed)
        recovered = self.call("build", "--project", self.project, "--profile", "dev")
        require(recovered["build_id"] == gameplay["build_id"], "Recovery did not select the identical successful bundle")
        self.report["failure_recovery"] = {"compiler_failure_preserves_bundle":True,
                                            "restored_source_recovers_same_bundle":True}
        self.concurrent_proofs(game, original, recovered)
        self.report["passed"] = True
        self.write_report()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", type=Path, default=ROOT / "target/debug/engine")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--timeout", type=int, default=1200)
    parser.add_argument("--keep-build-cache", action="store_true",
                        help="Retain the private cache/publications, e.g. for a later --cache-from run")
    parser.add_argument("--cache-from", type=Path,
                        help="Passed test-results fixture whose project-private target may be APFS-copied")
    args = parser.parse_args()
    harness = Harness(args)
    try:
        harness.clone()
        harness.run()
    except Exception as error:
        harness.report["error"] = str(error)
        harness.write_report()
        raise
    finally:
        harness.close()
        harness.report['storage_cleanup'] = finish_proof(harness.project, keep_cache=args.keep_build_cache)
        harness.write_report()
    print(json.dumps({"passed":True, "report":str(harness.output / "report.json")}), flush=True)


if __name__ == "__main__":
    main()
