#!/usr/bin/env python3
"""Check workspace dependency boundaries without compiling or resolving online.

All declared optional and target-specific workspace edges count, even on this
host. This checks crate dependencies, not semantic layering within a Rust module.
"""
import argparse
import copy
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
KINDS = ("normal", "build", "dev")
ROLES = {"foundation", "kernel", "domain", "presentation", "composition",
         "game", "host", "authoring"}


def check(metadata, policy):
    diagnostics = []

    def reject(code, message):
        diagnostics.append({"code": code, "message": message})

    if policy.get("version") != 1:
        reject("policy_version", "Expected architecture policy version 1")
    members = set(metadata["workspace_members"])
    packages = {p["name"]: p for p in metadata["packages"] if p["id"] in members}
    rules = policy["crates"]
    for name in sorted(packages.keys() - rules.keys()):
        reject("unclassified_crate", f"Classify workspace crate {name} in docs/architecture.json")
    for name in sorted(rules.keys() - packages.keys()):
        reject("stale_crate", f"Policy names absent workspace crate {name}")
    for name, rule in rules.items():
        if rule.get("role") not in ROLES:
            reject("invalid_role", f"{name}: unknown layer role {rule.get('role')}")
        for kind in KINDS:
            for dependency in rule[kind]:
                if dependency not in packages:
                    reject("stale_dependency", f"{name}: unknown {kind} dependency {dependency}")

    exceptions = set()
    for exception in policy.get("exceptions", []):
        edge = (exception["from"], exception["to"], exception["kind"])
        if (edge[0] not in packages or edge[1] not in packages
                or edge[2] not in KINDS or not exception.get("reason", "").strip()):
            reject("invalid_exception", f"Exception needs existing crates, kind and reason: {edge}")
        exceptions.add(edge)

    graph = {name: set() for name in packages}
    edges = set()
    for name, package in packages.items():
        for dependency in package["dependencies"]:
            # Cargo's name is the package name; rename is the local Rust alias.
            target = dependency["name"]
            if target not in packages:
                continue
            kind = dependency.get("kind") or "normal"
            edge = (name, target, kind)
            edges.add(edge)
            allowed = rules.get(name, {}).get(kind, [])
            if target not in allowed and edge not in exceptions:
                reject("forbidden_dependency", f"{name} -> {target} ({kind}) is outside its declared boundary")
            if kind != "dev":
                graph[name].add(target)
    for edge in sorted(exceptions - edges):
        reject("stale_exception", f"Remove unused exception: {edge}")

    # Test-only cycles can be useful; production/build cycles cannot express a
    # lower-level primitive and would also prevent Cargo from building it.
    visited, active = set(), []

    def visit(name):
        if name in active:
            reject("dependency_cycle", " -> ".join(active[active.index(name):] + [name]))
            return
        if name in visited:
            return
        active.append(name)
        for target in sorted(graph[name]):
            visit(target)
        active.pop()
        visited.add(name)

    for name in sorted(graph):
        visit(name)
    return {"passed": not diagnostics, "workspace_crates": len(packages),
            "workspace_edges": len(edges), "diagnostics": diagnostics}


def self_test():
    metadata = {"workspace_members": ["base", "app"], "packages": [
        {"id": "base", "name": "base", "dependencies": []},
        {"id": "app", "name": "app", "dependencies": [{"name": "base", "kind": None}]},
    ]}
    policy = {"version": 1, "crates": {
        "base": {"role": "kernel", "normal": [], "build": [], "dev": []},
        "app": {"role": "composition", "normal": ["base"], "build": [], "dev": []},
    }, "exceptions": []}
    cases = 0

    def expect(data, rules, code=None):
        nonlocal cases
        result = check(data, rules)
        if code is None:
            assert result["passed"], result
        else:
            assert code in {d["code"] for d in result["diagnostics"]}, result
        cases += 1

    expect(metadata, policy)
    data = copy.deepcopy(metadata)
    data["packages"][1]["dependencies"][0].update({
        "rename": "foundation_alias", "optional": True,
        "target": 'cfg(target_os = "ios")',
    })
    expect(data, policy)
    for field, value, code in [
        ("role", "unknown", "invalid_role"),
        ("normal", ["missing"], "stale_dependency"),
    ]:
        rules = copy.deepcopy(policy)
        rules["crates"]["app"][field] = value
        expect(metadata, rules, code)
    rules = copy.deepcopy(policy)
    rules["version"] = 2
    expect(metadata, rules, "policy_version")
    for kind in (None, "build", "dev"):
        data = copy.deepcopy(metadata)
        data["packages"][0]["dependencies"].append({
            "name": "app", "rename": "disguised", "kind": kind,
            "optional": True, "target": 'cfg(target_os = "ios")',
        })
        expect(data, policy, "forbidden_dependency")
        if kind is None:
            expect(data, policy, "dependency_cycle")
    rules = copy.deepcopy(policy)
    del rules["crates"]["app"]
    expect(metadata, rules, "unclassified_crate")
    rules = copy.deepcopy(policy)
    rules["crates"]["ghost"] = rules["crates"]["base"]
    expect(metadata, rules, "stale_crate")
    rules = copy.deepcopy(policy)
    rules["crates"]["app"]["normal"] = []
    rules["exceptions"] = [{"from": "app", "to": "base", "kind": "normal", "reason": "Compatibility"}]
    expect(metadata, rules)
    rules["exceptions"][0]["reason"] = ""
    expect(metadata, rules, "invalid_exception")
    rules["exceptions"][0].update({"from": "base", "to": "app", "reason": "Compatibility"})
    expect(metadata, rules, "stale_exception")
    data = copy.deepcopy(metadata)
    data["packages"][0]["dependencies"] = [{"name": "app", "kind": "dev"}]
    rules = copy.deepcopy(policy)
    rules["crates"]["base"]["dev"] = ["app"]
    expect(data, rules)
    data["packages"][0]["dependencies"][0]["kind"] = None
    expect(data, rules, "forbidden_dependency")
    return {"passed": True, "self_test_cases": cases}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--json", action="store_true", help="Emit structured diagnostics")
    parser.add_argument("--self-test", action="store_true", help="Run isolated positive/negative controls")
    args = parser.parse_args()
    try:
        if args.self_test:
            result = self_test()
        else:
            output = subprocess.run(
                ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked", "--offline"],
                cwd=ROOT, capture_output=True, text=True, check=True,
            )
            result = check(json.loads(output.stdout), json.loads((ROOT / "docs/architecture.json").read_text()))
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        detail = error.stderr if isinstance(error, subprocess.CalledProcessError) else str(error)
        result = {"passed": False, "diagnostics": [{"code": "check_failed", "message": detail}]}
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        print("Architecture check: " + ("PASS" if result["passed"] else "FAIL"))
        for diagnostic in result.get("diagnostics", []):
            print(f"{diagnostic['code']}: {diagnostic['message']}")
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
