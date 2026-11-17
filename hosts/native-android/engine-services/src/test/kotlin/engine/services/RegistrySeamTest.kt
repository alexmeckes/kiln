package engine.services

import android.app.Activity
import android.app.Application
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** R2-R5: a module registers through the generated lists alone; no shared shell file names it. */
class RegistrySeamTest {
    private class StubContext : EngineModuleContext {
        override val activity: Activity = object : Activity() {}
        override val application: Application = object : Application() {}
        val sent = ArrayList<ByteArray>()
        val logs = ArrayList<String>()
        override fun send(message: ByteArray) {
            sent.add(message)
        }
        override fun lab(event: ByteArray) {}
        override fun log(level: Int, message: String) {
            logs.add("$level:$message")
        }
    }

    private class StubModule(val name: String, override val services: List<String>, val events: MutableList<String>) :
        EngineModule {
        override fun receive(service: String, message: ByteArray) {
            events.add("$name.receive($service,${String(message)})")
        }
        override fun osState(state: Int) {
            events.add("$name.osState($state)")
        }
    }

    @Test
    fun stubModuleRegistersWithoutSharedEdits() {
        val events = ArrayList<String>()
        val context = StubContext()
        // What `GeneratedModules` holds once export adds a module: its factory and its row.
        val registry = Registry(
            listOf({ _ -> StubModule("echo", listOf("echo", "ping"), events) }, { _ -> StubModule("haptics", listOf("haptics"), events) }),
            listOf(Triple("echo", 1, listOf("echo", "ping")), Triple("haptics", 3, listOf("haptics"))),
            context,
        )
        assertEquals(
            """{"modules":[{"id":"echo","version":1,"services":["echo","ping"]},{"id":"haptics","version":3,"services":["haptics"]}]}""",
            registry.modulesJson,
        )
        registry.router.deliver("ping", "hello".toByteArray())
        registry.router.deliver("haptics", "tap".toByteArray())
        registry.router.deliver("unknown", ByteArray(0))
        registry.osState(1)
        registry.osState(0)
        assertEquals(
            listOf(
                "echo.receive(ping,hello)",
                "haptics.receive(haptics,tap)",
                "echo.osState(1)",
                "haptics.osState(1)",
                "echo.osState(0)",
                "haptics.osState(0)",
            ),
            events,
        )
        assertTrue(context.logs.single().startsWith("1:no module serves 'unknown'"))
    }

    @Test
    fun theEmptyRegistryIsValid() {
        val registry = Registry(emptyList(), emptyList(), StubContext())
        assertEquals("""{"modules":[]}""", registry.modulesJson)
    }

    @Test(expected = IllegalArgumentException::class)
    fun twoModulesCannotServeOneService() {
        val events = ArrayList<String>()
        Registry(
            listOf({ _ -> StubModule("a", listOf("ads"), events) }, { _ -> StubModule("b", listOf("ads"), events) }),
            listOf(Triple("a", 1, listOf("ads")), Triple("b", 1, listOf("ads"))),
            StubContext(),
        )
    }
}
