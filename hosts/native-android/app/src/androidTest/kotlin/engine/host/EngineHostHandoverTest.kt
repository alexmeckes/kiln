package engine.host

import android.os.Build
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import engine.services.ServiceRouter
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

/**
 * A6 belongs to the shell: a second host in the same process (a CLEAR_TASK relaunch) takes over
 * from the first, even while the first is still preparing, and reaches READY without a fault. Events
 * sent before READY are delivered when it is.
 */
@RunWith(AndroidJUnit4::class)
class EngineHostHandoverTest {
    private class Faults : EngineHost.Listener {
        val faults = ArrayList<String>()

        override fun onHostState(flags: Int) {}

        override fun onFrameRate(minHz: Float, maxHz: Float, preferredHz: Float) {}

        override fun onFault(code: String, message: String, recoveryOptions: Int) {
            faults.add("$code: $message")
        }
    }

    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val context = instrumentation.targetContext

    private fun config() = EngineConfig(
        platform = Eh.PLATFORM_ANDROID,
        deviceClass = Eh.DEVICE_PHONE,
        flags = Eh.FLAG_DEV_DIAGNOSTICS,
        build = 1,
        dataDir = File(context.filesDir, "handover-test").apply { mkdirs() }.absolutePath,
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

    private fun onMain(block: () -> Unit) = instrumentation.runOnMainSync(block)

    private fun awaitReady(host: EngineHost) {
        val deadline = System.nanoTime() + 30_000_000_000L
        var ready = false
        while (!ready && System.nanoTime() < deadline) {
            onMain { ready = host.isReady }
            if (!ready) Thread.sleep(20)
        }
        assertTrue("host reached READY", ready)
    }

    @Test
    fun secondHostTakesOverWhileTheFirstIsStillPreparing() {
        val router = ServiceRouter { _, _ -> }
        val firstFaults = Faults()
        val secondFaults = Faults()
        val first = EngineHost(context, { router }, firstFaults)
        val second = EngineHost(context, { router }, secondFaults)
        try {
            onMain {
                first.start(config())
                second.start(config())
            }
            awaitReady(second)
            onMain { assertFalse(first.isReady) }
            assertEquals(emptyList<String>(), firstFaults.faults)
            assertEquals(emptyList<String>(), secondFaults.faults)

            // A relaunch after the first one is READY too.
            val third = EngineHost(context, { router }, Faults())
            try {
                onMain { third.start(config()) }
                awaitReady(third)
                onMain { assertFalse(second.isReady) }
            } finally {
                onMain { third.close() }
            }
        } finally {
            onMain {
                first.close()
                second.close()
            }
        }
    }

    @Test
    fun eventsSentBeforeReadyAreDeliveredOnceReady() {
        val faults = Faults()
        val host = EngineHost(context, { ServiceRouter { _, _ -> } }, faults)
        try {
            onMain {
                host.start(config())
                host.send(ByteArray(0))
            }
            awaitReady(host)
            var pending = -1
            val deadline = System.nanoTime() + 5_000_000_000L
            while (pending != 0 && System.nanoTime() < deadline) {
                onMain { pending = host.pendingInbound }
                if (pending != 0) Thread.sleep(20)
            }
            assertEquals(0, pending)
        } finally {
            onMain { host.close() }
        }
    }
}
