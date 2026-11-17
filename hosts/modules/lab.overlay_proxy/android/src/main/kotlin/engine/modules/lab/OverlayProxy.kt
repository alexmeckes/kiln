package engine.modules.lab

import android.app.Activity
import android.content.Intent
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import engine.services.EngineModule
import engine.services.EngineModuleContext

/**
 * `lab.overlay_proxy` for Android (lab channel only). It stays idle unless the activity is
 * launched with the `engine.lab.overlay` string extra, a `key=value` list:
 *
 *     shows=1..20, first_after_s=1..600, interval_s=3..600, hold_ms=500..10000
 *
 * (defaults 10, 10, 8, 2000). An unknown key or an out-of-range value disables the module and
 * logs one line. Each show starts [OverlayActivity] over the game, holds it, reports a
 * rewarded-style callback once and finishes it. Events reach the host's lab log through
 * `context.lab` (D4): `shown` at the overlay's first `onResume`, `reward` just before `finish()`,
 * `dismissed` at the first `osState(ACTIVE)` after that, when the game is really back.
 *
 * A module cannot see a dropped lab event (`context.log` is output only), so there is no retry:
 * the first-show timer starts at the module's first ACTIVE, when the host has prepared the engine.
 */
class OverlayProxy(private val context: EngineModuleContext) : EngineModule {
    override val services: List<String> = emptyList()

    private class Config(
        var shows: Int = 10,
        var firstAfterS: Int = 10,
        var intervalS: Int = 8,
        var holdMs: Int = 2000,
    )

    private val handler = Handler(Looper.getMainLooper())
    private var config: Config? = null
    private var timerStarted = false
    private var started = 0
    /** From `startActivity` until the show's `dismissed`. */
    private var inFlight = false
    /** `reward` is sent and `finish()` called; the next ACTIVE reports `dismissed`. */
    private var finishing = false
    /** A timer fired while a show was in flight. */
    private var deferred = false

    override fun onCreate(activity: Activity, savedInstanceState: Bundle?) {
        if (savedInstanceState != null) return
        val text = activity.intent?.getStringExtra(EXTRA_OVERLAY)
        if (text.isNullOrEmpty()) return
        val parsed = parse(text)
        if (parsed is String) {
            context.log(1, "lab.overlay_proxy: disabled: $parsed")
            return
        }
        config = parsed as Config
        instance = this
    }

    override fun receive(service: String, message: ByteArray) {}

    override fun osState(state: Int) {
        if (state != EH_ACTIVE) return
        val config = config ?: return
        if (finishing) {
            finishing = false
            inFlight = false
            context.lab(DISMISSED)
            if (deferred) {
                deferred = false
                start()
            }
            return
        }
        if (!timerStarted) {
            timerStarted = true
            handler.postDelayed({ tick() }, config.firstAfterS * 1000L)
        }
    }

    private fun tick() {
        if (inFlight) deferred = true else start()
    }

    private fun start() {
        val config = config ?: return
        inFlight = true
        started++
        // The next show is scheduled when this one starts; a timer inside a show is deferred.
        if (started < config.shows) handler.postDelayed({ tick() }, config.intervalS * 1000L)
        val activity = context.activity
        activity.startActivity(Intent(activity, OverlayActivity::class.java))
    }

    private fun overlayResumed(overlay: Activity) {
        val config = config ?: return
        context.lab(SHOWN)
        handler.postDelayed({
            context.lab(REWARD)
            finishing = true
            overlay.finish()
        }, config.holdMs.toLong())
    }

    companion object {
        const val EXTRA_OVERLAY = "engine.lab.overlay"
        /** `Eh.ACTIVE` of the shell; modules do not reach into `engine.host` (R6). */
        private const val EH_ACTIVE = 0
        private val SHOWN = """{"overlay":"shown"}""".toByteArray()
        private val REWARD = """{"overlay":"reward"}""".toByteArray()
        private val DISMISSED = """{"overlay":"dismissed"}""".toByteArray()

        @Volatile
        private var instance: OverlayProxy? = null

        internal fun resumed(overlay: Activity) {
            instance?.overlayResumed(overlay)
        }

        private fun parse(text: String): Any {
            val config = Config()
            val seen = HashSet<String>()
            for (item in text.split(",")) {
                val pair = item.split("=", limit = 2)
                val value = pair.getOrNull(1)?.toIntOrNull()
                    ?: return "malformed item '$item'"
                val key = pair[0]
                if (!seen.add(key)) return "duplicate key '$key'"
                val range = when (key) {
                    "shows" -> 1..20
                    "first_after_s" -> 1..600
                    "interval_s" -> 3..600
                    "hold_ms" -> 500..10000
                    else -> return "unknown key '$key'"
                }
                if (value !in range) return "$key=$value is outside $range"
                when (key) {
                    "shows" -> config.shows = value
                    "first_after_s" -> config.firstAfterS = value
                    "interval_s" -> config.intervalS = value
                    else -> config.holdMs = value
                }
            }
            return config
        }
    }
}
