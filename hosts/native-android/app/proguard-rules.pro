# J1: the natives of engine.host.EngineNative are registered by JNI_OnLoad, and Rust calls back
# into EngineConfig getters and EngineCallbacks methods by name.
-keep class engine.host.** { *; }
-keepclasseswithmembernames class * { native <methods>; }
# R3: host modules are listed by GeneratedModules and reached through engine.services.
-keep class engine.services.** { *; }
