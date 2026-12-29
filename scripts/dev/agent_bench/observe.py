#!/usr/bin/env python3
"""Trial-only front end. Forward stdin and both output streams, measure the unfiltered CLI reply."""
import json
import os
from pathlib import Path
import subprocess
import sys
import time

kit = Path(__file__).resolve().parent / ".kit"
started = time.time()
args = sys.argv[1:]
reply = subprocess.run([kit / "kiln", *args], capture_output=True)
command = next((a for i, a in enumerate(args) if not a.startswith("-") and
                (not i or args[i - 1] not in ("--project", "--web", "--profile"))), "help")
entry = {
    "start": started, "seconds": round(time.time() - started, 3),
    "command": command[:80],
    "flags": [a.split("=")[0] for a in args if a.startswith("--")],
    "exit": reply.returncode, "stdout": len(reply.stdout), "stderr": len(reply.stderr),
}
try:
    data = json.loads(reply.stdout)
    entry["ok"] = data.get("ok")
    entry["passed"] = data.get("result", {}).get("passed")
    entry["error"] = data.get("error", {}).get("code")
except (ValueError, AttributeError, UnicodeError):
    pass
with (kit / "calls.jsonl").open("a") as stream:
    stream.write(json.dumps(entry) + "\n")
try:
    sys.stderr.buffer.write(reply.stderr)
    sys.stdout.buffer.write(reply.stdout)
    sys.stdout.buffer.flush()
except BrokenPipeError:
    os.dup2(os.open(os.devnull, os.O_WRONLY), sys.stdout.fileno())
sys.exit(reply.returncode)
