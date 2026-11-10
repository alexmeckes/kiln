package engine.services

import android.app.Activity
import android.app.Application

/** What the shell gives a module (R3). */
interface EngineModuleContext {
    /** One inbound port event. Any thread; events are delivered to the engine in send order (B4). */
    fun send(message: ByteArray)

    val activity: Activity
    val application: Application

    /** Lab-only modules (R7) report through this; it reaches `engine_host_lab_event` (D4). */
    fun lab(event: ByteArray)

    /** `level` is an `EhLogLevel`: 0 error, 1 warn, 2 info, 3 debug. */
    fun log(level: Int, message: String)
}
