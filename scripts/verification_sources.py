"""Shared authored-source guards for verification and native evidence."""
import hashlib
import os
from pathlib import Path

EXCLUDED = {"target", "node_modules", "exports", "dist", "pkg", "test-results", "__pycache__"}

class Failure(Exception):
    def __init__(self, code, message, **details):
        super().__init__(message)
        self.evidence = {"code": code, "message": message, **details}


def inventory(root, *, package=False):
    """Conservative authored-content guard, in addition to SDK build freshness."""
    files = {}
    for folder, dirs, names in os.walk(root, followlinks=False):
        dirs[:] = sorted(n for n in dirs if package or (not n.startswith(".") and n not in EXCLUDED))
        for name in [*dirs, *sorted(n for n in names if package or not n.startswith("."))]:
            path = Path(folder) / name
            if path.is_symlink():
                raise Failure("source_symlink", "Source guards require ordinary files", path=str(path))
            if path.is_file():
                if path.stat().st_size > 64 * 1024 * 1024 or len(files) >= 10000:
                    raise Failure("source_limit", "Source inventory exceeds 64 MiB/file or 10,000 files", path=str(path))
                files[str(path.relative_to(root))] = hashlib.sha256(path.read_bytes()).hexdigest()
    return files


def require_same(before, after):
    changed = sorted(k for k in before.keys() | after.keys() if before.get(k) != after.get(k))
    if changed:
        raise Failure("inputs_changed", "Inputs changed during verification; finish edits and rerun into a new output directory",
                      changed_paths=changed[:32], changed_count=len(changed))
