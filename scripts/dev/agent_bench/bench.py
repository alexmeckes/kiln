#!/usr/bin/env python3
"""Freeze a development study, run isolated Codex attempts, then grade frozen sources offline."""
import argparse
import concurrent.futures
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

from challenges import BASELINE, BRIEFS, HERE, ROOT, brief, prepare

RUNNER = HERE.parent / "run-agent-evaluation.py"


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def manifest(root):
    return {p.relative_to(root).as_posix(): digest(p) for p in sorted(root.rglob("*"))
            if p.is_file() and ".engine" not in p.parts[len(root.parts):]}


def save(path, data):
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n")


def instruments():
    return {p.name: digest(p) for p in [RUNNER, HERE / "bench.py", HERE / "challenges.py",
                                       HERE / "observe.py", HERE / "grade.py", HERE / "design.py",
                                       HERE / "report.py", HERE / "parity.mjs", HERE.parent / "scenario-inputs.mjs"]}


def freeze(args):
    out = args.output
    out.mkdir(parents=True, exist_ok=False)
    kit = out / "inputs"
    (kit / "reference").mkdir(parents=True)
    for name in ("scripting", "controller-input", "ui"):
        shutil.copy(ROOT / f"docs/reference/{name}.md", kit / "reference")
    for task in args.tasks:
        prepare(task, args.kiln, kit / task)
        (kit / f"{task}.txt").write_text(brief(task, args.seconds))
    plan = {
        "version": 1, "revision": args.revision, "kiln_sha256": digest(args.kiln),
        "instruments": instruments(), "inputs": manifest(kit),
        "seconds": args.seconds, "tasks": args.tasks, "repeats": args.repeats,
        "codex": subprocess.check_output(["codex", "--version"], text=True).strip(),
        "primary": "All checks pass within the budget. Every scheduled attempt counts.",
        "secondary": "Median elapsed, CLI calls, reply bytes, errors and tokens per task.",
        "scope": "Development only. Native scripted games. Visual quality and fun are unrated.",
    }
    save(out / "plan.json", plan)
    print("Frozen plan", digest(out / "plan.json"))


def snapshot(project, dest):
    """Keep only regular source files. Never copy execution artifacts into a scored project."""
    dest.mkdir()
    unexpected = []
    for folder in ("scenes", "tests", ""):
        root = project / folder
        if root.is_symlink() or not root.is_dir():
            unexpected.append(folder)
            continue
        for src in root.iterdir():
            if src.name in (".engine", ".DS_Store", "__pycache__"):
                continue
            if not folder and src.name in (".kit", "reference", "kiln", "scenes", "tests"):
                continue
            allowed = src.name in ("README.md", "engine.toml") if not folder else src.suffix == ".json"
            if not allowed or src.is_symlink() or not src.is_file() or src.stat().st_size > 2_000_000:
                unexpected.append(src.relative_to(project).as_posix())
                continue
            (dest / folder).mkdir(exist_ok=True)
            shutil.copyfile(src, dest / folder / src.name)
    return sorted(unexpected)


def attempt(out, kiln, plan, task, index):
    job = out / f"{task}-{index}"
    job.mkdir()
    kit = out / "inputs"
    print(job.name, "starting", flush=True)
    with tempfile.TemporaryDirectory(prefix="kiln-game-") as tmp:
        project = Path(tmp).resolve()
        shutil.copytree(kit / task, project, dirs_exist_ok=True)
        shutil.copytree(kit / "reference", project / "reference")
        (project / ".kit").mkdir()
        shutil.copy(kiln, project / ".kit/kiln")
        shutil.copy(HERE / "observe.py", project / "kiln")
        (project / "kiln").chmod(0o755)
        started = time.time()
        run = subprocess.run([sys.executable, RUNNER, project, "--game-only", "--brief",
                              kit / f"{task}.txt", "--seconds", str(plan["seconds"]),
                              "--output", job / "agent"], stdout=subprocess.DEVNULL)
        extra = snapshot(project, job / "submission")
        calls = project / ".kit/calls.jsonl"
        if calls.is_file() and not calls.is_symlink() and not calls.parent.is_symlink():
            shutil.copyfile(calls, job / "calls.jsonl")
        intact = all(p.is_file() and not p.is_symlink() and digest(p) == expected for p, expected in (
            (project / "kiln", plan["instruments"]["observe.py"]),
            (project / ".kit/kiln", plan["kiln_sha256"]),
        )) and manifest(project / "reference") == manifest(kit / "reference")
        save(job / "submission.json", {
            "task": task, "index": index, "started": started, "runner_exit": run.returncode,
            "tools_intact": intact, "extra_files": extra, "files": manifest(job / "submission"),
            "plan_sha256": digest(out / "plan.json"),
        })
    print(job.name, "frozen", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phase", choices=["freeze", "run", "grade"])
    parser.add_argument("output", type=lambda p: Path(p).resolve())
    parser.add_argument("--kiln", type=lambda p: Path(p).resolve(), required=True)
    parser.add_argument("--revision", help="Kiln source revision for freeze")
    parser.add_argument("--tasks", nargs="+", choices=list(BRIEFS), default=list(BASELINE))
    parser.add_argument("--seconds", type=int, default=1200)
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--jobs", type=int, default=1, choices=(1, 2, 3))
    parser.add_argument("--only", nargs="+", help="Scheduled task-index IDs to run or grade")
    args = parser.parse_args()
    out = args.output
    if args.phase == "freeze":
        if not args.revision or min(args.seconds, args.repeats) < 1 or len(set(args.tasks)) != len(args.tasks):
            parser.error("freeze needs --revision, positive limits and unique tasks")
        return freeze(args)
    plan = json.loads((out / "plan.json").read_text())
    if digest(args.kiln) != plan["kiln_sha256"] or manifest(out / "inputs") != plan["inputs"]:
        parser.error("Binary or inputs changed. Use the frozen versions.")
    if instruments() != plan["instruments"]:
        parser.error("Evaluator changed. Check out the frozen instruments.")
    schedule = {f"{t}-{i}": (t, i) for i in range(1, plan["repeats"] + 1) for t in plan["tasks"]}
    if args.only and (set(args.only) - schedule.keys() or len(set(args.only)) != len(args.only)):
        parser.error("Unknown or duplicate trial ID")
    if args.phase == "run":
        if subprocess.check_output(["codex", "--version"], text=True).strip() != plan["codex"]:
            parser.error("Codex version changed")
        with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
            batch = [pool.submit(attempt, out, args.kiln, plan, *schedule[key])
                     for key in args.only or schedule if not (out / key).exists()]
            for future in batch:
                future.result()
        return
    from grade import score
    results = {}
    for key in args.only or schedule:
        task, index = schedule[key]
        job = out / key
        if not (job / "submission.json").exists():
            results[key] = {"passed": False, "error": "missing submission"}
            print(key, "missing")
            continue
        details = json.loads((job / "submission.json").read_text())
        if (details["files"] != manifest(job / "submission") or details["task"] != task or
                details["index"] != index or details["plan_sha256"] != digest(out / "plan.json")):
            parser.error(f"{key} submission or plan changed")
        result = score(args.kiln, out / "inputs" / task, job, details)
        save(job / "grade.json", result)
        results[key] = result
        print(key, "pass" if result["passed"] else result["failures"], flush=True)
    if not args.only:
        save(out / "results.json", results)
    return int(not all(r["passed"] for r in results.values()))


if __name__ == "__main__":
    sys.exit(main())
