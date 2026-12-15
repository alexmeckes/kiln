//! Bounded raw-device tapes. Expansion happens before dispatch; mapping happens
//! against each runtime's current world at the input boundary, including restore.
use crate::{CliError, runtime_error};
use engine_core::{EngineWorld, InputState};
use engine_features::{InputMap, InputSample};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::json;
use std::io::Write;

fn encoded_len<T: Serialize>(value: &T) -> Result<usize, serde_json::Error> {
    struct Counter(usize);
    impl Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(bytes.len());
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    serde_json::to_writer(&mut counter, value)?;
    Ok(counter.0)
}

const MAX_FRAMES: usize = 100_000;
const MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    sample: InputSample,
    #[serde(default = "one")]
    hold: u32,
}
fn one() -> u32 {
    1
}

pub(super) fn deserialize<'de, D: Deserializer<'de>>(
    input: D,
) -> Result<Option<Vec<InputSample>>, D::Error> {
    let Some(frames) = Option::<Vec<Frame>>::deserialize(input)? else {
        return Ok(None);
    };
    let mut result = Vec::new();
    let mut bytes = 0usize;
    for frame in frames {
        if frame.hold == 0 || frame.hold as usize > MAX_FRAMES.saturating_sub(result.len()) {
            return Err(serde::de::Error::custom(
                "Device holds must be positive and expand to at most 100000 frames",
            ));
        }
        let first = validate_sample_bytes(&frame.sample).map_err(serde::de::Error::custom)?;
        let mut held = frame.sample.clone();
        // Motion and wheel are impulses, not held controls. Positions, buttons,
        // keys and gamepad axes retain their complete observed state.
        held.mouse_delta = [0.; 2];
        held.wheel = 0.;
        let rest = encoded_len(&held).map_err(serde::de::Error::custom)?;
        bytes = bytes
            .saturating_add(first)
            .saturating_add(rest.saturating_mul(frame.hold as usize - 1));
        if bytes > MAX_BYTES {
            return Err(serde::de::Error::custom(
                "Expanded device inputs exceed 16 MiB",
            ));
        }
        result.push(frame.sample);
        result.extend(std::iter::repeat_n(held, frame.hold as usize - 1));
    }
    Ok(Some(result))
}
pub(super) fn serialize<S: Serializer>(
    samples: &Option<Vec<InputSample>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct Sample<'a> {
        sample: &'a InputSample,
    }
    samples
        .as_ref()
        .map(|values| {
            values
                .iter()
                .map(|sample| Sample { sample })
                .collect::<Vec<_>>()
        })
        .serialize(serializer)
}
fn validate_sample_bytes(sample: &InputSample) -> Result<usize, String> {
    // Share the exact mapper admission contract without inventing dummy actions.
    engine_features::map_inputs(&[], sample)?;
    let bytes = encoded_len(sample).map_err(|e| e.to_string())?;
    if bytes > 64 * 1024 {
        return Err("Device input sample exceeds the native/Wasm 64 KiB limit".into());
    }
    Ok(bytes)
}
pub(crate) fn validate_tape(
    samples: Option<&[InputSample]>,
    actions: &[InputState],
    ticks: u32,
) -> Result<(), CliError> {
    let Some(samples) = samples else {
        return Ok(());
    };
    if !actions.is_empty() || samples.len() > ticks as usize || samples.len() > MAX_FRAMES {
        return Err(CliError::new(
            "invalid_device_inputs",
            "Device inputs replace actions and cannot exceed the scenario tick count",
            json!({}),
        ));
    }
    let mut bytes = 0usize;
    for sample in samples {
        let sample_bytes = validate_sample_bytes(sample)
            .map_err(|message| CliError::new("invalid_device_inputs", message, json!({})))?;
        bytes = bytes.saturating_add(sample_bytes);
        if bytes > MAX_BYTES {
            return Err(CliError::new(
                "invalid_device_inputs",
                "Expanded device inputs exceed 16 MiB",
                json!({}),
            ));
        }
    }
    Ok(())
}
pub(crate) fn input_at(
    world: &EngineWorld,
    samples: Option<&[InputSample]>,
    actions: &[InputState],
    index: usize,
) -> Result<InputState, CliError> {
    match samples {
        Some(samples) => {
            let default_sample;
            let sample = match samples.get(index) {
                Some(sample) => sample,
                None => {
                    default_sample = InputSample::default();
                    &default_sample
                }
            };
            if !world.has_component_type::<InputMap>() {
                return engine_features::map_inputs(&[], sample).map_err(runtime_error);
            }
            let maps: Vec<_> = world
                .iter::<InputMap>()
                .map(|(_, map)| map.clone())
                .collect();
            engine_features::map_inputs(&maps, sample).map_err(runtime_error)
        }
        None => Ok(actions.get(index).cloned().unwrap_or_default()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{project::Project, scenario::ScenarioRequest};
    use engine_core::{EngineBuilder, SystemDescriptor, TickContext};
    const ID: &str = "93000000-0000-4000-8000-000000000001";
    #[derive(Clone, Serialize, Deserialize)]
    struct Observations {
        inputs: Vec<[f32; 3]>,
    }
    fn application() -> Result<EngineBuilder, String> {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin)?;
        for name in ["move", "wheel", "aim"] {
            builder.register_action(name, "Fixture axis", -1., 1.)?;
        }
        builder.register_resource("fixture.device@1", Observations { inputs: vec![] }, |v| {
            if v.inputs.len() <= 32 {
                Ok(())
            } else {
                Err("Fixture input bound".into())
            }
        })?;
        builder.add_system(
            SystemDescriptor::new("fixture.record"),
            |world: &mut EngineWorld, tick: &TickContext| {
                let values = [
                    tick.input.action("move"),
                    tick.input.action("wheel"),
                    tick.input.action("aim"),
                ];
                let observations = world.resource_mut::<Observations>().unwrap();
                observations.inputs.push(values);
                if observations.inputs.len() == 2 {
                    // A saved continuation must map against its restored bindings,
                    // not use the initial scene map or a precomputed logical tape.
                    let map = world.get_mut::<InputMap>(ID).unwrap();
                    if let engine_features::InputBinding::Keyboard { value, .. } =
                        &mut map.bindings[0]
                    {
                        *value = -1.;
                    }
                }
                Ok(())
            },
        )?;
        Ok(builder)
    }
    fn request() -> serde_json::Value {
        json!({"path":"scene.json","ticks":5,"checkpoint_at":2,
        "device_inputs":[{"sample":{"keys":["KeyD"],"wheel":24.,
            "pointer_ray":{"origin":[5.,10.,0.],"direction":[0.,-1.,0.]}},"hold":4}],
        "assertions":[{"path":"/resources/fixture.device@1/inputs","op":"eq", "value":[
            [1.,0.24f32,0.5],[1.,0.,0.5],[-1.,0.,0.5],[-1.,0.,0.5],[0.,0.,0.]
        ]}]})
    }
    #[test]
    fn device_holds_are_bounded_and_dispatch_roundtrips_without_repeating_impulses() {
        let raw = request();
        let request: ScenarioRequest = serde_json::from_value(raw.clone()).unwrap();
        let tape = request.device_inputs.as_ref().unwrap();
        assert_eq!(tape.len(), 4);
        assert_eq!(tape[0].wheel, 24.);
        assert_eq!(tape[1].wheel, 0.);
        assert_eq!(tape[1].keys, tape[0].keys);
        assert_eq!(tape[1].pointer_ray, tape[0].pointer_ray);
        let transported: ScenarioRequest =
            serde_json::from_value(serde_json::to_value(&request).unwrap()).unwrap();
        assert_eq!(transported.device_inputs, request.device_inputs);
        for hold in [0, 100_001] {
            let mut invalid = raw.clone();
            invalid["device_inputs"][0]["hold"] = json!(hold);
            assert!(serde_json::from_value::<ScenarioRequest>(invalid).is_err());
        }
        let mut invalid = raw.clone();
        invalid["device_inputs"][0]["sample"]["pointer_ray"]["direction"] = json!([0., 0., 0.]);
        assert!(serde_json::from_value::<ScenarioRequest>(invalid).is_err());
        for extra in [
            json!({"actions":[{"actions":{}}]}),
            json!({"ticks":3}),
            json!({"playtest":{"pauses":[]}}),
        ] {
            let mut invalid = raw.clone();
            invalid
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            let request = serde_json::from_value(invalid).unwrap();
            assert!(crate::scenario::validate_request(&request).is_err());
        }
    }
    #[test]
    fn scenarios_profiles_workers_and_restore_map_current_bindings() {
        std::thread::spawn(|| {
            engine_runtime::install_application(application).unwrap();
            let scene = json!({"schema_version":1,"id":"93000000-0000-4000-8000-000000000000","label":"Device fixture", "entities":{
                ID:{"label":"Input","parent":null,"components":{"engine.input_map@1":{"bindings":[
                    {"kind":"keyboard","code":"KeyD","action":"move","value":1.},
                    {"kind":"mouse_axis","axis":"wheel","action":"wheel","sensitivity":0.01},
                    {"kind":"pointer_plane_axis","normal":[0,1,0],"offset":0,"axis":"x","action":"aim","min":-10,"max":10}
                ]}}}
            }});
            let temp = tempfile::tempdir().unwrap();
            std::fs::write(temp.path().join("scene.json"), scene.to_string()).unwrap();
            let project = Project::open(temp.path()).unwrap();
            let request: ScenarioRequest = serde_json::from_value(request()).unwrap();
            let result = project.scenario(request.clone()).unwrap();
            assert_eq!(result["passed"], true, "{result}");
            assert_eq!(result["continuation"]["passed"], true, "{result}");
            let profiled = project.profile(serde_json::from_value(json!({"scenario":request,"runs":1,"warmup_runs":0})).unwrap()).unwrap();
            assert_eq!(profiled["passed"], true, "{profiled}");
            let worker: crate::debug::types::WorkerRequest = serde_json::from_value(json!({
                "scene":scene,"seed":1,"checkpoint":null,"ticks":5,"actions":[],
                "device_inputs":request.device_inputs,"assertions":[],"watch":[],"replay_hashes":null,"baseline_hash":null
            })).unwrap();
            let output = crate::debug::worker::run(worker).unwrap();
            assert!(output.failure.is_none());
            assert_eq!(output.snapshot, result["snapshot"]);
        }).join().unwrap();
    }
}
