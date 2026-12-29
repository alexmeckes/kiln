#!/usr/bin/env python3
"""Run one fresh configured Codex agent against a prespecified game brief.

Opt-in developer evaluation: requires a locally installed/authenticated `codex`.
No model or credential overrides. Writes transcripts and measurements locally.
Functional scoring runs separately after the submission is frozen.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import signal
import subprocess
import time

SDK = Path(__file__).resolve().parents[2]

# Evidence scans never build or inspect generated binaries. Keep source, authored
# content and lockfiles, but exclude caches, generated packages and trial output.
EXCLUDED_DIRECTORIES = {
    ".git", ".engine", ".engine-cache", ".tools", ".venv", "venv", "target", "node_modules",
    "exports", "dist", "pkg", "test-results", "previews", "__pycache__",
    ".pytest_cache", ".mypy_cache", ".ruff_cache",
}


def source_manifest(root, excluded_roots=()):
    """Hash source bytes by relative path, without following external symlinks."""
    root = root.resolve()
    excluded = {path.resolve() for path in excluded_roots}
    files = {}
    for directory, names, filenames in os.walk(root, followlinks=False):
        directory = Path(directory)
        kept = []
        for name in sorted(names):
            path = directory / name
            if name in EXCLUDED_DIRECTORIES or path.resolve() in excluded:
                continue
            if path.is_symlink():
                files[path.relative_to(root).as_posix()] = {
                    "kind": "symlink", "target": os.readlink(path),
                }
            else:
                kept.append(name)
        names[:] = kept
        for name in sorted(filenames):
            path = directory / name
            if name == ".DS_Store" or path.suffix == ".pyc" or path.resolve() in excluded:
                continue
            key = path.relative_to(root).as_posix()
            if path.is_symlink():
                files[key] = {"kind": "symlink", "target": os.readlink(path)}
            else:
                digest = hashlib.sha256()
                size = 0
                with path.open("rb") as source:
                    for chunk in iter(lambda: source.read(128 * 1024), b""):
                        digest.update(chunk)
                        size += len(chunk)
                files[key] = {"kind": "file", "bytes": size, "sha256": digest.hexdigest()}
    encoded = json.dumps(files, sort_keys=True, separators=(",", ":")).encode()
    return {"sha256": hashlib.sha256(encoded).hexdigest(), "file_count": len(files), "files": files}


def capture_identity(project, output, label, *, game_only=False):
    """Retain exact manifests separately from the compact run summary."""
    revision = subprocess.run(
        ["git", "-C", str(SDK), "rev-parse", "HEAD"],
        text=True, capture_output=True, check=False,
    )
    identity = {
        "format": "engine-agent-source-identity-v1",
        "scope": "Source/content tree identity, not the engine build fingerprint; generated outputs and caches excluded. Symlinks identify their target string, not external contents.",
        "excluded_directory_names": sorted(EXCLUDED_DIRECTORIES),
        "project": source_manifest(project, [output]),
        # Detached tasks include the CLI, reference pages and starter in the
        # project manifest. The harness checkout is not an input to the agent.
        "sdk": None if game_only else source_manifest(SDK, [project, output]),
        "sdk_git_revision": revision.stdout.strip() if not game_only and revision.returncode == 0 else None,
    }
    encoded = (json.dumps(identity, indent=2, sort_keys=True) + "\n").encode()
    name = f"{label}-identity.json"
    (output / name).write_bytes(encoded)
    return {
        "manifest": name,
        "manifest_sha256": hashlib.sha256(encoded).hexdigest(),
        "project_source_sha256": identity["project"]["sha256"],
        "sdk_source_sha256": None if game_only else identity["sdk"]["sha256"],
        "sdk_git_revision": identity["sdk_git_revision"],
    }


def prompt(project):
    return f"""You are a fresh participant in an engine authoring pilot. Implement the game below completely in {project}.
You have no engine implementation context. The project is already scaffolded; inspect it normally. The SDK at {SDK} is read-only during this task. Do not edit SDK source. Do not inspect scripts/dev/evaluate-agent-game.mjs or evaluation transcripts/results. The coordinator will assess your finished submission independently. You have a 20-minute wall budget; do not ask for hints, stop to ask permission or start other agents. Keep all game-specific source changes inside your project. Do not commit or push.

Use {SDK}/target/debug/engine for project/build/authoring commands. Use `build --project {project} --profile dev` for coherent native/Wasm compilation. Build artifacts are isolated under your project's .engine directory. Discover schemas and inspect the scene through the selected application. SDK documentation: {SDK}/AGENTS.md, {SDK}/ARCHITECTURE.md, {SDK}/docs/guides/agent-quickstart.md. For persistent scene edits use guarded public Project operations with the observed document revision and validation catalog; preserve retry request IDs and payloads. Do not overwrite scene JSON directly. Source code and new scenario JSON may be written normally. Do not edit generated runtime artifacts.

BRIEF — Relay Collector
Build a small playable browser game from the starter. Move the player in the XZ plane using logical move_x and move_z actions, each in [-1,1], at 3 meters/second. Normalize diagonal movement. Place three visible collectible beacons at (2,0), (2,-2), and (-2,-2). Collect once within 0.45 meters. A registered collector.state@1 resource exposes integer score and boolean won; winning requires all three. Bind a visible HUD to score. restart on a new press resets the player to the origin, all beacons and score. Holding restart must not reset every tick. Register meaningful schemas, validators, actions and ordered systems. Make keyboard controls and an authored follow camera usable in the browser. Produce at least one passing public scenario and a coherent native/Wasm build. Keep game rules out of engine crates.
The player has stable UUID 40000000-0000-4000-8000-000000000001. Its transform uses X and Z for movement. Additional fields/components and visual styling are yours to choose.

Finish with a short account of what works, verification you actually ran and remaining limitations. Do not claim browser play without a real browser check. If any required behavior remains unfinished, report that directly.
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("project", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--seconds", type=int, default=1200)
    parser.add_argument("--brief", type=Path, help="Use a prespecified UTF-8 brief verbatim instead of Relay Collector")
    parser.add_argument("--game-only", action="store_true",
                        help="For a detached game brief, disable integrations, memory, search and delegation")
    args = parser.parse_args()
    if args.game_only and not args.brief:
        parser.error("--game-only requires --brief")
    project, output = args.project.resolve(), args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    brief = args.brief.read_text() if args.brief else prompt(project)
    (output / "brief.txt").write_text(brief)
    initial_identity = capture_identity(project, output, "initial", game_only=args.game_only)
    start = time.monotonic()
    timed_out = False
    options = []
    if args.game_only:
        options = [
            "--skip-git-repo-check", "--ignore-user-config", "-c", 'web_search="disabled"',
            "--disable", "apps", "--disable", "plugins", "--disable", "memories",
            "--disable", "multi_agent", "--enable", "skip_host_skill_discovery",
        ]
    with (output / "transcript.jsonl").open("w") as transcript, (output / "stderr.log").open("w") as stderr:
        child = subprocess.Popen([
            "codex", "exec", "--ephemeral", "--json", "--sandbox", "workspace-write", *options,
            "-c", 'approval_policy="never"', "--cd", str(project),
            "--output-last-message", str(output / "final.txt"), "-",
        ], stdin=subprocess.PIPE, stdout=transcript, stderr=stderr, text=True,
            cwd=project if args.game_only else None, start_new_session=True)
        try:
            child.communicate(brief, timeout=args.seconds)
        except subprocess.TimeoutExpired:
            timed_out = True
            os.killpg(child.pid, signal.SIGTERM)
            try:
                child.wait(timeout=10)
            except subprocess.TimeoutExpired:
                os.killpg(child.pid, signal.SIGKILL)
                child.wait()
    elapsed_seconds = round(time.monotonic() - start, 3)
    final_identity = capture_identity(project, output, "final", game_only=args.game_only)
    events = []
    for line in (output / "transcript.jsonl").read_text().splitlines():
        try:
            events.append(json.loads(line))
        except json.JSONDecodeError:
            pass
    usage = [event["usage"] for event in events if isinstance(event.get("usage"), dict)]
    completed = [event.get("item", {}) for event in events if event.get("type") == "item.completed"]
    commands = [item for item in completed if item.get("type") == "command_execution"]
    metadata = {
        "project": str(project),
        "elapsed_seconds": elapsed_seconds,
        "exit_code": child.returncode,
        "timed_out": timed_out,
        "brief_sha256": hashlib.sha256(brief.encode()).hexdigest(),
        "transcript_sha256": hashlib.sha256(
            (output / "transcript.jsonl").read_bytes()
        ).hexdigest(),
        "usage": usage,
        "command_count": len(commands),
        "failed_commands": sum(item.get("exit_code", 0) != 0 for item in commands),
        "model": "configured default; see runtime transcript if exposed",
        "no_followup_hints": True,
        "initial_identity": initial_identity,
        "final_identity": final_identity,
        "sandbox": "workspace-write",
        "game_only": args.game_only,
        "functional_success": "not_scored",
    }
    (output / "run.json").write_text(json.dumps(metadata, indent=2) + "\n")
    print(json.dumps(metadata, indent=2))


if __name__ == "__main__":
    main()
