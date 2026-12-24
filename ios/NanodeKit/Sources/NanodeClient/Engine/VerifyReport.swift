import Foundation
import NanodeProto


/// What ``SyncEngine/verify(_:)`` found: the stored events compared with
/// every page of `GET …/events`.
public struct VerifyReport: Sendable, Hashable, CustomStringConvertible {
    public enum Difference: Sendable, Hashable {
        /// The server has this `seq`; the store does not.
        case missing(seq: Int64)
        /// The store has this `seq`; the server does not.
        case extra(seq: Int64)
        /// A `seq` came twice from the server.
        case twice(seq: Int64)
        case typeDiffers(seq: Int64, stored: String, server: String)
        case turnIDDiffers(seq: Int64)
        case dataDiffers(seq: Int64)
        case threadIDDiffers(seq: Int64)
    }

    public var threadID: UUIDString
    /// The server's `last_seq`.
    public var serverLastSeq: Int64
    /// How many events the server listed.
    public var serverCount: Int
    /// The stored range, `low_seq…last_applied`.
    public var storedRange: ClosedRange<Int64>?
    public var storedCount: Int
    /// The first difference, in `seq` order; `nil` when the store holds
    /// exactly `1…last_seq`, each once, equal to the server's.
    public var firstDifference: Difference?

    public var ok: Bool { firstDifference == nil }

    public var description: String {
        let range = storedRange.map { "\($0.lowerBound)…\($0.upperBound)" } ?? "none"
        let verdict = firstDifference.map { "first difference: \($0)" } ?? "identical"
        return
            "verify \(threadID): server last_seq \(serverLastSeq) (\(serverCount) events), stored \(range) (\(storedCount)): \(verdict)"
    }
}
