#!/usr/bin/env python3
"""Report retry-passes and failures from the nextest CI JUnit file.

Run after `cargo nextest run --profile ci`, in a step that always runs. Writes
`flaky` (a one-line JSON array of "binary-id test-name") and `report`
(`ok`, `missing` or `invalid`) to GITHUB_OUTPUT, and names tests in the log and
step summary. `flaky=[]` means "no flakes" only when `report=ok`.

It always exits 0 for a missing or unreadable report: the test step's own exit
status decides the job. Standard library only.
"""
import argparse
from collections import Counter
import html
import json
import os
import shlex
import sys
import xml.etree.ElementTree as ElementTree

DEFAULT_JUNIT = "target/nextest/ci/junit.xml"
MAX_REPORT_BYTES = 64 * 1024 * 1024
MAX_OUTPUT_CHARS = 16_000  # job outputs are limited to 1 MB per job
MAX_NAME_CHARS = 500
MAX_LISTED = 100  # step summaries are limited to 1 MiB
OUTCOMES = {"failure", "error", "skipped"}
FLAKY = {"flakyFailure", "flakyError"}
RERUN = {"rerunFailure", "rerunError"}
PARENTS = {"testsuite": "testsuites", "testcase": "testsuite",
           **dict.fromkeys(OUTCOMES | FLAKY | RERUN, "testcase")}


def clean(text):
    """One bounded printable line, so a test name cannot start a workflow command."""
    text = "".join(c if c.isprintable() else repr(c)[1:-1] for c in text)
    return text if len(text) <= MAX_NAME_CHARS else text[:MAX_NAME_CHARS - 3] + "..."


def check_counts(element, counts):
    """Reject a suite whose declared totals disagree with the cases it holds."""
    for attribute, kind in (("tests", "tests"), ("failures", "failure"), ("errors", "error"),
                            ("disabled", "skipped"), ("skipped", "skipped")):
        declared = element.get(attribute)
        if declared is not None and int(declared) != counts[kind]:
            raise ValueError(f"{element.tag} declares {attribute}={declared} "
                             f"but holds {counts[kind]}")


def read_report(path):
    """Return (flaky, failed) as ordered dicts of (binary, test) -> detail.

    nextest writes a retry-pass as <flakyFailure>/<flakyError> with no
    <failure>/<error>; a terminal failure always has one of the latter, even
    when a `flaky-result = "fail"` override also records flaky attempts.
    """
    if os.path.getsize(path) > MAX_REPORT_BYTES:
        raise ValueError(f"report exceeds {MAX_REPORT_BYTES} bytes")
    with open(path, "rb") as file:
        if b"<!DOCTYPE" in file.read(4096):
            raise ValueError("unexpected DOCTYPE")
    flaky, failed, seen = {}, {}, set()
    open_tags = []
    total, suite = Counter(), Counter()
    for event, element in ElementTree.iterparse(path, events=("start", "end")):
        if event == "start":
            if not open_tags and element.tag != "testsuites":
                raise ValueError(f"root element is {element.tag!r}, not 'testsuites'")
            if open_tags and element.tag == "testsuites":
                raise ValueError("nested testsuites")
            parent = PARENTS.get(element.tag)
            if parent and open_tags[-1:] != [parent]:
                raise ValueError(f"{element.tag} outside {parent}")
            open_tags.append(element.tag)
            continue
        open_tags.pop()
        if element.tag == "testsuite":
            check_counts(element, suite)
            total.update(suite)
            suite.clear()
        elif element.tag == "testsuites":
            check_counts(element, total)
        if element.tag != "testcase":
            continue
        key = (element.get("classname", ""), element.get("name", ""))
        if not all(part.strip() for part in key):
            raise ValueError("testcase without classname and name")
        if key in seen:
            raise ValueError("testcase reported twice")
        seen.add(key)
        suite["tests"] += 1
        outcomes = [c for c in element if c.tag in OUTCOMES]
        retries = sum(c.tag in FLAKY for c in element)
        rerun = any(c.tag in RERUN for c in element)
        if len(outcomes) > 1 or (rerun and retries):
            raise ValueError("conflicting testcase outcomes or retry markers")
        terminal = outcomes[0] if outcomes else None
        if terminal is not None and terminal.tag != "skipped":
            suite[terminal.tag] += 1
            failed[key] = terminal.get("type") or terminal.tag
        elif rerun:
            raise ValueError("rerun without a terminal failure or error")
        elif terminal is not None:
            if retries:
                raise ValueError("skipped testcase with retries")
            suite["skipped"] += 1
        elif retries:
            flaky[key] = f"passed after {retries} failed attempt(s)"
        element.clear()
    if total["tests"] == total["skipped"]:
        raise ValueError("no executed test cases in nextest report")
    return flaky, failed


def full_name(key):
    return clean(f"{key[0]} {key[1]}")


def flaky_json(flaky):
    names = [full_name(key) for key in flaky]
    kept = len(names)
    while True:
        shown = names[:kept]
        if kept < len(names):
            shown.append(f"...and {len(names) - kept} more (see the job log)")
        text = json.dumps(shown, separators=(",", ":"))
        if len(text) <= MAX_OUTPUT_CHARS:
            return text
        kept -= 1


def reproduce(key):
    binary, test = (part.replace("\\", "\\\\").replace(")", "\\)") for part in key)
    expression = f"binary_id(={binary}) & test(={test})"
    package = key[0].split("::", 1)[0]
    return clean(f"cargo nextest run --profile ci --locked -p {shlex.quote(package)} "
                 f"-E {shlex.quote(expression)}")


def append(variable, text):
    path = os.environ.get(variable)
    if path:
        with open(path, "a", encoding="utf-8", newline="\n") as file:
            file.write(text)


def publish(job, status, flaky, summary):
    append("GITHUB_OUTPUT", f"flaky={flaky_json(flaky)}\nreport={status}\n")
    if summary:
        append("GITHUB_STEP_SUMMARY", "\n".join(summary) + "\n")


def section(job, title, label, tests):
    if not tests:
        return []
    lines = [f"### {html.escape(job)}: {len(tests)} {title}", ""]
    for number, (key, detail) in enumerate(tests.items()):
        print(f"{label}: {full_name(key)} ({clean(detail)})")
        print(f"  reproduce: {reproduce(key)}")
        if number < MAX_LISTED:
            lines.append(f"- <code>{html.escape(full_name(key))}</code>: {html.escape(clean(detail))}"
                         f"<br>Reproduce: <code>{html.escape(reproduce(key))}</code>")
    if len(tests) > MAX_LISTED:
        lines.append(f"- ...and {len(tests) - MAX_LISTED} more (see the job log)")
    return lines + [""]


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    parser.add_argument("--job", required=True, help="job id used in headings")
    parser.add_argument("--junit", default=DEFAULT_JUNIT, help="JUnit report to read")
    args = parser.parse_args(argv)
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="backslashreplace")
    job = clean(args.job)

    try:
        flaky, failed = read_report(args.junit)
    except (OSError, ValueError, LookupError, ElementTree.ParseError) as error:
        status = "missing" if isinstance(error, FileNotFoundError) else "invalid"
        reason = clean(f"{status} nextest report {args.junit}: {error}")
        print(f"::warning::{job}: flaky tests unknown; {reason}".replace("%", "%25"))
        publish(job, status, {}, [
            f"### {html.escape(job)}: no usable nextest report", "",
            f"{html.escape(reason)}. Flaky tests are unknown. nextest may not have run "
            "(build failure or `cargo test` fallback); see the test step.", ""])
        return 0

    summary = section(job, "failed test(s)", "FAILED", failed)
    summary += section(job, "flaky test(s), passed only on retry", "FLAKY", flaky)
    if flaky:
        print(f"::warning::{job}: {len(flaky)} test(s) passed only on retry".replace("%", "%25"))
    if not summary:
        print(f"{job}: no failed or flaky tests in {args.junit}")
    publish(job, "ok", flaky, summary)
    return 0


if __name__ == "__main__":
    sys.exit(main())
