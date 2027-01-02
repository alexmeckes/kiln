/*
 * engine_host.h: Engine Embedding ABI, version 1.
 *
 * Status: frozen v1, pending developer sign-off (U-04). This header is the
 * normative contract; docs/mobile-hosts.md ("Engine Embedding ABI") explains
 * every rule cited below as [A1], [T1], [L1], [B1] and so on. It is written by
 * hand, never generated: MobileCore's Rust ffi.rs mirrors it, and
 * hosts/abi/check_abi.py plus the Rust layout test keep the two identical
 * (hosts/abi/abi_symbols.txt, hosts/abi/layout.json).
 *
 * Platforms: LP64 only (arm64 iOS, arm64 Android, arm64/x86_64 macOS for the
 * embed driver). Every enum is 4 bytes and is passed as an unsigned 32-bit
 * integer; Rust receives it as u32 and validates it [A4].
 *
 * Threading [T1-T7]: every function except engine_host_abi_version,
 * engine_host_prepare and engine_host_last_error runs on the shell's engine
 * thread (the platform main thread). Every callback except `wake` is invoked
 * only from inside such a call, on that thread. Rust never re-enters the shell:
 * an ABI call made from inside a callback returns EH_BUSY.
 */
#ifndef ENGINE_HOST_H
#define ENGINE_HOST_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* The ABI version this header describes [A2]. */
#define ENGINE_HOST_ABI 1u

/* Opaque handle; at most one live handle per process [A6]. */
typedef struct EngineHost EngineHost;

/* Result of every call [A5]. Shells treat any other value as EH_ERR. */
typedef enum EhStatus {
    EH_OK = 0,           /* Done. */
    EH_ERR = 1,          /* Invalid argument or not valid in this state; nothing changed. */
    EH_BUSY = 2,         /* Re-entrant call or full inbound queue; nothing changed; re-post later. */
    EH_FAULTED = 3,      /* The handle is faulted or in recovery [F1]; nothing changed. */
    EH_ABI_MISMATCH = 4, /* EhConfig.abi or EhConfig.size differs from this library. */
    EH_WRONG_THREAD = 5  /* Called from a thread other than the engine thread [T2]. */
} EhStatus;

/* OS lifecycle state [L1]. Shells pass ACTIVE, INACTIVE or BACKGROUND;
 * OBSCURED is derived by MobileCore from provider overlays [L2], and passing
 * it returns EH_ERR. */
typedef enum EhLifecycle {
    EH_ACTIVE = 0,
    EH_INACTIVE = 1,
    EH_OBSCURED = 2,
    EH_BACKGROUND = 3
} EhLifecycle;

/* Surface handle kinds for engine_host_attach_surface [A8]. */
typedef enum EhSurfaceKind {
    EH_SURFACE_CA_METAL_LAYER = 1, /* handle: CAMetalLayer* (unretained; the view keeps it alive) */
    EH_SURFACE_ANDROID_WINDOW = 2, /* handle: ANativeWindow* (the caller holds one reference) */
    EH_SURFACE_HEADLESS = 3        /* handle: NULL; EH_PLATFORM_DESKTOP embed driver only */
} EhSurfaceKind;

typedef enum EhPlatform {
    EH_PLATFORM_IOS = 1,
    EH_PLATFORM_ANDROID = 2,
    EH_PLATFORM_DESKTOP = 3 /* the macOS embed driver */
} EhPlatform;

typedef enum EhDeviceClass {
    EH_DEVICE_UNKNOWN = 0,
    EH_DEVICE_PHONE = 1,
    EH_DEVICE_TABLET = 2,
    EH_DEVICE_DESKTOP = 3
} EhDeviceClass;

typedef enum EhTouchPhase {
    EH_TOUCH_STARTED = 0,
    EH_TOUCH_MOVED = 1,
    EH_TOUCH_ENDED = 2,
    EH_TOUCH_CANCELLED = 3
} EhTouchPhase;

typedef enum EhMemoryLevel {
    EH_MEMORY_LOW = 0,     /* iOS memory warning; Android TRIM_MEMORY_RUNNING_LOW */
    EH_MEMORY_CRITICAL = 1 /* Android TRIM_MEMORY_RUNNING_CRITICAL or TRIM_MEMORY_COMPLETE, or
                            * TRIM_MEMORY_BACKGROUND and above while the system is low on memory */
} EhMemoryLevel;

typedef enum EhAudioEvent {
    EH_AUDIO_INTERRUPTED = 0,  /* iOS interruption began; Android audio focus lost */
    EH_AUDIO_RESUMED = 1,      /* iOS interruption ended; Android audio focus regained */
    EH_AUDIO_ROUTE_CHANGED = 2 /* output route changed (headphones, Bluetooth) */
} EhAudioEvent;

/* Thermal state shared by both OSes [E1]. Android AThermal: NONE, LIGHT ->
 * NOMINAL; MODERATE -> FAIR; SEVERE -> SERIOUS; CRITICAL and above -> CRITICAL. */
typedef enum EhThermal {
    EH_THERMAL_NOMINAL = 0,
    EH_THERMAL_FAIR = 1,
    EH_THERMAL_SERIOUS = 2,
    EH_THERMAL_CRITICAL = 3
} EhThermal;

typedef enum EhLogLevel {
    EH_LOG_ERROR = 0,
    EH_LOG_WARN = 1,
    EH_LOG_INFO = 2,
    EH_LOG_DEBUG = 3
} EhLogLevel;

/* EhConfig.flags. Reserved bits must be zero. */
typedef enum EhConfigFlags {
    EH_FLAG_DEV_DIAGNOSTICS = 1u << 0 /* development report (mobile-report.json) [D1] */
} EhConfigFlags;

/* EhEnvironment.flags. */
typedef enum EhEnvironmentFlags {
    EH_ENV_LOW_POWER = 1u << 0,    /* iOS Low Power Mode; Android battery saver */
    EH_ENV_REDUCE_MOTION = 1u << 1 /* iOS Reduce Motion; Android remove animations */
} EhEnvironmentFlags;

/* host_state callback flags [C3]. Unknown bits are ignored by shells. */
typedef enum EhHostStateFlags {
    EH_STATE_WANTS_BACK = 1u << 0,      /* enable the Android back callback */
    EH_STATE_KEEP_SCREEN_ON = 1u << 1,  /* disable the idle timer (v1: lab runs only) */
    EH_STATE_SAVE_IN_FLIGHT = 1u << 2,  /* hold an iOS background task until cleared */
    EH_STATE_PRESENTED = 1u << 3        /* a frame after a tick or exact restore was presented since the last attach */
} EhHostStateFlags;

/* fault callback recovery options, and engine_host_recover actions [F2], [F4]. */
typedef enum EhRecovery {
    EH_RECOVERY_RESTART = 1u << 0,      /* shell: engine_host_destroy, then engine_host_prepare */
    EH_RECOVERY_EXPORT_SAVES = 1u << 1, /* engine_host_recover(EH_RECOVERY_EXPORT_SAVES, dir) */
    EH_RECOVERY_START_NEW = 1u << 2     /* engine_host_recover(EH_RECOVERY_START_NEW, NULL) */
} EhRecovery;

/* Filled by the shell in read_clock [B6]. */
typedef struct EhClockSample {
    int64_t utc_ms;         /* wall clock, ms since the Unix epoch; may jump */
    uint64_t monotonic_ms;  /* counts deep sleep: iOS mach_continuous_time, Android CLOCK_BOOTTIME */
    int32_t utc_offset_min; /* current local offset, -840..=840 */
    uint32_t reserved;      /* zero */
    char boot_id[64];       /* NUL-terminated per-boot id, at most 63 bytes; "" when unknown */
} EhClockSample;

/* Presentation-relevant device state [E1]. */
typedef struct EhEnvironment {
    uint32_t thermal;            /* EhThermal */
    uint32_t flags;              /* EhEnvironmentFlags */
    uint32_t text_scale_percent; /* 50..=400; 100 is the system default */
    uint32_t reserved;           /* zero */
} EhEnvironment;

/* Callbacks [C1-C8]. Every pointer is required. Strings and byte buffers are
 * valid only during the call; copy what you keep. */
typedef struct EhCallbacks {
    void *user; /* passed back unchanged as the first argument */
    /* message: UTF-8, at most 1,024 bytes; rate-limited [C1]. */
    void (*log)(void *user, uint32_t level, const char *message);
    /* code: "panic" | "runtime_error" | "device_lost" | "restore_failed" [F2]. */
    void (*fault)(void *user, const char *code, const char *message, uint32_t recovery_options);
    /* The complete EhHostStateFlags set, on change only [C3]. */
    void (*host_state)(void *user, uint32_t flags);
    /* Display-link hint, on change only; all zero means no frames are needed [C4]. */
    void (*set_frame_rate)(void *user, float min_hz, float max_hz, float preferred_hz);
    /* One engine.platform.port@1 message for exactly one service, at most 64 KiB [B3]. */
    void (*service_request)(void *user, const char *service, const uint8_t *json, size_t len);
    /* Fill *out and return true, or return false when no clock is available [B6]. */
    bool (*read_clock)(void *user, EhClockSample *out);
    /* The only callback allowed from any thread: schedule engine_host_poll soon [C8]. */
    void (*wake)(void *user);
} EhCallbacks;

/* Configuration copied by engine_host_prepare [A7]. Strings are UTF-8 and
 * NUL-terminated; bounds are in bytes without the NUL. */
typedef struct EhConfig {
    uint32_t abi;          /* ENGINE_HOST_ABI */
    uint32_t size;         /* sizeof(EhConfig) */
    uint32_t platform;     /* EhPlatform */
    uint32_t device_class; /* EhDeviceClass */
    uint32_t flags;        /* EhConfigFlags */
    uint32_t reserved;     /* zero */
    uint64_t build;        /* CFBundleVersion / versionCode, 1..=2^53-1 */
    const char *data_dir;      /* required: app-private writable directory (saves, journal, caches) */
    const char *content_dir;   /* iOS and desktop: directory with desktop.json and player/; NULL on Android */
    void *android_assets;      /* Android: AAssetManager* holding desktop.json and player/; NULL elsewhere */
    const char *app_version;   /* required, at most 32 */
    const char *os_version;    /* required, at most 32, e.g. "iOS 27.0" */
    const char *device_model;  /* required, at most 64; lab and crash reports only */
    const char *locale;        /* required, BCP 47, at most 35 */
    const char *modules_json;  /* required, at most 16 KiB: the registered modules [R4] */
    const char *lab_request;   /* base64url engine.lab-request@1, or NULL [D3] */
    const char *lab_dir;       /* lab directory (Android external files engine-lab/), or NULL */
    EhEnvironment environment; /* initial environment [E1] */
    EhCallbacks callbacks;
} EhConfig;

/* The ABI version of the linked library; callable before prepare, any thread. */
uint32_t engine_host_abi_version(void);

/* Verifies the package, restores saves and creates the runtime [A7]. Any
 * thread, at most one call in flight, no callbacks except wake. On EH_OK
 * *out_host is set; on failure `error` receives a NUL-terminated reason
 * (truncated to error_capacity). The first call with the new handle binds the
 * engine thread and delivers what prepare left pending; shells make it
 * engine_host_poll [A9], [T2]. */
EhStatus engine_host_prepare(const EhConfig *config, EngineHost **out_host, char *error,
                             size_t error_capacity);

/* Surfaces [A8], [L5]. Sizes are physical pixels (1..=16384); scale is pixels
 * per layout point (0 < scale <= 8). The handle stays valid until
 * engine_host_detach_surface returns. */
EhStatus engine_host_attach_surface(EngineHost *host, uint32_t kind, void *handle,
                                    uint32_t width_px, uint32_t height_px, float scale);
EhStatus engine_host_resize(EngineHost *host, uint32_t width_px, uint32_t height_px, float scale);
/* [left, top, right, bottom] in surface pixels: safe area (bars, cutouts,
 * home indicator) and system-gesture areas. */
EhStatus engine_host_insets(EngineHost *host, const float safe_px[4], const float gesture_px[4]);
/* Returns after the GPU released the surface; valid in every state [F1]. */
EhStatus engine_host_detach_surface(EngineHost *host);

/* OS lifecycle [L1]: EH_ACTIVE, EH_INACTIVE or EH_BACKGROUND. */
EhStatus engine_host_lifecycle(EngineHost *host, EhLifecycle state);

/* One touch change in surface pixels; id is stable while the touch lasts [U1]. */
EhStatus engine_host_touch(EngineHost *host, uint64_t id, EhTouchPhase phase, float x_px,
                           float y_px);

/* One display-link callback: the frame stages [H1-H17]. frame_seconds is the
 * vsync target time on Rust's Instant clock (iOS CACurrentMediaTime, Android
 * frameTimeNanos / 1e9). */
EhStatus engine_host_frame(EngineHost *host, double frame_seconds);

/* Non-frame work in every state: inbound queue, journal and save completions,
 * pending callbacks [A9], [B5], [C8]. Never ticks or renders. */
EhStatus engine_host_poll(EngineHost *host);

/* One inbound engine.platform.port@1 message, at most 64 KiB [B4]. */
EhStatus engine_host_service_event(EngineHost *host, const uint8_t *json, size_t len);

/* Android back [U4]. *consumed is true when the engine handled it. */
EhStatus engine_host_back(EngineHost *host, bool *consumed);

EhStatus engine_host_memory_warning(EngineHost *host, EhMemoryLevel level);
EhStatus engine_host_environment(EngineHost *host, const EhEnvironment *environment);
EhStatus engine_host_audio(EngineHost *host, EhAudioEvent event);

/* The wall clock or time zone changed; MobileCore pulls a new sample [B6]. */
EhStatus engine_host_clock_changed(EngineHost *host);

/* Acts on the player's choice after a fault [F4]. action is
 * EH_RECOVERY_EXPORT_SAVES (export_dir: an existing empty directory) or
 * EH_RECOVERY_START_NEW (export_dir: NULL). */
EhStatus engine_host_recover(EngineHost *host, uint32_t action, const char *export_dir);

/* Lab builds only (EH_ERR otherwise): one lab event, at most 4 KiB [D4]. */
EhStatus engine_host_lab_event(EngineHost *host, const uint8_t *json, size_t len);

/* Copies the last error of this handle (NUL-terminated, truncated) and returns
 * its full length in bytes; returns 0 for a NULL handle or no error. */
size_t engine_host_last_error(const EngineHost *host, char *buffer, size_t capacity);

/* Leaves ACTIVE if needed (saves unless faulted), joins workers, frees [A10]. */
void engine_host_destroy(EngineHost *host);

#ifdef __cplusplus
}
#endif

#endif /* ENGINE_HOST_H */
