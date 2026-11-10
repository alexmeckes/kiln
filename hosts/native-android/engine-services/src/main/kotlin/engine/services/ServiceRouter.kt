package engine.services

/** R5: hands one outbound port message to the module registered for its service. */
fun interface ServiceRouter {
    fun deliver(service: String, message: ByteArray)
}

/** A module that supplies the production router (MH-09) implements this; with none the shell uses [TableRouter]. */
interface ServiceRouterFactory {
    fun makeRouter(table: Map<String, EngineModule>, context: EngineModuleContext): ServiceRouter
}

/** The version 1 router: a table from service name to module. An unknown service is logged and dropped. */
class TableRouter(
    private val table: Map<String, EngineModule>,
    private val context: EngineModuleContext,
) : ServiceRouter {
    override fun deliver(service: String, message: ByteArray) {
        val module = table[service]
        if (module == null) {
            context.log(1, "no module serves '$service'; message dropped")
            return
        }
        module.receive(service, message)
    }
}
