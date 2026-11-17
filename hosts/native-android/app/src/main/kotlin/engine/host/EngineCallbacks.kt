package engine.host

/**
 * J3: the callbacks of `EhCallbacks`. Everything except [wake] runs on the engine thread (the
 * main Looper), inside an ABI call, and must not call [EngineNative] (T5, C7). [wake] may come from
 * any thread and must only schedule a poll.
 */
interface EngineCallbacks {
    fun log(level: Int, message: String)

    fun fault(code: String, message: String, recoveryOptions: Int)

    fun hostState(flags: Int)

    fun setFrameRate(minHz: Float, maxHz: Float, preferredHz: Float)

    fun serviceRequest(service: String, json: ByteArray)

    /** Fills `out = [utcMs, monotonicMs, utcOffsetMin]` and returns the boot id; `null` means no clock (B6). */
    fun readClock(out: LongArray): String?

    fun wake()
}
