package engine.services

import android.app.Activity
import android.app.Application
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

/** The R3/R5 amendment: a module that implements [ServiceRouterFactory] supplies the registry's router. */
class RouterFactorySeamTest {
    private class StubContext : EngineModuleContext {
        override val activity: Activity = object : Activity() {}
        override val application: Application = object : Application() {}
        override fun send(message: ByteArray) {}
        override fun lab(event: ByteArray) {}
        override fun log(level: Int, message: String) {}
    }

    private class Ping(val got: MutableList<String>) : EngineModule {
        override val services = listOf("ping")
        override fun receive(service: String, message: ByteArray) {
            got.add("ping:${String(message)}")
        }
    }

    private class Factory(val router: ServiceRouter, val tables: MutableList<Map<String, EngineModule>>) :
        EngineModule, ServiceRouterFactory {
        override val services = emptyList<String>()
        override fun receive(service: String, message: ByteArray) {}
        override fun makeRouter(table: Map<String, EngineModule>, context: EngineModuleContext): ServiceRouter {
            tables.add(table)
            return router
        }
    }

    @Test
    fun aFactoryModuleSuppliesTheRouter() {
        val got = ArrayList<String>()
        val tables = ArrayList<Map<String, EngineModule>>()
        val mine = ServiceRouter { service, _ -> got.add("mine:$service") }
        val registry = Registry(
            listOf({ _ -> Factory(mine, tables) }, { _ -> Ping(got) }),
            listOf(Triple("core.router", 1, emptyList()), Triple("ping", 1, listOf("ping"))),
            StubContext(),
        )
        assertSame(mine, registry.router)
        assertEquals(1, tables.size)
        assertTrue(tables[0].containsKey("ping"))
        registry.router.deliver("ping", ByteArray(0))
        assertEquals(listOf("mine:ping"), got)
    }
}
