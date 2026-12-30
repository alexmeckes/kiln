#!/usr/bin/env python3
"""Sequential target-aware build/test/export/player acceptance for a trusted manifest project.

Requires Python 3.9+, the engine CLI and Node; full mode also needs Playwright/Chromium. Never repairs
source or retries a changed input. Each invocation requires a new evidence directory. Tool-output directories
(the EXCLUDED names, including test-results/) are not source inputs.
"""
import argparse
import hashlib
import json
import os
import platform
import uuid
from pathlib import Path
import signal
import subprocess
import sys
import time

import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parent / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parent / 'dev'))
from verify_resume import Receipts, ResumeError, atomic_json, run_lock
from verification_visual import retain_frames
from verification_sources import EXCLUDED, Failure, inventory, require_same
from verification_diagnostics import checked_preview, checked_scenario_cause, MAX_CAUSES, scenario_rerun

ROOT = Path(__file__).resolve().parent.parent
HEARTBEAT_SECONDS = 15


def progress(**event):
    """Keep stdout reserved for the command envelope."""
    print(json.dumps(event), file=sys.stderr, flush=True)


class ChildProgress:
    """Forward only bounded engine phase records; retain all raw stderr on disk."""
    def __init__(self, path, stage, on_event=None):
        self.on_event = on_event
        self.path, self.stage, self.offset = path, stage, 0
        self.pending = b""

    def poll(self):
        with self.path.open("rb") as stream:
            size = stream.seek(0, os.SEEK_END)
            # A verbose compiler must not flood the coordinator or its memory.
            # A single poll can see all 128 bounded case notices in a fast
            # suite. Retain that burst, including an early assertion failure.
            window = 2 * 1024 * 1024 if self.stage == "native-feedback" else 64 * 1024
            if size - self.offset > window:
                self.offset = size - window
                self.pending = b""
                stream.seek(self.offset)
                stream.readline()  # The first record may be partial.
            else:
                stream.seek(self.offset)
            data = self.pending + stream.read(window)
            self.offset = stream.tell()
        lines = data.split(b"\n")
        self.pending = lines.pop()[-8192:]
        for line in lines:
            if len(line) > 8192:
                continue
            try:
                event = json.loads(line)
            except (ValueError, UnicodeError):
                continue
            if isinstance(event, dict) and event.get("engine_progress") is True:
                if self.on_event:
                    self.on_event(event)
                progress(stage=self.stage, child=event)



def error_summary(error):
    chain = []
    while isinstance(error, dict):
        details = error.get("details") or {}
        if not isinstance(details, dict):
            details = {}
        chain.append({"code": error.get("code"), "message": str(error.get("message", ""))[:2000],
                      **{k: str(details[k])[:1000] for k in ("field", "path", "phase") if k in details}})
        error = details.get("cause")
    return chain


def ui_failure_causes(cases):
    """Read authored/live UI diagnostics without interpreting layout again."""
    if not isinstance(cases, list):
        return
    for case in cases:
        if not isinstance(case, dict) or not isinstance(case.get("failures"), list):
            continue
        for failure in case["failures"]:
            if not isinstance(failure, dict) or not isinstance(failure.get("message"), str):
                continue
            message = failure["message"]
            cause = {"code": str(failure.get("code", "ui_check_failed"))[:128],
                     "message": message[:2000], "message_truncated": len(message) > 2000}
            for key, value in (("entity", failure.get("entity")), ("scene", case.get("scene"))):
                if isinstance(value, str):
                    cause[key] = value[:256]
                    if len(value) > 256:
                        cause["context_truncated"] = True
            viewport = case.get("viewport")
            if (isinstance(viewport, list) and len(viewport) == 2
                    and all(type(size) is int and 1 <= size <= 32768 for size in viewport)):
                cause["viewport"] = viewport
            yield cause


def parity_failure_cause(diagnostic):
    """Accept only bounded typed mismatch context from a child report."""
    if not isinstance(diagnostic, dict) or diagnostic.get("code") != "exact_snapshot_mismatch":
        return None
    cause = {"code": "exact_snapshot_mismatch"}
    for field, limit in (("comparison", 128), ("path", 1024), ("scenario", 1024), ("stage", 128)):
        value = diagnostic.get(field)
        if not isinstance(value, str):
            return None
        cause[field] = value[:limit]
        cause[field + "_truncated"] = len(value) > limit or diagnostic.get(field + "_truncated") is True
    for field in ("expected", "actual"):
        preview = checked_preview(diagnostic.get(field))
        if preview is None:
            return None
        cause[field] = preview
    cause["message"] = f'{cause["comparison"]}: exact snapshot mismatch at {cause["path"] or "<root>"}'
    cause["message_truncated"] = cause["comparison_truncated"] or cause["path_truncated"]
    return cause


def child_failure(report_path, stderr_path):
    """Surface a bounded cause without requiring agents to chase nested logs.

    Only read the runner-owned report path. Missing, malformed or oversized
    reports must not hide the original nonzero child exit or become acceptance.
    """
    details = {"stage_report": str(report_path), "causes": []}
    try:
        with report_path.open("rb") as stream:
            raw = stream.read(256 * 1024 + 1)
        if len(raw) > 256 * 1024:
            details["stage_report_status"] = "too_large"
        else:
            report = json.loads(raw)
            if not isinstance(report, dict):
                raise ValueError("Report is not an object")
            details["stage_report_status"] = "read"
            diagnostic = report.get("diagnostic")
            parity_cause = parity_failure_cause(diagnostic)
            if isinstance(diagnostic, dict) and diagnostic.get("code") == "playtest_divergence":
                parity_cause = checked_scenario_cause(diagnostic)
            if parity_cause:
                details["causes"].append(parity_cause)
            native_causes = report.get("diagnostics")
            if isinstance(native_causes, list):
                for diagnostic in native_causes[:MAX_CAUSES]:
                    cause = checked_scenario_cause(diagnostic)
                    if cause:
                        if len(details["causes"]) == MAX_CAUSES:
                            details["causes_truncated"] = True
                            break
                        details["causes"].append(cause)
                if len(native_causes) > MAX_CAUSES or report.get("diagnostics_truncated") is True:
                    details["causes_truncated"] = True
            error = report.get("error")
            # Browser checks retain a string; native checks retain a typed error.
            message = error.get("message") if isinstance(error, dict) else error
            if not details["causes"] and isinstance(message, str) and message:
                cause = {"code": str(error.get("code", "child_check_failed"))[:128]
                         if isinstance(error, dict) else "child_check_failed",
                         "message": message[:2000], "message_truncated": len(message) > 2000}
                if isinstance(error, dict) and isinstance(error.get("stage"), str):
                    cause["stage"] = error["stage"][:128]
                details["causes"].append(cause)
            # UI gates normally report per-case failures, without a top-level
            # error or stderr. Keep their actionable locations in the envelope.
            for cause in ui_failure_causes(report.get("cases")):
                if len(details["causes"]) >= 8:
                    details["causes_truncated"] = True
                    break
                details["causes"].append(cause)
    except FileNotFoundError:
        details["stage_report_status"] = "missing"
    except (ValueError, UnicodeError, RecursionError):
        details["stage_report_status"] = "invalid_json"
    except OSError:
        details["stage_report_status"] = "unreadable"
    if not details["causes"]:
        try:
            with stderr_path.open("rb") as stream:
                size = stream.seek(0, os.SEEK_END)
                stream.seek(max(0, size - 2000))
                tail = stream.read(2000).decode("utf-8", errors="replace").strip()
            if tail:
                details["causes"].append({"code": "child_stderr", "message": tail,
                                           "message_truncated": size > 2000})
        except OSError:
            pass
    return details


class Runner:
    def __init__(self, args):
        self.args = args
        self.declared_scenarios = set()
        self.stage = "preflight"
        self.receipts = None
        self.fixture_ownership_admitted = False
        coverage = {name: "not_completed" for name in (
            "development_build", "declared_tests", "authored_ui", "simulation_parity_and_saves",
            "release_export", "browser", "final_freshness")}
        coverage["project_diagnostics"] = "not_completed"
        coverage["native_gameplay"] = "not_completed"
        self.started = time.monotonic()
        if args.target == "macos":
            coverage.pop("browser")
            coverage.update(package_integrity="not_completed", native_runtime_and_saves="not_completed")
        if args.mode == "iteration":
            coverage["release_export"] = "skipped"
            for name in ("browser", "package_integrity", "native_runtime_and_saves"):
                if name in coverage:
                    coverage[name] = "skipped"
        self.report = {"passed": False, "reused_stages": [],
                       "resume_from": str(getattr(args, "resume", None)) if getattr(args, "resume", None) else None,
                       "mode": args.mode, "full_acceptance": False,
                       "target": args.target, "backend": args.backend, "findings": [],
                       "project": str(args.project), "stages": [], "coverage": coverage,
                       "browser_backend": args.backend if args.mode == "full" and args.target == "web" else None,
                       "scope": "Declared Rust/scenario tests, authored UI diagnostics across configured viewports, exact declared-scenario native/Wasm final-state parity and native/Wasm JSON save continuation. " + (
                           "Iteration mode skips release export, live UI and browser checks; it does not establish full acceptance."
                           if args.mode == "iteration" else
                           "Release export, live UI and exported-player browser smoke on the requested backend(s); gameplay browser coverage requires a project hook. No physical audio claim.")}
        if args.target == "macos":
            self.report["scope"] = (
                "Declared tests, authored UI, exact native/Wasm scenario parity and JSON save continuation. "
                "Full mode adds native macOS export, package integrity, real GPU presentation and scripted "
                "pause/save/relaunch/load/resume. Iteration skips packaging and device execution.")
        self.report["not_checked"] = ["physical input", "audible speaker output", "game completeness", "signing/notarization"]
        if args.target == "macos" and args.browser_check:
            self.report["not_checked"].append("configured browser hook (web target only)")

    def summary(self):
        return {key: self.report[key] for key in (
            "passed", "mode", "target", "backend", "full_acceptance", "coverage", "browser_backend", "findings",
            "reused_stages", "resume_from")} | {
                "report": str(self.args.output / "report.json"),
                "first_gameplay_result_seconds": self.report.get("first_gameplay_result_seconds"),
                "first_native_case_seconds": self.report.get("first_native_case_seconds"),
                "first_native_failure_seconds": self.report.get("first_native_failure_seconds"),
                "native_feedback_report": self.report.get("native_feedback_report"),
                "visual_report": self.report.get("visual_report"),
                "export": self.report.get("export"), "error": self.report.get("error")}

    def initialize_receipts(self):
        self.receipts = Receipts(self.args, ROOT, inventory(self.args.project))

    def checkpoint(self):
        atomic_json(self.args.output / "report.json", self.report)

    def accepted(self, name, value=None):
        if self.receipts:
            row = next(row for row in reversed(self.report["stages"]) if row["stage"] == name)
            self.receipts.accepted(name, row["command"], value)
        self.checkpoint()

    def observe_case_time(self, event):
        if event.get("phase") == "native_scenario" and event.get("provisional") is True:
            seconds = round(time.monotonic() - self.started, 3)
            self.report.setdefault("first_native_case_seconds", seconds)
            if event.get("status") in ("failed", "error"):
                self.report.setdefault("first_native_failure_seconds", seconds)

    def command(self, name, command, *, envelope=True):
        self.stage = name
        stdout = self.args.output / (name + ".json")
        stderr = self.args.output / (name + ".stderr.log")
        row = {"stage": name, "command": list(map(str, command)), "stdout": str(stdout), "stderr": str(stderr)}
        # Reject output/input aliases before opening either destination.
        for argument in row["command"][1:]:
            candidate = Path(argument) if Path(argument).is_absolute() else self.args.project / argument
            if candidate.is_file() and candidate.resolve() in (stdout.resolve(), stderr.resolve()):
                raise Failure("evidence_path_collision", "Command input would be overwritten", path=argument)
        self.report["stages"].append(row)
        if self.receipts and self.receipts.reuse(name, command):
            self.report["reused_stages"].append(name)
            row.update(reused=True, reused_from=str(self.receipts.old_output), seconds=0, exit_code=0)
            progress(stage=name, status="reused", source=str(self.receipts.old_output))
            self.checkpoint()
            if envelope:
                value = json.loads(stdout.read_text(encoding="utf-8"))
                if value.get("ok") is not True:
                    raise Failure("resume_evidence_invalid", "Reused command has no successful envelope")
                return value["result"]
            return None
        self.checkpoint()
        progress(stage=name, status="running", seconds=0, stderr=str(stderr))
        start = time.monotonic()
        with stdout.open("wb") as out, stderr.open("wb") as err:
            process_options = (
                {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP}
                if os.name == "nt"
                else {"start_new_session": True}
            )
            process = subprocess.Popen(
                row["command"],
                cwd=self.args.project,
                stdout=out,
                stderr=err,
                **process_options,
            )
            row["pid"] = process.pid
            child_progress = ChildProgress(stderr, name, self.observe_case_time if name == "native-feedback" else None)
            next_heartbeat = start + HEARTBEAT_SECONDS
            try:
                self.checkpoint()
                while True:
                    remaining = self.args.timeout - (time.monotonic() - start)
                    if remaining <= 0:
                        raise subprocess.TimeoutExpired(row["command"], self.args.timeout)
                    try:
                        row["exit_code"] = process.wait(timeout=min(0.1 if name == "native-feedback" else 1, remaining))
                        break
                    except subprocess.TimeoutExpired:
                        child_progress.poll()
                        now = time.monotonic()
                        if now >= next_heartbeat:
                            progress(stage=name, status="running", seconds=round(now - start, 1),
                                     stderr=str(stderr))
                            next_heartbeat = now + HEARTBEAT_SECONDS
            except BaseException as error:
                # Only our own process group: do not leave Cargo/browser children running.
                try:
                    if os.name == "posix":
                        os.killpg(process.pid, signal.SIGTERM)
                    else:
                        subprocess.run(
                            ["taskkill", "/PID", str(process.pid), "/T", "/F"],
                            capture_output=True,
                            timeout=5,
                            check=False,
                        )
                except (ProcessLookupError, subprocess.SubprocessError, OSError):
                    pass
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    process.kill() if os.name != "posix" else os.killpg(process.pid, signal.SIGKILL)
                    process.wait()
                finally:
                    if os.name == "posix":
                        try:
                            os.killpg(process.pid, signal.SIGKILL)
                        except ProcessLookupError:
                            pass
                if isinstance(error, (subprocess.TimeoutExpired, KeyboardInterrupt)):
                    raise Failure("command_interrupted", "Command exceeded its deadline or was interrupted", stage=name) from error
                raise
            finally:
                row["seconds"] = round(time.monotonic() - start, 3)
                child_progress.poll()
                self.checkpoint()
                progress(stage=name, status="finished" if "exit_code" in row else "interrupted",
                         seconds=row["seconds"], exit_code=row.get("exit_code"))
        if not envelope:
            if row["exit_code"]:
                details = child_failure(self.args.output / name / "report.json", stderr)
                cause = details["causes"][0]["message"] if details["causes"] else "inspect the retained stage logs"
                raise Failure(name + "_check_failed", f"{name.capitalize()} verification failed: {cause[:512]}",
                              stdout=str(stdout), stderr=str(stderr), exit_code=row["exit_code"],
                              report=details["stage_report"] if details["stage_report_status"] != "missing" else None,
                              **details)
            return None
        try:
            value = json.loads(stdout.read_text(encoding="utf-8"))
        except (ValueError, UnicodeError) as error:
            raise Failure("invalid_response", "Command did not return a JSON envelope", stage=name) from error
        if not isinstance(value, dict):
            raise Failure("invalid_response", "Command JSON is not an envelope", stage=name)
        # A failed visual rule is a valid report with exit 1. Preserve its
        # matched frames before failing verification in visual_checks().
        if (name == "visual" and row["exit_code"] == 1 and value.get("ok") is True
                and isinstance(value.get("result"), dict) and value["result"].get("passed") is False):
            row["transport_ok"] = True
            return value["result"]
        if row["exit_code"] or value.get("ok") is not True:
            raise Failure("command_failed", "Engine command failed", causes=error_summary(value.get("error", {})),
                          diagnostic_report=value.get("result") if name == "doctor" else None)
        row["transport_ok"] = True
        return value["result"]

    def engine(self, stage, *command):
        return self.command(stage, [self.args.engine, *command, "--project", self.args.project])

    def visual_checks(self, sources, suite_id):
        if "checks/visual.json" not in sources:
            return
        self.report["coverage"]["native_visual_checkpoints"] = "not_completed"
        self.report["visual_report"] = str(self.args.output / "visual.json")
        # Always rerender on resume. Renderer availability and adapter
        # selection are independent of the saved gameplay receipt.
        request = '{"operation":"check","declared":false,"probes":0}'
        report = self.engine("visual", "loop", "--request-json", request, "--compact")
        self.report["visual"] = retain_frames(self.args.project, self.args.output, report, suite_id)
        require_same(sources, inventory(self.args.project))
        self.report["coverage"]["native_visual_checkpoints"] = "passed"

    def stable(self, stage, build, sources):
        self.stage = stage
        require_same(sources, inventory(self.args.project))
        status = self.engine(stage, "build-status")
        if status.get("stale") is not False or status.get("status") != "ready" or status.get("build_id") != build["build_id"]:
            raise Failure("build_changed", "Selected build or SDK inputs changed; rerun after edits finish",
                          invalidation=status.get("invalidation"), stale_domains=status.get("stale_domains"))
        release_id = self.report.get("release_build_id")
        if release_id:
            release = status.get("retained_profiles", {}).get("release", {})
            if release.get("build_id") != release_id or release.get("stale") is not False:
                raise Failure("release_changed", "Exported release is no longer the current retained release")

    def failure_remediation(self, evidence):
        default = {"summary": "Inspect this stage's retained report/logs, fix the cause, then rerun into a fresh output directory."}
        if "tool_changes" in evidence:
            return {"summary": "Restore the original tools and process environment to resume, or start a fresh verification."}
        if self.stage != "native-feedback":
            return default
        reruns = []
        seen = set()
        for cause in evidence.get("causes", []):
            scenario = cause.get("scenario")
            if (not isinstance(scenario, str) or Path(scenario).is_absolute() or cause.get("scenario_truncated")
                    or scenario not in self.declared_scenarios or scenario in seen):
                continue
            rerun = scenario_rerun(self.args.engine, self.args.project, scenario, self.args.timeout)
            if rerun:
                seen.add(scenario)
                reruns.append(rerun)
        if not reruns:
            return default
        return {"summary": "After editing, run the affected native scenarios. Run verify again for complete coverage.",
                "reruns": reruns}

    def record_failure(self, evidence):
        if self.stage == "native-feedback":
            self.report["first_gameplay_result_seconds"] = round(time.monotonic() - self.started, 3)
        self.report["passed"] = False
        self.report["full_acceptance"] = False
        self.report["error"] = {"stage": self.stage, **evidence}
        coverage_key = {"browser": "browser", "ui": "authored_ui",
                        "native-feedback": "native_gameplay",
                        "simulation": "simulation_parity_and_saves"}.get(self.stage)
        if coverage_key in self.report["coverage"]:
            self.report["coverage"][coverage_key] = "failed"
        doctor = evidence.get("diagnostic_report")
        if isinstance(doctor, dict):
            self.report["findings"] = doctor.get("findings", [])[:256]
            self.report["coverage"]["project_diagnostics"] = "failed"
        self.report["findings"].append({
            "code": evidence["code"], "severity": "error", "stage": self.stage,
            "scene": None, "entity": None, "component": None, "pointer": "",
            "message": evidence["message"], "expected": "Completed passing evidence for the selected target",
            "actual": "Verification stopped; later stages remain unverified",
            "details": {"report": str(self.args.output / "report.json"), "causes": evidence.get("causes", []),
                        **{key: evidence[key] for key in ("stage_report", "stage_report_status", "stdout", "stderr", "exit_code", "causes_truncated", "tool_changes")
                           if key in evidence}},
            "remediation": self.failure_remediation(evidence),
        })

    def finish_owned_fixture(self):
        if not self.args.owned_fixture:
            return
        if not self.fixture_ownership_admitted:
            self.report["cache_cleanup"] = {"skipped": "Fixture ownership was not admitted"}
            return
        # Called after run_lock is released and command() has reaped its children.
        # A valid failure lease keeps the warm cache; cleanup still checks artifacts.
        from build_storage import finish_proof
        cleanup = finish_proof(self.args.project)
        self.report["cache_cleanup"] = cleanup
        if "cleanup_failed" in cleanup:
            primary = self.report.get("error")
            self.stage = "cleanup"
            self.record_failure({"code": "cache_cleanup_failed", "message": cleanup["cleanup_failed"]})
            if primary is not None:
                self.report["error"] = primary

    def run(self):
        args = self.args
        if args.target == "macos" and platform.system() != "Darwin":
            raise Failure("verification_target_unavailable", "Native macOS verification must run on macOS; no build was started")
        status = self.engine("preflight", "build-status")  # Source-only, no compilation.
        if self.receipts:
            self.receipts.observe(status)
            self.receipts.lease()
            self.fixture_ownership_admitted = bool(args.owned_fixture)
        development = status.get("retained_profiles", {}).get("dev", status)
        self.report["development_plan"] = development.get("rebuild_plan")
        progress(stage="build", status="planned", profile="dev",
                 plan=development.get("rebuild_plan"), invalidation=development.get("invalidation"))
        policy_path = args.output / "ui-policy.json"
        policy_input = args.output / "ui-policy-input.json"
        policy_input.write_text(json.dumps(args.ui_policy) + "\n", encoding="utf-8")
        self.command("ui-policy", [args.node, ROOT / "scripts/dev/ui-checks.mjs", policy_input], envelope=False)
        suite = self.engine("suite", "test-suite")
        if not suite.get("case_count"):
            raise Failure("empty_suite", "Declare at least one meaningful scenario in engine.toml tests")
        self.report["suite_id"] = suite["suite_id"]
        self.report["scenario_count"] = suite["case_count"]
        self.declared_scenarios = {case["path"] for case in suite["cases"]}
        native_sources = inventory(args.project)
        native_output = args.output / "native-feedback"
        self.report["native_feedback_report"] = str(native_output / "report.json")
        self.command("native-feedback", [sys.executable, ROOT / "scripts/verify/verify-native-feedback.py",
                     "--project", args.project, "--engine", args.engine,
                     "--suite", args.output / "suite.json", "--output", native_output,
                     "--timeout", str(args.timeout)], envelope=False)
        native = json.loads((native_output / "report.json").read_text(encoding="utf-8"))
        if (native.get("passed") is not True or native.get("acceptance") is not False
                or native.get("suite_id") != suite["suite_id"]
                or native.get("case_count") != suite["case_count"]
                or [c.get("path") for c in native.get("cases", [])] != [c["path"] for c in suite["cases"]]
                or not all(c.get("outcome") == "passed" and c.get("result", {}).get("passed") is True
                           for c in native.get("cases", []))):
            raise Failure("native_feedback_evidence_invalid", "Native feedback must cover the complete original suite")
        require_same(native_sources, inventory(args.project))
        if status.get("current_source_hash") and native.get("source_hash") != status["current_source_hash"]:
            raise Failure("build_changed", "SDK/project inputs changed during native feedback")
        if self.engine("suite-after-native", "test-suite")["suite_id"] != suite["suite_id"]:
            raise Failure("suite_changed", "Declared tests changed during native feedback")
        self.report["first_gameplay_result_seconds"] = round(time.monotonic() - self.started, 3)
        self.report["coverage"]["native_gameplay"] = "passed"
        evidence_args = ["--native-evidence", native_output / "evidence.json",
                         "--native-evidence-sha256", native["evidence_sha256"]]
        self.accepted("native-feedback")
        build = self.engine("build", "build", "--profile", "dev")
        if native.get("source_hash") and build.get("source_hash") != native["source_hash"]:
            raise Failure("build_changed", "Paired build differs from the native feedback inputs")
        if self.receipts and self.report["stages"][-1].get("reused"):
            build = dict(build, build_reused=True, cargo_output=None,
                         successful_build_timings_ms=None,
                         artifact_actions={"native": "reused", "wasm": "reused", "web": "reused"})
        self.report["coverage"]["development_build"] = "passed"
        self.accepted("build", build)
        self.report["build_work"] = {key: build.get(key) for key in (
            "build_reused", "artifact_actions", "successful_build_timings_ms", "cargo_output")}
        progress(stage="build", status="verified", **self.report["build_work"])
        sources = inventory(args.project)
        require_same(native_sources, sources)
        if args.config_guard:
            config_path, expected_config = args.config_guard
            current_config = hashlib.sha256(config_path.read_bytes()).hexdigest() if config_path.exists() else None
            if current_config != expected_config:
                raise Failure("config_changed", "Verification config changed during build; reconsider policy and rerun")
        doctor = self.engine("doctor", "doctor", "--target", args.target,
                             "--backend", "native" if args.target == "macos" else "webgl")
        self.report["findings"] = doctor.get("findings", [])
        if doctor.get("passed") is not True:
            raise Failure("project_diagnostics_failed", "Target-aware project diagnostics failed", diagnostic_report=doctor)
        self.report["coverage"]["project_diagnostics"] = "passed"
        discovery = self.engine("discovery", "project")
        manifest = discovery["manifest"]
        if self.engine("suite-after-build", "test-suite")["suite_id"] != suite["suite_id"]:
            raise Failure("suite_changed", "Declared tests changed while building; rerun after edits finish")
        self.report["development_build_id"] = build["build_id"]
        self.visual_checks(sources, suite["suite_id"])
        (args.output / "source-guard.json").write_text(json.dumps(sources, indent=2) + "\n", encoding="utf-8")
        self.command("test", [args.node, ROOT / "scripts/verify/verify-tests.mjs", "--project", args.project,
                     "--engine", args.engine, "--build", args.output / "build.json",
                     "--suite", args.output / "suite.json", "--output", args.output / "test",
                     "--timeout-ms", str(min(args.timeout, 3600) * 1000), *evidence_args], envelope=False)
        test_bytes = (args.output / "test/report.json").read_bytes()
        test_digest = json.loads((args.output / "test.json").read_text(encoding="utf-8")).get("executed_evidence_sha256")
        if test_digest is not None and hashlib.sha256(test_bytes).hexdigest() != test_digest:
            raise Failure("test_evidence_invalid", "Declared test report differs from its producer digest")
        tests = json.loads(test_bytes)
        self.report["tests"] = {"rust_tests": tests.get("rust_tests"),
                                "cargo": tests.get("rust_test_output"),
                                "native_reused": tests.get("native_reused"),
                                "native_executed": tests.get("native_executed"),
                                "timings_seconds": tests.get("test_timings_seconds"),
                                "scenarios": [{"path": t["path"], "passed": t["result"].get("passed"), "seconds": t.get("seconds")} for t in tests.get("tests", [])]}
        if "test" in self.report["reused_stages"]:
            self.report["tests"]["reused"] = True
            self.report["tests"]["original_timings_seconds"] = self.report["tests"]["timings_seconds"]
            self.report["tests"]["timings_seconds"] = None
            self.report["tests"]["native_reused"] = 0
            self.report["tests"]["native_executed"] = 0
        if tests.get("passed") is not True:
            raise Failure("tests_failed", "Declared test suite failed; export was not attempted")
        if tests.get("build_id") != build["build_id"] or tests.get("suite_id") != suite["suite_id"]:
            raise Failure("build_changed", "Tests ran a different build; export was not attempted")
        if ([case.get("path") for case in tests.get("tests", [])] != manifest["tests"]
                or not all(case.get("result", {}).get("passed") is True for case in tests.get("tests", []))):
            raise Failure("test_evidence_invalid", "Native test results must pass for every declared scenario in order")
        self.report["coverage"]["declared_tests"] = "passed"
        # This digest came from the producer, before UI or parity checks can reuse any results.
        # A warm test stage may consume early feedback only and emit no standalone evidence.
        if tests.get("evidence_inputs") is not None:
            if test_digest is None:
                raise Failure("test_evidence_invalid", "Missing digest for executed native scenarios")
            evidence_args = [*evidence_args, "--test-evidence", args.output / "test/report.json",
                             "--test-evidence-sha256", test_digest]
        self.accepted("test")
        self.stable("before-ui", build, sources)
        ui_output = args.output / "ui"
        self.command("ui", [args.node, ROOT / "scripts/verify/verify-ui.mjs", "--project", args.project,
                     "--engine", args.engine, "--discovery", args.output / "discovery.json",
                     "--output", ui_output, "--policy", policy_path,
                     "--timeout-ms", str(min(args.timeout, 3600) * 1000)], envelope=False)
        self.stage = "verify-ui-evidence"
        ui = json.loads((ui_output / "report.json").read_text(encoding="utf-8"))
        viewports = ui.get("policy", {}).get("viewports", [])
        expected = [(scene["path"], viewport) for scene in discovery["scenes"] for viewport in viewports]
        if (ui.get("passed") is not True or not viewports or not expected
                or [(case.get("scene"), case.get("viewport")) for case in ui.get("cases", [])] != expected
                or not all(case.get("passed") is True for case in ui["cases"])):
            raise Failure("ui_evidence_invalid", "Authored UI checks did not pass for every scene and configured viewport")
        self.report["ui_report"] = str(ui_output / "report.json")
        self.report["coverage"]["authored_ui"] = "passed"
        self.accepted("ui")
        self.stable("before-simulation", build, sources)
        simulation_output = args.output / "simulation"
        self.command("simulation", [args.node, ROOT / "scripts/verify-simulation.mjs",
                     "--project", args.project, "--build", args.output / "build.json",
                     "--suite", args.output / "suite-after-build.json", "--output", simulation_output,
                     "--timeout-ms", str(min(args.timeout, 3600) * 1000), *evidence_args], envelope=False)
        self.stage = "verify-simulation-evidence"
        simulation = json.loads((simulation_output / "report.json").read_text(encoding="utf-8"))
        if (simulation.get("passed") is not True or simulation.get("build_id") != build["build_id"]
                or simulation.get("suite_id") != suite["suite_id"]
                or [case.get("path") for case in simulation.get("cases", [])] != manifest["tests"]
                or not all(case.get("passed") is True for case in simulation.get("cases", []))):
            raise Failure("simulation_evidence_invalid", "Simulation verification did not pass for the complete declared suite and build")
        self.report["simulation_report"] = str(simulation_output / "report.json")
        self.report["native_scenario_work"] = {}
        for label, stage, evidence in (("declared_tests", "test", tests), ("parity", "simulation", simulation)):
            self.report["native_scenario_work"][label] = (
                {"native_reused": 0, "native_executed": 0, "stage_reused": True}
                if stage in self.report["reused_stages"] else
                {key: evidence.get(key) for key in ("native_reused", "native_executed")})
        self.report["coverage"]["simulation_parity_and_saves"] = "passed"
        self.accepted("simulation")
        if args.mode == "iteration":
            # Iteration still rejects edits made during the last check. It never
            # consults an old release or promotes dev evidence to browser evidence.
            self.stable("final-status", build, sources)
            self.report["coverage"]["final_freshness"] = "passed"
            self.report["passed"] = True
            return
        self.stable("before-export", build, sources)
        package = args.output / "player"
        export_args = ["export", "--scene", manifest["entry_scene"], "--output", package]
        if args.target == "macos":
            export_args.extend(["--target", "macos", "--backend", "native",
                                "--app-id", "org.engine.verify.a" + uuid.uuid4().hex,
                                "--app-name", "Verification Player", "--app-version", "1.0.0"])
        self.engine("export", *export_args)
        self.stable("after-export", build, sources)
        exported = json.loads((package / "export-manifest.json").read_text(encoding="utf-8"))
        self.report["release_build_id"] = exported["application_build"]["build_id"]
        package_guard = inventory(package, package=True)
        self.report["coverage"]["release_export"] = "passed"
        self.report["export"] = str(package)
        if args.target == "macos":
            self.native(package, build, sources, package_guard)
            return
        browser_output = args.output / "browser"
        command = [args.node, ROOT / "scripts/verify-player.mjs", "--export", package,
                   "--output", browser_output, "--backend", args.backend, "--timeout-ms", str(args.browser_timeout * 1000),
                   "--ui-policy", policy_path]
        if args.browser_check:
            command.extend(["--check", args.browser_check])
        self.command("browser", command, envelope=False)
        self.stage = "verify-evidence"
        browser = json.loads((browser_output / "report.json").read_text(encoding="utf-8"))
        if browser.get("passed") is not True or browser.get("build_id") != self.report["release_build_id"]:
            raise Failure("browser_evidence_invalid", "Browser report did not pass for this exported build")
        require_same(package_guard, inventory(package, package=True))
        self.report["coverage"]["browser"] = "passed"
        self.stable("final-status", build, sources)
        self.report["coverage"]["final_freshness"] = "passed"
        self.report.update(passed=True, full_acceptance=args.backend == "both",
                           export=str(package), browser_report=str(browser_output / "report.json"))


    def native(self, package, build, sources, package_guard):
        output = self.args.output / "native"
        self.report["native_report"] = str(output / "report.json")
        try:
            self.command("native", [sys.executable, ROOT / "scripts/verify-native.py",
                                   "--export", package, "--output", output], envelope=False)
        finally:
            # Preserve a completed integrity stage even when device launch fails.
            if (output / "report.json").is_file():
                evidence = json.loads((output / "report.json").read_text(encoding="utf-8"))
                if (evidence.get("build_id") == self.report["release_build_id"]
                        and evidence.get("target") == "macos" and evidence.get("backend") == "native"):
                    for key in ("package_integrity", "native_runtime_and_saves"):
                        status = evidence.get("coverage", {}).get(key)
                        if status in ("passed", "failed", "not_completed"):
                            self.report["coverage"][key] = status
        self.stage = "verify-native-evidence"
        evidence = json.loads((output / "report.json").read_text(encoding="utf-8"))
        if (evidence.get("passed") is not True or evidence.get("build_id") != self.report["release_build_id"]
                or evidence.get("target") != "macos" or evidence.get("backend") != "native"
                or any(evidence.get("coverage", {}).get(key) != "passed"
                       for key in ("package_integrity", "native_runtime_and_saves"))):
            raise Failure("native_evidence_invalid", "Native report did not pass every required check for this exported build")
        require_same(package_guard, inventory(package, package=True))
        self.stable("final-status", build, sources)
        self.report["coverage"]["final_freshness"] = "passed"
        self.report.update(passed=True, full_acceptance=True, export=str(package))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--project", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path, help="New directory outside project or under PROJECT/.engine/evidence")
    parser.add_argument("--resume", type=Path, help="Previous report.json; output must still be fresh")
    parser.add_argument("--owned-fixture", action="store_true",
                        help="Explicitly own a disposable fixture cache; clean on success, retain briefly on failure")
    parser.add_argument("--cache-retention-hours", type=float, default=1,
                        help="Owned-fixture failure retention, 0.1..24 hours from the original attempt")
    parser.add_argument("--mode", choices=["full", "iteration"], default="full",
                        help="Iteration checks dev build/tests/UI/parity/saves; full also exports and checks the selected player")
    parser.add_argument("--target", choices=["web", "macos"], default="web")
    parser.add_argument(
        "--engine",
        type=Path,
        default=ROOT / ("target/debug/engine.exe" if os.name == "nt" else "target/debug/engine"),
    )
    parser.add_argument("--node", default="node")
    parser.add_argument("--backend", choices=["both", "webgl", "webgl2", "webgpu", "auto", "native"])
    parser.add_argument("--browser-check", type=Path, help="Trusted ESM file exporting async check({page, backend, output})")
    parser.add_argument("--config", type=Path, help="Authored project config; defaults to PROJECT/verification.json if present")
    parser.add_argument("--timeout", type=int, default=1800, help="Seconds per child command")
    parser.add_argument("--browser-timeout", type=int, default=120, help="Seconds for each browser readiness/check phase")
    args = parser.parse_args()
    args.backend = args.backend or ("native" if args.target == "macos" else "both")
    if ((args.target == "web" and args.backend == "native")
            or (args.target == "macos" and (args.backend != "native" or args.browser_check))):
        parser.error("web requires a browser backend; macOS requires native and does not accept --browser-check")
    args.project, args.output, args.engine = args.project.resolve(), args.output.resolve(), args.engine.resolve()
    config_path = args.config.resolve() if args.config else (args.project / "verification.json").resolve()
    config = {}
    args.config_guard = (config_path, None)
    if args.config or config_path.exists():
        if not config_path.is_file() or not config_path.is_relative_to(args.project) or any(
                part.startswith(".") or part in EXCLUDED for part in config_path.relative_to(args.project).parts):
            parser.error("config must be an authored file inside the project")
        try:
            if config_path.stat().st_size > 128 * 1024:
                raise ValueError("config exceeds 128 KiB")
            config_bytes = config_path.read_bytes()
            config = json.loads(config_bytes)
            args.config_guard = (config_path, hashlib.sha256(config_bytes).hexdigest())
            if not isinstance(config, dict) or set(config) - {"browser_check", "ui"}:
                raise ValueError("config supports only browser_check and ui")
            if "browser_check" in config and not isinstance(config["browser_check"], str):
                raise ValueError("browser_check must be a project-relative .mjs path")
        except (ValueError, OSError) as error:
            parser.error(str(error))
    args.ui_policy = config.get("ui", {})
    if not args.browser_check and config.get("browser_check"):
        args.browser_check = args.project / config["browser_check"]
    if not 0.1 <= args.cache_retention_hours <= 24:
        parser.error("cache-retention-hours must be 0.1..24")
    if args.timeout < 1 or not 1 <= args.browser_timeout <= 3600:
        parser.error("timeout must be positive; browser-timeout must be 1..3600 seconds")
    if args.output.is_relative_to(args.project) and not args.output.is_relative_to(args.project / ".engine/evidence"):
        parser.error("output must be outside the project or under .engine/evidence to avoid staling builds")
    if args.browser_check:
        args.browser_check = args.browser_check.resolve()
        if not args.browser_check.is_file() or not args.browser_check.is_relative_to(args.project) or args.browser_check.suffix != ".mjs":
            parser.error("browser-check must be a project .mjs source file so it participates in source identity")
        if any(p.startswith(".") or p in EXCLUDED for p in args.browser_check.relative_to(args.project).parts):
            parser.error("browser-check must be in authored source, e.g. tools/check-player.mjs")
    try:
        args.output.mkdir(parents=True, exist_ok=False)
    except OSError as error:
        parser.error(f"Cannot create fresh output directory: {error}")
    runner = Runner(args)
    def interrupted(_signum, _frame):
        raise KeyboardInterrupt("Verification cancelled")
    signal.signal(signal.SIGTERM, interrupted)
    try:
        with run_lock(args.project):
            runner.initialize_receipts()
            runner.checkpoint()
            runner.run()
            if runner.report["passed"] and runner.receipts:
                runner.receipts.recheck_tools()
                runner.receipts.release_lease()
    except ResumeError as error:
        evidence = {"code": "resume_rejected", "message": str(error)}
        if error.tool_changes is not None:
            evidence["tool_changes"] = error.tool_changes
        runner.record_failure(evidence)
    except Failure as error:
        runner.record_failure(error.evidence)
    except (OSError, ValueError, KeyError, KeyboardInterrupt) as error:
        runner.record_failure({"code": "workflow_error", "message": str(error)[:2000]})
    finally:
        runner.finish_owned_fixture()
    runner.checkpoint()
    print(json.dumps(runner.summary()))
    return 0 if runner.report["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
