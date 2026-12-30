"""Retain the native frames used by a project's visual verification gate."""
import hashlib
import re

from verification_sources import Failure


def retain_frames(project, output, report, suite_id):
    """Only copy digest-checked evidence referenced by this invocation."""
    destination = output / "visual"
    destination.mkdir()
    saved = set()

    def retain(identifier, extension):
        if not isinstance(identifier, str) or not re.fullmatch("[0-9a-f]{64}", identifier):
            raise Failure("visual_evidence_invalid", "Missing or invalid visual evidence digest")
        name = f"{identifier}.{extension}"
        if name in saved:
            return
        for folder in ("checks/visual", ".engine/evidence/visual"):
            path = project
            for part in folder.split("/") + [name]:
                path = path / part
                if path.is_symlink():
                    raise Failure("visual_evidence_invalid", "Unexpected link in visual evidence", file=name)
            if not path.exists():
                continue
            if not path.is_file() or path.stat().st_size > 16 * 1024 * 1024:
                break
            data = path.read_bytes()
            if hashlib.sha256(data).hexdigest() != identifier:
                break
            if extension == "png" and not data.startswith(b"\x89PNG\r\n\x1a\n"):
                break
            with (destination / name).open("xb") as stream:
                stream.write(data)
            saved.add(name)
            return
        raise Failure("visual_evidence_invalid", "Missing or altered visual artifact", file=name)

    visual = report.get("visual", {})
    cases = report.get("cases", [])
    if (report.get("schema") != "kiln.loop.check@1" or report.get("suite_id") != suite_id
            or not cases or len(cases) > 8 or len(cases) != visual.get("cases")):
        raise Failure("visual_evidence_invalid", "Expected visual cases for the original suite")
    failures = []
    count = 0
    for case in cases:
        result = case.get("result", {})
        if result.get("schema") != "kiln.visual.check@1":
            raise Failure("visual_evidence_invalid", "Missing visual case evidence")
        frames = result.get("frames", [])
        if result.get("passed") is not True or not frames:
            failures.append(case.get("id"))
        if frames:
            retain(result.get("evidence_id"), "json")
        for frame in frames:
            if frame.get("state_unchanged") is not True:
                raise Failure("visual_evidence_invalid", "Frame lacks a simulation state guard")
            retain(frame.get("png_sha256"), "png")
            count += 1
        comparison = result.get("baseline", {})
        if comparison.get("id"):
            retain(comparison["id"], "json")
        for pair in comparison.get("frames", []):
            retain(pair.get("baseline"), "png")
            if pair.get("heatmap"):
                retain(pair["heatmap"].get("png_sha256"), "png")
    if failures or report.get("passed") is not True or visual.get("status") != "passed":
        raise Failure("visual_check_failed", "Inspect visual.json and the retained frame images", cases=failures)
    return {"cases": len(cases), "frames": count, "artifacts": len(saved), "directory": str(destination)}
