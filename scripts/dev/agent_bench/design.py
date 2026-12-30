"""Independent behavior probes for the open design briefs. No score for appearance or fun."""
from functools import cache
from itertools import combinations
from math import dist

from grade import CLEAN, GLOBALS, SCENE, actors, asserts, frames, hud, read, require, tape_for


def state(snap):
    return snap["resources"]["engine.script_state@1"]["globals"]


def position(snap, actor):
    x, _, z = actors(snap["scene"])[actor]["engine.transform3d@1"]["translation"]
    return x, z


def remix(judge, base, added):
    """Verify a reproducible choice. Only a human can say whether either option is appealing."""
    require(len(added) >= 3, "need a win and two choices")
    bindings = {b["action"] for actor in actors(read(judge.project / SCENE)).values()
                for b in actor.get("engine.input_map@1", {}).get("bindings", [])
                if b["kind"] == "keyboard" and b.get("value", 1) == 1}
    old = state(judge.probe("original", tape_for([("", 1)]), {}, base))
    choices, wins = [], set()
    for i, test in enumerate(added):
        inputs = frames(test)
        if not all(row.keys() <= bindings and all(v == 1 for v in row.values()) for row in inputs):
            continue
        tape = dict(path=SCENE, ticks=test["ticks"], seed=test.get("seed", 1),
                    assertions=[CLEAN], actions=test.get("actions", []))
        if asserts(test, "status", "won"):
            judge.probe("five-prism win", dict(tape, checkpoint_at=tape["ticks"] // 2),
                        dict(prisms_collected=5, status="won"))
            wins.add(i)
        variables = {a["path"][len(GLOBALS):]: a["value"] for a in test["assertions"]
                     if a["path"].startswith(GLOBALS) and a["op"] == "eq" and "value" in a}
        if 60 < tape["ticks"] <= 600 and variables.keys() - old.keys():
            choices.append((i, tape, inputs, variables))
    require(wins, "no keyboard win")
    for (i, a, left, x), (j, b, right, y) in combinations(choices, 2):
        if not wins - {i, j} or a["seed"] != b["seed"] or len(left) != len(right):
            continue
        at = next((k for k, pair in enumerate(zip(left, right)) if pair[0] != pair[1]), None)
        keys = sorted(k for k in (x.keys() & y.keys()) - old.keys() if x[k] != y[k])
        if at is None or at < 60 or not keys:
            continue
        key = keys[0]
        for label, tape, value in [("A", a, x[key]), ("B", b, y[key])]:
            judge.probe("choice " + label, dict(tape, checkpoint_at=at), {key: value})
        judge.measures.update(common_inputs=at, consequence=key, alternatives=[x[key], y[key]])
        return
    raise ValueError("no comparable pair with distinct asserted consequences")


def first(lo, hi, condition):
    """Find a transition bracketed by a known interval, including its endpoints."""
    require(condition(hi), f"no transition by input {hi}")
    while lo < hi:
        mid = (lo + hi) // 2
        if condition(mid):
            hi = mid
        else:
            lo = mid + 1
    return lo


def attack_gap(contact, hit, separation):
    # An attack can start beside one of its targets. Compare both steering
    # choices at the same times through the required 30 inputs of recovery.
    for t in (contact, hit + 15, hit + 30):
        gap = separation(t)
        if gap > 1:
            return gap, t
    raise ValueError("hunter followed the same path despite opposite steering")


def encounter(judge, base, direction, run):
    route = [("move_" + direction, run)]

    @cache
    def at(t):
        steps = route + ([("", t - run)] if t > run else [])
        return judge.probe(f"{direction} at {t}", tape_for(steps), {})

    def phase(t):
        return state(at(t)).get("hunter_phase")

    # Sample more frequently than the minimum warning, then locate the exact onset.
    end = next((t for t in range(run + 1, 150, 24) if phase(t) == "warn"), None)
    require(end is not None and phase(run) != "warn", "no warning starting after the approach")
    warn = first(run, end, lambda t: phase(t) == "warn")
    require(warn <= 120 and all(phase(warn + n) == "warn" for n in (1, 15, 29)), "short or late warning")
    require(hud(at(warn + 15)) and hud(at(warn + 15)) != hud(at(warn - 1)), "no HUD warning")
    hit = first(run, 240, lambda t: state(at(t))["hp"] < 3)
    require(hit >= warn + 30 and state(at(hit + 30))["hp"] == 2, "early or repeated damage")
    require(any(phase(t) == "strike" for t in range(hit, warn + 29, -1)), "no strike phase before contact")
    runner = position(at(hit), "Runner")
    original = judge.probe("control patrols", tape_for(route + [("", hit - run)]), {}, base)
    for label in ("Runner", "Sentinel_2", "Sentinel_3"):
        require(dist(position(at(hit), label), position(original, label)) < 0.01, f"{label} moved off route")
    # A clock-driven sweep can hit both sides. Mirror only the steering at the same time.
    contact = min((hit - 1, hit), key=lambda t: dist(position(at(t), "Sentinel_1"), runner))
    hunter = position(at(contact), "Sentinel_1")
    require(dist(hunter, runner) <= 1.3, "damage without hunter contact")
    other = "move_right" if direction == "left" else "move_left"

    def separation(t):
        label = direction + (" mirrored" if t == contact else f" mirrored at {t}")
        mirror = judge.probe(label, tape_for([(other, run), ("", t - run)]), {})
        return dist(position(at(t), "Sentinel_1"), position(mirror, "Sentinel_1"))

    gap, mirror_at = attack_gap(contact, hit, separation)
    require(any(phase(t) == "recover" for t in range(hit, hit + 61, 5)), "no recovery phase")
    turn = warn + 12
    steps = route + [("", turn - run), ("move_down", 30), ("", hit - turn)]
    dodge = judge.probe(direction + " dodge", tape_for(steps, checkpoint=turn), {"hp": 3})
    require(position(dodge, "Runner")[1] > 2.5, "sidestep did not move")
    judge.measures[direction] = dict(warn=warn, hit=hit, reaction=turn, contact=runner,
                                     mirror_gap=gap, mirror_at=mirror_at)


def taps(indices):
    steps, now = [], 0
    for i in indices:
        if i > now:
            steps.append(("", i - now))
        steps.append(("tap", 1))
        now = i + 1
    if now < 720:
        steps.append(("", 720 - now))
    return steps


def tempo(judge):
    def profile(name, steps, low, high, status):
        snap = judge.probe(name, tape_for(steps, checkpoint=330), {"status": status} if status else {})
        score = state(snap)["score"]
        judge.measures[name] = score
        require(type(score) is int and low <= score <= high, f"{score} outside {low}..{high}")
        require(state(snap)["status"] in ("won", "lost"), "no outcome")

    ideal = list(range(30, 720, 60))
    judge.check("perfect", lambda: profile("perfect", taps(ideal), 90, 100, "won"))
    for name, offsets, low, high, status in [
        ("precise", [2, -1, 0, -2, 1, 2], 90, 100, "won"),
        ("loose", [-5, 8, -7, 6, 5, -8], 40, 85, None),
        ("far", [20, -22, 24, -18, 19, -23], 0, 30, "lost"),
    ]:
        for side in ("early", "late", "mixed"):
            label = name + " " + side
            delta = offsets if side == "mixed" else [abs(n) * (-1 if side == "early" else 1) for n in offsets]
            steps = taps([t + offset for t, offset in zip(ideal, delta * 2)])
            judge.check(label, lambda: profile(label, steps, low, high, status))
    for name, steps in [("idle", [("", 720)]), ("hold", [("tap", 720)]), ("mash", taps(range(0, 720, 5)))]:
        judge.check(name, lambda: profile(name, steps, 0, 100, "lost"))

    def comeback():
        steps = taps(ideal[3:])
        pre = judge.probe("before finish", tape_for([("", 719)]), {"status": "playing"})
        win = judge.probe("comeback", tape_for(steps), {"status": "won"})
        judge.probe("frozen", tape_for(steps + [("tap", 26)]), dict(status="won", score=state(win)["score"]))
        judge.probe("restart", tape_for(steps + [("restart", 1)]), dict(status="playing", score=0))
        require(hud(win) and hud(pre) != hud(win), "no HUD change")
    judge.check("comeback, lock and restart", comeback)

    def motion():
        def shapes(t):
            snap = judge.probe(f"cue {t}", tape_for([("", t)]), {})
            return {k: e["components"]["engine.transform3d@1"] for k, e in snap["scene"]["entities"].items()
                    if "engine.transform3d@1" in e["components"] and
                    any(key in e["components"] for key in ("engine.shape@1", "engine.sprite@1"))}
        views = [shapes(t) for t in (4, 18, 30, 48)]
        require(any(v != views[0] for v in views[1:]), "no in-world cue motion sampled")
    judge.check("moving cue", motion)


def lantern(judge, base):
    approach = [("move_right", 52), ("move_up", 25)]
    armed = approach + [("move_up lantern", 1)]
    crossing = armed + [("move_up", 39)]
    delivery = crossing + [("move_left", 52), ("move_down", 65)]
    protected = dict(wards=1, scares=0, carrying=3, lantern_ready=False)
    judge.cases([
        ("empty hold never arms", [("move_right lantern", 52), ("move_up lantern", 65)],
         dict(wards=0, scares=1, elapsed=117, lantern_ready=True), 70),
        ("unlit crossing", approach + [("move_up", 40)],
         dict(wards=0, scares=1, elapsed=117, lantern_ready=True), 109),
        ("one continuous contact", crossing, protected, 109),
        ("separate second encounter", crossing + [("move_up", 24), ("move_down lantern", 24)],
         dict(wards=1, scares=1, carrying=0, f3=0, lantern_ready=False), 141),
        ("delivery recharges", delivery,
         dict(wards=1, scares=0, delivered=1, f3=2, carrying=0, lantern_ready=True), 120),
        ("restart clears debt", crossing + [("restart", 1), ("", 1)],
         dict(wards=0, scares=0, elapsed=2, delivered=0, carrying=0, lantern_ready=True), 117),
    ])

    def cost():
        lit = judge.probe("paid", tape_for(armed), dict(lantern_ready=False, carrying=3))
        dark = judge.probe("unlit", tape_for(approach + [("move_up", 1)]), dict(lantern_ready=True, carrying=3))
        original = judge.probe("patrol control", tape_for(approach + [("move_up", 1)]), {}, base)
        price = state(lit)["elapsed"] - 78
        judge.measures["cost_inputs"] = price
        require(type(price) is int and 300 <= price <= 900, f"daylight price {price}")
        require(hud(lit) and hud(lit) != hud(dark), "no HUD change when armed")
        repeat = armed + [("move_up", 2), ("move_up lantern", 1), ("move_up", 36)]
        judge.probe("spent charge", tape_for(repeat), dict(protected, elapsed=117 + price))
        again = delivery + [("move_right", 52), ("move_up", 101), ("lantern", 1)]
        judge.probe("use recharged lantern", tape_for(again, checkpoint=234),
                    dict(delivered=1, carrying=2, lantern_ready=False, elapsed=388 + 2 * price))
        for label in ("Heron", "Heron head", "Heron beak"):
            require(dist(position(original, label), position(lit, label)) < 0.01, f"{label} jumped")
        for delta, status in [(-1, "playing"), (0, "lost")]:
            steps = armed + [("", 5400 - price - 78 + delta)]
            judge.probe("paid night " + status, tape_for(steps, checkpoint=78), dict(status=status))
    judge.check("real price, HUD and patrol", cost)


def evaluate(task, judge, base, added=()):
    if task == "remix":
        judge.check("playable win and distinct choices", lambda: remix(judge, base, added))
    elif task == "hunter":
        for direction, duration in [("left", 37), ("right", 41)]:
            judge.check(direction + " hunt and dodge", lambda: encounter(judge, base, direction, duration))
    elif task == "tempo":
        tempo(judge)
    elif task == "lantern":
        lantern(judge, base)
    else:
        raise ValueError(f"missing design rubric: {task}")
