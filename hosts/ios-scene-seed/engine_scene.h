/* C ABI of the Rust player for the scene shell (crates/engine_ios_scene).
 *
 * Every call comes from the main thread and returns quickly; none panics or throws
 * across the boundary. `host` is the opaque pointer engine_scene_start returned. */
#ifndef ENGINE_SCENE_H
#define ENGINE_SCENE_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Verify the package, restore the saved slot and admit the GPU, audio and UI devices
 * on the view's CAMetalLayer, which the shell keeps alive until after
 * engine_scene_lifecycle(host, 4). Sizes are drawable pixels; `scale` is pixels per
 * point. Returns NULL on failure after writing the error to mobile-report.json. */
void *_Nullable engine_scene_start(void *_Nonnull ca_metal_layer, uint32_t width_px,
                                   uint32_t height_px, double scale);

/* One CADisplayLink callback; timestamp_s is the link's monotonic time in seconds. */
void engine_scene_frame(void *_Nonnull host, double timestamp_s);

/* A new drawable size or scale. */
void engine_scene_resize(void *_Nonnull host, uint32_t width_px, uint32_t height_px,
                         double scale);

/* One touch change at (x_pt, y_pt), in points from the view's top-left corner.
 * phase: 0 began, 1 moved, 2 ended, 3 cancelled. `id` is stable while the touch lasts. */
void engine_scene_touch(void *_Nonnull host, uint64_t id, uint32_t phase, double x_pt,
                        double y_pt);

/* The view's safe-area insets in points. */
void engine_scene_safe_area(void *_Nonnull host, double top, double left, double bottom,
                            double right);

/* UIKit's memory warning. In the background the player releases its GPU and audio
 * devices; the next activation re-creates them. */
void engine_scene_memory_warning(void *_Nonnull host);

/* UIScene lifecycle: 0 will_resign_active, 1 did_enter_background, 2 will_enter_foreground,
 * 3 did_become_active, 4 did_disconnect. Event 4 saves and frees the host: the pointer is
 * invalid after the call. */
void engine_scene_lifecycle(void *_Nonnull host, uint32_t event);

#ifdef __cplusplus
}
#endif

#endif
