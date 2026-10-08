"""Reusable Signal Run emitter presets; game code supplies each burst position."""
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
                "rate_per_second": 0, "space": "world", "dimension": "billboard",
                **settings,
            },
        },
    }


PRESETS = {
    "30000000-0000-4000-8000-000000000990": emitter(
        "Pulse impact sparks", 990, blend="additive", lifetime_ticks=[18, 36],
        velocity_min=[-3.5, -0.5, -3.5], velocity_max=[3.5, 4, 3.5],
        acceleration=[0, -6, 0],
        size=[{"time": 0, "value": 0.13}, {"time": 1, "value": 0.025}],
        color=[{"time": 0, "value": [0.3, 0.85, 1, 1]},
               {"time": 0.4, "value": [0.1, 0.6, 1, 0.8]},
               {"time": 1, "value": [0.05, 0.25, 1, 0]}],
    ),
    "30000000-0000-4000-8000-000000000991": emitter(
        "Ground movement dust", 991, blend="alpha", lifetime_ticks=[20, 40],
        position_min=[-0.15, 0.04, -0.15], position_max=[0.15, 0.08, 0.15],
        velocity_min=[-0.6, 0.2, -0.6], velocity_max=[0.6, 0.7, 0.6],
        acceleration=[0, 0.3, 0],
        size=[{"time": 0, "value": 0.09}, {"time": 1, "value": 0.4}],
        color=[{"time": 0, "value": [0.55, 0.68, 0.72, 0.35]},
               {"time": 1, "value": [0.55, 0.68, 0.72, 0]}],
    ),
    "30000000-0000-4000-8000-000000000992": emitter(
        "Relay restoration burst", 992, blend="additive", lifetime_ticks=[36, 72],
        position_min=[-0.45, 0, -0.45], position_max=[0.45, 0.4, 0.45],
        velocity_min=[-1.2, 0.8, -1.2], velocity_max=[1.2, 3, 1.2],
        acceleration=[0, -0.3, 0],
        size=[{"time": 0, "value": 0.09}, {"time": 0.3, "value": 0.16},
              {"time": 1, "value": 0.02}],
        color=[{"time": 0, "value": [0.2, 1, 0.8, 1]},
               {"time": 1, "value": [0.1, 0.8, 1, 0]}],
    ),
}


def install_effects(scene):
    scene["entities"].update(copy.deepcopy(PRESETS))
