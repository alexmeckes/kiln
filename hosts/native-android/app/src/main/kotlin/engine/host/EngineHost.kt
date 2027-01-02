package engine.host

import android.app.Activity
import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.Surface
import androidx.core.content.FileProvider
import engine.services.RouterQueue
import engine.services.ServiceRouter
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

/**
 * The only caller of [EngineNative]. It owns the handle and the process owns A6 (one live host):
 * a new instance first closes the previous one on the main thread and its prepare waits until the
 * previous prepare, if any, has settled ([takeOver]). It prepares
 * on a single-thread executor (T3), makes `poll` the binding call on the main thread (T2, A9),
 * replays the state the activity reported while prepare ran, and carries module events to the
 * engine through a [RouterQueue]: send order, `EH_BUSY` retried after a poll, one poll after each
 * delivered batch (T5, B4, B5). Every method except [send], [postLab] and [Callbacks.wake] runs on the
 * main thread, which is the engine thread (T1).
 */
internal class EngineHost(
    private val appContext: Context,
    private val router: () -> ServiceRouter,
    private val listener: Listener,
) {
    interface Listener {
        fun onHostState(flags: Int)

        fun onFrameRate(minHz: Float, maxHz: Float, preferredHz: Float)

        /** A fault or a failed prepare; [recoveryOptions] are the `Eh.RECOVERY_*` bits offered. */
        fun onFault(code: String, message: String, recoveryOptions: Int)
    }

    private enum class Phase { IDLE, PREPARING, READY, DESTROYED }

    private class SurfaceState(val surface: Surface, var width: Int, var height: Int, var scale: Float)

    private val main = Handler(Looper.getMainLooper())
    private val worker = Executors.newSingleThreadExecutor { runnable -> Thread(runnable, "engine-prepare") }
    private var phase = Phase.IDLE
    private var handle = 0L
    private var generation = 0
    private var config: EngineConfig? = null

    // State the activity reported; replayed once the handle is bound.
    private var surface: SurfaceState? = null
    private var attached = false
    private var insets: Pair<FloatArray, FloatArray>? = null
    private var lifecycle = Eh.INACTIVE
    private var lifecycleSent = -1

    /** The last audio event was an interruption; going to the background gives up the audio focus and ends it. */
    private var interrupted = false
    private val inbound = RouterQueue(
        deliver = { bytes ->
            when (val status = EngineNative.serviceEvent(handle, bytes)) {
                Eh.OK -> RouterQueue.Delivery.ACCEPTED
                Eh.BUSY -> RouterQueue.Delivery.BUSY
                else -> {
                    write(Eh.LOG_WARN, "service event refused ($status)")
                    RouterQueue.Delivery.REJECTED
                }
            }
        },
        post = { main.post(it) },
        poll = { EngineNative.poll(handle) },
        ready = { phase == Phase.READY },
        log = { write(Eh.LOG_WARN, it) },
    )
    private var previousSettled: CountDownLatch? = null

    private val callbacks = object : EngineCallbacks {
        override fun log(level: Int, message: String) = write(level, message)

        override fun fault(code: String, message: String, recoveryOptions: Int) {
            write(Eh.LOG_ERROR, "fault $code: $message")
            listener.onFault(code, message, recoveryOptions)
        }

        override fun hostState(flags: Int) = listener.onHostState(flags)

        override fun setFrameRate(minHz: Float, maxHz: Float, preferredHz: Float) =
            listener.onFrameRate(minHz, maxHz, preferredHz)

        override fun serviceRequest(service: String, json: ByteArray) = router().deliver(service, json)

        override fun readClock(out: LongArray): String = HostClock.read(out)

        override fun wake() {
            main.post { if (phase == Phase.READY) EngineNative.poll(handle) }
        }
    }

    fun write(level: Int, message: String) {
        val priority = when (level) {
            Eh.LOG_ERROR -> Log.ERROR
            Eh.LOG_WARN -> Log.WARN
            Eh.LOG_INFO -> Log.INFO
            else -> Log.DEBUG
        }
        Log.println(priority, TAG, message)
    }

    // ---- prepare, restart, destroy -----------------------------------------------------------

    /** A7 on the worker, then the binding call on the main thread. */
    fun start(config: EngineConfig) {
        check(phase == Phase.IDLE || phase == Phase.DESTROYED) { "a host is already live" }
        this.config = config
        takeOver()
        val waitFor = previousSettled
        val settled = CountDownLatch(1)
        previousSettled = null
        lastSettled = settled
        phase = Phase.PREPARING
        val mine = ++generation
        val assets = appContext.assets
        worker.execute {
            // A prepare still in flight on an old instance's worker must settle (and be destroyed) first.
            waitFor?.await(PREPARE_WAIT_SECONDS, TimeUnit.SECONDS)
            val out = LongArray(1)
            val error = arrayOfNulls<String>(1)
            val status = try {
                EngineNative.prepare(config, assets, appContext, callbacks, out, error)
            } catch (e: Throwable) {
                error[0] = e.toString()
                Eh.ERR
            }
            main.post {
                try {
                    prepared(mine, status, out[0], error[0])
                } finally {
                    settled.countDown()
                }
            }
        }
    }

    private fun prepared(mine: Int, status: Int, newHandle: Long, error: String?) {
        if (mine != generation || phase != Phase.PREPARING) {
            // Destroyed while preparing: nothing may keep the handle.
            if (status == Eh.OK && newHandle != 0L) EngineNative.destroy(newHandle)
            return
        }
        if (status != Eh.OK || newHandle == 0L) {
            phase = Phase.IDLE
            write(Eh.LOG_ERROR, "prepare failed ($status): ${error ?: ""}")
            listener.onFault("prepare", error ?: "status $status", 0)
            return
        }
        handle = newHandle
        phase = Phase.READY
        // A9: the binding call first, then insets, the surface, the lifecycle and an audio interruption.
        EngineNative.poll(handle)
        insets?.let { (safe, gesture) -> EngineNative.insets(handle, safe, gesture) }
        surface?.let { attach(it) }
        lifecycleSent = -1
        sendLifecycle()
        if (interrupted) EngineNative.audio(handle, Eh.AUDIO_INTERRUPTED)
        // R3: events sent before READY (modules built in onCreate, SDK callbacks) go out now, in order.
        inbound.drain()
    }

    /** A6 belongs to the shell: the previous live instance is closed here, on the main thread, before this one prepares. */
    private fun takeOver() {
        val old = live
        previousSettled = lastSettled
        if (old != null && old !== this) old.close()
        live = this
    }

    /** F2: `engine_host_destroy`, then `engine_host_prepare` with the same configuration. */
    fun restart() {
        val saved = config ?: return
        destroy()
        phase = Phase.IDLE
        start(saved)
    }

    /**
     * F4 `EXPORT_SAVES`: copy the saves into a new empty `cacheDir/engine-export/<millis>/` (older
     * exports are deleted first) and share them through the `FileProvider` in a chooser. False when
     * the handle refused the export (bounds, or not in RECOVERY or FAULTED).
     */
    fun exportSaves(activity: Activity): Boolean {
        if (phase != Phase.READY) return false
        val root = File(appContext.cacheDir, EXPORT_DIR)
        root.listFiles()?.forEach { it.deleteRecursively() }
        val dir = File(root, System.currentTimeMillis().toString())
        if (!dir.mkdirs()) return false
        if (EngineNative.recover(handle, Eh.RECOVERY_EXPORT_SAVES, dir.absolutePath) != Eh.OK) {
            write(Eh.LOG_WARN, "export saves refused")
            dir.deleteRecursively()
            return false
        }
        val authority = "${appContext.packageName}.engine.files"
        val uris = ArrayList<Uri>()
        dir.walkTopDown().filter { it.isFile }.forEach {
            uris.add(FileProvider.getUriForFile(appContext, authority, it))
        }
        if (uris.isEmpty()) return false
        val send = Intent(Intent.ACTION_SEND_MULTIPLE).apply {
            type = "application/octet-stream"
            putParcelableArrayListExtra(Intent.EXTRA_STREAM, uris)
            // The grants travel through the chooser on the clip data.
            clipData = ClipData.newRawUri("save", uris[0]).also { clip ->
                uris.drop(1).forEach { clip.addItem(ClipData.Item(it)) }
            }
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
        activity.startActivity(Intent.createChooser(send, "Export save"))
        return true
    }

    /** F4 `START_NEW`: true when the handle backed the slots up and runs a fresh game. */
    fun startNew(): Boolean =
        phase == Phase.READY && EngineNative.recover(handle, Eh.RECOVERY_START_NEW, null) == Eh.OK

    /**
     * A10 at teardown: the surface goes first (A9), then the handle. The activity's surface stays
     * remembered, so a restart attaches it again (the `SurfaceView` reports nothing new).
     */
    fun destroy() {
        generation++
        if (phase == Phase.READY) {
            releaseSurface()
            EngineNative.destroy(handle)
            handle = 0L
        }
        attached = false
        inbound.clear()
        phase = Phase.DESTROYED
    }

    /** The activity is going away: destroy the host; a prepare still in flight finishes and is destroyed too. */
    fun close() {
        destroy()
        worker.shutdown()
    }

    // ---- surface (J6, A8) --------------------------------------------------------------------

    fun attachSurface(surface: Surface, widthPx: Int, heightPx: Int, scale: Float) {
        val state = SurfaceState(surface, widthPx, heightPx, scale)
        this.surface = state
        if (phase == Phase.READY) attach(state)
    }

    private fun attach(state: SurfaceState) {
        if (attached) {
            EngineNative.resize(handle, state.width, state.height, state.scale)
            return
        }
        attached = EngineNative.attachSurface(handle, state.surface, state.width, state.height, state.scale) == Eh.OK
    }

    fun resize(widthPx: Int, heightPx: Int, scale: Float) {
        val state = surface ?: return
        state.width = widthPx
        state.height = heightPx
        state.scale = scale
        if (phase == Phase.READY && attached) EngineNative.resize(handle, widthPx, heightPx, scale)
    }

    /** Synchronous: `SurfaceHolder.Callback.surfaceDestroyed` returns only after the GPU let go (A8, L5). */
    fun detachSurface() {
        surface = null
        releaseSurface()
    }

    private fun releaseSurface() {
        if (phase == Phase.READY) EngineNative.detachSurface(handle)
        attached = false
    }

    // ---- reports from the activity -----------------------------------------------------------

    fun insets(safe: FloatArray, gesture: FloatArray) {
        insets = safe to gesture
        if (phase == Phase.READY) EngineNative.insets(handle, safe, gesture)
    }

    fun lifecycle(state: Int) {
        lifecycle = state
        if (state == Eh.BACKGROUND) interrupted = false
        if (phase == Phase.READY) sendLifecycle()
    }

    private fun sendLifecycle() {
        if (lifecycle == lifecycleSent) return
        lifecycleSent = lifecycle
        EngineNative.lifecycle(handle, lifecycle)
    }

    fun touch(id: Long, phase: Int, x: Float, y: Float) {
        if (this.phase == Phase.READY) EngineNative.touch(handle, id, phase, x, y)
    }

    fun frame(frameTimeNanos: Long) {
        if (phase == Phase.READY) EngineNative.frame(handle, frameTimeNanos)
    }

    /** U4: true when the engine consumed the back press. */
    fun back(): Boolean {
        if (phase != Phase.READY) return false
        val consumed = BooleanArray(1)
        return EngineNative.back(handle, consumed) == Eh.OK && consumed[0]
    }

    fun memoryWarning(level: Int) {
        if (phase == Phase.READY) EngineNative.memoryWarning(handle, level)
    }

    fun environment(thermal: Int, flags: Int, textScalePercent: Int) {
        if (phase == Phase.READY) EngineNative.environment(handle, thermal, flags, textScalePercent)
    }

    fun audio(event: Int) {
        interrupted = event == Eh.AUDIO_INTERRUPTED
        if (phase == Phase.READY) EngineNative.audio(handle, event)
    }

    fun clockChanged() {
        if (phase == Phase.READY) EngineNative.clockChanged(handle)
    }

    // ---- module traffic (R3) -----------------------------------------------------------------

    /** Any thread: events reach the engine in send order; `EH_BUSY` is retried after a poll (B4, B5). */
    fun send(message: ByteArray) {
        main.post { inbound.offer(message) }
    }

    internal val isReady get() = phase == Phase.READY

    internal val pendingInbound get() = inbound.pending

    /** R7, D4: a lab module's event. */
    fun postLab(event: ByteArray) {
        main.post { if (phase == Phase.READY) EngineNative.labEvent(handle, event) }
    }

    private companion object {
        const val TAG = "Engine"
        const val PREPARE_WAIT_SECONDS = 20L

        /** The `cache-path` the `FileProvider` shares (`res/xml/engine_file_paths.xml`). */
        const val EXPORT_DIR = "engine-export"

        // Main thread only: the host that owns the process's one engine handle, and the settle latch of the latest prepare.
        var live: EngineHost? = null
        var lastSettled: CountDownLatch? = null
    }
}
