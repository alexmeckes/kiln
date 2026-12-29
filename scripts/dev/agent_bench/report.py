#!/usr/bin/env python3
"""Summarize a complete run by task. An incomplete turn has unknown usage, never zero usage."""
from collections import Counter
import json
from pathlib import Path
from statistics import median
import sys


def read(path, default):
    return json.loads(path.read_text()) if path.exists() else default


def metrics(job, result):
    run = read(job / "agent/run.json", {})
    path = job / "calls.jsonl"
    calls = [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []
    usage = (run.get("usage") or [{}])[-1]
    reply_bytes, errors = Counter(), Counter()
    for call in calls:
        reply_bytes[call["command"]] += call["stdout"] + call["stderr"]
        if call.get("error"):
            errors[call["error"]] += 1
    return {
        "passed": result["passed"], "failures": list(result.get("failures", {})),
        "seconds": run.get("elapsed_seconds"), "timeout": run.get("timed_out"),
        "shell_calls": run.get("command_count"), "failed_shell_calls": run.get("failed_commands"),
        "kiln_calls": len(calls),
        "unsuccessful_calls": sum(bool(c["exit"]) or c.get("ok") is False or c.get("passed") is False
                                  for c in calls),
        "reply_bytes": sum(reply_bytes.values()), "bytes_by_command": dict(reply_bytes),
        "error_codes": dict(errors), "measures": result.get("measures", {}),
        "largest_reply": max((c["stdout"] + c["stderr"] for c in calls), default=0),
        "commands": dict(Counter(c["command"] for c in calls if "--help" not in c["flags"])),
        "input_tokens": usage.get("input_tokens"), "output_tokens": usage.get("output_tokens"),
        "cached_input_tokens": usage.get("cached_input_tokens"),
    }


def summarize(out):
    plan = read(out / "plan.json", {})
    results = read(out / "results.json", {})
    rows, summary = {}, {}
    for task in plan["tasks"]:
        attempts = []
        for i in range(1, plan["repeats"] + 1):
            key = f"{task}-{i}"
            rows[key] = metrics(out / key, results[key])
            attempts.append(rows[key])
        stats = {"passes": sum(row["passed"] for row in attempts), "attempts": len(attempts)}
        for metric in ("seconds", "kiln_calls", "unsuccessful_calls", "reply_bytes", "input_tokens",
                       "cached_input_tokens", "output_tokens"):
            numbers = [row[metric] for row in attempts]
            stats["median_" + metric] = None if None in numbers else median(numbers)
        summary[task] = stats
    return {"revision": plan["revision"], "by_task": summary, "attempts": rows}


if __name__ == "__main__":
    for path in sys.argv[1:]:
        out = Path(path)
        data = summarize(out)
        (out / "metrics.json").write_text(json.dumps(data, indent=2) + "\n")
        print(json.dumps(data["by_task"], indent=2))
