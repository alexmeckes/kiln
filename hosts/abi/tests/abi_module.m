// Clang-module import of the header, as Xcode builds it for Swift (rule W4).
@import EngineCore;

uint32_t engine_abi_module_check(void) { return ENGINE_HOST_ABI + (uint32_t)EH_BACKGROUND; }
