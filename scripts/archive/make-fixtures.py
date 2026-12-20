#!/usr/bin/env python3
"""Rebuild the engine's authored mesh fixture and physics workshop scene."""
import hashlib, json, math, struct, uuid
from pathlib import Path
ROOT=Path(__file__).resolve().parent.parent
positions=[]; indices=[]
# A reusable bevelled octagonal column, built as a real indexed mesh.
for y,r in [(0,.65),(.12,.8),(.28,.8),(.4,.57),(1.7,.57),(1.82,.8),(1.98,.8),(2.1,.65)]:
    for i in range(8):
        a=2*math.pi*i/8;positions.append([math.cos(a)*r,y,math.sin(a)*r])
for layer in range(7):
    for i in range(8):
        a=layer*8+i;b=layer*8+(i+1)%8;c=(layer+1)*8+(i+1)%8;d=(layer+1)*8+i
        indices += [a,c,b,a,d,c]
for i in range(1,7): indices += [0,i+1,i,56,56+i,56+i+1]
buffer=b''.join(struct.pack('<3f',*p) for p in positions)
index_offset=len(buffer);buffer+=b''.join(struct.pack('<H',i) for i in indices)
while len(buffer)%4:buffer+=b'\0'
minp=[min(p[i] for p in positions)for i in range(3)];maxp=[max(p[i]for p in positions)for i in range(3)]
doc={"asset":{"version":"2.0","generator":"Engine Studio authored fixture"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"name":"Workshop column assembly","children":[1,2,3]},{"name":"Main shaft","mesh":0},{"name":"Signal cap","mesh":1,"translation":[0,2.16,0],"scale":[.68,.16,.68]},{"name":"Base","mesh":0,"translation":[0,-.18,0],"scale":[1.22,.1,1.22]}],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1,"material":0}]},{"primitives":[{"attributes":{"POSITION":0},"indices":1,"material":1}]}],"materials":[{"name":"Brushed graphite","pbrMetallicRoughness":{"baseColorFactor":[.28,.38,.51,1],"metallicFactor":.7,"roughnessFactor":.3}},{"name":"Copper signal ring","pbrMetallicRoughness":{"baseColorFactor":[.95,.55,.19,1],"metallicFactor":.55,"roughnessFactor":.25}}],"buffers":[{"byteLength":len(buffer)}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":index_offset},{"buffer":0,"byteOffset":index_offset,"byteLength":len(indices)*2}],"accessors":[{"bufferView":0,"componentType":5126,"count":len(positions),"type":"VEC3","min":minp,"max":maxp},{"bufferView":1,"componentType":5123,"count":len(indices),"type":"SCALAR"}]}
encoded=json.dumps(doc,separators=(',',':')).encode()
while len(encoded)%4:encoded+=b' '
glb=b'glTF'+struct.pack('<II',2,12+8+len(encoded)+8+len(buffer))+struct.pack('<I',len(encoded))+b'JSON'+encoded+struct.pack('<I',len(buffer))+b'BIN\0'+buffer
asset_id=hashlib.sha256(glb).hexdigest();(ROOT/'assets').mkdir(exist_ok=True);(ROOT/'assets'/f'{asset_id}.glb').write_bytes(glb)
ns=uuid.UUID('938d06ea-fc61-4c49-a539-2b2c700bdb91');entities={}
def entity(label,p=(0,0,0),s=(1,1,1),color=(.3,.45,.65),shape='box',physics=None,restitution=.25,rotation=(0,0,0,1),parent=None,mesh=False):
    eid=str(uuid.uuid5(ns,label));components={'engine.transform3d@1':{'translation':list(p),'rotation':list(rotation),'scale':list(s)}}
    if mesh:components['engine.mesh@1']={'asset':asset_id}
    else:components['engine.shape@1']={'kind':shape,'color':list(color)}
    if physics:
        components['engine.rigid_body@1']={'kind':physics,'mass':1,'restitution':restitution,'friction':.65,'velocity':[0,0,0],'gravity_scale':1}
        components['engine.collider@1']={'shape':shape,'sensor':False}
    entities[eid]={'label':label,'parent':parent,'components':components};return eid
entity('Workshop foundation',(0,-.6,0),(30,1.2,22),(.12,.18,.27),physics='fixed')
entity('Lower plinth',(0,-1.35,0),(32,.4,24),(.07,.11,.17))
# Architectural rails make imported assets and dynamic bodies readable in the scene.
for x in [-13,13]:
    entity(f'Side rail {x}',(x,.4,0),(.35,.8,20),(.24,.32,.44),physics='fixed')
for z in [-9.8,9.8]:
    entity(f'End rail {z}',(0,.4,z),(26,.8,.35),(.24,.32,.44),physics='fixed')
for x in [-11,-3,5,11]:
    entity(f'Imported column {x}',(x,0,-8),(1,1.6,1),mesh=True)
    entity(f'Column collision {x}',(x,1.25,-8),(.9,2.5,.9),(.22,.3,.4),physics='fixed')
# Presentation-only plates. Each is an ordinary authored entity.
for x in [-10,-6,-2,2,6,10]:
    entity(f'Floor joint {x}',(x,.008,0),(.025,.01,19),(.25,.34,.43))
for z in [-6,-2,2,6]:entity(f'Cross joint {z}',(0,.008,z),(25,.01,.025),(.25,.34,.43))
# Rigid-body stack, with room to fall and settle.
colors=[(.22,.56,.73),(.33,.69,.66),(.87,.51,.24)]
for layer in range(4):
    for x in range(3):
        entity(f'Stack {layer+1}.{x+1}',(-7+x*1.12,.65+layer*1.17,-2),(.98,1,.98),colors[layer%3],physics='dynamic')
# A rotated static ramp and physically bouncing spheres.
a=-.22
entity('Inclined ramp',(5,1.1,-2),(8,.45,3),(.37,.43,.52),physics='fixed',rotation=(0,0,math.sin(a/2),math.cos(a/2)))
for i in range(5):
    eid=entity(f'Copper sphere {i+1}',(2+i*.6,3.1+i*.82,-2),(.9,.9,.9),(.92,.51,.2),shape='sphere',physics='dynamic',restitution=.65)
    entities[eid]['components']['engine.material@1']={'color':[.92,.51,.2],'roughness':.23,'metallic':.68}
# A stable set of domino bodies waiting for a authored velocity impulse.
for i in range(9):
    eid=entity(f'Domino {i+1}',(-7+i*1.1,1.2,5),(.25,2.4,.8),(.57,.65,.78),physics='dynamic')
    if i==0:entities[eid]['components']['engine.rigid_body@1']['velocity']=[3,0,0]
# A visual child follows a dynamic rigid body through the generic hierarchy.
anchor=entity('Moving assembly', (7,4,5),(1.7,1,1.7),(.24,.5,.61),physics='dynamic')
entity('Assembly marker',(0,.7,0),(.2,.5,.2),(.94,.64,.26),parent=anchor)
scene={'schema_version':1,'id':str(uuid.uuid5(ns,'physics-workshop')),'label':'Physics Workshop','entities':dict(sorted(entities.items()))}
(ROOT/'examples/physics.scene.json').write_text(json.dumps(scene,indent=2)+'\n')
print(json.dumps({'asset_id':asset_id,'asset_bytes':len(glb),'scene_entities':len(entities),'rigid_bodies':sum('engine.rigid_body@1'in e['components']for e in entities.values())}))
