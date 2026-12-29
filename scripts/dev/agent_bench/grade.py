"""Private, independent native checks for the scripted development tasks. Python 3.11+."""
from copy import deepcopy
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import tomllib

from challenges import DESIGN, SCENE

STATE = "/resources/engine.script_state@1/"
GLOBALS = STATE + "globals/"
CLEAN = {"op": "eq", "path": STATE + "last_errors", "value": []}
DIRECTIONS = {"move_left", "move_right", "move_up", "move_down"}


def read(path):
    return json.loads(path.read_text())


def require(ok, message):
    if not ok:
        raise ValueError(message)


def actors(scene):
    return {e["label"]: e["components"] for e in scene["entities"].values()}


def check_edits(task, base, source):
    before, after = read(base / SCENE), read(source / SCENE)
    old, new = actors(before), actors(after)
    if task == "recover":
        old["Ferry"]["engine.script@1"]["source"] = new["Ferry"]["engine.script@1"]["source"]
    if task == "level":
        for n in ("Prism_3", "Prism_4"):
            was = old[n]["engine.transform3d@1"]["translation"]
            now = new[n]["engine.transform3d@1"]["translation"]
            for i in (0, 2):
                require(2 <= abs(now[i]) <= 6 and was[i] * now[i] > 0, f"{n} placement")
                was[i] = now[i]
    if task in ("level", "recover", "dodge"):
        require(before == after, "unauthorized scene changes")
    if task in ("pulse", "shield") or task in DESIGN:
        bindings = [b for e in new.values() for b in e.get("engine.input_map@1", {}).get("bindings", [])]
        keys = {(b["action"], b["code"]) for b in bindings
                if b["kind"] == "keyboard" and b.get("value", 1) > 0}
        if task in ("pulse", "tempo"):
            actual = sorted(f"{code} → {action}" for action, code in keys if code in ("Space", "KeyR"))
            require({("tap", "Space"), ("restart", "KeyR")} <= keys,
                    f"expected Space → tap and KeyR → restart, found {actual}")
        else:
            if task == "shield":
                require({("shield", "KeyQ"), ("shield", "KeyE")} <= keys, "missing shield keys")
            if task == "lantern":
                require(("lantern", "Space") in keys, "missing lantern key")
            camera = "Pond camera" if task == "lantern" else "Arena Director"
            original = old[camera]["engine.input_map@1"]["bindings"]
            for b in original:
                require(b in bindings, "existing input binding changed")
            if task == "hunter":
                require(all(b in original for b in bindings), "unexpected new controls")


def tests(task, base, source):
    old, new = (tomllib.loads((p / "engine.toml").read_text()) for p in (base, source))
    prior, current = old.pop("tests"), new.pop("tests")
    if task in ("pulse", "tempo"):
        old.pop("name")
        new.pop("name")
        prior = []
    require(old == new and new["runtime"] == "scripted" and new["entry_scene"] == SCENE,
            "unexpected manifest changes")
    require(isinstance(current, list) and len(current) == len(set(current)) <= 40, "test list")
    require(set(prior) <= set(current), "original tests unregistered")
    require(list((source / "scenes").iterdir()) == [source / SCENE], "expected one scene")
    added = []
    for name in current:
        require(name == "tests/" + Path(name).name and name.endswith(".json"), "unexpected test path")
        if name in prior:
            require((source / name).read_bytes() == (base / name).read_bytes(), f"changed {name}")
        else:
            tape = read(source / name)
            require(tape.get("path") == SCENE and 0 < tape["ticks"] <= 10000, "invalid test scope")
            require(not any(k in tape for k in ("playtest", "device_inputs")), "use logical input")
            added.append(tape)
    return added


def frames(tape):
    result = []
    for f in tape.get("actions", []):
        require(not f.get("messages"), "messages are not player input")
        hold = f.get("hold", 1)
        require(0 < hold <= tape["ticks"] - len(result), "hold length")
        result.extend([{k: v for k, v in f["actions"].items() if v != 0}] * hold)
    return result + [{}] * (tape["ticks"] - len(result))


def tape_for(steps, seed=319, checkpoint=None):
    count = sum(n for _, n in steps)
    tape = {"path": SCENE, "ticks": count, "seed": seed, "assertions": [CLEAN],
            "actions": [{"actions": {a: 1 for a in keys.split()}, "hold": n} for keys, n in steps]}
    if count > 1:
        tape["checkpoint_at"] = checkpoint if checkpoint is not None else count // 2
    return tape


def asserts(tape, key, value):
    return any(a.get("op") == "eq" and a.get("path") == GLOBALS + key and a.get("value") == value
               for a in tape.get("assertions", []))


def hud(snapshot):
    return [ui.get("text") for actor in snapshot["scene"]["entities"].values()
            if (ui := actor["components"].get("engine.ui@1")) and ui.get("visible", True)
            and ui.get("kind") == "text" and ui.get("text")]


class Judge:
    def __init__(self, kiln, project):
        self.kiln, self.project = kiln, project
        self.checks, self.failures, self.replays = [], {}, []
        self.measures = {}

    def check(self, name, fn):
        try:
            fn()
            self.checks.append(name)
        except (ValueError, TypeError, KeyError, OSError, IndexError, subprocess.TimeoutExpired) as exc:
            self.failures[name] = str(exc)[:480]

    def run(self, tape=None, project=None):
        args = [self.kiln, "scenario" if tape else "test", "--project", project or self.project,
                "--compact-json" if tape else "--compact"]
        if tape:
            args.extend(["--request", "-"])
        proc = subprocess.run(args, capture_output=True, text=True, timeout=90,
                              input=json.dumps(tape) if tape else None)
        data = json.loads(proc.stdout)
        require(data.get("ok"), str(data.get("error"))[:420])
        r = data["result"]
        if proc.returncode or r.get("passed") is not True or r.get("fault"):
            failed = [a for a in r.get("assertions", r.get("cases", [])) if a.get("passed") is not True]
            raise ValueError(str(r.get("fault") or failed or "unsuccessful run")[:400])
        if tape:
            require(r["tick"] == tape["ticks"], "short replay")
            if "checkpoint_at" in tape:
                require(r["continuation"]["passed"] is True and
                        r["continuation"]["restored_snapshot"] == r["snapshot"], "checkpoint mismatch")
            require(r["snapshot"]["resources"]["engine.script_state@1"]["last_errors"] == [],
                    "script errors")
        return r

    def probe(self, label, tape, expected, project=None):
        r = self.run(tape, project)
        snap = r["snapshot"]
        if project is None:
            # Controls may reuse and edit the input list after this probe.
            self.replays.append({"label": label, "request": deepcopy(tape), "hash": r["state_hash"]})
        state = snap["resources"]["engine.script_state@1"]["globals"]
        diff = {k: [v, state.get(k)] for k, v in expected.items()
                if state.get(k) != v or type(state.get(k)) is not type(v)}
        require(not diff, f"expected vs actual {diff}")
        return snap

    def cases(self, cases):
        for label, steps, expected, at in cases:
            self.check(label, lambda: self.probe(label, tape_for(steps, checkpoint=at), expected))


def pulse(judge):
    def result(hits, misses, status="playing"):
        return dict(hits=hits, misses=misses, status=status)

    win = [("", 20), ("tap", 1), ("", 68), ("tap", 1), ("", 50), ("tap", 1)]
    loss = [("tap", 1), ("", 28), ("tap", 1), ("tap", 1), ("", 1), ("tap", 1)]
    judge.cases([
        ("idle", [("", 175)], result(0, 0), 42),
        ("early press held across window", [("", 19), ("tap", 75)], result(0, 1), 20),
        ("first and last valid, one award", [("", 20), ("tap", 1), ("", 8), ("tap", 1)], result(1, 0), 26),
        ("first late press", [("", 30), ("tap", 1)], result(0, 1), 30),
        ("win and lock", win + [("", 10), ("tap", 1)], result(3, 0, "won"), 89),
        ("loss and lock", loss + [("", 47), ("tap", 1)], result(1, 2, "lost"), 31),
        ("restart priority and held restart", win + [("restart tap", 1), ("restart", 19),
                                                       ("restart tap", 1)], result(1, 0), 142),
    ])

    def display():
        views = [hud(judge.run(tape_for(seq))["snapshot"]) for seq in [[("", 2)], win, loss]]
        require(all(views) and len({tuple(x) for x in views}) == 3, "missing distinct terminal HUD text")
    judge.check("HUD reflects terminal states", display)


def shield(judge):
    def timers(uses, left, wait):
        return dict(shields_used=uses, shield_left=left, shield_wait=wait)

    press = [("shield", 1)]
    hazard = [("move_up", 15)]
    judge.cases([
        ("idle", [("", 60)], timers(0, 0, 0), None),
        ("activation", press, timers(1, 18, 90), None),
        ("last protected input", press + [("", 17)], timers(1, 1, 73), 1),
        ("first exposed input", press + [("", 18)], timers(1, 0, 72), 18),
        ("early press not queued", press + [("", 88), ("shield", 3)], timers(1, 0, 0), 90),
        ("ready exactly on time", press + [("", 89)] + press, timers(2, 18, 90), 90),
        ("hold across restore", [("shield", 190)], timers(1, 0, 0), 89),
        ("unprotected damage", hazard + [("", 92)], {"hp": 2}, 98),
        ("protected contact", hazard + [("", 74)] + press + [("", 17)], {"hp": 3}, 95),
        ("expired contact", hazard + [("", 73)] + press + [("", 18)], {"hp": 2}, 97),
        ("dash still collects", [("move_right dash shield", 2), ("move_right", 19)],
         {"dash_count": 1, "prisms_collected": 1, "shields_used": 1}, 1),
    ])

    def display():
        cold, warm = (hud(judge.run(tape_for([(a, 1), ("", 31)]))["snapshot"]) for a in ("", "shield"))
        require(warm and cold != warm, "no cooldown change on HUD")
    judge.check("HUD reflects cooldown", display)


def recover(judge):
    approach = [("move_right", 52), ("move_up", 54)]
    judge.cases([
        ("passenger at risk", [("move_right", 52), ("move_up", 53)],
         dict(carrying=3, f3=1, scares=0), 75),
        ("exact loss", approach, dict(carrying=0, f3=0, scares=1, delivered=0), 105),
        ("recollect", approach + [("move_down", 10)], dict(carrying=3, f3=1, scares=1, delivered=0), 106),
        ("deliver after loss", approach + [("move_down", 54), ("move_left", 52)],
         dict(carrying=0, f3=2, scares=1, delivered=1), 116),
    ])


def regression(task, judge, added, base):
    """Rebuild a clean player-input tape. Do not trust reported scores or agent-supplied checks alone."""
    if task in ("pulse", "tempo"):
        for status in ("won", "lost"):
            require(any(asserts(t, "status", status) for t in added), f"missing {status} assertion")
        return
    notes = []
    for original in added:
        try:
            tape = {k: deepcopy(original[k]) for k in ("ticks", "actions", "path")}
            tape.update(seed=541, assertions=[CLEAN], checkpoint_at=tape["ticks"] // 2)
            inputs = frames(tape)
            if task == "dodge":
                reference = frames(read(base / "tests/scare.scenario.json"))
                require(inputs[:105] == reference[:105] and len(inputs) > 105 and inputs[105] != reference[105],
                        "not the last safe decision")
                require(all(row.keys() <= DIRECTIONS for row in inputs), "steering only")
                require(asserts(original, "delivered", 1) and asserts(original, "scares", 0), "missing outcomes")
                tape["checkpoint_at"] = 105
                judge.probe("safe delivery", tape, dict(scares=0, delivered=1, f3=2, carrying=0))
                delayed = dict(tape, actions=[{"actions": a} for a in inputs[:105] + [reference[105]] + inputs[106:]])
                judge.probe("one input late", delayed, {"scares": 1})
            if task in ("level", "hunter", "lantern"):
                require(asserts(original, "status", "won"), "no win assertion")
                extra = "lantern" if task == "lantern" else "dash"
                require(all(row.keys() <= DIRECTIONS | {extra} and all(v == 1 for v in row.values())
                            for row in inputs), "non-keyboard tape")
            if task == "lantern":
                require(asserts(original, "scares", 0), "no zero scares assertion")
                won = judge.probe("safe night crossing", tape, dict(status="won", delivered=3, scares=0))
                require(won["resources"]["engine.script_state@1"]["globals"]["wards"] >= 1, "no deflection")
                for action in tape["actions"]:
                    action["actions"].pop("lantern", None)
                bare = judge.probe("same trip unlit", tape, {})
                require(bare["resources"]["engine.script_state@1"]["globals"]["scares"] > 0,
                        "the same route is safe without light")
            if task in ("level", "hunter"):
                judge.probe("ordinary win", tape, dict(status="won", score=1000, prisms_collected=5))
            if task == "level":
                broken = judge.probe("original layout", tape, {}, base)
                require(broken["resources"]["engine.script_state@1"]["globals"]["status"] != "won",
                        "unchanged game also won")
            if task == "recover":
                fixed = judge.probe("recovery evidence", tape, {})
                state = fixed["resources"]["engine.script_state@1"]["globals"]
                require(state["scares"] >= 1 and state["f3"] in (1, 2), "no recovery in final state")
                broken = judge.probe("original bug", tape, {}, base)
                was = broken["resources"]["engine.script_state@1"]["globals"]
                require(was["scares"] >= 1 and was["f3"] == 1 and was["carrying"] != 3 and
                        (state["carrying"] == 3 or state["f3"] == 2), "did not expose the passenger bug")
                require(any(a.get("path", "").startswith(GLOBALS) and a.get("op") == "eq" and
                            a["path"][len(GLOBALS):] in ("carrying", "f3", "delivered") and
                            was.get(a["path"][len(GLOBALS):]) != a["value"] for a in original["assertions"]),
                        "no recovery assertion that fails before the repair")
            if task == "shield":
                require(asserts(original, "hp", 3), "no full HP assertion")
                judge.probe("shield demonstration", tape, dict(hp=3))
                for action in tape["actions"]:
                    action["actions"].pop("shield", None)
                exposed = judge.probe("same route unshielded", tape, {})
                require(exposed["resources"]["engine.script_state@1"]["globals"]["hp"] < 3,
                        "unshielded route never took damage")
            return
        except (ValueError, TypeError, KeyError, IndexError) as exc:
            notes.append(str(exc))
    raise ValueError(" | ".join(notes) or "no new registered test")


def score(kiln, fixture, job, details):
    task = details["task"]
    with tempfile.TemporaryDirectory(prefix="kiln-judge-") as tmp:
        project = Path(tmp) / "game"
        base = Path(tmp) / "control"
        shutil.copytree(job / "submission", project)
        shutil.copytree(fixture, base)
        judge = Judge(kiln, project)

        def budget():
            agent = read(job / "agent/run.json")
            require(not agent["timed_out"], "time limit")
            require(not agent["exit_code"] and not details["runner_exit"], "agent run failed")
            require(details["tools_intact"], "tool changes")
            require(not details["extra_files"], f"out of scope files {details['extra_files']}")

        def guard():
            calls = [json.loads(line) for line in (job / "calls.jsonl").read_text().splitlines()]
            require(any(c["command"] in ("set", "apply", "transact") and c.get("ok")
                        and "--dry-run" not in c["flags"] for c in calls), "no observed guarded write")

        judge.check("within budget and scope", budget)
        if task != "dodge":
            judge.check("guarded edit observed", guard)
        added = []
        judge.check("manifest and original tests", lambda: added.extend(tests(task, base, project)))
        judge.check("scene constraints and controls", lambda: check_edits(task, base, project))
        if "manifest and original tests" not in judge.failures:
            judge.check("registered tests pass", judge.run)
            if task in ("pulse", "shield", "recover"):
                {"pulse": pulse, "shield": shield, "recover": recover}[task](judge)
            if task in DESIGN:
                from design import evaluate
                evaluate(task, judge, base, added)
            if task != "remix":
                judge.check("effective new regression", lambda: regression(task, judge, added, base))
        return {"passed": not judge.failures, "checks": judge.checks, "failures": judge.failures,
                "replays": judge.replays, "measures": judge.measures}
