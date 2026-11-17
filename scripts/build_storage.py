"""Offline maintenance of generated artifacts in one explicitly owned project.

Never infer ownership from directory names or scan other projects for deletion.
Callers must stop their children before cleanup. Build/project locks and an open
file check additionally reject observable concurrent use. No online GC claim.
"""
import contextlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import time

BUILD_ID = re.compile(r"^[0-9a-f]{64}$")


def require_build_space(path, minimum_gib=12):
    """Reserve headroom before starting a disposable native/Wasm compilation."""
    path = Path(path).absolute()
    while not path.exists() and path != path.parent:
        path = path.parent
    free = shutil.disk_usage(path).free
    if free < minimum_gib * 1024 ** 3:
        raise RuntimeError(f'Only {free / 1024 ** 3:.1f} GiB free; a disposable proof requires '
                           f'{minimum_gib} GiB. Clean completed build artifacts first.')
    # A free-disk threshold alone lets completed evidence grow indefinitely.
    # Only check here: deletion remains an explicit offline maintenance action.
    from evidence_storage import require_evidence_budget
    require_evidence_budget()


def allocated_bytes(path):
    """Count hard-linked files once. APFS shared extents may reduce actual reclaim."""
    seen = set()
    total = 0
    for folder, _, files in os.walk(path, followlinks=False):
        for name in files:
            info = (Path(folder) / name).lstat()
            key = (info.st_dev, info.st_ino)
            if key not in seen:
                seen.add(key)
                total += getattr(info, 'st_blocks', 0) * 512 or info.st_size
    return total


def ordinary_directory(path):
    if path.is_symlink() or not path.is_dir() or path.is_mount():
        raise ValueError(f'Expected an ordinary directory: {path}')


def read_json(path):
    if path.is_symlink() or not path.is_file() or path.stat().st_size > 4 * 1024 * 1024:
        raise ValueError(f'Invalid or oversized maintenance metadata: {path}')
    return json.loads(path.read_text())


def selected_ids(value):
    if isinstance(value, dict):
        return set().union(*(selected_ids(v) for v in value.values())) if value else set()
    if isinstance(value, list):
        return set().union(*(selected_ids(v) for v in value)) if value else set()
    if isinstance(value, str):
        # Status can contain a last-good build ID or an artifact path on failure.
        return {part for part in value.replace('\\', '/').split('/') if BUILD_ID.fullmatch(part)}
    return set()


def plan_cleanup(project, *, clear_cache=True, keep_builds=2, legacy_desktop_fixture=False):
    if keep_builds < 1:
        raise ValueError('Retain at least one publication per profile')
    project = Path(project).absolute()
    ordinary_directory(project)
    project = project.resolve()
    manifest = project / 'engine.toml'
    legacy = legacy_desktop_fixture and not manifest.exists() and not manifest.is_symlink()
    if legacy:
        # Explicitly owned bundled-scene proofs have no compiled project manifest.
        # Their sole build output is the desktop shell cache. Never generalize this
        # exception to game targets or publication histories.
        ordinary_directory(project / 'scenes')
        scene = project / 'scenes/main.scene.json'
        if not scene.is_file() or scene.is_symlink():
            raise ValueError('Expected the owned desktop fixture scene')
        for relative in ('.engine/target', '.engine/builds'):
            if (project / relative).exists() or (project / relative).is_symlink():
                raise ValueError('Legacy desktop cleanup cannot include game build artifacts')
    elif not manifest.is_file() or manifest.is_symlink():
        raise ValueError(f'Expected an engine project: {project}')
    engine = project / '.engine'
    report = {'project': str(project), 'apply': False, 'remove': [], 'retained_builds': [],
              'warnings': [], 'estimated_reclaim_bytes': 0}
    if not engine.exists() and not engine.is_symlink():
        return report
    ordinary_directory(engine)
    candidates = []
    lease = engine / 'verification-cache-lease.json'
    if clear_cache and (lease.exists() or lease.is_symlink()):
        retained = read_json(lease)
        if (retained.get('version') != 1 or retained.get('project') != str(project)
                or not isinstance(retained.get('created'), (int, float))
                or not isinstance(retained.get('expires_at'), (int, float))
                or retained['created'] > time.time() + 60
                or not 0 < retained['expires_at'] - retained['created'] <= 24 * 3600):
            raise ValueError('Invalid verification cache lease')
        if time.time() < retained['expires_at']:
            clear_cache = False
            report['warnings'].append('Verification cache retained until ' + str(retained['expires_at']))
    if clear_cache:
        for relative in (('desktop-target',) if legacy else ('target', 'desktop-target')):
            path = engine / relative
            if path.exists() or path.is_symlink():
                ordinary_directory(path)
                candidates.append(path)
    builds = engine / 'builds'
    protected = set()
    for status in engine.glob('build-status*.json'):
        protected.update(selected_ids(read_json(status)))
    # Debug sessions and change/evaluation records can pin historical artifacts.
    # Until they have a shared GC root API, preserve the entire publication set.
    pins = any((engine / name).exists() or (engine / name).is_symlink()
               for name in ('debug', 'changes'))
    if pins:
        report['warnings'].append('Historical debug/change pins: all publications retained')
    if builds.exists() or builds.is_symlink():
        ordinary_directory(builds)
        rows = []
        for path in sorted(builds.iterdir()):
            ordinary_directory(path)
            if not BUILD_ID.fullmatch(path.name):
                report['warnings'].append(f'Unrecognized publication retained: {path.name}')
                continue
            metadata = read_json(path / 'provenance.json')
            if metadata.get('build_id') != path.name or metadata.get('profile') not in ('dev', 'release'):
                raise ValueError(f'Publication identity/profile mismatch: {path}')
            rows.append((path, metadata['profile']))
        for profile in ('dev', 'release'):
            latest = sorted((p for p, kind in rows if kind == profile),
                            key=lambda p: (p.stat().st_mtime_ns, p.name), reverse=True)
            protected.update(p.name for p in latest[:keep_builds])
        for path, _ in rows:
            if pins or path.name in protected:
                report['retained_builds'].append(path.name)
            else:
                candidates.append(path)
    for path in candidates:
        # rmtree unlinks symlinks without following them, but crosses real mounts.
        for folder, dirs, _ in os.walk(path, followlinks=False):
            if any((Path(folder) / name).is_mount() for name in dirs):
                raise ValueError(f'Nested mount in generated artifacts: {path}')
        size = allocated_bytes(path)
        report['remove'].append({'path': str(path.relative_to(project)), 'allocated_bytes': size})
        report['estimated_reclaim_bytes'] += size
    return report


def require_idle(project):
    executable = shutil.which('lsof')
    if executable is None:
        raise RuntimeError('Cleanup requires lsof to check for live users; dry-run remains available')
    result = subprocess.run([executable, '-nP', '-Fpn'], capture_output=True, text=True, timeout=30)
    if result.returncode not in (0, 1) or not result.stdout.strip():
        raise RuntimeError('Cannot establish open-file inventory; no cleanup performed')
    pid = None
    busy = set()
    project = str(project)
    for line in result.stdout.splitlines():
        if line.startswith('p') and line[1:].isdigit():
            pid = int(line[1:])
        elif line.startswith('n') and pid != os.getpid():
            name = line[1:]
            if name == project or name.startswith(project + '/.engine/'):
                busy.add(pid)
    if busy:
        raise RuntimeError(f'Project artifacts are in use by processes {sorted(busy)}; stop them first')


@contextlib.contextmanager
def project_locks(project):
    if os.name != 'posix':
        raise RuntimeError('Applying offline cleanup currently requires POSIX flock; dry-run is portable')
    import fcntl
    with contextlib.ExitStack() as stack:
        for name in ('verification.lock', 'build.lock', 'desktop-build.lock', 'project.lock'):
            path = project / '.engine' / name
            if path.is_symlink():
                raise ValueError(f'Lock must not be a symlink: {path}')
            fd = os.open(path, os.O_RDWR | os.O_CREAT | getattr(os, 'O_NOFOLLOW', 0), 0o600)
            stream = stack.enter_context(os.fdopen(fd, 'r+'))
            try:
                fcntl.flock(stream, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError as error:
                raise RuntimeError(f'Project busy: {name}') from error
        yield


def cleanup_project(project, *, apply=False, clear_cache=True, keep_builds=2, legacy_desktop_fixture=False):
    report = plan_cleanup(project, clear_cache=clear_cache, keep_builds=keep_builds,
                              legacy_desktop_fixture=legacy_desktop_fixture)
    if not apply or not report['remove']:
        return report
    project = Path(report['project'])
    with project_locks(project):
        require_idle(project)
        # Recompute after acquiring locks; never execute an old dry-run plan.
        report = plan_cleanup(project, clear_cache=clear_cache, keep_builds=keep_builds,
                              legacy_desktop_fixture=legacy_desktop_fixture)
        report['apply'] = True
        report['removed'] = []
        for row in report['remove']:
            path = project / row['path']
            ordinary_directory(path)
            shutil.rmtree(path)
            report['removed'].append(row['path'])
    return report


def finish_proof(project, *, keep_cache=False, legacy_desktop_fixture=False):
    """Use after proof children have exited, on success or failure; preserve evidence."""
    if not (Path(project) / 'engine.toml').is_file() and not (legacy_desktop_fixture and Path(project).is_dir()):
        return {'skipped': 'Project was not created'}
    if keep_cache:
        return {'skipped': 'Explicit --keep-build-cache; sources, cache and publications retained'}
    try:
        return cleanup_project(project, apply=True, legacy_desktop_fixture=legacy_desktop_fixture)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        # Preserve the original proof result, but make incomplete cleanup visible.
        return {'cleanup_failed': str(error), 'retained': True}
