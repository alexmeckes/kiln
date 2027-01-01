package engine.modules.notifications

import android.app.Activity
import android.app.NotificationManager
import android.content.Intent
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.contract.ActivityResultContracts
import engine.host.Eh
import engine.services.EngineModule
import engine.services.EngineModuleContext
import org.json.JSONObject

/**
 * `notifications.local`: the game's reminder plan, shown by Android while the game is closed.
 * The plan lives in [NotificationSchedule]; this class is its bridge to the engine port.
 */
class NotificationsLocalModule(private val context: EngineModuleContext) : EngineModule {
    override val services: List<String> = listOf("notifications")

    private var permission: ActivityResultLauncher<String>? = null
    private var pendingId: Long? = null

    /** True once this session's `begin_session` enabled the service. */
    private var began = false
    private var sentAuthorization: String? = null

    private val app get() = context.application

    override fun onCreate(activity: Activity, savedInstanceState: Bundle?) {
        permission = (activity as ComponentActivity).activityResultRegistry.register(
            "engine.notifications.permission",
            ActivityResultContracts.RequestPermission(),
        ) {
            // A result redelivered to a new process has no request to answer.
            val id = pendingId
            pendingId = null
            answer(id)
        }
        // A task restored from Recents or from saved state carries an old tap again.
        val intent = activity.intent ?: return
        if (savedInstanceState == null && intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY == 0) {
            deliverTap(intent)
        }
    }

    override fun onNewIntent(intent: Intent) = deliverTap(intent)

    override fun receive(service: String, message: ByteArray) {
        val json = JSONObject(String(message, Charsets.UTF_8))
        when (json.optString("type")) {
            "begin_session" -> beginSession(json.getJSONObject("services").getJSONObject("notifications"))
            "reconcile" -> {
                val plan = json.optJSONArray("notifications") ?: return
                if (began) NotificationSchedule.adopt(app, json.getLong("revision"), plan)
            }
            "request" -> if (json.optString("kind") == "notifications.authorize") authorize(json.getLong("id"))
        }
    }

    override fun osState(state: Int) {
        NotificationSchedule.inFront = state != Eh.BACKGROUND
        if (state != Eh.ACTIVE || !began) return
        // The player may have changed the permission in the phone's settings.
        if (NotificationSchedule.authorization(app) != sentAuthorization) {
            sendStatus()
            NotificationSchedule.run(app)
        }
    }

    private fun beginSession(entry: JSONObject) {
        began = entry.getBoolean("enabled")
        if (!began) {
            NotificationSchedule.clear(app)
            return
        }
        val channels = entry.getJSONObject("config").getJSONObject("channels")
        for (key in channels.keys()) {
            val channel = channels.getJSONObject(key)
            NotificationSchedule.createChannel(app, key, channel.getString("name"), channel.getString("importance"))
        }
        sendStatus()
        // Arms the stored plan after a force-stop, even if the game has nothing new to say.
        NotificationSchedule.run(app)
    }

    private fun authorize(id: Long) {
        NotificationSchedule.setAsked(app)
        val launcher = permission
        val enabled = app.getSystemService(NotificationManager::class.java).areNotificationsEnabled()
        if (Build.VERSION.SDK_INT >= 33 && !enabled && launcher != null) {
            pendingId = id
            launcher.launch("android.permission.POST_NOTIFICATIONS")
        } else {
            answer(id)
        }
    }

    private fun answer(id: Long?) {
        if (id != null) send(NotificationPlanner.result(id, NotificationSchedule.authorization(app)))
        sendStatus()
        NotificationSchedule.run(app)
    }

    private fun sendStatus() {
        val authorization = NotificationSchedule.authorization(app)
        sentAuthorization = authorization
        send(NotificationPlanner.status(authorization))
    }

    /** The shell holds the event until the engine is ready. */
    private fun deliverTap(intent: Intent) {
        if (intent.action != NotificationSchedule.ACTION_OPENED) return
        val key = intent.getStringExtra(NotificationSchedule.EXTRA_KEY) ?: return
        // A task killed in front and reopened from the launcher carries its tap again.
        val posted = intent.getLongExtra(NotificationSchedule.EXTRA_POSTED_MS, 0)
        if (!NotificationSchedule.takeTap(app, "$key@$posted")) return
        send(NotificationPlanner.opened(key, intent.getLongExtra(NotificationSchedule.EXTRA_REVISION, 0)))
    }

    private fun send(message: String) = context.send(message.toByteArray(Charsets.UTF_8))
}
