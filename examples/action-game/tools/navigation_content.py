"""Explicit walkable surfaces and game navigation policy for Signal Run.

These recipes describe floor geometry, not render meshes. Static cover is cut by
engine preparation; capsule clearance and portal generation stay in Rust.
The main mission's jump gap and discrete stairs remain disconnected for walking
agents. Its real sloped ramp connects ground and the upper terrace.
"""
import copy
import uuid

from author_scene import character, entity, uid

MESH = uid(970)
DEMO_ACTOR = uid(980)
DEMO_BARRIER = uid(982)
PROFILE = {"radius": 0.5, "height": 1.9, "max_slope_degrees": 45.0}
NAMESPACE = uuid.UUID("913a1f93-0f44-4dd8-971c-2e9d67086859")


def stable_id(name):
    return str(uuid.uuid5(NAMESPACE, name))


def surface(name, minimum, maximum, elevation=(0, 0, 0)):
    return stable_id(name), {"min": list(minimum), "max": list(maximum),
                             "elevation": list(elevation)}


def floor_pieces(name, minimum, maximum, holes=()):
    """Partition authored floor support around terrain footprints exactly.

No radius arithmetic occurs here. Adjacent pieces remain raw connected source
surfaces; preparation erodes external edges and solid blockers for PROFILE.
"""
    xs = sorted({minimum[0], maximum[0], *[x for hole in holes for x in [hole[0], hole[2]]]})
    zs = sorted({minimum[1], maximum[1], *[z for hole in holes for z in [hole[1], hole[3]]]})
    pieces = {}
    for xi, (left, right) in enumerate(zip(xs, xs[1:])):
        for zi, (near, far) in enumerate(zip(zs, zs[1:])):
            x, z = (left + right) * 0.5, (near + far) * 0.5
            if not (minimum[0] <= x <= maximum[0] and minimum[1] <= z <= maximum[1]):
                continue
            if any(x0 < x < x1 and z0 < z < z1 for x0, z0, x1, z1 in holes):
                continue
            key, value = surface(f"{name}/{xi}/{zi}", [left, near], [right, far])
            pieces[key] = value
    return pieces


def blocker_from_entity(entity_id, definition):
    transform = definition["components"]["engine.transform3d@1"]
    if definition.get("parent") or transform["rotation"] != [0, 0, 0, 1]:
        raise ValueError(f"Navigation recipe requires explicit world-aligned obstacle {entity_id}")
    center, size = transform["translation"], transform["scale"]
    return stable_id("obstacle/" + entity_id), {
        "min": [center[axis] - size[axis] * 0.5 for axis in range(3)],
        "max": [center[axis] + size[axis] * 0.5 for axis in range(3)],
    }


def recipe_for_scene(scene, kind):
    entities = scene["entities"]
    if kind == "main":
        surfaces = floor_pieces("district/south", [-10.75, -4], [10.75, 14], [
            [4, -4, 10, 1],       # Terrace support replaces the floor beneath it.
            [5, 1, 9, 6],         # Actual ramp support replaces its underlying floor.
            [-0.25, -2.5, 3.75, -0.5],  # Discrete risers are not walkable nav surfaces.
        ])
        surfaces.update(dict([surface("district/north", [-10.75, -18], [10.75, -6]),
                              surface("district/terrace", [4, -4], [10, 1], [2, 0, 0]),
                              surface("district/ramp", [5, 1], [9, 6], [2, 0, -0.4])]))
        blockers = dict(blocker_from_entity(uid(number), entities[uid(number)]) for number in range(50, 55))
    elif kind == "relay-yard":
        surfaces = dict([surface("yard/floor", [-10.75, -10.75], [10.75, 10.75])])
        blockers = dict(blocker_from_entity(uid(number), entities[uid(number)]) for number in range(40, 44))
    elif kind == "hub":
        surfaces = dict([surface("hub/floor", [-8.8, -8.8], [8.8, 8.8])])
        blockers = dict(blocker_from_entity(uid(number), entities[uid(number)]) for number in [41, 42, 51, 52])
    elif kind == "navigation":
        surfaces = dict([surface("demo/floor", [-8, -8], [8, 8]),
                         surface("demo/island", [12, -2], [16, 2])])
        blockers = dict([blocker_from_entity(uid(981), entities[uid(981)])])
    else:
        raise ValueError(f"Unknown navigation fixture {kind}")
    return {"profile": copy.deepcopy(PROFILE), "surfaces": surfaces, "blockers": blockers}


def follower(destination=None, speed=2.5):
    return {"mesh": MESH, "destination": destination, "speed": speed,
            "arrival_radius": 0.2, "projection_distance": 2.5,
            "blocked_ticks": 20, "replan_interval": 20, "max_replans": 2,
            "enabled": True, "excluded_regions": []}


def install_navigation(scene, mesh, kind):
    scene["entities"][MESH] = {"label": "Prepared walkable navigation surfaces", "parent": None,
                               "components": {"engine.navigation_mesh@1": mesh}}
    if kind not in ["main", "relay-yard"]:
        return
    paths = ([[-8.5, 2, -5.5, 2], [2, 2, 3, 3], [-2, -9, -2, -12], [3, -15, 6.5, -15]]
             if kind == "main" else [[-5, 1, -5, 3], [5, 1, 5, 3], [-4, -5, -2, -5], [2, -5, 4, -5]])
    for index, (x0, z0, x1, z1) in enumerate(paths):
        components = scene["entities"][uid(200 + index)]["components"]
        y = components["signal.drone@1"]["home"][1]
        components["engine.character_motion@1"] = {}
        components["engine.navigation_agent@1"] = follower()
        components["signal.drone_navigation@1"] = {
            "patrol": [[x0, y, z0], [x1, y, z1]], "patrol_speed": 1.5,
            "pursuit_speed": 2.5, "detection_radius": 9.0, "arrival_radius": 0.75,
        }
        for name in ["engine.navigation_agent_state@1", "signal.drone_navigation_state@1"]:
            components.pop(name, None)


def demo_scene(scene_id):
    entities = {
        uid(10): entity("Navigation floor", [0, -0.5, 0], [16, 1, 16], [0.16, 0.24, 0.3], physical=True),
        uid(11): entity("Disconnected island", [14, -0.5, 0], [4, 1, 4], [0.36, 0.24, 0.25], physical=True),
        uid(981): entity("Fixed route obstacle", [0, 1, 0], [1, 2, 8], [0.21, 0.39, 0.58], physical=True),
        DEMO_BARRIER: entity("Toggle corridor blocker", [-3.5, 12, -4.85], [9, 2, 0.4], [0.8, 0.27, 0.17], physical=True),
        DEMO_ACTOR: character("Navigation capsule", [-5, 0.95, 0]),
        uid(983): entity("Reachable destination", [5, 0.03, -5], [1, 0.05, 1], [0.2, 0.95, 0.6]),
        uid(984): entity("Unreachable destination", [14, 0.03, 0], [1, 0.05, 1], [0.95, 0.36, 0.22]),
        uid(985): entity("Home destination", [-5, 0.03, 0], [1, 0.05, 1], [0.2, 0.75, 0.95]),
    }
    components = entities[DEMO_ACTOR]["components"]
    components["engine.material@1"]["color"] = [0.35, 0.95, 0.7]
    components["engine.character_motion@1"] = {}
    components["engine.navigation_agent@1"] = follower(speed=4.0)
    components["signal.navigation_demo@1"] = {"detour": [5, 0, -5], "unreachable": [14, 0, 0],
                                               "home": [-5, 0, 0], "barrier": DEMO_BARRIER}
    entities[uid(3)] = entity("Navigation overview", shape=None)
    entities[uid(3)]["components"]["engine.follow_camera@1"] = {
        "target": uid(986), "offset": [0, 0, 0], "distance": 24, "yaw": 0, "pitch": 0.9,
        "min_pitch": 0.15, "max_pitch": 1.2, "follow_factor": 1, "orbit_speed": 0.03,
        "yaw_action": "orbit", "pitch_action": None, "fov_y": 0.9,
        "near": 0.05, "far": 160, "enabled": True,
    }
    entities[uid(986)] = entity("Overview target", [3.5, 0, -1], shape=None)
    entities[uid(5)] = {"label": "Navigation controls", "parent": None, "components": {
        "engine.input_map@1": {"bindings": [
            {"kind": "keyboard", "code": code, "action": action, "value": value}
            for code, action, value in [("Digit1", "nav_detour", 1), ("Digit2", "nav_unreachable", 1),
                                        ("Digit3", "nav_return", 1), ("KeyB", "nav_block", 1),
                                        ("KeyQ", "orbit", -1), ("KeyE", "orbit", 1)]
        ]}}}
    for number, title, text, field, y in [
        (990, "Navigation demonstration", "NAVIGATION / DETOUR COURSE", None, 16),
        (991, "Navigation controls", "1 detour · 2 disconnected island · 3 return · B block corridor · Q/E camera", None, 52),
        (992, "Follower status", "", "route", 92),
        (993, "Movement receipt", "", "motion", 126),
    ]:
        entities[uid(number)] = {"label": title, "parent": None, "components": {"engine.ui@1": {
            "kind": "text", "text": text, "rect": [16, y, 1200, 32], "anchor": "top_left",
            "font_size": 20 if number == 990 else 14, "color": [0.92, 0.98, 1, 1],
            "background": [0.025, 0.045, 0.065, 0.9], "visible": True, "z_index": 10,
            "fit_viewport": True, "action": None,
            "binding": {"resource": "signal.navigation_readout@1", "pointer": "/" + field,
                        "format": "{value}"} if field else None,
        }}}
    return {"schema_version": 1, "id": scene_id, "label": "Signal Run · navigation detour course", "entities": entities}
