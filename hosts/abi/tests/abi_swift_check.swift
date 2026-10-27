// Type-checks the header as the iOS shell imports it (rule W4):
//   xcrun swiftc -typecheck -target arm64-apple-ios16.0 -sdk <iphoneos> -I hosts/abi <this file>
// Callbacks are @convention(c) closures; `user` carries an unretained shell object.
import EngineCore
import Foundation

final class ShellProbe {
    var flags: UInt32 = 0
}

func makeCallbacks(_ shell: ShellProbe) -> EhCallbacks {
    var callbacks = EhCallbacks()
    callbacks.user = Unmanaged.passUnretained(shell).toOpaque()
    callbacks.log = { _, level, message in
        if let message { _ = (level, String(cString: message)) }
    }
    callbacks.fault = { _, code, message, options in
        _ = (code.map { String(cString: $0) }, message.map { String(cString: $0) }, options)
    }
    callbacks.host_state = { user, flags in
        guard let user else { return }
        Unmanaged<ShellProbe>.fromOpaque(user).takeUnretainedValue().flags = flags
    }
    callbacks.set_frame_rate = { _, minHz, maxHz, preferredHz in
        _ = (minHz, maxHz, preferredHz)
    }
    callbacks.service_request = { _, service, json, len in
        guard let service, let json else { return }
        _ = (String(cString: service), Data(bytes: json, count: len))
    }
    callbacks.read_clock = { _, out in
        guard let out else { return false }
        out.pointee.utc_ms = 1_793_000_000_000
        out.pointee.monotonic_ms = 5_000
        out.pointee.utc_offset_min = -420
        return true
    }
    callbacks.wake = { _ in }
    return callbacks
}

func runShell(_ shell: ShellProbe, dataDir: String) -> EhStatus {
    guard engine_host_abi_version() == ENGINE_HOST_ABI else { return EH_ABI_MISMATCH }
    var config = EhConfig()
    config.abi = ENGINE_HOST_ABI
    config.size = UInt32(MemoryLayout<EhConfig>.size)
    config.platform = EH_PLATFORM_IOS.rawValue
    config.device_class = EH_DEVICE_PHONE.rawValue
    config.build = 1
    config.environment = EhEnvironment(thermal: EH_THERMAL_NOMINAL.rawValue, flags: 0,
                                       text_scale_percent: 100, reserved: 0)
    config.callbacks = makeCallbacks(shell)
    var host: OpaquePointer?
    var error = [CChar](repeating: 0, count: 256)
    let status = dataDir.withCString { dir -> EhStatus in
        config.data_dir = dir
        return engine_host_prepare(&config, &host, &error, error.count)
    }
    guard status == EH_OK, let host else { return status }
    _ = engine_host_poll(host)
    _ = engine_host_lifecycle(host, EH_ACTIVE)
    _ = engine_host_touch(host, 1, EH_TOUCH_STARTED, 10, 20)
    _ = engine_host_frame(host, 1.0)
    var safe: [Float] = [0, 141, 0, 102]
    var gesture: [Float] = [0, 0, 0, 102]
    _ = engine_host_insets(host, &safe, &gesture)
    var consumed = false
    _ = engine_host_back(host, &consumed)
    let event = Array("{}".utf8)
    _ = engine_host_service_event(host, event, event.count)
    _ = engine_host_recover(host, EH_RECOVERY_EXPORT_SAVES.rawValue, "/tmp/export")
    engine_host_destroy(host)
    return EH_OK
}
