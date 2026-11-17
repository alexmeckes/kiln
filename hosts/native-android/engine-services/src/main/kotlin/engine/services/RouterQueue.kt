package engine.services

import java.util.ArrayDeque

/**
 * B4 on Android: the shell's inbound port-event FIFO. Engine-thread confined; the host posts every
 * `context.send` to the engine thread and calls [offer] there.
 *
 * Events go out head first. `EH_BUSY` keeps the head and schedules one retry through [post] that
 * polls first (the poll empties the core's queue into the driver, B4) and then drains again, so a
 * BACKGROUND host with no frame still makes progress and nothing spins (EI-679). A drain that
 * delivered at least one event ends with one [poll], so a grant that arrives while no frame runs
 * is pumped and journaled before the poll returns (B5).
 */
class RouterQueue(
    private val deliver: (ByteArray) -> Delivery, // engine_host_service_event, mapped
    private val post: (Runnable) -> Unit,         // Handler(mainLooper).post
    private val poll: () -> Unit,                 // engine_host_poll on the bound handle
    private val ready: () -> Boolean,             // phase == READY
    private val log: (String) -> Unit,            // warn level
) {
    enum class Delivery { ACCEPTED, BUSY, REJECTED }

    private val queue = ArrayDeque<ByteArray>()
    private var retryScheduled = false

    val pending: Int get() = queue.size

    fun offer(message: ByteArray) {
        queue.addLast(message)
        drain()
    }

    fun drain() {
        if (!ready()) return
        var accepted = 0
        while (!retryScheduled) {
            val head = queue.peekFirst() ?: break
            when (deliver(head)) {
                Delivery.ACCEPTED -> {
                    queue.removeFirst()
                    accepted++
                }
                Delivery.REJECTED -> {
                    log("service event dropped")
                    queue.removeFirst()
                }
                Delivery.BUSY -> {
                    retryScheduled = true
                    post(Runnable {
                        retryScheduled = false
                        if (ready()) {
                            poll()
                            drain()
                        }
                    })
                }
            }
        }
        if (accepted > 0) poll()
    }

    fun clear() {
        queue.clear()
    }
}
