import Foundation

/// Byte 0 of a terminal frame.
public enum FrameKind: UInt8, Sendable, Hashable {
    /// Terminal input: client to server.
    case input = 1
    /// Terminal output: server to client.
    case output = 2
}

/// A binary frame that cannot be read.
public enum FrameError: Error, Hashable, Sendable {
    /// Shorter than its header.
    case tooShort(length: Int, minimum: Int)
    /// A kind byte other than 1 or 2.
    case unknownKind(UInt8)
}

/// A binary frame on the client socket: terminal bytes on a channel from
/// `term.attached` (client-protocol.md, Binary frames).
///
/// ```text
/// byte 0      kind: 1 = input (client to server), 2 = output (server to client)
/// bytes 1-2   channel, unsigned 16-bit big-endian
/// bytes 3-    raw terminal bytes, possibly none
/// ```
///
/// A frame carries at most 64 KiB of terminal bytes; a longer input frame
/// closes the socket with 1009. Use ``inputFrames(channel:data:)`` to send
/// more.
public struct TermFrame: Hashable, Sendable {
    /// Header length.
    public static let headerLength = 3
    /// The most terminal bytes one frame carries.
    public static let maxPayloadBytes = 64 * 1024

    public var kind: FrameKind
    public var channel: UInt16
    /// Raw terminal bytes; may be empty.
    public var data: Data

    public init(kind: FrameKind, channel: UInt16, data: Data) {
        self.kind = kind
        self.channel = channel
        self.data = data
    }

    /// The frame's bytes.
    public func encode() -> Data {
        var out = Data(capacity: Self.headerLength + data.count)
        out.append(kind.rawValue)
        out.append(UInt8(channel >> 8))
        out.append(UInt8(channel & 0xFF))
        out.append(data)
        return out
    }

    /// Read a frame, refusing one shorter than its header or of an unknown kind.
    public static func decode(_ bytes: Data) throws(FrameError) -> TermFrame {
        guard let first = bytes.first else { throw .tooShort(length: 0, minimum: headerLength) }
        guard let kind = FrameKind(rawValue: first) else { throw .unknownKind(first) }
        guard bytes.count >= headerLength else { throw .tooShort(length: bytes.count, minimum: headerLength) }
        let s = bytes.startIndex
        let channel = UInt16(bytes[s + 1]) << 8 | UInt16(bytes[s + 2])
        return TermFrame(kind: kind, channel: channel, data: Data(bytes[(s + headerLength)...]))
    }

    /// Whether the payload is within the 64 KiB cap.
    public var isWithinPayloadCap: Bool { data.count <= Self.maxPayloadBytes }

    /// Input frames for `data` on `channel`, each within the 64 KiB cap; one
    /// empty frame when `data` is empty.
    public static func inputFrames(channel: UInt16, data: Data) -> [TermFrame] {
        guard !data.isEmpty else { return [TermFrame(kind: .input, channel: channel, data: Data())] }
        var frames: [TermFrame] = []
        var start = data.startIndex
        while start < data.endIndex {
            let end = data.index(start, offsetBy: maxPayloadBytes, limitedBy: data.endIndex) ?? data.endIndex
            frames.append(TermFrame(kind: .input, channel: channel, data: Data(data[start..<end])))
            start = end
        }
        return frames
    }
}
