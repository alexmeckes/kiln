package engine.modules.router

import engine.services.EngineModule
import engine.services.EngineModuleContext
import engine.services.ServiceRouter
import engine.services.ServiceRouterFactory

/**
 * `core.router` (R5, outbound half): the production [ServiceRouter]. It serves no service itself;
 * the registry asks it for the router through [ServiceRouterFactory]. Delivery is synchronous on
 * the engine thread, in call order (C5, B3): an unknown service or a module that throws is logged
 * and dropped, never allowed to unwind into JNI. The inbound half (send order, `EH_BUSY` retry)
 * is the shell's `RouterQueue`.
 */
class CoreRouter(private val context: EngineModuleContext) : EngineModule, ServiceRouterFactory {
    override val services: List<String> = emptyList()

    override fun receive(service: String, message: ByteArray) {}

    override fun makeRouter(table: Map<String, EngineModule>, context: EngineModuleContext): ServiceRouter =
        object : ServiceRouter {
            private val unknownLogged = HashSet<String>()
            private val threwLogged = HashSet<String>()
            private val dropped = HashMap<String, Int>()

            override fun deliver(service: String, message: ByteArray) {
                val module = table[service]
                if (module == null) {
                    if (unknownLogged.add(service)) {
                        context.log(1, "core.router: no module serves '$service'; dropped")
                    }
                    return
                }
                try {
                    module.receive(service, message)
                } catch (e: Exception) {
                    dropped.merge(service, 1, Int::plus)
                    if (threwLogged.add(service)) {
                        context.log(0, "core.router: the '$service' module threw $e; message dropped")
                    }
                }
            }
        }
}
