"""Own the subprocess groups started by disposable engine proofs."""
from contextlib import suppress
import os
import signal
import subprocess
import time


def start_process_group(command, **options):
    if os.name == 'nt':
        return subprocess.Popen(command, creationflags=subprocess.CREATE_NEW_PROCESS_GROUP, **options)
    return subprocess.Popen(command, start_new_session=True, **options)


def stop_process_group(child):
    """Reap this proof's process tree before any cache maintenance can run."""
    if os.name == 'nt':
        if child.poll() is None:
            subprocess.run(
                ['taskkill', '/PID', str(child.pid), '/T', '/F'],
                capture_output=True, timeout=15, check=False,
            )
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait(timeout=5)
        return

    # The leader may already have exited while descendants still own its fresh
    # process group. Clean that group on both successful and failed commands.
    with suppress(ProcessLookupError):
        os.killpg(child.pid, signal.SIGTERM)
    deadline = time.monotonic() + 5
    while True:
        child.poll()  # Reap the leader so its zombie cannot keep the group visible.
        try:
            os.killpg(child.pid, 0)
        except ProcessLookupError:
            break
        except PermissionError:
            # On Darwin a group whose last process is exiting can briefly
            # return EPERM before it disappears. Retry only the existence
            # probe. A persistent denial must still block cache maintenance.
            if time.monotonic() >= deadline:
                raise
        else:
            if time.monotonic() >= deadline:
                with suppress(ProcessLookupError):
                    os.killpg(child.pid, signal.SIGKILL)
                break
        time.sleep(0.02)
    if child.poll() is None:
        child.wait(timeout=5)
