//! The Android JNI layer (MH-04a). `engine_host_exports!` ends with this macro; until MH-04a it
//! expands to nothing, so the library has no `JNI_OnLoad` yet (J1).

#[doc(hidden)]
#[macro_export]
macro_rules! __engine_host_jni {
    ($factory:expr) => {};
}
