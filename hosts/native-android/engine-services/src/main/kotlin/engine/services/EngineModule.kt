package engine.services

import android.app.Activity
import android.content.Intent
import android.os.Bundle

/**
 * One host module (R3): an SDK bridge that serves some PS-0 services. The generated registry
 * (`GeneratedModules`) lists the module's factory, id, version and services. A module starts no SDK
 * before its first `begin_session` message arrives through [receive] (B2).
 */
interface EngineModule {
    /** The PS-0 service names this module serves (`module.toml` `services`). */
    val services: List<String>

    /** Called from `EngineActivity.onCreate`, before the engine is prepared (R4). */
    fun onCreate(activity: Activity, savedInstanceState: Bundle?) {}

    /** The activity received a new intent (a notification tap, for example). */
    fun onNewIntent(intent: Intent) {}

    /** One outbound `engine.platform.port@1` message for one of [services]; engine thread (B3). */
    fun receive(service: String, message: ByteArray)

    /** After the shell reported an OS lifecycle state to the engine (`EH_ACTIVE`, ...). */
    fun osState(state: Int) {}
}
