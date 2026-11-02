#![cfg(feature = "native")]
//! Actual integer enlargement of host pixels, including switching a retained texture.
use engine_render::SceneRenderer;
use serde_json::Value;
#[test]
fn bitmap_overlay_nearest_preserves_blocks_and_legacy_linear_stays_available() {
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([8, 4])).unwrap();
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_ui_overlay(2, 1, &[0, 0, 0, 255, 255, 255, 255, 255])
        .unwrap();
    renderer.draw_entities(&[], &[]).unwrap();
    let linear = renderer.capture_rgba().unwrap();
    assert!(
        linear.rgba[3 * 4] > 0 && linear.rgba[3 * 4] < 255,
        "Legacy overlay filtering should interpolate the seam"
    );
    renderer.set_ui_overlay_nearest(true);
    renderer.draw_entities(&[], &[]).unwrap();
    let nearest = renderer.capture_rgba().unwrap();
    for (index, pixel) in nearest.rgba.as_chunks::<4>().0.iter().enumerate() {
        let expected = if index % 8 < 4 { 0 } else { 255 };
        assert_eq!(&pixel[..3], &[expected; 3]);
        assert_eq!(pixel[3], 255);
    }
    let caps: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps["ui_overlay_filter"], "nearest");
    renderer.set_ui_overlay_nearest(false);
    renderer.draw_entities(&[], &[]).unwrap();
    assert_eq!(renderer.capture_rgba().unwrap().rgba, linear.rgba);
    renderer.clear_ui_overlay();
    let caps: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps["ui_overlay_filter"], "linear");
}
