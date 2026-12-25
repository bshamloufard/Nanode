import Foundation

nonisolated extension Data {
    /// Two lowercase digits a byte, as Apple's push service and the server
    /// write a device's token.
    var hex: String { map { String(format: "%02x", $0) }.joined() }
}
