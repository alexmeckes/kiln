"""Signal Run art choices. Engine import and skinning contain no asset-specific rules.

CesiumMan supplies one locomotion clip. Idle holds its authored rest pose; jump
and pulse are original pose clips on the imported joints, not additional glTF clips.
"""
import math
from animation_content import install_controller

RIG = "30000000-0000-4000-8000-000000000002"
OFFSET = "30000000-0000-4000-8000-000000000006"
PLAYER = "30000000-0000-4000-8000-000000000001"
CAMERA = "30000000-0000-4000-8000-000000000003"


def multiply_quaternion(a, b):
    x, y, z, w = a
    u, v, t, s = b
    q = [w*u+x*s+y*t-z*v, w*v-x*t+y*s+z*u,
         w*t+x*v-y*u+z*s, w*s-x*u-y*v-z*t]
    length = math.sqrt(sum(value*value for value in q))
    return [value/length for value in q]


def install_character(client, scene):
    """Prepare imported data publicly, then compose it into the pending scene."""
    asset = client.tool("engine_asset_import", {"path":"content/character/CesiumMan.glb"})["asset_id"]
    inspection = client.tool("engine_character", {"request":{"operation":"inspect","asset_id":asset}})
    bounds = inspection["summary"]["rest_bounds"]
    art_scale = 1.8 / (bounds["max"][1] - bounds["min"][1])
    prepared = client.tool("engine_character", {"request":{
        "operation":"prepare","asset_id":asset,"root_id":RIG,
        "transform":{"translation":[0,0.05,12],"rotation":[0,0,0,1],"scale":[art_scale]*3},
        "clips":{"idle":{"source":None,"looped":True},
                 "run":{"source":"animation_0","looped":True},
                 "jump":{"source":None,"looped":False},
                 "pulse":{"source":None,"looped":False}},
        "autoplay":"idle",
    }})
    entities = scene["entities"]
    descendants = {RIG}
    while True:
        children = {key for key,value in entities.items() if value.get("parent") in descendants}
        if children.issubset(descendants):
            break
        descendants.update(children)
    for key in descendants:
        entities.pop(key, None)
    fragment = prepared["entities"]
    # Rest-pose bounds align feet without changing any collider. Source node
    # transforms remain intact; the extra art anchor is an authored transform.
    for value in fragment.values():
        if value.get("parent") == RIG:
            value["parent"] = OFFSET
    fragment[OFFSET] = {"label":"Character feet alignment","parent":RIG,"components":{
        "engine.transform3d@1":{"translation":[0,-bounds["min"][1],0],"rotation":[0,0,0,1],"scale":[1,1,1]}}}
    components = fragment[RIG]["components"]
    clips = components["engine.rig@1"]["clips"]
    nodes = {node["name"]:node for node in inspection["nodes"]}

    def pose_track(name, angle, duration):
        node = nodes[name]
        rest = node["local"]["rotation"]
        target = multiply_quaternion(rest,[0,math.sin(angle/2),0,math.cos(angle/2)])
        return {"joint":f"node_{node['index']}","property":"rotation","keys":[
            {"tick":0,"value":target},{"tick":duration,"value":target}]}

    clips["jump"].update(duration_ticks=30,tracks=[
        pose_track("leg_joint_R_1",0.45,30),pose_track("leg_joint_L_1",0.45,30),
        pose_track("Skeleton_arm_joint_R",-0.45,30),pose_track("Skeleton_arm_joint_L__4_",-0.45,30)])
    clips["pulse"].update(duration_ticks=12,tracks=[
        pose_track("Skeleton_arm_joint_R",-1.2,12),pose_track("Skeleton_arm_joint_L__4_",-1.2,12)],
        markers=[{"tick":1,"name":"pulse"}])
    components["engine.animation_parameters@1"] = {"values":{"motion":"idle"}}
    components["engine.animation_machine@1"] = {
        "initial":"idle","states":{name:{"clip":name} for name in ["idle","run","jump","pulse"]},
        "blend_ticks":6,"transitions":[{"from":"*","to":name,"priority":priority,
            "conditions":[{"parameter":"motion","op":"eq","value":name}]}
            for priority,name in enumerate(["idle","run","jump","pulse"])]}
    fragment[RIG]["label"] = "Courier · imported Cesium Man"
    entities.update(fragment)
    install_controller(entities)
    entities[CAMERA]["components"]["engine.follow_camera@1"]["obstruction"] = {
        "radius":0.2,"margin":0.08,"min_distance":0.2,"exclude":[PLAYER]}
    return {"asset_id":asset,"source_clip":"animation_0","art_scale":art_scale,
            "idle_jump_pulse":"authored poses on imported hierarchy"}
