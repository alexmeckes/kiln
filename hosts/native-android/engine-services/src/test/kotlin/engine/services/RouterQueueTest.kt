package engine.services

import engine.services.RouterQueue.Delivery
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** B4 and B5 on Android: send order, `EH_BUSY` kept and retried after a poll, one poll per delivering drain. */
class RouterQueueTest {
    /** Everything the queue does, in order: `deliver:<m>`, `poll`, `log:<text>`, `post`. */
    private class Rig(var isReady: Boolean = true, val verdict: (String) -> Delivery = { Delivery.ACCEPTED }) {
        val events = ArrayList<String>()
        var polls = 0
        val posted = ArrayList<Runnable>()
        val queue = RouterQueue(
            deliver = { bytes ->
                val m = String(bytes)
                val v = verdict(m)
                if (v == Delivery.ACCEPTED) events.add("deliver:$m")
                else events.add("try:$m:$v")
                v
            },
            post = { events.add("post"); posted.add(it) },
            poll = { polls++; events.add("poll") },
            ready = { isReady },
            log = { events.add("log:$it") },
        )

        fun offer(vararg m: String) = m.forEach { queue.offer(it.toByteArray()) }

        fun runPosted() {
            val batch = ArrayList(posted)
            posted.clear()
            batch.forEach { it.run() }
        }
    }

    @Test
    fun inboundOrderAcrossThreads() {
        val received = ArrayList<String>()
        var polls = 0
        val engine = Executors.newSingleThreadExecutor()
        val queue = RouterQueue(
            deliver = { received.add(String(it)); Delivery.ACCEPTED },
            post = { engine.execute(it) },
            poll = { polls++ },
            ready = { true },
            log = {},
        )
        val start = CountDownLatch(1)
        val producers = (0 until 3).map { p ->
            Thread {
                start.await()
                for (i in 0 until 100) engine.execute { queue.offer("$p:$i".toByteArray()) }
            }.also { it.start() }
        }
        start.countDown()
        producers.forEach { it.join() }
        engine.shutdown()
        assertTrue(engine.awaitTermination(10, TimeUnit.SECONDS))
        assertEquals(300, received.size)
        for (p in 0 until 3) {
            assertEquals((0 until 100).map { "$p:$it" }, received.filter { it.startsWith("$p:") })
        }
        assertTrue(polls >= 1)
    }

    @Test
    fun busyKeepsHeadAndRetriesAfterPoll() {
        // The core stays busy for m3 until a third poll has run: m1 and m2 each end a drain with one, the retry adds the third.
        lateinit var rig: Rig
        rig = Rig(verdict = { m -> if (m == "m3" && rig.polls < 3) Delivery.BUSY else Delivery.ACCEPTED })
        rig.offer("m1", "m2", "m3", "m4", "m5")
        assertEquals(listOf("deliver:m1", "poll", "deliver:m2", "poll", "try:m3:BUSY", "post"), rig.events)
        assertEquals(1, rig.posted.size)
        val before = rig.events.size
        rig.offer("m6")
        assertEquals("no deliver call and no second retry while busy", before, rig.events.size)
        assertEquals(1, rig.posted.size)
        assertEquals(4, rig.queue.pending) // m3 to m6
        rig.events.clear()
        rig.runPosted()
        assertEquals(
            listOf("poll", "deliver:m3", "deliver:m4", "deliver:m5", "deliver:m6", "poll"),
            rig.events,
        )
        assertEquals(0, rig.queue.pending)
    }

    @Test
    fun rejectedDropsOnlyThatMessage() {
        val rig = Rig(verdict = { if (it == "m2") Delivery.REJECTED else Delivery.ACCEPTED })
        rig.offer("m1", "m2", "m3")
        assertEquals(1, rig.events.count { it == "log:service event dropped" })
        assertEquals(listOf("deliver:m1", "deliver:m3"), rig.events.filter { it.startsWith("deliver:") })
        assertEquals(0, rig.queue.pending)
    }

    @Test
    fun offeredBeforeReadyArriveAtTheFirstDrain() {
        val rig = Rig(isReady = false)
        rig.offer("a", "b", "c")
        assertTrue(rig.events.isEmpty())
        assertEquals(3, rig.queue.pending)
        rig.isReady = true
        rig.queue.drain()
        assertEquals(listOf("deliver:a", "deliver:b", "deliver:c", "poll"), rig.events)
    }

    @Test
    fun pollsOnceAfterADeliveringDrain() {
        val rig = Rig(verdict = { if (it.startsWith("x")) Delivery.REJECTED else Delivery.ACCEPTED })
        rig.queue.drain()
        rig.offer("x1", "x2")
        assertEquals(0, rig.polls)
        rig.isReady = false
        rig.offer("m1", "m2", "m3", "m4")
        rig.events.clear()
        rig.isReady = true
        rig.queue.drain()
        assertEquals(listOf("deliver:m1", "deliver:m2", "deliver:m3", "deliver:m4", "poll"), rig.events)
    }
}
