"""Durable verification receipts. Reuse is conservative and never authorizes publication."""
import contextlib
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import sys
import time

VERSION = 1
REUSABLE = ('native-feedback', 'build', 'test', 'ui', 'simulation')
MAX_FILES = 10000
MAX_BYTES = 512 * 1024 * 1024
LEASE = 'verification-cache-lease.json'


class ResumeError(ValueError):
    def __init__(self, message, *, tool_changes=None):
        super().__init__(message)
        self.tool_changes = tool_changes


def digest(path):
    path = Path(path)
    if path.is_symlink() or not path.is_file():
        raise ResumeError(f'Expected an ordinary file: {path}')
    value = hashlib.sha256()
    with path.open('rb') as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b''):
            value.update(chunk)
    return value.hexdigest()


def atomic_json(path, value):
    path = Path(path)
    temporary = path.with_name(path.name + '.tmp')
    if path.is_symlink() or temporary.is_symlink():
        raise ResumeError(f'Refusing symlink metadata: {path}')
    with temporary.open('w', encoding='utf-8', newline='\n') as stream:
        json.dump(value, stream, indent=2)
        stream.write('\n')
        stream.flush()
        os.fsync(stream.fileno())
    os.replace(temporary, path)


def read_json(path):
    path = Path(path)
    if path.is_symlink() or not path.is_file() or path.stat().st_size > 16 * 1024 * 1024:
        raise ResumeError(f'Missing, symlinked or oversized receipt: {path}')
    value = json.loads(path.read_text(encoding='utf-8'))
    if not isinstance(value, dict):
        raise ResumeError(f'Expected an object receipt: {path}')
    return value


def tree(path):
    """Hash a bounded ordinary tree; never follow links in retained evidence."""
    path = Path(path)
    if path.is_symlink() or not path.is_dir():
        raise ResumeError(f'Expected an ordinary directory: {path}')
    files, total = {}, 0
    for folder, dirs, names in os.walk(path, followlinks=False):
        for name in sorted(dirs + names):
            item = Path(folder) / name
            if item.is_symlink():
                raise ResumeError(f'Refusing symlink in evidence: {item}')
            if item.is_file():
                total += item.stat().st_size
                if total > MAX_BYTES or len(files) >= MAX_FILES:
                    raise ResumeError('Evidence exceeds the bounded receipt inventory')
                files[str(item.relative_to(path))] = digest(item)
    return files


def copy_authored_fixture(source, destination):
    """Preflight all authored inputs before copying; generated caches never copy."""
    source = Path(source).resolve()
    if Path(destination).is_symlink():
        raise ResumeError('Fixture destination must not be a symlink')
    destination = Path(destination).resolve()
    if destination.exists() or destination.is_symlink() or destination.is_relative_to(source):
        raise ResumeError('Fixture destination must be fresh and outside the source')
    excluded = {'.engine', '.git', 'target', 'node_modules', 'exports', 'dist', 'pkg', '__pycache__'}
    files, total = [], 0
    for folder, dirs, names in os.walk(source, followlinks=False):
        dirs[:] = [n for n in dirs if n not in excluded]
        for name in dirs + names:
            item = Path(folder) / name
            if item.is_symlink():
                raise ResumeError(f'Refusing symlink fixture input: {item}')
        for name in names:
            item = Path(folder) / name
            if name in excluded:
                continue
            total += item.stat().st_size
            if total > MAX_BYTES or len(files) >= MAX_FILES:
                raise ResumeError('Fixture exceeds bounded copy limits')
            files.append(item)
    for required in ('engine.toml', 'Cargo.toml', 'game/Cargo.toml'):
        if source / required not in files:
            raise ResumeError(f'Missing fixture input: {required}')
    destination.mkdir(parents=True)
    for item in files:
        target = destination / item.relative_to(source)
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(item, target)
    return len(files)


@contextlib.contextmanager
def run_lock(project):
    """Order matches offline maintenance: verification, build, then project locks."""
    directory = Path(project) / '.engine'
    directory.mkdir(exist_ok=True)
    path = directory / 'verification.lock'
    if directory.is_symlink() or path.is_symlink():
        raise ResumeError('Verification lock must not be a symlink')
    with path.open('a+b') as stream:
        try:
            if os.name == 'posix':
                import fcntl
                fcntl.flock(stream, fcntl.LOCK_EX | fcntl.LOCK_NB)
            else:
                import msvcrt
                stream.write(b'0')
                stream.flush()
                stream.seek(0)
                msvcrt.locking(stream.fileno(), msvcrt.LK_NBLCK, 1)
        except OSError as error:
            raise ResumeError('Another verifier or maintenance operation owns this project') from error
        yield


def tool_guard(args, sdk):
    executable = shutil.which(str(args.node))
    if not executable:
        raise ResumeError('Node executable is missing')
    files = [Path(args.engine), Path(sys.executable), Path(executable)]
    files += sorted((sdk / 'scripts').glob('*.py')) + sorted((sdk / 'scripts').glob('*.mjs'))
    bindgen = sdk / ('.tools/bin/wasm-bindgen.exe' if os.name == 'nt' else '.tools/bin/wasm-bindgen')
    files += [p for p in (sdk / 'package-lock.json', sdk / 'rust-toolchain.toml', bindgen) if p.is_file()]
    identities = {str(p.resolve()): digest(p.resolve()) for p in files}
    # Values can contain secrets. Retain only their combined digest, not plaintext.
    # Game callbacks may read custom variables too. Only shell bookkeeping is
    # excluded; every child already runs from the guarded project directory.
    relevant = {k: v for k, v in os.environ.items() if k not in ('_', 'SHLVL', 'PWD', 'OLDPWD')}
    return {'files': identities, 'environment': hashlib.sha256(
        json.dumps(relevant, sort_keys=True).encode()).hexdigest()}


def check_tool_guard(original, current):
    if original == current:
        return
    if (not isinstance(original, dict) or original.keys() != current.keys()
            or not isinstance(original['files'], dict) or not isinstance(original['environment'], str)):
        raise ResumeError('Malformed verification tools receipt')
    before, after = original['files'], current['files']
    changed = sorted(path for path, digest in after.items() if before.get(path) != digest)
    removed = len(before.keys() - after.keys())
    count = len(changed) + removed
    environment_changed = original['environment'] != current['environment']
    causes = []
    if count:
        causes.append('1 guarded tool file' if count == 1 else f'{count} guarded tool files')
    if environment_changed:
        causes.append('process environment')
    # Display names only from the current tool inventory. Old receipts may be malformed.
    # The environment is deliberately a single fingerprint; never print its names or values.
    raise ResumeError('Verification tools changed: ' + ' and '.join(causes),
                      tool_changes={'changed_file_count': count, 'removed_file_count': removed,
                                    'current_files': [Path(path).name[:128] for path in changed[:8]],
                                    'environment_changed': environment_changed})


def build_guard(build, project):
    paths = [Path(build[k]) for k in ('native', 'web')]
    for path in paths:
        if path.is_symlink() or not path.resolve().is_relative_to(project / '.engine/builds'):
            raise ResumeError('Build artifact is outside the project publication store')
    return {'build_id': build['build_id'], 'native': digest(paths[0]), 'web': tree(paths[1])}


def _process_running(pid):
    """Return True if pid is still running, False if exited, or raise PermissionError."""
    if os.name == 'posix':
        try:
            os.killpg(pid, 0)
            return True
        except ProcessLookupError:
            return False
    import ctypes
    from ctypes import wintypes

    PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
    STILL_ACTIVE = 259
    ERROR_ACCESS_DENIED = 5
    ERROR_INVALID_PARAMETER = 87
    kernel32 = ctypes.WinDLL('kernel32', use_last_error=True)
    open_process = kernel32.OpenProcess
    open_process.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    open_process.restype = wintypes.HANDLE
    get_exit_code = kernel32.GetExitCodeProcess
    get_exit_code.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD)]
    get_exit_code.restype = wintypes.BOOL
    close_handle = kernel32.CloseHandle
    close_handle.argtypes = [wintypes.HANDLE]
    close_handle.restype = wintypes.BOOL

    handle = open_process(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
    if not handle:
        error = ctypes.get_last_error()
        if error == ERROR_INVALID_PARAMETER:
            return False
        if error == ERROR_ACCESS_DENIED:
            raise PermissionError('Access denied querying process status')
        return False
    try:
        code = wintypes.DWORD()
        if not get_exit_code(handle, ctypes.byref(code)):
            raise PermissionError('Cannot read exit code of previous verifier child')
        return code.value == STILL_ACTIVE
    finally:
        close_handle(handle)


class Receipts:
    def __init__(self, args, sdk, sources):
        self.sdk = sdk
        self.args, self.path = args, args.output / '.verify-session.json'
        self.previous, self.old_output = None, None
        self.state = {'version': VERSION, 'project': str(args.project), 'created': time.time(),
                      'options': {k: getattr(args, k) for k in ('mode', 'target', 'backend', 'ui_policy')},
                      'browser_check': str(args.browser_check) if args.browser_check else None,
                      'owned_fixture': bool(getattr(args, 'owned_fixture', False)),
                      'cache_retention_hours': getattr(args, 'cache_retention_hours', 1),
                      'tools': tool_guard(args, sdk), 'sources': sources, 'stages': {}}
        self.eligible = True
        resume = getattr(args, 'resume', None)
        if resume:
            resume = Path(resume).absolute()
            if resume.name != 'report.json' or resume.is_symlink() or resume.parent.is_symlink():
                raise ResumeError('--resume must name an ordinary report.json')
            self.old_output = resume.parent.resolve()
            old_report = read_json(resume)
            history = old_report.get('stages', [])
            if not isinstance(history, list):
                raise ResumeError('Malformed stage history')
            for row in history:
                if not isinstance(row, dict):
                    raise ResumeError('Malformed stage history')
                if 'exit_code' not in row and isinstance(row.get('pid'), int) and row['pid'] > 1:
                    try:
                        running = _process_running(row['pid'])
                    except PermissionError as error:
                        raise ResumeError('Cannot establish whether the previous child stopped') from error
                    if running:
                        raise ResumeError('Previous verifier child may still be running; stop it before resuming')
            self.previous = read_json(self.old_output / '.verify-session.json')
            for key in ('version', 'project', 'options', 'browser_check', 'owned_fixture', 'cache_retention_hours', 'tools', 'sources'):
                if key == 'tools':
                    check_tool_guard(self.previous.get(key), self.state[key])
                elif self.previous.get(key) != self.state[key]:
                    raise ResumeError(f'Resume input changed: {key}; start a fresh verification')
            created = self.previous.get('created')
            if (not isinstance(created, (int, float)) or not math.isfinite(created)
                    or not 0 <= created <= time.time() + 60
                    or not isinstance(self.previous.get('stages'), dict)):
                raise ResumeError('Malformed verification session')
            self.state['created'] = created
            if 'lease_expires_at' in self.previous:
                expiry = self.previous['lease_expires_at']
                if not isinstance(expiry, (int, float)) or not 0 < expiry - created <= 24 * 3600:
                    raise ResumeError('Malformed verification cache expiry')
                self.state['lease_expires_at'] = expiry
            self.state['resumed_from'] = str(resume)
        self.save()

    def recheck_tools(self):
        check_tool_guard(self.state['tools'], tool_guard(self.args, self.sdk))

    def save(self):
        atomic_json(self.path, self.state)

    def observe(self, status):
        current = status.get('current_source_hash')
        if self.previous and (not current or current != self.previous.get('source_hash')):
            raise ResumeError('SDK/project build inputs changed or lack a current identity')
        self.state['source_hash'] = current
        if self.previous and self.previous.get('build'):
            if status.get('stale') is not False or status.get('build_id') != self.previous['build']['build_id']:
                raise ResumeError('Selected build changed or is stale')
            if build_guard(status, self.args.project) != self.previous['build']:
                raise ResumeError('Published native/Wasm artifact bytes changed')
        self.save()

    def accepted(self, name, command, value=None):
        if name not in REUSABLE:
            return
        if name == 'build':
            self.state['build'] = build_guard(value, self.args.project)
        output = self.args.output
        files = {name + '.json': digest(output / (name + '.json'))}
        if name in ('native-feedback', 'test', 'ui', 'simulation'):
            files.update({name + '/' + p: h for p, h in tree(output / name).items()})
        self.state['stages'][name] = {'command': self.normalize(command, output), 'files': files}
        self.save()

    @staticmethod
    def normalize(command, output):
        prefix = str(output) + os.sep
        normalized, skip = [], False
        for argument in map(str, command):
            if skip:
                skip = False
                continue
            if argument in ('--timeout-ms', '--timeout'):
                skip = True
                continue
            normalized.append('$OUTPUT/' + argument[len(prefix):] if argument.startswith(prefix) else argument)
        return normalized

    def reuse(self, name, command):
        if name not in REUSABLE or not self.previous or not self.eligible:
            return False
        if name == 'native-feedback' and not self.previous.get('build'):
            # A partial native attempt has no complete paired-artifact witness.
            # Re-run the cheap gate, allowing Cargo to reuse its private cache.
            self.eligible = False
            return False
        receipt = self.previous.get('stages', {}).get(name)
        if not receipt:
            self.eligible = False
            return False
        if not isinstance(receipt, dict):
            raise ResumeError('Malformed stage receipt')
        if receipt.get('command') != self.normalize(command, self.args.output):
            raise ResumeError(f'Resume command changed: {name}')
        files = receipt['files']
        if (not isinstance(files, dict) or len(files) > MAX_FILES
                or not all(isinstance(p, str) and isinstance(h, str) for p, h in files.items())):
            raise ResumeError('Invalid receipt file inventory')
        total = 0
        for relative, expected in files.items():
            path = Path(relative)
            if path.is_absolute() or '..' in path.parts or not (relative == name + '.json' or
                    (name in ('native-feedback', 'test', 'ui', 'simulation') and relative.startswith(name + '/'))):
                raise ResumeError('Receipt path is outside its stage')
            source = self.old_output / path
            if any(p.is_symlink() for p in [source, *source.parents] if p != self.old_output.parent):
                raise ResumeError('Symlink in receipt path')
            total += source.stat().st_size
            if total > MAX_BYTES or digest(source) != expected:
                raise ResumeError(f'Retained stage evidence changed: {relative}')
        for relative in files:
            target = self.args.output / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(self.old_output / relative, target)
        return True

    def lease(self):
        if not self.state['owned_fixture']:
            return
        if self.args.project.is_relative_to(Path(__file__).resolve().parent.parent) or any(
                (parent / '.git').exists() for parent in [self.args.project, *self.args.project.parents]):
            raise ResumeError('--owned-fixture refuses an SDK checkout or Git working tree')
        hours = getattr(self.args, 'cache_retention_hours', 1)
        expires = min(self.state['created'] + hours * 3600,
                      self.state.get('lease_expires_at', float('inf')))
        if time.time() >= expires:
            raise ResumeError('Owned fixture retention expired; clean offline and start a new run')
        path = self.args.project / '.engine' / LEASE
        if path.exists():
            old = read_json(path)
            if (old.get('version') != VERSION or old.get('project') != str(self.args.project)
                    or not isinstance(old.get('created'), (int, float))
                    or not isinstance(old.get('expires_at'), (int, float))
                    or not 0 <= old['created'] <= time.time() + 60
                    or not 0 < old['expires_at'] - old['created'] <= 24 * 3600):
                raise ResumeError('Malformed verification cache lease')
            if old.get('expires_at', 0) > time.time() and old.get('created') != self.state['created']:
                if self.previous:
                    raise ResumeError('Another retained verification owns this fixture cache')
                # A fresh run after an edit may adopt its explicitly owned cache,
                # but repeated attempts must not keep postponing expiration.
                self.state['created'] = old['created']
                expires = min(old['expires_at'], self.state['created'] + hours * 3600)
        if time.time() >= expires:
            raise ResumeError('Owned fixture retention expired; clean offline and start a new run')
        self.state['lease_expires_at'] = expires
        self.save()
        atomic_json(path, {'version': VERSION, 'project': str(self.args.project),
                          'created': self.state['created'], 'expires_at': expires,
                          'report': str(self.args.output / 'report.json')})

    def release_lease(self):
        if not self.state['owned_fixture']:
            return
        path = self.args.project / '.engine' / LEASE
        if path.exists():
            lease = read_json(path)
            if lease.get('created') == self.state['created']:
                path.unlink()
