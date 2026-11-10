package engine.host

import android.os.SystemClock
import java.io.File
import java.util.TimeZone

/** B6, J3: the Android clock sources. `monotonicMs` counts deep sleep (`CLOCK_BOOTTIME`). */
object HostClock {
    private const val BOOT_ID = "/proc/sys/kernel/random/boot_id"
    private const val MAX_BOOT_ID_BYTES = 63

    private val bootId: String by lazy {
        try {
            File(BOOT_ID).readText().trim().take(MAX_BOOT_ID_BYTES)
        } catch (_: Exception) {
            ""
        }
    }

    /** Fills `out` with `[utcMs, monotonicMs, utcOffsetMin]` and returns the boot id (`""` when unknown). */
    fun read(out: LongArray): String {
        val now = System.currentTimeMillis()
        out[0] = now
        out[1] = SystemClock.elapsedRealtime()
        out[2] = (TimeZone.getDefault().getOffset(now) / 60_000).toLong().coerceIn(-840L, 840L)
        return bootId
    }
}
