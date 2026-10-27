/*
 * C test for engine_host.h (ABI v1). Built and run by hosts/abi/check_abi.py.
 *
 * 1. Compiles the header as C11 and C++17 with -Wall -Wextra -Werror -pedantic
 *    for the host, iOS device, iOS Simulator and Android (NDK) targets.
 * 2. Pins the LP64 layout and every enum value with static assertions. The
 *    same numbers are written to hosts/abi/layout.json, which MobileCore's Rust
 *    layout test (MH-02a) compares with its #[repr(C)] mirror.
 * 3. On the host, links against tests/abi_stub.c and runs the shell call
 *    sequence of docs/mobile-hosts.md rule A9 plus the argument cases the
 *    stub implements, so the declarations are callable as written.
 */
#include "engine_host.h"

#include <stdio.h>
#include <string.h>

#ifdef __cplusplus
#define EH_STATIC_ASSERT(cond, msg) static_assert(cond, msg)
#define EH_ALIGNOF(type) alignof(type)
#else
#define EH_STATIC_ASSERT(cond, msg) _Static_assert(cond, msg)
#define EH_ALIGNOF(type) _Alignof(type)
#endif

#if UINTPTR_MAX != UINT64_MAX
#error "Engine Embedding ABI v1 is defined for LP64 targets only"
#endif

/* Enum representation [A4]. */
EH_STATIC_ASSERT(sizeof(EhStatus) == 4, "EhStatus is 4 bytes");
EH_STATIC_ASSERT(sizeof(EhLifecycle) == 4, "EhLifecycle is 4 bytes");
EH_STATIC_ASSERT(sizeof(EhTouchPhase) == 4, "EhTouchPhase is 4 bytes");
EH_STATIC_ASSERT(sizeof(EhMemoryLevel) == 4, "EhMemoryLevel is 4 bytes");
EH_STATIC_ASSERT(sizeof(EhAudioEvent) == 4, "EhAudioEvent is 4 bytes");
EH_STATIC_ASSERT(sizeof(bool) == 1, "bool is 1 byte");

/* Enum values are frozen [A4]. */
EH_STATIC_ASSERT(EH_OK == 0 && EH_ERR == 1 && EH_BUSY == 2 && EH_FAULTED == 3 &&
                     EH_ABI_MISMATCH == 4 && EH_WRONG_THREAD == 5,
                 "EhStatus values");
EH_STATIC_ASSERT(EH_ACTIVE == 0 && EH_INACTIVE == 1 && EH_OBSCURED == 2 && EH_BACKGROUND == 3,
                 "EhLifecycle values");
EH_STATIC_ASSERT(EH_SURFACE_CA_METAL_LAYER == 1 && EH_SURFACE_ANDROID_WINDOW == 2 &&
                     EH_SURFACE_HEADLESS == 3,
                 "EhSurfaceKind values");
EH_STATIC_ASSERT(EH_PLATFORM_IOS == 1 && EH_PLATFORM_ANDROID == 2 && EH_PLATFORM_DESKTOP == 3,
                 "EhPlatform values");
EH_STATIC_ASSERT(EH_DEVICE_UNKNOWN == 0 && EH_DEVICE_PHONE == 1 && EH_DEVICE_TABLET == 2 &&
                     EH_DEVICE_DESKTOP == 3,
                 "EhDeviceClass values");
EH_STATIC_ASSERT(EH_TOUCH_STARTED == 0 && EH_TOUCH_MOVED == 1 && EH_TOUCH_ENDED == 2 &&
                     EH_TOUCH_CANCELLED == 3,
                 "EhTouchPhase values");
EH_STATIC_ASSERT(EH_MEMORY_LOW == 0 && EH_MEMORY_CRITICAL == 1, "EhMemoryLevel values");
EH_STATIC_ASSERT(EH_AUDIO_INTERRUPTED == 0 && EH_AUDIO_RESUMED == 1 && EH_AUDIO_ROUTE_CHANGED == 2,
                 "EhAudioEvent values");
EH_STATIC_ASSERT(EH_THERMAL_NOMINAL == 0 && EH_THERMAL_FAIR == 1 && EH_THERMAL_SERIOUS == 2 &&
                     EH_THERMAL_CRITICAL == 3,
                 "EhThermal values");
EH_STATIC_ASSERT(EH_LOG_ERROR == 0 && EH_LOG_WARN == 1 && EH_LOG_INFO == 2 && EH_LOG_DEBUG == 3,
                 "EhLogLevel values");
EH_STATIC_ASSERT(EH_FLAG_DEV_DIAGNOSTICS == 1, "EhConfigFlags values");
EH_STATIC_ASSERT(EH_ENV_LOW_POWER == 1 && EH_ENV_REDUCE_MOTION == 2, "EhEnvironmentFlags values");
EH_STATIC_ASSERT(EH_STATE_WANTS_BACK == 1 && EH_STATE_KEEP_SCREEN_ON == 2 &&
                     EH_STATE_SAVE_IN_FLIGHT == 4 && EH_STATE_PRESENTED == 8,
                 "EhHostStateFlags values");
EH_STATIC_ASSERT(EH_RECOVERY_RESTART == 1 && EH_RECOVERY_EXPORT_SAVES == 2 &&
                     EH_RECOVERY_START_NEW == 4,
                 "EhRecovery values");
EH_STATIC_ASSERT(ENGINE_HOST_ABI == 1u, "ABI version");

/* LP64 layouts [A3]; mirrored in hosts/abi/layout.json. */
EH_STATIC_ASSERT(sizeof(EhClockSample) == 88, "EhClockSample size");
EH_STATIC_ASSERT(offsetof(EhClockSample, monotonic_ms) == 8, "EhClockSample.monotonic_ms");
EH_STATIC_ASSERT(offsetof(EhClockSample, utc_offset_min) == 16, "EhClockSample.utc_offset_min");
EH_STATIC_ASSERT(offsetof(EhClockSample, boot_id) == 24, "EhClockSample.boot_id");
EH_STATIC_ASSERT(sizeof(EhEnvironment) == 16, "EhEnvironment size");
EH_STATIC_ASSERT(sizeof(EhCallbacks) == 64, "EhCallbacks size");
EH_STATIC_ASSERT(offsetof(EhCallbacks, wake) == 56, "EhCallbacks.wake");
EH_STATIC_ASSERT(sizeof(EhConfig) == 192, "EhConfig size");
EH_STATIC_ASSERT(offsetof(EhConfig, build) == 24, "EhConfig.build");
EH_STATIC_ASSERT(offsetof(EhConfig, data_dir) == 32, "EhConfig.data_dir");
EH_STATIC_ASSERT(offsetof(EhConfig, lab_dir) == 104, "EhConfig.lab_dir");
EH_STATIC_ASSERT(offsetof(EhConfig, environment) == 112, "EhConfig.environment");
EH_STATIC_ASSERT(offsetof(EhConfig, callbacks) == 128, "EhConfig.callbacks");

/* Every entry point has exactly the declared type. */
typedef struct EntryPoints {
    uint32_t (*abi_version)(void);
    EhStatus (*prepare)(const EhConfig *, EngineHost **, char *, size_t);
    EhStatus (*attach_surface)(EngineHost *, uint32_t, void *, uint32_t, uint32_t, float);
    EhStatus (*resize)(EngineHost *, uint32_t, uint32_t, float);
    EhStatus (*insets)(EngineHost *, const float *, const float *);
    EhStatus (*detach_surface)(EngineHost *);
    EhStatus (*lifecycle)(EngineHost *, EhLifecycle);
    EhStatus (*touch)(EngineHost *, uint64_t, EhTouchPhase, float, float);
    EhStatus (*frame)(EngineHost *, double);
    EhStatus (*poll)(EngineHost *);
    EhStatus (*service_event)(EngineHost *, const uint8_t *, size_t);
    EhStatus (*back)(EngineHost *, bool *);
    EhStatus (*memory_warning)(EngineHost *, EhMemoryLevel);
    EhStatus (*environment)(EngineHost *, const EhEnvironment *);
    EhStatus (*audio)(EngineHost *, EhAudioEvent);
    EhStatus (*clock_changed)(EngineHost *);
    EhStatus (*recover)(EngineHost *, uint32_t, const char *);
    EhStatus (*lab_event)(EngineHost *, const uint8_t *, size_t);
    size_t (*last_error)(const EngineHost *, char *, size_t);
    void (*destroy)(EngineHost *);
} EntryPoints;

static const EntryPoints ENTRY_POINTS = {
    engine_host_abi_version,  engine_host_prepare,        engine_host_attach_surface,
    engine_host_resize,       engine_host_insets,         engine_host_detach_surface,
    engine_host_lifecycle,    engine_host_touch,          engine_host_frame,
    engine_host_poll,         engine_host_service_event,  engine_host_back,
    engine_host_memory_warning, engine_host_environment,  engine_host_audio,
    engine_host_clock_changed, engine_host_recover,       engine_host_lab_event,
    engine_host_last_error,   engine_host_destroy,
};

/* A shell's callbacks, with exactly the declared types. */
typedef struct Shell {
    unsigned logs, faults, states, rates, requests, clocks, wakes;
    uint32_t last_state;
} Shell;

static void on_log(void *user, uint32_t level, const char *message) {
    (void)level;
    (void)message;
    ((Shell *)user)->logs++;
}
static void on_fault(void *user, const char *code, const char *message, uint32_t options) {
    (void)code;
    (void)message;
    (void)options;
    ((Shell *)user)->faults++;
}
static void on_host_state(void *user, uint32_t flags) {
    ((Shell *)user)->states++;
    ((Shell *)user)->last_state = flags;
}
static void on_set_frame_rate(void *user, float min_hz, float max_hz, float preferred_hz) {
    (void)min_hz;
    (void)max_hz;
    (void)preferred_hz;
    ((Shell *)user)->rates++;
}
static void on_service_request(void *user, const char *service, const uint8_t *json, size_t len) {
    (void)service;
    (void)json;
    (void)len;
    ((Shell *)user)->requests++;
}
static bool on_read_clock(void *user, EhClockSample *out) {
    ((Shell *)user)->clocks++;
    memset(out, 0, sizeof *out);
    out->utc_ms = 1793000000000;
    out->monotonic_ms = 5000;
    out->utc_offset_min = -420;
    strcpy(out->boot_id, "c0ffee00-0000-4000-8000-000000000000");
    return true;
}
static void on_wake(void *user) { ((Shell *)user)->wakes++; }

#define LAYOUT_FIELD(type, field) printf("%s\"%s\":%zu", first++ ? "," : "", #field, offsetof(type, field))

static void print_layout(void) {
    int first;
    printf("{\"format\":\"engine.host-abi-layout@1\",\"abi\":%u,\"data_model\":\"LP64\",\"types\":{",
           ENGINE_HOST_ABI);
    printf("\"EhClockSample\":{\"size\":%zu,\"align\":%zu,\"fields\":{", sizeof(EhClockSample),
           EH_ALIGNOF(EhClockSample));
    first = 0;
    LAYOUT_FIELD(EhClockSample, utc_ms);
    LAYOUT_FIELD(EhClockSample, monotonic_ms);
    LAYOUT_FIELD(EhClockSample, utc_offset_min);
    LAYOUT_FIELD(EhClockSample, reserved);
    LAYOUT_FIELD(EhClockSample, boot_id);
    printf("}},\"EhEnvironment\":{\"size\":%zu,\"align\":%zu,\"fields\":{", sizeof(EhEnvironment),
           EH_ALIGNOF(EhEnvironment));
    first = 0;
    LAYOUT_FIELD(EhEnvironment, thermal);
    LAYOUT_FIELD(EhEnvironment, flags);
    LAYOUT_FIELD(EhEnvironment, text_scale_percent);
    LAYOUT_FIELD(EhEnvironment, reserved);
    printf("}},\"EhCallbacks\":{\"size\":%zu,\"align\":%zu,\"fields\":{", sizeof(EhCallbacks),
           EH_ALIGNOF(EhCallbacks));
    first = 0;
    LAYOUT_FIELD(EhCallbacks, user);
    LAYOUT_FIELD(EhCallbacks, log);
    LAYOUT_FIELD(EhCallbacks, fault);
    LAYOUT_FIELD(EhCallbacks, host_state);
    LAYOUT_FIELD(EhCallbacks, set_frame_rate);
    LAYOUT_FIELD(EhCallbacks, service_request);
    LAYOUT_FIELD(EhCallbacks, read_clock);
    LAYOUT_FIELD(EhCallbacks, wake);
    printf("}},\"EhConfig\":{\"size\":%zu,\"align\":%zu,\"fields\":{", sizeof(EhConfig),
           EH_ALIGNOF(EhConfig));
    first = 0;
    LAYOUT_FIELD(EhConfig, abi);
    LAYOUT_FIELD(EhConfig, size);
    LAYOUT_FIELD(EhConfig, platform);
    LAYOUT_FIELD(EhConfig, device_class);
    LAYOUT_FIELD(EhConfig, flags);
    LAYOUT_FIELD(EhConfig, reserved);
    LAYOUT_FIELD(EhConfig, build);
    LAYOUT_FIELD(EhConfig, data_dir);
    LAYOUT_FIELD(EhConfig, content_dir);
    LAYOUT_FIELD(EhConfig, android_assets);
    LAYOUT_FIELD(EhConfig, app_version);
    LAYOUT_FIELD(EhConfig, os_version);
    LAYOUT_FIELD(EhConfig, device_model);
    LAYOUT_FIELD(EhConfig, locale);
    LAYOUT_FIELD(EhConfig, modules_json);
    LAYOUT_FIELD(EhConfig, lab_request);
    LAYOUT_FIELD(EhConfig, lab_dir);
    LAYOUT_FIELD(EhConfig, environment);
    LAYOUT_FIELD(EhConfig, callbacks);
    printf("}}}}\n");
}

static int failures = 0;
#define EXPECT(cond)                                                       \
    do {                                                                   \
        if (!(cond)) {                                                     \
            fprintf(stderr, "abi_test: %s:%d: %s\n", __FILE__, __LINE__, #cond); \
            failures++;                                                    \
        }                                                                  \
    } while (0)

static EhConfig make_config(Shell *shell) {
    EhConfig config;
    memset(&config, 0, sizeof config);
    config.abi = ENGINE_HOST_ABI;
    config.size = (uint32_t)sizeof(EhConfig);
    config.platform = EH_PLATFORM_DESKTOP;
    config.device_class = EH_DEVICE_PHONE;
    config.build = 1;
    config.data_dir = "/tmp/engine-abi-test";
    config.content_dir = "/tmp/engine-abi-test/content";
    config.app_version = "0.1.0";
    config.os_version = "macOS 27.0";
    config.device_model = "embed-driver";
    config.locale = "en-US";
    config.modules_json = "{\"modules\":[]}";
    config.environment.text_scale_percent = 100;
    config.callbacks.user = shell;
    config.callbacks.log = on_log;
    config.callbacks.fault = on_fault;
    config.callbacks.host_state = on_host_state;
    config.callbacks.set_frame_rate = on_set_frame_rate;
    config.callbacks.service_request = on_service_request;
    config.callbacks.read_clock = on_read_clock;
    config.callbacks.wake = on_wake;
    return config;
}

int main(int argc, char **argv) {
    if (argc > 1 && strcmp(argv[1], "--layout") == 0) {
        print_layout();
        return 0;
    }
    Shell shell;
    memset(&shell, 0, sizeof shell);
    char error[256];
    EngineHost *host = NULL;

    EXPECT(ENTRY_POINTS.abi_version() == ENGINE_HOST_ABI);

    /* [A7] mismatched abi or size, missing callbacks, missing data_dir. */
    EhConfig config = make_config(&shell);
    config.abi = 2;
    EXPECT(engine_host_prepare(&config, &host, error, sizeof error) == EH_ABI_MISMATCH);
    EXPECT(host == NULL && error[0] != '\0');
    config = make_config(&shell);
    config.size = (uint32_t)sizeof(EhConfig) - 8;
    EXPECT(engine_host_prepare(&config, &host, error, sizeof error) == EH_ABI_MISMATCH);
    config = make_config(&shell);
    config.callbacks.wake = NULL;
    EXPECT(engine_host_prepare(&config, &host, error, sizeof error) == EH_ERR);
    config = make_config(&shell);
    config.data_dir = NULL;
    EXPECT(engine_host_prepare(&config, &host, error, sizeof error) == EH_ERR);

    /* [A9] the shell's call sequence. */
    config = make_config(&shell);
    EXPECT(engine_host_prepare(&config, &host, error, sizeof error) == EH_OK);
    EXPECT(host != NULL);
    EXPECT(engine_host_prepare(&config, &host, error, sizeof error) == EH_ERR); /* [A6] one host */
    EXPECT(ENTRY_POINTS.poll(host) == EH_OK);
    EXPECT(engine_host_attach_surface(host, EH_SURFACE_HEADLESS, NULL, 1170, 2532, 3.0f) == EH_OK);
    EXPECT(engine_host_attach_surface(host, 9, NULL, 1170, 2532, 3.0f) == EH_ERR);
    const float safe[4] = {0.f, 141.f, 0.f, 102.f};
    const float gesture[4] = {0.f, 0.f, 0.f, 102.f};
    EXPECT(engine_host_insets(host, safe, gesture) == EH_OK);
    EXPECT(engine_host_lifecycle(host, EH_OBSCURED) == EH_ERR); /* [L1] derived only */
    EXPECT(engine_host_lifecycle(host, EH_ACTIVE) == EH_OK);
    EXPECT(engine_host_frame(host, 10.0) == EH_OK);
    EXPECT(engine_host_touch(host, 7, EH_TOUCH_STARTED, 585.f, 1266.f) == EH_OK);
    EXPECT(engine_host_touch(host, 7, (EhTouchPhase)9, 585.f, 1266.f) == EH_ERR);
    const uint8_t event[] = "{\"port\":1,\"type\":\"event\",\"kind\":\"capabilities\",\"data\":{}}";
    EXPECT(engine_host_service_event(host, event, sizeof event - 1) == EH_OK);
    bool consumed = true;
    EXPECT(engine_host_back(host, &consumed) == EH_OK);
    EhEnvironment environment = config.environment;
    environment.thermal = EH_THERMAL_SERIOUS;
    EXPECT(engine_host_environment(host, &environment) == EH_OK);
    EXPECT(engine_host_memory_warning(host, EH_MEMORY_LOW) == EH_OK);
    EXPECT(engine_host_audio(host, EH_AUDIO_INTERRUPTED) == EH_OK);
    EXPECT(engine_host_clock_changed(host) == EH_OK);
    EXPECT(engine_host_lab_event(host, event, sizeof event - 1) == EH_ERR); /* non-lab build */
    EXPECT(engine_host_last_error(host, error, sizeof error) > 0);
    EXPECT(engine_host_recover(host, EH_RECOVERY_START_NEW, NULL) == EH_ERR); /* not in recovery */
    EXPECT(engine_host_lifecycle(host, EH_BACKGROUND) == EH_OK);
    EXPECT(engine_host_detach_surface(host) == EH_OK);
    engine_host_destroy(host);
    EXPECT(engine_host_last_error(NULL, error, sizeof error) == 0);
    EXPECT(shell.clocks >= 1 && shell.states >= 1 && shell.wakes == 0);

    if (failures) {
        fprintf(stderr, "abi_test: %d failure(s)\n", failures);
        return 1;
    }
    printf("abi_test: ok\n");
    return 0;
}
