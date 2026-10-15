use engine_assets::audio::{decode_compressed_audio, inspect_audio};
use sha2::{Digest, Sha256};
fn proof() -> serde_json::Value {
    let mut records = Vec::new();
    for bytes in [
        include_bytes!("../../../test-assets/audio-codecs/tone.mp3").as_slice(),
        include_bytes!("../../../test-assets/audio-codecs/tone.aac").as_slice(),
        include_bytes!("../../../test-assets/audio-codecs/tone.opus").as_slice(),
    ] {
        let info = inspect_audio(bytes).unwrap();
        let (decoded, samples) = decode_compressed_audio(bytes).unwrap();
        assert_eq!(info, decoded);
        let mut hash = Sha256::new();
        for sample in &samples {
            hash.update(sample.to_bits().to_le_bytes());
        }
        records.push(serde_json::json!({"metadata":info,"pcm_bits":samples.iter().map(|v|v.to_bits()).collect::<Vec<_>>(),"pcm_sha256":format!("{:x}",hash.finalize()),"encoded_sha256":format!("{:x}",Sha256::digest(bytes))}));
    }
    serde_json::json!({"ok":true,"codecs":records})
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_audio_codecs() -> String {
    proof().to_string()
}
fn main() {
    println!("{}", run_audio_codecs());
}
