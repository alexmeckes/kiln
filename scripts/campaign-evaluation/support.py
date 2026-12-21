"""Coordinator primitives. These helpers do not build, launch participants or grade games."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import time

SDK = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("agent_runner", SDK / "scripts/dev/run-agent-evaluation.py")
runner = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(runner)


def digest(path):
    result = hashlib.sha256()
    with Path(path).open("rb") as source:
        for chunk in iter(lambda: source.read(128 * 1024), b""):
            result.update(chunk)
    return result.hexdigest()


def pin(path):
    path = Path(path).resolve(strict=True)
    return {"path": str(path), "sha256": digest(path)}


def read(path):
    return json.loads(Path(path).read_text())


def write_new(path, value):
    """Never overwrite measured evidence, requests or an earlier decision."""
    with Path(path).open("x") as output:
        output.write(json.dumps(value, indent=2, sort_keys=True, allow_nan=False) + "\n")


def inventory(root):
    root = Path(root)
    if not root.exists():
        return None
    if root.is_file():
        return {"bytes": root.stat().st_size, "sha256": digest(root)}
    result = {}
    for directory, names, files in os.walk(root, followlinks=False):
        for name in sorted(names + files):
            path = Path(directory) / name
            key = path.relative_to(root).as_posix()
            if path.is_symlink():
                result[key] = {"symlink": os.readlink(path)}
            elif path.is_file():
                result[key] = {"bytes": path.stat().st_size, "sha256": digest(path)}
    return result


def copy_source(source, destination):
    """Create a fresh coordinator fixture; never copy builds, journals or symlinks."""
    source, destination = Path(source).resolve(strict=True), Path(destination).resolve()
    destination.mkdir(parents=True, exist_ok=False)
    for key, entry in runner.source_manifest(source)["files"].items():
        if entry["kind"] != "file":
            raise ValueError(f"Fixture source contains a symlink: {key}")
        target = destination / key
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source / key, target)
    return runner.source_manifest(destination)


def protected(project, exported=None):
    """Source plus journals/publications, excluding only rebuildable target caches."""
    project = Path(project).resolve()
    engine = project / ".engine"
    return {
        "sdk_source": runner.source_manifest(SDK),
        "project_source": runner.source_manifest(project),
        "engine": {
            path.name: inventory(path)
            for path in sorted(engine.iterdir())
            if path.name != "target"
        } if engine.exists() else {},
        "nested_scene_journals": nested_journals(project),
        "export": inventory(Path(exported).resolve()) if exported else None,
    }


def nested_journals(project):
    """Prune caches before traversal, rather than visiting every compiler file."""
    result = {}
    for directory, names, _files in os.walk(project, followlinks=False):
        names[:] = sorted(name for name in names if name not in {"target", "builds", ".git", "exports"})
        if ".engine" in names:
            path = Path(directory) / ".engine"
            if path != project / ".engine":
                result[str(path.relative_to(project))] = inventory(path)
            names.remove(".engine")
    return result


def readonly_authoring_admission(project, scene_paths):
    """Reject recoverable decisions before any ordinary Project reader can run."""
    project = Path(project).resolve(strict=True)
    journals = [project / ".engine"]
    journals.extend(project / name for name in nested_journals(project))
    for journal in journals:
        if journal.is_symlink():
            raise ValueError(f"Redirected journal: {journal}")
        for directory, names, files in os.walk(journal, followlinks=False):
            names[:] = [name for name in names if name not in {"target", "builds"}]
            if any((Path(directory) / name).is_symlink() for name in names + files):
                raise ValueError(f"Redirected journal child: {directory}")
            if "pending.json" in files:
                raise ValueError(f"Pending authored decision requires participant recovery: {Path(directory) / 'pending.json'}")
    if not (project / ".engine/project.lock").is_file():
        raise ValueError("Missing project observation lock metadata; scorer will not create it")
    discovered = {
        name for name in runner.source_manifest(project)["files"]
        if name.endswith(".scene.json") or Path(name).name == "scene.json"
    }
    for name in sorted(discovered | set(scene_paths)):
        authored = project / name
        scene = authored.resolve(strict=True)
        if scene != authored or not scene.is_relative_to(project):
            raise ValueError(f"Redirected authored scene: {name}")
        identity = hashlib.sha256(str(scene).encode()).hexdigest()
        history = scene.parent / ".engine/scenes" / identity
        if not (history / "lock").is_file() or not all((history / name).is_dir() for name in ("requests", "transactions")):
            raise ValueError(f"Missing scene observation metadata: {name}; scorer will not create it")


def require_selected_development(project):
    """Inspect publication metadata without selecting, building or opening scenes."""
    project = Path(project)
    selected = read(project / ".engine/build-status.json")
    development = read(project / ".engine/build-status-dev.json")
    for publication in (selected, development):
        if publication.get("profile") != "dev" or publication.get("status") != "ready" or publication.get("stale") is not False:
            raise ValueError("Submission must leave a current development publication selected")
    for field in ("build_id", "source_hash", "native", "web"):
        if not selected.get(field) or selected[field] != development.get(field):
            raise ValueError(f"Selected publication differs from retained development {field}")
    return {key: selected[key] for key in ("profile", "build_id", "source_hash")}


def verify_submission_freeze(path, project, exported):
    value = read(path)
    if value.get("format") != "agent-campaign-submission-freeze-v1":
        raise ValueError("Missing post-task submission freeze")
    if value["project"] != str(Path(project).resolve()) or value["export"] != str(Path(exported).resolve()):
        raise ValueError("Submission freeze names different paths")
    if value["protected"] != protected(project, exported):
        raise ValueError("Submission differs from its retained post-task freeze")
    return pin(path)


def process_snapshot():
    """PID/start-time ownership tokens; do not retain unrelated process commands."""
    result = subprocess.run(
        ["ps", "-axo", "pid=,ppid=,pgid=,stat=,lstart="], capture_output=True,
        text=True, timeout=2, check=True,
    )
    processes = {}
    for line in result.stdout.splitlines():
        fields = line.split()
        if len(fields) == 9:
            processes[int(fields[0])] = {
                "parent": int(fields[1]), "group": int(fields[2]),
                "state": fields[3], "started": " ".join(fields[4:]),
            }
    return processes


def observe_descendants(child, owned):
    current = process_snapshot()
    roots = {child.pid}
    roots.update(pid for pid, started in owned.items() if current.get(pid, {}).get("started") == started)
    while True:
        found = roots | {pid for pid, record in current.items() if record["parent"] in roots}
        if found == roots:
            break
        roots = found
    owned.update({pid: current[pid]["started"] for pid in roots if pid in current})


def terminate_group(child, owned=None, grace_seconds=3):
    """Own the whole process group even after its direct leader has exited."""
    errors = []
    def alive():
        try:
            current = process_snapshot()
            return any(record["group"] == child.pid for record in current.values())
        except (OSError, subprocess.SubprocessError) as error:
            errors.append(str(error))
            return child.poll() is None

    def signal_owned(number):
        if alive():
            try:
                os.killpg(child.pid, number)
            except OSError as error:
                if not isinstance(error, ProcessLookupError):
                    errors.append(f"signal owned process group: {error}")
        if owned:
            try:
                current = process_snapshot()
            except (OSError, subprocess.SubprocessError) as error:
                errors.append(str(error))
                return
            for pid, started in owned.items():
                if current.get(pid, {}).get("started") == started:
                    try:
                        os.kill(pid, number)
                    except OSError as error:
                        if not isinstance(error, ProcessLookupError):
                            errors.append(f"signal owned PID {pid}: {error}")

    if alive() or owned:
        signal_owned(signal.SIGTERM)
        deadline = time.monotonic() + grace_seconds
        while alive() and time.monotonic() < deadline:
            child.poll()
            time.sleep(0.02)
        signal_owned(signal.SIGKILL)
    try:
        child.wait(timeout=3)
    except subprocess.TimeoutExpired:
        errors.append("Direct child did not exit within three seconds after cleanup signals")
    return errors


def cleanup_observation(child, owned):
    """Report live survivors separately from dead processes awaiting OS reaping."""
    deadline = time.monotonic() + 2
    while True:
        try:
            current = process_snapshot()
        except (OSError, subprocess.SubprocessError) as error:
            return {"verified": False, "error": str(error), "surviving_observed": None, "unreaped_observed": None}
        matching = {
            pid: record for pid, record in current.items()
            if (record["group"] == child.pid or owned.get(pid) == record["started"])
        }
        survivors = {pid: record for pid, record in matching.items() if not record["state"].startswith("Z")}
        zombies = {pid: record for pid, record in matching.items() if record["state"].startswith("Z")}
        if not survivors or time.monotonic() >= deadline:
            return {"verified": True, "surviving_observed": survivors, "unreaped_observed": zombies}
        time.sleep(0.02)


def run_owned(command, cwd, output, seconds, stdin_path=None):
    """Bound an evaluator process, preserve streams, and reap on every terminal path."""
    output = Path(output)
    output.mkdir(parents=True, exist_ok=False)
    record = {
        "argv": list(map(str, command)), "cwd": str(cwd), "deadline_seconds": seconds,
        "started_unix": time.time(), "timed_out": False, "interrupted": False,
    }
    started = time.monotonic()
    child = None
    owned = {}
    previous_term = signal.getsignal(signal.SIGTERM)

    def interrupted(_number, _frame):
        raise KeyboardInterrupt("Coordinator SIGTERM")

    signal.signal(signal.SIGTERM, interrupted)
    try:
        with (output / "stdout.log").open("xb") as stdout, (output / "stderr.log").open("xb") as stderr:
            source = Path(stdin_path).open("rb") if stdin_path else None
            try:
                child = subprocess.Popen(
                    command, cwd=cwd, stdout=stdout, stderr=stderr,
                    stdin=source if source else subprocess.DEVNULL, start_new_session=True,
                )
            finally:
                if source:
                    source.close()
            record["owned_pid"] = child.pid
            try:
                deadline = time.monotonic() + seconds
                while child.poll() is None:
                    try:
                        observe_descendants(child, owned)
                    except (OSError, subprocess.SubprocessError) as error:
                        record["process_observation_error"] = str(error)
                    remaining = deadline - time.monotonic()
                    if remaining <= 0:
                        record["timed_out"] = True
                        break
                    try:
                        child.wait(timeout=min(0.5, remaining))
                    except subprocess.TimeoutExpired:
                        pass
            except KeyboardInterrupt:
                record["interrupted"] = True
    except OSError as error:
        record["launch_error"] = str(error)
    finally:
        previous_interrupt = signal.signal(signal.SIGINT, signal.SIG_IGN)
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        if child is not None:
            # A signal may interrupt the periodic observation itself. Discover
            # still-attached children once more before terminating their leader.
            try:
                observe_descendants(child, owned)
            except (OSError, subprocess.SubprocessError) as error:
                record["final_process_observation_error"] = str(error)
            record["cleanup_errors"] = terminate_group(child, owned)
            record["cleanup_observation"] = cleanup_observation(child, owned)
            record["cleanup_passed"] = (
                not record["cleanup_errors"] and record["cleanup_observation"]["verified"]
                and not record["cleanup_observation"]["surviving_observed"]
            )
        else:
            record["cleanup_passed"] = True
            record["cleanup_observation"] = {"verified": True, "surviving_observed": {}, "unreaped_observed": {}}
        record["observed_owned_processes"] = owned
        record["cleanup_scope"] = "Owned process group and observed descendants, including separate sessions; PID/start tokens prevent signaling reused PIDs. Unobserved escaped descendants are not certified absent."
        record["exit_code"] = child.returncode if child else None
        record["elapsed_monotonic_seconds"] = time.monotonic() - started
        record["finished_unix"] = time.time()
        record["wall_minus_monotonic_seconds"] = (
            record["finished_unix"] - record["started_unix"] - record["elapsed_monotonic_seconds"]
        )
        write_new(output / "process.json", record)
        signal.signal(signal.SIGINT, previous_interrupt)
        signal.signal(signal.SIGTERM, previous_term)
    return record
