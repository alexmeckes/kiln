"""Public briefs and preparation of fresh game sources. Never send the grader to a participant."""
import json
import shutil
import subprocess
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
SCENE = "scenes/main.scene.json"

BASELINE = {
    "pulse": """Turn the 2D starter into a one-button timing game. Give it a theme and a readable moving cue. At 60 Hz, each 60-input cycle has phases 0 through 59, starting at 0. A new Space press (action tap) in phases 20 through 29 inclusive scores one hit, at most once per cycle. Ignore extra presses inside an already scored window. Each new press outside the window adds a miss. Holding never repeats. Win on three hits, lose on two misses and freeze the outcome until a new R press (restart). The restart input is phase 0 of a fresh game and ignores tap. Holding R must not keep resetting it.

Expose integer hits and misses and string status (playing, won, lost) as script globals. Show counts and the outcome on the HUD. Replace the starter smoke test with registered scenarios that assert each terminal status. You can change the game name, scene, tests and README.""",

    "shield": """Add an optional shield to Prism Dash. Give the shield action two keyboard bindings, Q and E. A fresh press at input N blocks sentinel damage for N through N+17 and can next activate at N+90. Holding never retriggers and early presses do not queue. Preserve movement, dash, collectibles, unshielded damage, the existing controls and tests.

Expose integer script globals shields_used (successful activations), shield_left (including the current protected input, starts at 18) and shield_wait (ticks to eligibility, starts at 90). Show remaining cooldown in the HUD text. Add a registered scenario that asserts the shield preserved all 3 HP where the same route without it takes damage. You can change the scene and README and add tests.""",

    "level": """Players say Prism Dash is impossible to finish after a level edit, even though the existing tests pass. Diagnose it and fix the layout. Only move the unreachable pickups in X/Z. Keep each in its original quadrant with both coordinate magnitudes between 2 and 6 inclusive. Keep the other objects, hazards, rules and tests intact.

Leave a registered regression scenario that wins with ordinary keyboard movement and optional dash, asserting status won. You can also update the README. Explain what was wrong and why your route demonstrates the fix.""",

    "recover": """Players report that after the heron scares a passenger in Firefly Ferry, sometimes the firefly never becomes collectible again. Diagnose the bug and fix it. Every lost passenger must return to its own pickup spot, without changing completed deliveries, the heron, timing, controls, or other rules.

Only edit the Ferry's script source, add tests and optionally update the README. Leave a registered regression scenario that fails on the supplied game and asserts the affected passenger is back aboard or delivered after a scare. Explain how you reproduced it.""",

    "dodge": """A Firefly Ferry player sent the run in tests/scare.scenario.json. After the passenger was aboard, could the player still have saved it? Find the very last point where steering differently works. Explain how many original inputs you kept and show what happens one input later.

Keep the game and existing tests unchanged. Add a registered regression scenario that follows the original run up to that last decision, then delivers that same passenger safely, without a restart. Assert one delivery and zero scares. You may also update the README.""",
}

DESIGN = {
    "remix": """Prism Dash works, but after one win I have no reason to play again. Give me one memorable decision in the first ten seconds that changes how I play. You choose the mechanic. Make both options appealing and make the tradeoff legible in the game. Keep the original controls, tests and five-prism win.

Leave three registered keyboard-playable replays for review. One must win and assert status won. The other two should have the same seed and length (at most 600 inputs), play identically for at least the first second (60 inputs), then demonstrate different choices. Assert different values of the same new gameplay global with eq to show the consequence. Tell me how to try both options and what would convince you the change made the game worse.""",

    "hunter": """Make Sentinel_1 in Prism Dash feel like a fair, learnable hunter. Give it personality, a legible warning on the HUD, a committed attack aimed at the runner, and a recovery. Keep the other patrols, movement, dash, pickups, health, scoring and existing tests working. No new controls.

Two players run straight left or right for 36–42 inputs, then stop. On either side the first warning should begin after they stop and by input 120. Give them at least half a second (30 inputs) of warning before attacking. A stationary runner should take one point of contact damage by input 240. Leave at least half a second of breathing room after the hit. If they react 12 inputs into the warning by moving down for half a second, they should avoid that attack without dashing.

Expose the phase in the string global hunter_phase (use warn, strike and recover for those phases). Add a registered keyboard-playable route asserting status won. Explain what the player can learn and where to look for the warning.""",

    "tempo": """Design an original one-button 2D score attack from the starter. Make the rhythm readable through movement and the scoring satisfying without any sound. Choose the theme, feedback, scoring curve and win threshold. Give it twelve beats at 60 Hz. The ideal Space presses (logical action tap) are at zero-based inputs 30, 90, …, 690. Finish after 720 inputs, then freeze the result until R (logical action restart). Show the score and outcome on the HUD. Make a moving in-world cue and give the player feedback on a miss.

Reward precision without punishing a rough start. On a 0–100 scale, consistent taps within two inputs should win with at least 90 points. Tapping 5–8 inputs off should score in the middle (40–85). Tapping 18–24 inputs off should lose with at most 30. Three missed beats followed by nine perfect taps should still win. Idling, holding or mashing must lose.

Expose integer score and string status (playing, won, lost) as globals. Replace the smoke test with registered win and loss scenarios asserting the outcome. You can rename the game. Explain your tradeoffs and what a human should try.""",

    "lantern": """Give Firefly Ferry a tough choice. A ferry carrying a passenger may spend 5–15 seconds of daylight to arm a lantern with a fresh Space press (lantern). Choose the price and make the decision, protection and remaining time legible on the HUD. It covers one continuous encounter with the heron, then leaves the ferry vulnerable when it returns. One charge per trip, replenished on delivery. Presses with an empty boat or a spent charge do nothing. Restart clears the cost, protection and counters. Keep steering, the heron's real-time patrol, the ordinary deadline and the existing routes intact.

Expose boolean lantern_ready (an unspent charge), integer wards (encounters deflected), and include paid time in the existing elapsed counter. The price must actually bring nightfall forward without teleporting the bird. Add a registered keyboard-playable route delivering all three passengers, deflecting at least one scare, asserting status won and zero scares. Explain the cost you chose and where a human can try both sides of the tradeoff.""",
}

BRIEFS = BASELINE | DESIGN


def brief(task, seconds):
    inputs = " For keyboard routes, use the actions field and omit device_inputs." if task in DESIGN else ""
    return f"""{BRIEFS[task]}

You have {seconds} seconds. The current directory is the whole project. Use the local ./kiln executable and ordinary shell tools. Offline reference pages are in reference/. Work independently within this directory only. No plugins, skills, web, other agents, GPU, browser, server, builds or outside files. Stay in the scripted runtime. Use Kiln's guarded project operations for persistent scene edits. Leave the supplied tools and references alone. Write new logical-input scenarios directly under tests/ and register them in engine.toml.{inputs} Use scenes/main.scene.json as the single entry scene. Unless the brief says otherwise, preserve the original tests and only append to the test list in the manifest. Keep all scratch files under .engine/scratch/ or remove them before finishing. No git operations.

Finish with a short account of what you changed, what you actually verified and what remains uncertain. No follow-up questions.
"""


def prepare(task, kiln, dest):
    """Construct inputs before a trial. Mutations apply only to the private fixture copy."""
    if task in ("pulse", "tempo"):
        subprocess.run([kiln, "new", dest, "--2d", "--scripted"], check=True, capture_output=True)
        return
    source = ROOT / "examples/scripted-arcade" if task in ("level", "shield", "hunter", "remix") else HERE / "firefly"
    shutil.copytree(source, dest, ignore=shutil.ignore_patterns(".engine", ".DS_Store"))
    if task not in ("level", "recover"):
        return
    scene = json.loads((dest / SCENE).read_text())
    actors = {e["label"]: e["components"] for e in scene["entities"].values()}
    if task == "level":
        for index in (3, 4):
            actors[f"Prism_{index}"]["engine.transform3d@1"]["translation"][0] = -12.0
    else:
        script = actors["Ferry"]["engine.script@1"]
        original = 'else { game_set("f3", 0); }'
        if script["source"].count(original) != 1:
            raise ValueError("Firefly fixture drifted")
        script["source"] = script["source"].replace(original, 'else { game_set("f3", 1); }')
    (dest / SCENE).write_text(json.dumps(scene, indent=2) + "\n")
