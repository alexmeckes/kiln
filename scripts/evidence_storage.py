"""Offline retirement of old compiled payloads in repository test evidence.

Reports, fixture sources, saves and media stay at their original paths. Retired
packages are deliberately no longer runnable; a durable receipt records hashes.
This is not online garbage collection: stop proof writers before applying.
"""
import contextlib
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import stat
import subprocess
import tempfile
import time

from build_storage import ordinary_directory

EVIDENCE_ROOT = Path(__file__).resolve().parents[1] / 'test-results'
BUDGET_GIB = 8
MINIMUM_AGE_DAYS = 7
RECEIPT = '.retired-artifacts.json'
PROTECTED_PARTS = {'assets', 'src', 'scenes', 'prefabs', 'saves', 'save', 'slots', '.git'}
NATIVE_MAGIC = {b'\x7fELF', b'\xcf\xfa\xed\xfe', b'\xce\xfa\xed\xfe',
                b'\xfe\xed\xfa\xcf', b'\xfe\xed\xfa\xce'}


def walk(path):
    def failed(error):
        raise error
    return os.walk(path, followlinks=False, onerror=failed)


def budget(root=None, limit_gib=BUDGET_GIB):
    root = Path(root) if root is not None else EVIDENCE_ROOT
    if root.exists() or root.is_symlink():
        ordinary_directory(root)
        used, seen = 0, set()
        for folder, _, files in walk(root):
            for name in files:
                info = (Path(folder) / name).lstat()
                identity = (info.st_dev, info.st_ino)
                if identity not in seen:
                    seen.add(identity)
                    used += info.st_blocks * 512
    else:
        used = 0
    return {'allocated_bytes': used, 'limit_bytes': int(limit_gib * 1024 ** 3),
            'within_budget': used <= limit_gib * 1024 ** 3}


def require_evidence_budget():
    report = budget()
    if not report['within_budget']:
        raise RuntimeError(
            f"evidence_budget_exceeded: test-results uses {report['allocated_bytes'] / 1024 ** 3:.2f} GiB "
            f"(budget {BUDGET_GIB} GiB). Inspect python3 scripts/clean-test-artifacts.py, "
            "then apply offline maintenance before starting another disposable proof. "
            "Pinned/recent runs and reports are never deleted to force the budget.")


def fingerprint(path):
    info = path.lstat()
    if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
        raise ValueError(f'Expected an unshared ordinary file: {path}')
    return [info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns,
            info.st_ctime_ns, info.st_mode]


def owned_fingerprint(root, path):
    ordinary_directory(root)
    current = root
    for part in path.relative_to(root).parts[:-1]:
        current = current / part
        ordinary_directory(current)
    return fingerprint(path)


def payload_kind(path):
    with path.open('rb') as file:
        header = file.read(8)
    if header == b'\x00asm\x01\x00\x00\x00':
        return 'wasm'
    if header[:4] in NATIVE_MAGIC:
        return 'native'
    # Fat Mach-O headers share a magic with Java class files; require a bounded
    # architecture count, not a Java version, before treating it as a binary.
    for magic, endian in ((b'\xca\xfe\xba\xbe', 'big'), (b'\xbe\xba\xfe\xca', 'little'),
                          (b'\xca\xfe\xba\xbf', 'big'), (b'\xbf\xba\xfe\xca', 'little')):
        if header[:4] == magic and 1 <= int.from_bytes(header[4:], endian) <= 16:
            return 'native'
    if path.suffix in {'.apk', '.ipa'} and header[:4] == b'PK\x03\x04':
        return 'mobile_package'
    return None


def read_receipt(run):
    path = run / RECEIPT
    if not path.exists() and not path.is_symlink():
        return {'format': 'engine.retired-evidence@1', 'artifacts': []}
    fingerprint(path)
    if path.stat().st_size > 4 * 1024 ** 2:
        raise ValueError(f'Oversized retirement receipt: {path}')
    value = json.loads(path.read_text())
    if (not isinstance(value, dict) or value.get('format') != 'engine.retired-evidence@1'
            or not isinstance(value.get('artifacts'), list)):
        raise ValueError(f'Invalid retirement receipt: {path}')
    return value


def scan_run(run, cutoff):
    """New activity anywhere in a run preserves the whole run, not just that file."""
    ordinary_directory(run)
    if (run / '.keep').exists() or (run / '.keep').is_symlink():
        return [], 'explicit .keep pin'
    candidates = []
    latest = 0
    pinned = False
    for folder, dirs, files in walk(run):
        directory = Path(folder)
        info = directory.lstat()
        latest = max(latest, info.st_mtime, info.st_ctime)
        if directory.name == '.engine' and {'debug', 'changes'}.intersection(dirs + files):
            pinned = True
        if any((directory / name).is_mount() for name in dirs):
            return [], 'nested mount'
        for name in files + dirs:
            path = directory / name
            info = path.lstat()
            latest = max(latest, info.st_mtime, info.st_ctime)
            if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1
                    or info.st_size < 1024 ** 2
                    or PROTECTED_PARTS.intersection(path.relative_to(run).parts)):
                continue
            kind = payload_kind(path)
            if kind:
                candidates.append({'path': str(path.relative_to(run)), 'kind': kind,
                                   'allocated_bytes': info.st_blocks * 512,
                                   'fingerprint': fingerprint(path)})
    if pinned:
        return [], 'historical debug/change pin'
    if latest > cutoff:
        return [], 'recent activity'
    return sorted(candidates, key=lambda row: row['path']), None


def plan(root=None, minimum_age_days=MINIMUM_AGE_DAYS, now=None):
    if not math.isfinite(minimum_age_days) or minimum_age_days < 1:
        raise ValueError('Retain at least one full day of recent runs')
    root = Path(root) if root is not None else EVIDENCE_ROOT
    ordinary_directory(root)
    cutoff = (time.time() if now is None else now) - minimum_age_days * 86400
    result = {'root': str(root), 'apply': False, 'minimum_age_days': minimum_age_days,
              'budget_before': budget(root), 'runs': [], 'retained_runs': [],
              'estimated_reclaim_bytes': 0}
    for run in sorted(root.iterdir()):
        if run.is_symlink() or not run.is_dir() or run.is_mount():
            continue
        candidates, reason = scan_run(run, cutoff)
        if reason:
            result['retained_runs'].append({'run': run.name, 'reason': reason})
        if candidates:
            read_receipt(run)  # Malformed metadata refuses before any deletion.
            result['runs'].append({'run': run.name, 'artifacts': candidates})
            result['estimated_reclaim_bytes'] += sum(row['allocated_bytes'] for row in candidates)
    return result


def require_idle(runs):
    executable = shutil.which('lsof')
    if executable is None:
        raise RuntimeError('Applying evidence retention requires lsof')
    result = subprocess.run([executable, '-nP', '-Fpn'], capture_output=True, text=True, timeout=30)
    if result.returncode not in (0, 1) or not result.stdout.strip():
        raise RuntimeError('Cannot establish open-file inventory; no evidence retired')
    prefixes = [str(path.resolve()) for path in runs]
    pid, busy = None, set()
    for line in result.stdout.splitlines():
        if line.startswith('p') and line[1:].isdigit():
            pid = int(line[1:])
        elif line.startswith('n') and pid != os.getpid():
            if any(line[1:] == path or line[1:].startswith(path + '/') for path in prefixes):
                busy.add(pid)
    if busy:
        raise RuntimeError(f'Evidence runs are in use by processes {sorted(busy)}; stop their owners first')


def write_receipt(run, value):
    # Commit intent before unlinking. A crash can leave a "pending" entry; its
    # hash remains evidence, but never purport that pending means deletion passed.
    encoded = json.dumps(value, indent=2) + '\n'
    if len(encoded.encode('utf-8')) > 4 * 1024 ** 2:
        raise ValueError(f'Oversized retirement receipt: {run}')
    with tempfile.NamedTemporaryFile(mode='w', dir=run, prefix='.retirement-', delete=False) as file:
        temporary = Path(file.name)
        try:
            file.write(encoded)
            file.flush()
            os.fsync(file.fileno())
            os.replace(temporary, run / RECEIPT)
            fd = os.open(run, os.O_RDONLY)
            try:
                os.fsync(fd)
            finally:
                os.close(fd)
        finally:
            temporary.unlink(missing_ok=True)


@contextlib.contextmanager
def maintenance_lock(root):
    import fcntl
    path = root / '.retention.lock'
    fd = os.open(path, os.O_RDWR | os.O_CREAT | getattr(os, 'O_NOFOLLOW', 0), 0o600)
    with os.fdopen(fd, 'r+') as file:
        fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield


def retire(root=None, *, apply=False, minimum_age_days=MINIMUM_AGE_DAYS, now=None):
    root = Path(root) if root is not None else EVIDENCE_ROOT
    result = plan(root, minimum_age_days, now)
    if not apply or not result['runs']:
        return result
    with maintenance_lock(root):
        result = plan(root, minimum_age_days, now)
        require_idle([root / row['run'] for row in result['runs']])
        result.update(apply=True, removed_bytes=0, removed_files=0)
        for group in result['runs']:
            run = root / group['run']
            receipt = read_receipt(run)
            entries = []
            for row in group['artifacts']:
                path = run / row['path']
                if owned_fingerprint(root, path) != row['fingerprint']:
                    raise RuntimeError(f'Artifact changed before retirement: {path}')
                digest = hashlib.sha256()
                with path.open('rb') as file:
                    for block in iter(lambda: file.read(1024 ** 2), b''):
                        digest.update(block)
                entries.append({**row, 'sha256': digest.hexdigest(), 'status': 'pending'})
            # Hashing can take time. Recheck the whole run for pins/new writes
            # before recording intent; never execute an old dry-run plan.
            current, reason = scan_run(run, (time.time() if now is None else now) - minimum_age_days * 86400)
            if reason or current != group['artifacts']:
                raise RuntimeError(f'Evidence run changed before retirement: {run}')
            receipt['artifacts'].extend(entries)
            receipt['note'] = 'Compiled payloads retired; reports/sources/saves/media retained. Rebuild historical packages before running them.'
            write_receipt(run, receipt)
            for row in entries:
                path = run / row['path']
                if owned_fingerprint(root, path) != row['fingerprint']:
                    raise RuntimeError(f'Artifact changed during retirement: {path}')
                path.unlink()
                row['status'] = 'removed'
                result['removed_bytes'] += row['allocated_bytes']
                result['removed_files'] += 1
                write_receipt(run, receipt)
        result['budget_after'] = budget(root)
    return result
