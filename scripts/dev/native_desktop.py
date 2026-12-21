"""Preflight for checks that require actual native desktop presentation."""
import plistlib
import subprocess
import sys


def require_unlocked_desktop():
    """Reject a known locked Mac; absence of the flag is not device acceptance."""
    if sys.platform != 'darwin':
        return
    try:
        result = subprocess.run(
            ['/usr/sbin/ioreg', '-a', '-n', 'Root', '-d1'],
            capture_output=True, text=True, check=False, timeout=5,
        )
    except (OSError, subprocess.TimeoutExpired):
        # The actual window/GPU check remains authoritative when this optional
        # observation is unavailable. Do not mistake a probe failure for a lock.
        return
    if result.returncode != 0:
        return
    try:
        roots = plistlib.loads(result.stdout.encode())
    except (plistlib.InvalidFileException, ValueError):
        return
    if isinstance(roots, dict):
        roots = [roots]
    if not isinstance(roots, list):
        return
    # Ignore locked background login sessions when another user owns the console.
    locked = any(
        root.get('IOConsoleLocked') is True or any(
            isinstance(user, dict)
            and user.get('kCGSSessionOnConsoleKey') is True
            and user.get('CGSSessionScreenIsLocked') is True
            for user in (root.get('IOConsoleUsers') or [])
        )
        for root in roots if isinstance(root, dict)
    )
    if locked:
        raise RuntimeError(
            'native_desktop_locked: unlock the Mac and keep it unlocked, then rerun '
            'with a fresh output directory. Native presentation was not verified.'
        )
