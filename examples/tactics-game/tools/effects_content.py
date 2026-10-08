"""Reusable XY emitters for existing combat and between-mission healing."""
import copy


def emitter(label, seed, **settings):
    return {
        "label": label,
        "parent": None,
        "components": {
            "engine.transform3d@1": {
                "translation": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1],
            },
            "engine.particle_emitter@1": {
                "capacity": 256, "seed": seed, "autoplay": False,
                "rate_per_second": 0, "space": "world", "dimension": "xy", "layer": 6,
                **settings,
            },
        },
    }


PRESETS = {
    "20000000-0000-4000-8000-000000000990": emitter(
        "Tactical attack sparks", 1990, blend="additive", lifetime_ticks=[14, 28],
        velocity_min=[-1.8, -1.8, 0], velocity_max=[1.8, 1.8, 0],
        acceleration=[0, 0, 0],
        size=[{"time": 0, "value": 0.12}, {"time": 1, "value": 0.015}],
        color=[{"time": 0, "value": [1, 0.9, 0.3, 1]},
               {"time": 1, "value": [1, 0.35, 0.1, 0]}],
    ),
    "20000000-0000-4000-8000-000000000991": emitter(
        "Squad restoration motes", 1991, blend="alpha", lifetime_ticks=[36, 72],
        position_min=[-0.4, -0.35, 0], position_max=[0.4, 0.15, 0],
        velocity_min=[-0.25, 0.3, 0], velocity_max=[0.25, 1.1, 0],
        acceleration=[0, 0.2, 0],
        size=[{"time": 0, "value": 0.1}, {"time": 0.25, "value": 0.16},
              {"time": 1, "value": 0.02}],
        color=[{"time": 0, "value": [0.25, 1, 0.55, 0.9]},
               {"time": 1, "value": [0.45, 1, 0.85, 0]}],
    ),
}


def install_effects(scene):
    scene["entities"].update(copy.deepcopy(PRESETS))
