package engine.modules.notifications

import android.app.AlarmManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.drawable.Icon
import android.net.Uri
import android.os.Build
import android.util.AtomicFile
import android.util.Log
import java.io.File
import java.io.FileNotFoundException
import java.time.ZoneId
import org.json.JSONArray
import org.json.JSONObject

/**
 * The stored plan, the one alarm and the notifications it leads to. Used by the module and by
 * [NotificationReceiver] in a process without the engine; everything runs on the main thread.
 */
object NotificationSchedule {
    /** True while the game is in front. A process started by a broadcast has no game in front. */
    var inFront = false

    private const val TAG = "Notifications"
    private const val FILE = "engine-notifications.json"
    private const val ACTION_DUE = "engine.notifications.DUE"
    const val ACTION_OPENED = "engine.notifications.OPENED"
    const val EXTRA_KEY = "key"
    const val EXTRA_REVISION = "plan_revision"
    const val EXTRA_POSTED_MS = "posted_ms"
    private const val EARLY_ANDROID_WINDOW_MS = 30 * 60_000L
    private const val ICON_PX = 96

    private data class State(
        val asked: Boolean,
        val revision: Long,
        val entries: List<Entry>,
        val taps: List<String>,
    )

    fun authorization(context: Context): String = NotificationPlanner.authorization(
        manager(context).areNotificationsEnabled(),
        Build.VERSION.SDK_INT,
        read(context).asked,
    )

    fun setAsked(context: Context) {
        write(context, read(context).copy(asked = true))
    }

    /**
     * True the first time this tap is seen. Stored before the tap is sent: a crash in between
     * loses it, never doubles it.
     */
    fun takeTap(context: Context, tap: String): Boolean {
        val state = read(context)
        val taps = NotificationPlanner.takeTap(state.taps, tap) ?: return false
        return write(context, state.copy(taps = taps))
    }

    /** Revision 0 means the game has not stated a plan yet: the stored one stays. */
    fun adopt(context: Context, revision: Long, entries: JSONArray) {
        if (revision == 0L) return
        write(context, read(context).copy(revision = revision, entries = parse(entries)))
        run(context)
    }

    /** No entries and no alarm; whether the player was asked is kept. */
    fun clear(context: Context) {
        write(context, read(context).copy(entries = emptyList()))
        arm(context, null)
    }

    /** The single path after a plan change, an alarm, a boot, a clock or a permission change. */
    fun run(context: Context) {
        val state = read(context)
        val wake = NotificationPlanner.wake(
            state.entries,
            System.currentTimeMillis(),
            ZoneId.systemDefault(),
            authorization(context) == "authorized",
            inFront,
        )
        // Stored before anything is shown: a crash in between loses a reminder, never doubles it.
        val stored = wake.keep == state.entries || write(context, state.copy(entries = wake.keep))
        if (stored) wake.post.forEach { post(context, it, state.revision) }
        // Always, also for an unchanged plan: after a force-stop the file is right and the alarm is gone.
        arm(context, wake.nextUtcMs)
    }

    /** Calling it again updates the name; Android keeps channels across processes. */
    fun createChannel(context: Context, key: String, name: String, importance: String) {
        val level = when (importance) {
            "low" -> NotificationManager.IMPORTANCE_LOW
            "high" -> NotificationManager.IMPORTANCE_HIGH
            else -> NotificationManager.IMPORTANCE_DEFAULT
        }
        manager(context).createNotificationChannel(NotificationChannel(key, name, level))
    }

    private fun manager(context: Context) = context.getSystemService(NotificationManager::class.java)

    private fun arm(context: Context, atUtcMs: Long?) {
        val alarms = context.getSystemService(AlarmManager::class.java)
        val due = PendingIntent.getBroadcast(
            context,
            0,
            Intent(context, NotificationReceiver::class.java).setAction(ACTION_DUE),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        when {
            atUtcMs == null -> alarms.cancel(due)
            // Inexact, needs no permission and fires in Doze; at most an hour late.
            Build.VERSION.SDK_INT >= 31 -> alarms.setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, atUtcMs, due)
            // Before API 31 that call has no cap on its delay, so state a window.
            else -> alarms.setWindow(AlarmManager.RTC_WAKEUP, atUtcMs, EARLY_ANDROID_WINDOW_MS, due)
        }
    }

    private fun post(context: Context, entry: Entry, revision: Long) {
        // The data makes each key's intent distinct from the others'.
        val open = Intent(ACTION_OPENED, Uri.parse("engine-notification:${entry.key}"))
            .setClassName(context, "engine.host.EngineActivity")
            .putExtra(EXTRA_KEY, entry.key)
            .putExtra(EXTRA_REVISION, revision)
            // Tells this showing of the key from a later one.
            .putExtra(EXTRA_POSTED_MS, System.currentTimeMillis())
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        val tap = PendingIntent.getActivity(
            context, 0, open, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val builder = Notification.Builder(context, entry.channel)
            .setContentTitle(entry.title)
            .setContentText(entry.body)
            .setStyle(Notification.BigTextStyle().bigText(entry.body))
            .setSmallIcon(smallIcon(context))
            .setContentIntent(tap)
            .setAutoCancel(true)
            .setWhen(NotificationPlanner.fireMs(entry.fire, ZoneId.systemDefault()))
            .setShowWhen(true)
        entry.thread?.let { builder.setGroup(it) }
        manager(context).notify("engine.${context.packageName}.${entry.key}", 0, builder.build())
    }

    /**
     * The launcher's monochrome layer when the game has one. Looking it up by name is safe because
     * the host template does not shrink resources.
     */
    private fun smallIcon(context: Context): Icon {
        val resources = context.resources
        val id = resources.getIdentifier("ic_launcher_monochrome", "mipmap", context.packageName)
        val layer = if (id != 0) BitmapFactory.decodeResource(resources, id) else null
        if (layer == null) return Icon.createWithResource("android", android.R.drawable.ic_popup_reminder)
        // The centre 72 of the layer's 108 dp; the rest is launcher bleed.
        val size = layer.width * 72 / 108
        val inset = (layer.width - size) / 2
        val centre = Bitmap.createBitmap(layer, inset, inset, size, size)
        return Icon.createWithBitmap(Bitmap.createScaledBitmap(centre, ICON_PX, ICON_PX, true))
    }

    // ---- the file: not backed up, so a restored phone fires no old plan ------------------------

    private fun file(context: Context) = AtomicFile(File(context.noBackupFilesDir, FILE))

    private fun read(context: Context): State {
        val empty = State(asked = false, revision = 0, entries = emptyList(), taps = emptyList())
        return try {
            val json = JSONObject(String(file(context).readFully(), Charsets.UTF_8))
            val taps = json.getJSONArray("taps")
            State(
                json.getBoolean("asked"),
                json.getLong("revision"),
                parse(json.getJSONArray("entries")),
                (0 until taps.length()).map { taps.getString(it) },
            )
        } catch (e: FileNotFoundException) {
            empty
        } catch (e: Exception) {
            Log.w(TAG, "the stored plan is unreadable: $e")
            empty
        }
    }

    private fun write(context: Context, state: State): Boolean {
        val json = JSONObject()
            .put("asked", state.asked)
            .put("revision", state.revision)
            .put("entries", JSONArray(state.entries.map { toJson(it) }))
            .put("taps", JSONArray(state.taps))
        val file = file(context)
        return try {
            val out = file.startWrite()
            try {
                out.write(json.toString().toByteArray(Charsets.UTF_8))
                file.finishWrite(out)
                true
            } catch (e: Exception) {
                file.failWrite(out)
                throw e
            }
        } catch (e: Exception) {
            Log.w(TAG, "the plan was not stored: $e")
            false
        }
    }

    /** The port's `PlanEntry` objects. */
    private fun parse(entries: JSONArray): List<Entry> = (0 until entries.length()).map { index ->
        val json = entries.getJSONObject(index)
        val fire = json.getJSONObject("fire")
        Entry(
            key = json.getString("key"),
            fire = fire.optJSONObject("at")?.let { Fire.At(it.getLong("utc_ms")) }
                ?: fire.getJSONObject("local").let {
                    Fire.Local(it.getLong("local_day"), it.getInt("hour"), it.getInt("minute"))
                },
            windowMin = json.getInt("window_min"),
            channel = json.getString("channel"),
            title = json.getString("title"),
            body = json.getString("body"),
            thread = if (json.has("thread")) json.getString("thread") else null,
        )
    }

    private fun toJson(entry: Entry): JSONObject {
        val fire = when (val due = entry.fire) {
            is Fire.At -> JSONObject().put("at", JSONObject().put("utc_ms", due.utcMs))
            is Fire.Local -> JSONObject().put(
                "local",
                JSONObject().put("local_day", due.localDay).put("hour", due.hour).put("minute", due.minute),
            )
        }
        // A null thread leaves the key out.
        return JSONObject()
            .put("key", entry.key)
            .put("fire", fire)
            .put("window_min", entry.windowMin)
            .put("channel", entry.channel)
            .put("title", entry.title)
            .put("body", entry.body)
            .put("thread", entry.thread)
    }
}
