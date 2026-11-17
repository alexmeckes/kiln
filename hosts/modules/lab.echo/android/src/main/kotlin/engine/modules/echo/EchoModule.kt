package engine.modules.echo

import android.app.Activity
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import engine.services.EngineModule
import engine.services.EngineModuleContext
import org.json.JSONObject

/**
 * `lab.echo` (lab channel only): answers every outbound `engine.platform.port@1` message through
 * `context.send`, so the emulator round trip needs no SDK. It serves all 15 PS-0 services, so it
 * cannot be enabled next to a real provider.
 *
 * - `begin_session`: a `capabilities` event with the full 15-entry map (it applies from the next session).
 * - `request` `ads.show`: after the delay, `ads.presented`, `ads.impression`, `ads.reward`, `ads.dismissed`.
 * - `request` `review.request`: `result` `completed`; every other request: `result` `unsupported`.
 *
 * The activity string extra `engine.lab.echo` sets the delay: `delay_ms=0..10000` (default 500);
 * anything else logs one warning and keeps the default. It is read only on a fresh launch.
 */
class EchoModule(private val context: EngineModuleContext) : EngineModule {
    override val services: List<String> = ALL_SERVICES

    private val handler = Handler(Looper.getMainLooper())
    private var delayMs = DEFAULT_DELAY_MS
    private val seen = HashSet<String>()

    override fun onCreate(activity: Activity, savedInstanceState: Bundle?) {
        if (savedInstanceState != null) return
        val text = activity.intent?.getStringExtra(EXTRA) ?: return
        val value = if (text.startsWith("delay_ms=")) text.removePrefix("delay_ms=").toIntOrNull() else null
        if (value == null || value !in 0..MAX_DELAY_MS) {
            context.log(1, "lab.echo: ignoring extra '$text'; delay stays $DEFAULT_DELAY_MS ms")
            return
        }
        delayMs = value
    }

    override fun receive(service: String, message: ByteArray) {
        val json = JSONObject(String(message, Charsets.UTF_8))
        val type = json.optString("type")
        when (type) {
            "begin_session" -> event("capabilities", capabilities())
            "request" -> request(json)
            else -> if (seen.add("$type/$service")) context.log(3, "lab.echo: first $type for $service")
        }
    }

    private fun request(json: JSONObject) {
        val id = json.getLong("id")
        when (val kind = json.optString("kind")) {
            "ads.show" -> {
                val unit = json.optJSONObject("params")?.optString("unit_id").orEmpty()
                context.log(2, "lab.echo: ads.show id=$id, replying in $delayMs ms")
                handler.postDelayed({
                    event("ads.presented", JSONObject().put("id", id))
                    event("ads.impression", JSONObject().put("id", id))
                    event("ads.reward", JSONObject().put("id", id).put("unit_id", unit))
                    event("ads.dismissed", JSONObject().put("id", id))
                    context.log(2, "lab.echo: ads.reward id=$id sent")
                }, delayMs.toLong())
            }
            "review.request" -> event("result", result(id, JSONObject().put("status", "completed")))
            else -> {
                if (seen.add("request/$kind")) context.log(3, "lab.echo: unsupported request $kind")
                event("result", result(id, JSONObject().put("status", "unsupported").put("reason", "provider_error")))
            }
        }
    }

    private fun result(id: Long, outcome: JSONObject) = JSONObject().put("id", id).put("outcome", outcome)

    private fun capabilities(): JSONObject {
        val map = JSONObject()
        for (service in ALL_SERVICES) {
            val info = JSONObject()
            if (service in UNAVAILABLE) info.put("available", false).put("reason", "platform") else info.put("available", true)
            map.put(service, info)
        }
        return JSONObject().put("services", map)
    }

    private fun event(kind: String, data: JSONObject) {
        val envelope = JSONObject().put("port", 1).put("type", "event").put("kind", kind).put("data", data)
        context.send(envelope.toString().toByteArray(Charsets.UTF_8))
    }

    private companion object {
        const val EXTRA = "engine.lab.echo"
        const val DEFAULT_DELAY_MS = 500
        const val MAX_DELAY_MS = 10_000
        val UNAVAILABLE = setOf("cloud", "network_time")
        val ALL_SERVICES = listOf(
            "ads", "consent", "tracking", "purchases", "notifications", "analytics", "remote_config",
            "crash", "haptics", "share", "review", "open_url", "store_page", "cloud", "network_time",
        )
    }
}
