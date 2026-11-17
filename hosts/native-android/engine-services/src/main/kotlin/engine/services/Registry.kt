package engine.services

import android.app.Activity
import android.content.Intent
import android.os.Bundle

/**
 * R4: instantiates every generated module, fans out the launch and lifecycle hooks in registry
 * order, and builds `EhConfig.modules_json`. [ids] is the generated list of (id, version, services)
 * in the same order as [factories].
 */
class Registry(
    factories: List<(EngineModuleContext) -> EngineModule>,
    ids: List<Triple<String, Int, List<String>>>,
    context: EngineModuleContext,
) {
    private val modules: List<EngineModule>

    /** `{"modules":[{"id","version","services"}]}`: at most 64 modules and 16 KiB. */
    val modulesJson: String

    /** The router for outbound messages; the first module that is a [ServiceRouterFactory] supplies it. */
    val router: ServiceRouter

    init {
        require(factories.size == ids.size) { "factories and ids differ in length" }
        require(ids.size <= MAX_MODULES) { "at most $MAX_MODULES modules" }
        modules = factories.map { it(context) }
        modulesJson = json(ids)
        require(modulesJson.toByteArray().size <= MAX_JSON_BYTES) { "modules_json exceeds $MAX_JSON_BYTES bytes" }
        val table = HashMap<String, EngineModule>()
        for (module in modules) {
            for (service in module.services) {
                require(table.put(service, module) == null) { "service '$service' is served by two modules" }
            }
        }
        router = modules.filterIsInstance<ServiceRouterFactory>().firstOrNull()?.makeRouter(table, context)
            ?: TableRouter(table, context)
    }

    fun onCreate(activity: Activity, state: Bundle?) = modules.forEach { it.onCreate(activity, state) }

    fun onNewIntent(intent: Intent) = modules.forEach { it.onNewIntent(intent) }

    fun osState(state: Int) = modules.forEach { it.osState(state) }

    private companion object {
        const val MAX_MODULES = 64
        const val MAX_JSON_BYTES = 16 * 1024

        fun quote(text: String): String {
            val out = StringBuilder("\"")
            for (c in text) {
                when {
                    c == '"' || c == '\\' -> out.append('\\').append(c)
                    c < ' ' -> out.append(String.format("\\u%04x", c.code))
                    else -> out.append(c)
                }
            }
            return out.append('"').toString()
        }

        fun json(ids: List<Triple<String, Int, List<String>>>): String =
            ids.joinToString(",", "{\"modules\":[", "]}") { (id, version, services) ->
                "{\"id\":${quote(id)},\"version\":$version,\"services\":${services.joinToString(",", "[", "]") { quote(it) }}}"
            }
    }
}
