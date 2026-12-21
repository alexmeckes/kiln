#![allow(dead_code)]
use serde_json::{Value, json};

pub struct Fixture {
    pub document: Value,
    pub binary: Vec<u8>,
}
impl Fixture {
    pub fn new() -> Self {
        let mut fixture = Self {
            document: json!({
                "asset":{"version":"2.0"},
                "scene":0,
                "scenes":[{"nodes":[0,1]}],
                "nodes":[
                    {"name":"Mesh","mesh":0,"skin":0,"translation":[5,0,0]},
                    {"name":"Root","children":[2]},
                    {"name":"Tip","translation":[0,1,0]}
                ],
                "skins":[{"name":"Two joints","joints":[1,2],"skeleton":1}],
                "meshes":[{"primitives":[{"attributes":{},"mode":4}]}],
                "buffers":[{"byteLength":0}],"bufferViews":[],"accessors":[]
            }),
            binary: Vec::new(),
        };
        let p = fixture.floats(&[0., 0., 0., 1., 0., 0., 0., 1., 0.], 3, "VEC3");
        fixture.document["accessors"][p]["min"] = json!([0, 0, 0]);
        fixture.document["accessors"][p]["max"] = json!([1, 1, 0]);
        let n = fixture.floats(&[0., 0., 1., 0., 0., 1., 0., 0., 1.], 3, "VEC3");
        let j = fixture.accessor(vec![0; 12], 3, "VEC4", 5121);
        let w = fixture.floats(&[1., 0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 0.], 3, "VEC4");
        fixture.document["meshes"][0]["primitives"][0]["attributes"] =
            json!({"POSITION":p,"NORMAL":n,"JOINTS_0":j,"WEIGHTS_0":w});
        fixture
    }
    pub fn accessor(&mut self, bytes: Vec<u8>, count: usize, kind: &str, component: u32) -> usize {
        while !self.binary.len().is_multiple_of(4) {
            self.binary.push(0);
        }
        let views = self.document["bufferViews"].as_array_mut().unwrap();
        let view = views.len();
        views.push(json!({"buffer":0,"byteOffset":self.binary.len(),"byteLength":bytes.len()}));
        self.binary.extend(bytes);
        let accessors = self.document["accessors"].as_array_mut().unwrap();
        let index = accessors.len();
        accessors
            .push(json!({"bufferView":view,"componentType":component,"count":count,"type":kind}));
        index
    }
    pub fn floats(&mut self, values: &[f32], count: usize, kind: &str) -> usize {
        self.accessor(
            values.iter().flat_map(|v| v.to_le_bytes()).collect(),
            count,
            kind,
            5126,
        )
    }
    pub fn animation(
        &mut self,
        interpolation: &str,
        property: &str,
        times: &[f32],
        values: &[f32],
    ) {
        let input = self.floats(times, times.len(), "SCALAR");
        let size = if property == "rotation" { 4 } else { 3 };
        let output = self.floats(
            values,
            values.len() / size,
            if size == 4 { "VEC4" } else { "VEC3" },
        );
        self.document["animations"] = json!([{
            "name":"Clip","channels":[{"sampler":0,"target":{"node":2,"path":property}}],
            "samplers":[{"input":input,"output":output,"interpolation":interpolation}]
        }]);
    }
    pub fn bytes(mut self) -> Vec<u8> {
        self.document["buffers"][0]["byteLength"] = json!(self.binary.len());
        while !self.binary.len().is_multiple_of(4) {
            self.binary.push(0);
        }
        let mut json = serde_json::to_vec(&self.document).unwrap();
        while !json.len().is_multiple_of(4) {
            json.push(b' ');
        }
        let mut bytes = b"glTF".to_vec();
        bytes.extend(2u32.to_le_bytes());
        bytes.extend((28u32 + json.len() as u32 + self.binary.len() as u32).to_le_bytes());
        bytes.extend((json.len() as u32).to_le_bytes());
        bytes.extend(0x4e4f534au32.to_le_bytes());
        bytes.extend(json);
        bytes.extend((self.binary.len() as u32).to_le_bytes());
        bytes.extend(0x004e4942u32.to_le_bytes());
        bytes.extend(self.binary);
        bytes
    }
}
