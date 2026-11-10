package engine.host

import android.graphics.SurfaceTexture
import android.os.Build
import android.view.Surface
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.concurrent.Callable
import java.util.concurrent.Executors
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

/**
 * J2: every native is called once against the bundled sample, with the statuses of A7 (prepare),
 * A8 (attach and detach), A9 (the call sequence) and A10 (destroy). The test process owns the one
 * host (A6); no activity runs.
 */
@RunWith(AndroidJUnit4::class)
class EngineNativeBindingTest {
    private class Recorder : EngineCallbacks {
        val states = ArrayList<Int>()
        val faults = ArrayList<String>()

        override fun log(level: Int, message: String) {}

        override fun fault(code: String, message: String, recoveryOptions: Int) {
            faults.add(code)
        }

        override fun hostState(flags: Int) {
            states.add(flags)
        }

        override fun setFrameRate(minHz: Float, maxHz: Float, preferredHz: Float) {}

        override fun serviceRequest(service: String, json: ByteArray) {}

        override fun readClock(out: LongArray): String = HostClock.read(out)

        override fun wake() {}
    }

    @Test
    fun everyNativeOnceWithTheStatusesOfA7ToA10() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        val callbacks = Recorder()
        val config = EngineConfig(
            platform = Eh.PLATFORM_ANDROID,
            deviceClass = Eh.DEVICE_PHONE,
            flags = Eh.FLAG_DEV_DIAGNOSTICS,
            build = 1,
            dataDir = File(context.filesDir, "binding-test").apply { mkdirs() }.absolutePath,
            appVersion = "0.0.0",
            osVersion = "Android ${Build.VERSION.RELEASE}",
            deviceModel = Build.MODEL,
            locale = "en-US",
            modulesJson = """{"modules":[]}""",
            labRequest = null,
            labDir = null,
            thermal = Eh.THERMAL_NOMINAL,
            environmentFlags = 0,
            textScalePercent = 100,
        )
        assertEquals(1, EngineNative.abiVersion())

        // A7, T3: prepare runs on a worker.
        val worker = Executors.newSingleThreadExecutor()
        val handle = LongArray(1)
        val error = arrayOfNulls<String>(1)
        try {
            val prepared = worker.submit(Callable {
                EngineNative.prepare(config, context.assets, context, callbacks, handle, error)
            }).get()
            assertEquals("prepare: ${error[0]}", Eh.OK, prepared)
            assertNotEquals(0L, handle[0])

            // A6: a second prepare in the same process is EH_ERR with the reason `host_exists`.
            val again = worker.submit(Callable {
                EngineNative.prepare(config, context.assets, context, callbacks, LongArray(1), error)
            }).get()
            assertEquals(Eh.ERR, again)
            assertEquals("host_exists", error[0])

            val texture = SurfaceTexture(0)
            texture.setDefaultBufferSize(360, 640)
            val surface = Surface(texture)
            val h = handle[0]
            val statuses = LinkedHashMap<String, Int>()
            var recoverError = ""
            instrumentation.runOnMainSync {
                // A9: the binding call, then environment, insets, the surface and the lifecycle.
                statuses["poll"] = EngineNative.poll(h)
                statuses["environment"] = EngineNative.environment(h, Eh.THERMAL_NOMINAL, 0, 100)
                statuses["insets"] = EngineNative.insets(
                    h,
                    floatArrayOf(0f, 48f, 0f, 96f),
                    floatArrayOf(24f, 0f, 24f, 48f),
                )
                statuses["attachSurface"] = EngineNative.attachSurface(h, surface, 360, 640, 2f)
                statuses["attachAgain"] = EngineNative.attachSurface(h, surface, 360, 640, 2f)
                statuses["resize"] = EngineNative.resize(h, 360, 640, 2f)
                statuses["lifecycle"] = EngineNative.lifecycle(h, Eh.ACTIVE)
                statuses["frame"] = EngineNative.frame(h, System.nanoTime())
                statuses["touchStarted"] = EngineNative.touch(h, 1L, Eh.TOUCH_STARTED, 40f, 80f)
                statuses["touchEnded"] = EngineNative.touch(h, 1L, Eh.TOUCH_ENDED, 40f, 80f)
                statuses["serviceEventEmpty"] = EngineNative.serviceEvent(h, ByteArray(0))
                val consumed = BooleanArray(1)
                statuses["back"] = EngineNative.back(h, consumed)
                statuses["memoryWarning"] = EngineNative.memoryWarning(h, Eh.MEMORY_LOW)
                statuses["audio"] = EngineNative.audio(h, Eh.AUDIO_ROUTE_CHANGED)
                statuses["clockChanged"] = EngineNative.clockChanged(h)
                statuses["labEventEmpty"] = EngineNative.labEvent(h, ByteArray(0))
                val exportDir = File(context.cacheDir, "binding-test-export").apply { mkdirs() }
                statuses["recoverWhileRunning"] = EngineNative.recover(h, Eh.RECOVERY_EXPORT_SAVES, exportDir.absolutePath)
                // The failing call left its reason on the handle.
                recoverError = EngineNative.lastError(h)
                statuses["detachSurface"] = EngineNative.detachSurface(h)
                statuses["lifecycleBackground"] = EngineNative.lifecycle(h, Eh.BACKGROUND)
            }
            val expected = linkedMapOf(
                "poll" to Eh.OK,
                "environment" to Eh.OK,
                "insets" to Eh.OK,
                "attachSurface" to Eh.OK,
                // A8: attaching while attached.
                "attachAgain" to Eh.ERR,
                "resize" to Eh.OK,
                "lifecycle" to Eh.OK,
                "frame" to Eh.OK,
                "touchStarted" to Eh.OK,
                "touchEnded" to Eh.OK,
                // B4: an empty message is not a port message.
                "serviceEventEmpty" to Eh.ERR,
                "back" to Eh.OK,
                "memoryWarning" to Eh.OK,
                "audio" to Eh.OK,
                "clockChanged" to Eh.OK,
                // D4: an empty lab event is refused.
                "labEventEmpty" to Eh.ERR,
                // F4: recovery actions are valid only after a fault.
                "recoverWhileRunning" to Eh.ERR,
                "detachSurface" to Eh.OK,
                "lifecycleBackground" to Eh.OK,
            )
            assertEquals(expected, statuses)
            assertTrue("lastError: '$recoverError'", recoverError.isNotEmpty())
            // A10: destroy leaves ACTIVE if needed and frees the handle.
            instrumentation.runOnMainSync { EngineNative.destroy(h) }
            handle[0] = 0
            surface.release()
            texture.release()
            assertTrue("no fault was reported: ${callbacks.faults}", callbacks.faults.isEmpty())
            // A host can be prepared again after destroy (A6, F2).
            val restarted = worker.submit(Callable {
                EngineNative.prepare(config, context.assets, context, callbacks, handle, error)
            }).get()
            assertEquals("re-prepare: ${error[0]}", Eh.OK, restarted)
        } finally {
            val live = handle[0]
            if (live != 0L) instrumentation.runOnMainSync { EngineNative.destroy(live) }
            worker.shutdown()
        }
    }
}
