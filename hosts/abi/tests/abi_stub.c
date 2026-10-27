/*
 * Argument-checking stub of engine_host.h for the C test (hosts/abi/check_abi.py).
 * It is not MobileCore: it implements only the argument and state checks of
 * docs/mobile-hosts.md rules A5-A10 that the C test exercises, so the header's
 * declarations link and run as a shell would call them. MobileCore's Rust
 * ffi tests (MH-02a) cover the same cases against the real implementation.
 */
#include "engine_host.h"

#include <stdio.h>
#include <string.h>

struct EngineHost {
    EhCallbacks callbacks;
    uint32_t platform;
    int attached;
    int polled;
    char error[256];
};

static struct EngineHost the_host;
static int host_live = 0;

static EhStatus fail(struct EngineHost *host, EhStatus status, const char *reason) {
    if (host) {
        snprintf(host->error, sizeof host->error, "%s", reason);
    }
    return status;
}

static void copy_error(char *error, size_t capacity, const char *reason) {
    if (error && capacity) {
        snprintf(error, capacity, "%s", reason);
    }
}

uint32_t engine_host_abi_version(void) { return ENGINE_HOST_ABI; }

EhStatus engine_host_prepare(const EhConfig *config, EngineHost **out_host, char *error,
                             size_t error_capacity) {
    if (!config || !out_host) {
        copy_error(error, error_capacity, "config and out_host are required");
        return EH_ERR;
    }
    if (config->abi != ENGINE_HOST_ABI || config->size != sizeof(EhConfig)) {
        copy_error(error, error_capacity, "abi_mismatch");
        return EH_ABI_MISMATCH;
    }
    const EhCallbacks *cb = &config->callbacks;
    if (!cb->log || !cb->fault || !cb->host_state || !cb->set_frame_rate || !cb->service_request ||
        !cb->read_clock || !cb->wake) {
        copy_error(error, error_capacity, "every callback is required");
        return EH_ERR;
    }
    if (!config->data_dir || !config->app_version || !config->os_version ||
        !config->device_model || !config->locale || !config->modules_json ||
        config->platform < EH_PLATFORM_IOS || config->platform > EH_PLATFORM_DESKTOP ||
        config->reserved != 0 || config->build == 0) {
        copy_error(error, error_capacity, "invalid config field");
        return EH_ERR;
    }
    if (host_live) {
        copy_error(error, error_capacity, "host_exists");
        return EH_ERR;
    }
    memset(&the_host, 0, sizeof the_host);
    the_host.callbacks = *cb;
    the_host.platform = config->platform;
    host_live = 1;
    *out_host = &the_host;
    return EH_OK;
}

EhStatus engine_host_poll(EngineHost *host) {
    if (!host) {
        return EH_ERR;
    }
    if (!host->polled) {
        /* The first engine-thread call attaches the platform session [B2]. */
        EhClockSample sample;
        host->polled = 1;
        if (host->callbacks.read_clock(host->callbacks.user, &sample)) {
            host->callbacks.host_state(host->callbacks.user, 0);
        }
    }
    return EH_OK;
}

EhStatus engine_host_attach_surface(EngineHost *host, uint32_t kind, void *handle,
                                    uint32_t width_px, uint32_t height_px, float scale) {
    if (!host) {
        return EH_ERR;
    }
    int headless = kind == EH_SURFACE_HEADLESS && host->platform == EH_PLATFORM_DESKTOP && !handle;
    int native = (kind == EH_SURFACE_CA_METAL_LAYER || kind == EH_SURFACE_ANDROID_WINDOW) && handle;
    if (!headless && !native) {
        return fail(host, EH_ERR, "invalid surface kind or handle");
    }
    if (width_px < 1 || width_px > 16384 || height_px < 1 || height_px > 16384 || !(scale > 0.f) ||
        scale > 8.f) {
        return fail(host, EH_ERR, "invalid surface size or scale");
    }
    host->attached = 1;
    return EH_OK;
}

EhStatus engine_host_resize(EngineHost *host, uint32_t width_px, uint32_t height_px, float scale) {
    (void)width_px;
    (void)height_px;
    (void)scale;
    return host && host->attached ? EH_OK : EH_ERR;
}

EhStatus engine_host_insets(EngineHost *host, const float safe_px[4], const float gesture_px[4]) {
    return host && safe_px && gesture_px ? EH_OK : EH_ERR;
}

EhStatus engine_host_detach_surface(EngineHost *host) {
    if (!host) {
        return EH_ERR;
    }
    host->attached = 0;
    return EH_OK;
}

EhStatus engine_host_lifecycle(EngineHost *host, EhLifecycle state) {
    if (!host) {
        return EH_ERR;
    }
    if (state != EH_ACTIVE && state != EH_INACTIVE && state != EH_BACKGROUND) {
        return fail(host, EH_ERR, "shells pass ACTIVE, INACTIVE or BACKGROUND");
    }
    return EH_OK;
}

EhStatus engine_host_touch(EngineHost *host, uint64_t id, EhTouchPhase phase, float x_px,
                           float y_px) {
    (void)id;
    (void)x_px;
    (void)y_px;
    if (!host || (uint32_t)phase > EH_TOUCH_CANCELLED) {
        return fail(host, EH_ERR, "invalid touch phase");
    }
    return EH_OK;
}

EhStatus engine_host_frame(EngineHost *host, double frame_seconds) {
    (void)frame_seconds;
    return host ? EH_OK : EH_ERR;
}

EhStatus engine_host_service_event(EngineHost *host, const uint8_t *json, size_t len) {
    if (!host || !json || len == 0 || len > 64 * 1024) {
        return fail(host, EH_ERR, "port message must be 1 byte to 64 KiB");
    }
    return EH_OK;
}

EhStatus engine_host_back(EngineHost *host, bool *consumed) {
    if (!host || !consumed) {
        return EH_ERR;
    }
    *consumed = false;
    return EH_OK;
}

EhStatus engine_host_memory_warning(EngineHost *host, EhMemoryLevel level) {
    return host && (uint32_t)level <= EH_MEMORY_CRITICAL ? EH_OK : EH_ERR;
}

EhStatus engine_host_environment(EngineHost *host, const EhEnvironment *environment) {
    if (!host || !environment || environment->thermal > EH_THERMAL_CRITICAL ||
        environment->text_scale_percent < 50 || environment->text_scale_percent > 400 ||
        environment->reserved != 0) {
        return fail(host, EH_ERR, "invalid environment");
    }
    return EH_OK;
}

EhStatus engine_host_audio(EngineHost *host, EhAudioEvent event) {
    return host && (uint32_t)event <= EH_AUDIO_ROUTE_CHANGED ? EH_OK : EH_ERR;
}

EhStatus engine_host_clock_changed(EngineHost *host) { return host ? EH_OK : EH_ERR; }

EhStatus engine_host_recover(EngineHost *host, uint32_t action, const char *export_dir) {
    (void)action;
    (void)export_dir;
    return fail(host, EH_ERR, "not faulted or in recovery");
}

EhStatus engine_host_lab_event(EngineHost *host, const uint8_t *json, size_t len) {
    (void)json;
    (void)len;
    return fail(host, EH_ERR, "lab_disabled");
}

size_t engine_host_last_error(const EngineHost *host, char *buffer, size_t capacity) {
    if (!host || !host->error[0]) {
        return 0;
    }
    if (buffer && capacity) {
        snprintf(buffer, capacity, "%s", host->error);
    }
    return strlen(host->error);
}

void engine_host_destroy(EngineHost *host) {
    if (host == &the_host) {
        host_live = 0;
        memset(&the_host, 0, sizeof the_host);
    }
}
