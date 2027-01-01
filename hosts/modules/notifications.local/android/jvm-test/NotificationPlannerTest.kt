package engine.modules.notifications

import java.time.LocalDate
import java.time.LocalDateTime
import java.time.ZoneId
import java.time.ZoneOffset
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * Run inside an exported project (modules carry no test sources): copy this file and the planner
 * to `engine-services/src/test/kotlin/engine/modules/notifications/`, and `port-golden/` to
 * `engine-services/src/test/resources/`, then `./gradlew :engine-services:testDebugUnitTest`.
 */
class NotificationPlannerTest {
    private val utc = ZoneId.of("UTC")
    private val newYork = ZoneId.of("America/New_York")
    private val now = 1_800_000_000_000L
    private val minute = 60_000L

    private fun at(key: String, utcMs: Long, windowMin: Int = 60) =
        Entry(key, Fire.At(utcMs), windowMin, "reminders", "Title", "Body", null)

    private fun wake(entries: List<Entry>, nowMs: Long = now, allowed: Boolean = true, inFront: Boolean = false) =
        NotificationPlanner.wake(entries, nowMs, utc, allowed, inFront)

    @Test
    fun pastEntriesAreDroppedAndTheEarliestFutureOneIsNext() {
        val old = at("old", now - 24 * 60 * minute)
        val late = at("late", now + 2 * minute)
        val soon = at("soon", now + minute)
        assertEquals(Wake(emptyList(), listOf(late, soon), now + minute), wake(listOf(old, late, soon)))
    }

    @Test
    fun localTimeFollowsTheZoneAcrossDaylightSaving() {
        fun local(year: Int, month: Int, day: Int, hour: Int) =
            Fire.Local(LocalDate.of(year, month, day).toEpochDay(), hour, 30)

        fun utcMs(year: Int, month: Int, day: Int, hour: Int) =
            LocalDateTime.of(year, month, day, hour, 30).toInstant(ZoneOffset.UTC).toEpochMilli()

        // 02:30 does not exist on this day and becomes 03:30 (UTC-4).
        assertEquals(utcMs(2027, 3, 14, 7), NotificationPlanner.fireMs(local(2027, 3, 14, 2), newYork))
        // 01:30 occurs twice and is the first one (UTC-4).
        assertEquals(utcMs(2026, 11, 1, 5), NotificationPlanner.fireMs(local(2026, 11, 1, 1), newYork))
        assertEquals(utcMs(2027, 3, 14, 2), NotificationPlanner.fireMs(local(2027, 3, 14, 2), utc))
    }

    @Test
    fun theWindowHasAFloorOfNinetyMinutes() {
        for ((window, last) in listOf(0 to 90, 60 to 90, 120 to 120)) {
            val entry = at("daily", now, window)
            assertEquals("window $window", listOf(entry), wake(listOf(entry), now + last * minute).post)
            val stale = wake(listOf(entry), now + (last + 1) * minute)
            assertEquals("window $window", Wake(emptyList(), emptyList(), null), stale)
        }
    }

    @Test
    fun dueEntriesArePostedInOrderAndOnlyOnce() {
        val second = at("second", now - minute)
        val first = at("first", now - 2 * minute)
        val future = at("future", now + minute)
        val woke = wake(listOf(second, future, first))
        assertEquals(Wake(listOf(first, second), listOf(future), now + minute), woke)
        assertEquals(emptyList<Entry>(), wake(woke.keep).post)
    }

    @Test
    fun notAllowedSetsNoAlarmAndInFrontShowsNothing() {
        val due = at("due", now)
        val future = at("future", now + minute)
        val refused = wake(listOf(due, future), allowed = false)
        assertEquals(Wake(emptyList(), listOf(future), null), refused)
        assertNull(refused.nextUtcMs)
        assertEquals(Wake(emptyList(), listOf(future), now + minute), wake(listOf(due, future), inFront = true))
    }

    @Test
    fun aTapIsTakenOnce() {
        val taken = NotificationPlanner.takeTap(emptyList(), "daily@1")!!
        assertNull(NotificationPlanner.takeTap(taken, "daily@1"))
        // The same key shown again is another tap.
        assertEquals(listOf("daily@1", "daily@2"), NotificationPlanner.takeTap(taken, "daily@2"))
    }

    @Test
    fun authorizationSeparatesNeverAskedFromDenied() {
        fun state(enabled: Boolean, sdk: Int, asked: Boolean) =
            NotificationPlanner.authorization(enabled, sdk, asked)
        assertEquals("authorized", state(enabled = true, sdk = 33, asked = false))
        assertEquals("authorized", state(enabled = true, sdk = 33, asked = true))
        assertEquals("not_determined", state(enabled = false, sdk = 33, asked = false))
        assertEquals("denied", state(enabled = false, sdk = 33, asked = true))
        assertEquals("not_determined", state(enabled = true, sdk = 32, asked = false))
        assertEquals("authorized", state(enabled = true, sdk = 32, asked = true))
        assertEquals("denied", state(enabled = false, sdk = 32, asked = false))
        assertEquals("denied", state(enabled = false, sdk = 32, asked = true))
    }

    @Test
    fun messagesEqualThePortGoldens() {
        fun golden(name: String) = javaClass.getResource("/port-golden/$name.json")!!.readText()
        assertEquals(golden("status"), NotificationPlanner.status("authorized"))
        assertEquals(golden("result"), NotificationPlanner.result(7, "authorized"))
        assertEquals(golden("opened"), NotificationPlanner.opened("daily", 3))
    }
}
