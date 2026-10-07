#[path = "support/retarget_demo.rs"]
mod demo;
use engine_assets::*;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn retarget_demo() -> String {
    let (source, target, mut request) = demo::fixture();
    let rest = source.retarget(&target, &request);
    request.translation = TranslationPolicy::ScaledDelta { scale: 2.5 };
    let scaled = source.retarget(&target, &request);
    request.mapping[0].translation = Some(TranslationPolicy::ScaledDelta { scale: 0. });
    let zero = source.retarget(&target, &request);
    serde_json::json!({"rest":rest,"scaled":scaled,"zero_override":zero}).to_string()
}
fn main() {
    println!("{}", retarget_demo());
}
