import Foundation

/// What the app was launched with: the demo's scenes, and the switches of a
/// debug build.
nonisolated enum LaunchArgument {
    static func has(_ name: String, in arguments: [String] = ProcessInfo.processInfo.arguments) -> Bool {
        arguments.contains(name)
    }

    /// What follows `name`; nil without it, or with nothing after it.
    static func value(_ name: String, in arguments: [String] = ProcessInfo.processInfo.arguments) -> String? {
        guard let i = arguments.firstIndex(of: name), arguments.indices.contains(i + 1) else { return nil }
        return arguments[i + 1]
    }
}
