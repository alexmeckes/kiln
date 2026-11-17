package engine.host

/**
 * J2: the `EhConfig` fields other than `abi`, `size`, the content source and the callbacks. The
 * glue reads the properties through their getters.
 */
data class EngineConfig(
    val platform: Int,
    val deviceClass: Int,
    val flags: Int,
    val build: Long,
    val dataDir: String,
    val appVersion: String,
    val osVersion: String,
    val deviceModel: String,
    val locale: String,
    val modulesJson: String,
    val labRequest: String?,
    val labDir: String?,
    val thermal: Int,
    val environmentFlags: Int,
    val textScalePercent: Int,
)
