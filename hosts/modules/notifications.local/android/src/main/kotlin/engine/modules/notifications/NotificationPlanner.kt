package engine.modules.notifications

import java.time.LocalDate
import java.time.ZoneId

/** When an entry is due: a UTC instant, or a wall-clock time resolved in the phone's zone. */
sealed interface Fire {
    data class At(val utcMs: Long) : Fire

    /** [localDay] counts days since 1970-01-01. */
    data class Local(val localDay: Long, val hour: Int, val minute: Int) : Fire
}

data class Entry(
    val key: String,
    val fire: Fire,
    val windowMin: Int,
    val channel: String,
    val title: String,
    val body: String,
    val thread: String?,
)

/** What one wake does: show [post], store [keep], set the alarm for [nextUtcMs] (none when null). */
data class Wake(val post: List<Entry>, val keep: List<Entry>, val nextUtcMs: Long?)

/** Every decision of the module, free of Android so it runs in a JVM test. */
object NotificationPlanner {
    /** The floor of `window_min`: the alarm itself may be delivered up to an hour late. */
    const val MIN_WINDOW_MIN = 90

    /** As many delivered taps are remembered as a plan has entries. */
    private const val REMEMBERED_TAPS = 16

    /** A time in a spring gap moves forward by the gap; a time that occurs twice is the first. */
    fun fireMs(fire: Fire, zone: ZoneId): Long = when (fire) {
        is Fire.At -> fire.utcMs
        is Fire.Local -> LocalDate.ofEpochDay(fire.localDay)
            .atTime(fire.hour, fire.minute)
            .atZone(zone)
            .toInstant()
            .toEpochMilli()
    }

    /**
     * A due entry leaves the plan. It is shown only if allowed, the game is not in front and it
     * is no later than its window.
     */
    fun wake(entries: List<Entry>, nowMs: Long, zone: ZoneId, allowed: Boolean, inFront: Boolean): Wake {
        val (later, due) = entries.map { it to fireMs(it.fire, zone) }.partition { it.second > nowMs }
        val post = if (allowed && !inFront) {
            due.filter { (entry, at) -> nowMs <= at + maxOf(entry.windowMin, MIN_WINDOW_MIN) * 60_000L }
                .sortedBy { it.second }
                .map { it.first }
        } else {
            emptyList()
        }
        return Wake(post, later.map { it.first }, if (allowed) later.minOfOrNull { it.second } else null)
    }

    /** The delivered taps with [tap] added, or null when it was delivered before. */
    fun takeTap(taken: List<String>, tap: String): List<String>? =
        if (tap in taken) null else (taken + tap).takeLast(REMEMBERED_TAPS)

    /**
     * [enabled] is `areNotificationsEnabled()`. "Never asked" stays apart from "denied", so a game
     * can offer its own explanation while the answer is open. Below API 33 there is no dialog: a
     * phone that blocks the app is denied at once.
     */
    fun authorization(enabled: Boolean, sdk: Int, asked: Boolean): String = when {
        sdk >= 33 && enabled -> "authorized"
        sdk >= 33 -> if (asked) "denied" else "not_determined"
        !enabled -> "denied"
        else -> if (asked) "authorized" else "not_determined"
    }

    // The port messages. Keys match [a-z][a-z0-9_]* and everything else is a number or a fixed
    // word, so nothing needs escaping.
    fun status(authorization: String): String =
        event("notifications.status", """{"authorization":"$authorization"}""")

    fun result(id: Long, authorization: String): String =
        event("result", """{"id":$id,"outcome":{"status":"completed","authorization":"$authorization"}}""")

    fun opened(key: String, planRevision: Long): String =
        event("notifications.opened", """{"key":"$key","plan_revision":$planRevision}""")

    private fun event(kind: String, data: String) = """{"port":1,"type":"event","kind":"$kind","data":$data}"""
}
