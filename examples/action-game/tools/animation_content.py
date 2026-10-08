"""Authored Signal Run graphs and timing cues; no runtime simulation lives here.

Walk and run are explicit timing variants of CesiumMan's one imported clip.
Jump, fall, landing and pulse remain original poses on the imported hierarchy.
"""
import copy

RIG = "30000000-0000-4000-8000-000000000002"


def retime_clip(source, duration):
    """Bake a bounded integer timing variant, retaining the endpoint once."""
    result = copy.deepcopy(source)
    previous_duration = source["duration_ticks"]
    result["duration_ticks"] = duration
    for track in result["tracks"]:
        keys = {}
        for key in track["keys"]:
            tick = key["tick"] * duration // previous_duration
            keys[tick] = {"tick": tick, "value": key["value"]}
        track["keys"] = [keys[tick] for tick in sorted(keys)]
    result["markers"] = []
    return result


def clip_graph(clip):
    return {"root": "clip", "autoplay": True,
            "nodes": {"clip": {"kind": "clip", "clip": clip}}}


def condition(parameter, value, op="eq"):
    return {"parameter": parameter, "op": op, "value": value}


def controller_definition():
    graphs = {name: clip_graph(name) for name in ["idle", "jump", "fall", "land", "pulse"]}
    graphs["movement"] = {
        "root": "movement", "autoplay": True,
        "nodes": {
            **{name: {"kind": "clip", "clip": name} for name in ["idle", "walk", "run"]},
            "movement": {"kind": "blend_1d", "parameter": "speed", "samples": [
                {"position": 0, "node": "idle"},
                {"position": 5, "node": "walk"},
                {"position": 9, "node": "run"},
            ]},
        },
    }
    states = {
        name: {"graph": name, "sync_groups": [],
               "events": {"kind": "leaf", "leaf": "clip"} if name in ["jump", "land", "pulse"] else {"kind": "none"}}
        for name in ["idle", "jump", "fall", "land", "pulse"]
    }
    for name, leader, follower in [("locomotion", "walk", "run"), ("sprint", "run", "walk")]:
        states[name] = {"graph": "movement",
                        "sync_groups": [{"leader": leader, "followers": [follower]}],
                        "events": {"kind": "leaf", "leaf": leader}}
    transitions = []

    def transition(target, priority, conditions, source="*", phase=None, blend=6):
        transitions.append({"from": source, "to": target, "priority": priority,
                            "conditions": conditions, "blend_ticks": blend,
                            "interruptible": True,
                            "sync": {"kind": "phase", "source_leaf": phase[0], "target_leaf": phase[1]}
                            if phase else {"kind": "restart"}})

    grounded = condition("grounded", True)
    airborne = condition("grounded", False)
    sprint = [grounded, condition("speed", 5.1, "gt")]
    moving = [grounded, condition("speed", 0.1, "gt")]
    transition("pulse", 100, [condition("pulse", True)], blend=3)
    transition("jump", 90, [airborne, condition("vertical_speed", 0, "gt")], blend=4)
    transition("fall", 80, [airborne, condition("vertical_speed", 0, "lte")])
    transition("land", 70, [grounded, condition("landing", True)], blend=3)
    transition("sprint", 60, sprint, source="locomotion", phase=("walk", "run"))
    transition("sprint", 59, sprint)
    transition("locomotion", 50, moving + [condition("speed", 5.1, "lte")],
               source="sprint", phase=("run", "walk"))
    transition("locomotion", 49, moving)
    transition("idle", 10, [grounded])
    return {"initial": "idle", "autoplay": True, "graphs": graphs,
            "states": states, "transitions": transitions}


def install_controller(entities):
    components = entities[RIG]["components"]
    rig = components["engine.rig@1"]
    clips = rig["clips"]
    # Keep the source clip so repeated migrations never retime an already-retimed
    # variant. Source node indices, joint names and skin palette order stay intact.
    clips.setdefault("imported_locomotion", copy.deepcopy(clips["run"]))
    clips["walk"] = retime_clip(clips["imported_locomotion"], 120)
    clips["run"] = retime_clip(clips["imported_locomotion"], 60)
    for name, left, right in [("walk", 30, 90), ("run", 15, 45)]:
        clips[name]["markers"] = [{"tick": left, "name": "step_left"},
                                   {"tick": right, "name": "step_right"}]
    clips["jump"]["markers"] = [{"tick": 1, "name": "takeoff"}]
    clips["fall"] = copy.deepcopy(clips["jump"])
    clips["fall"]["looped"] = True
    clips["fall"]["markers"] = []
    clips["land"] = retime_clip(clips["idle"], 10)
    clips["land"]["looped"] = False
    rests = {
        joint["name"]: joint["rest"]
        for entity in entities.values()
        if (joint := entity["components"].get("engine.joint@1")) and joint["rig"] == RIG
    }
    # Reuse the authored airborne brace at contact, then recover to local rest.
    # This is an explicit pose clip, not a procedural foot-contact solver.
    clips["land"]["tracks"] = [
        {"joint": track["joint"], "property": track["property"], "keys": [
            {"tick": 0, "value": track["keys"][0]["value"]},
            {"tick": 10, "value": rests[track["joint"]][track["property"]]},
        ]}
        for track in clips["jump"]["tracks"]
    ]
    clips["land"]["markers"] = [{"tick": 1, "name": "landing"}]
    rig["autoplay"] = None
    for name in ["engine.animation_machine@1", "engine.animation_machine_state@1",
                 "engine.rig_state@1", "engine.animation_blend_graph@1",
                 "engine.animation_blend_state@1", "engine.animation_controller_state@1"]:
        components.pop(name, None)
    components["engine.animation_parameters@1"] = {"values": {
        "motion": "idle", "speed": 0, "grounded": True,
        "vertical_speed": 0, "landing": False, "pulse": False,
    }}
    components["engine.animation_controller@1"] = controller_definition()
