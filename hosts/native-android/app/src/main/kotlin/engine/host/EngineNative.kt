package engine.host

import android.content.Context
import android.content.res.AssetManager
import android.view.Surface

/**
 * J1, J2: one Kotlin function per C function of `engine_host.h`, in the same order, with `Long`
 * handles and `Int` statuses (EH_OK 0, EH_ERR 1, EH_BUSY 2, EH_FAULTED 3, EH_ABI_MISMATCH 4,
 * EH_WRONG_THREAD 5). The natives are registered by `JNI_OnLoad` through `RegisterNatives`.
 * [EngineHost] is the only caller.
 */
object EngineNative {
    init {
        System.loadLibrary("engine_android")
    }

    @JvmStatic external fun abiVersion(): Int

    /** A7. `outHandle[0]` receives the handle; `error[0]` the reason when the status is not EH_OK. */
    @JvmStatic external fun prepare(
        config: EngineConfig,
        assets: AssetManager,
        context: Context,
        callbacks: EngineCallbacks,
        outHandle: LongArray,
        error: Array<String?>,
    ): Int

    @JvmStatic external fun attachSurface(h: Long, surface: Surface, widthPx: Int, heightPx: Int, scale: Float): Int

    @JvmStatic external fun resize(h: Long, widthPx: Int, heightPx: Int, scale: Float): Int

    /** `safe` and `gesture` are `[left, top, right, bottom]` in surface pixels. */
    @JvmStatic external fun insets(h: Long, safe: FloatArray, gesture: FloatArray): Int

    @JvmStatic external fun detachSurface(h: Long): Int

    @JvmStatic external fun lifecycle(h: Long, state: Int): Int

    @JvmStatic external fun touch(h: Long, id: Long, phase: Int, x: Float, y: Float): Int

    @JvmStatic external fun frame(h: Long, frameTimeNanos: Long): Int

    @JvmStatic external fun poll(h: Long): Int

    @JvmStatic external fun serviceEvent(h: Long, json: ByteArray): Int

    @JvmStatic external fun back(h: Long, consumed: BooleanArray): Int

    @JvmStatic external fun memoryWarning(h: Long, level: Int): Int

    @JvmStatic external fun environment(h: Long, thermal: Int, flags: Int, textScalePercent: Int): Int

    @JvmStatic external fun audio(h: Long, event: Int): Int

    @JvmStatic external fun clockChanged(h: Long): Int

    @JvmStatic external fun recover(h: Long, action: Int, exportDir: String?): Int

    @JvmStatic external fun labEvent(h: Long, json: ByteArray): Int

    @JvmStatic external fun lastError(h: Long): String

    @JvmStatic external fun destroy(h: Long)
}

/** Header constants (`engine_host.h`). */
object Eh {
    const val OK = 0
    const val ERR = 1
    const val BUSY = 2
    const val FAULTED = 3
    const val ABI_MISMATCH = 4
    const val WRONG_THREAD = 5

    const val ACTIVE = 0
    const val INACTIVE = 1
    const val BACKGROUND = 3

    const val PLATFORM_ANDROID = 2
    const val DEVICE_UNKNOWN = 0
    const val DEVICE_PHONE = 1
    const val DEVICE_TABLET = 2

    const val TOUCH_STARTED = 0
    const val TOUCH_MOVED = 1
    const val TOUCH_ENDED = 2
    const val TOUCH_CANCELLED = 3

    const val MEMORY_LOW = 0
    const val MEMORY_CRITICAL = 1

    const val AUDIO_INTERRUPTED = 0
    const val AUDIO_RESUMED = 1
    const val AUDIO_ROUTE_CHANGED = 2

    const val THERMAL_NOMINAL = 0
    const val THERMAL_FAIR = 1
    const val THERMAL_SERIOUS = 2
    const val THERMAL_CRITICAL = 3

    const val FLAG_DEV_DIAGNOSTICS = 1
    const val ENV_LOW_POWER = 1
    const val ENV_REDUCE_MOTION = 2

    const val STATE_WANTS_BACK = 1
    const val STATE_KEEP_SCREEN_ON = 2
    const val STATE_SAVE_IN_FLIGHT = 4
    const val STATE_PRESENTED = 8

    const val RECOVERY_RESTART = 1
    const val RECOVERY_EXPORT_SAVES = 2
    const val RECOVERY_START_NEW = 4

    const val LOG_ERROR = 0
    const val LOG_WARN = 1
    const val LOG_INFO = 2
    const val LOG_DEBUG = 3
}
