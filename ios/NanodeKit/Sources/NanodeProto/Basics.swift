import Foundation

// MARK: - Constants (contracts README)

/// The version of every wire contract, stated by the server in `ready`.
public let protocolVersion = 1
/// One JSON message is at most 1 MiB.
public let maxMessageBytes = 1024 * 1024
/// One durable event is at most 256 KiB once serialised.
public let maxEventBytes = 256 * 1024
/// The longest opaque identifier (`item_id`, `terminal_id`, `task_id`,
/// `client_msg_id`, `req_id`), in ASCII characters.
public let maxOpaqueIDLength = 64

/// Whether `id` is a valid opaque identifier: 1 to 64 ASCII characters.
public func isValidOpaqueID(_ id: String) -> Bool {
    !id.isEmpty && id.utf8.count <= maxOpaqueIDLength && id.utf8.allSatisfy { $0 < 0x80 }
}

/// A new lower-cased UUID string, for `client_msg_id`, `req_id`, a new
/// thread's `id` and the install's `device_id`.
public func newLowercasedUUID() -> String {
    UUID().uuidString.lowercased()
}

// MARK: - Open string enums

/// An enumerated string field. A value this build does not know is kept
/// exactly as read (`isKnown` is false) and written back unchanged
/// (contracts README, Unknown enum values).
///
/// Every enumerated field in the protocol is a struct conforming to this,
/// with one static constant per known value, so a `switch` reads like one
/// over an enum and needs a `default:` for values added later:
///
/// ```swift
/// switch thread.state {
/// case .active: ...
/// default: ...
/// }
/// ```
public protocol OpenEnum: RawRepresentable, Codable, Hashable, Sendable, CustomStringConvertible,
    ExpressibleByStringLiteral where RawValue == String, StringLiteralType == String
{
    init(rawValue: String)
    /// Every value this build knows, in the order the contract lists them.
    static var known: [Self] { get }
}

extension OpenEnum {
    public init(stringLiteral value: String) { self.init(rawValue: value) }
    public var description: String { rawValue }
    /// Whether this build knows the value.
    public var isKnown: Bool { Self.known.contains(self) }

    public init(from decoder: any Decoder) throws {
        self.init(rawValue: try decoder.singleValueContainer().decode(String.self))
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.singleValueContainer()
        try c.encode(rawValue)
    }
}

// MARK: - UUID identifiers

/// A UUID identifier as the wire carries it: lower-case and hyphenated
/// (`thread_id`, `user_id`, `turn_id`, `artifact_id`, `approval_id`,
/// `device_id`). Input in any case is normalised to lower case, so two ids
/// compare equal whatever case they arrived in. Decoding refuses a string
/// that is not a UUID.
public struct UUIDString: Codable, Hashable, Comparable, Sendable, CustomStringConvertible,
    ExpressibleByStringLiteral
{
    /// The lower-cased, hyphenated form.
    public let rawValue: String

    /// `nil` when `string` is not a hyphenated UUID.
    public init?(_ string: String) {
        guard let uuid = UUID(uuidString: string) else { return nil }
        rawValue = uuid.uuidString.lowercased()
    }

    public init(_ uuid: UUID) {
        rawValue = uuid.uuidString.lowercased()
    }

    /// For literals in code and tests; traps on a string that is not a UUID.
    public init(stringLiteral value: String) {
        guard let id = UUIDString(value) else { preconditionFailure("not a UUID: \(value)") }
        self = id
    }

    /// A new random id.
    public static func random() -> UUIDString { UUIDString(UUID()) }

    public var uuid: UUID { UUID(uuidString: rawValue)! }
    public var description: String { rawValue }

    public static func < (a: UUIDString, b: UUIDString) -> Bool { a.rawValue < b.rawValue }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.singleValueContainer()
        let s = try c.decode(String.self)
        guard let id = UUIDString(s) else {
            throw DecodingError.dataCorruptedError(in: c, debugDescription: "not a UUID: \(s)")
        }
        self = id
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.singleValueContainer()
        try c.encode(rawValue)
    }
}

// MARK: - Timestamps

/// A point in time as the wire carries it: RFC 3339 in UTC with
/// milliseconds and a `Z`, for example `2026-12-03T01:02:03.123Z`
/// (contracts README, Time).
///
/// Reading accepts any RFC 3339 time, with or without fractional seconds and
/// in any offset, and converts it to UTC; anything finer than a millisecond
/// is cut. Writing always gives the canonical form. The value is held as
/// whole milliseconds, so it survives a round trip exactly.
public struct Timestamp: Codable, Hashable, Comparable, Sendable, CustomStringConvertible {
    /// Milliseconds since 1970-01-01T00:00:00Z.
    public var millisecondsSince1970: Int64

    public init(millisecondsSince1970: Int64) {
        self.millisecondsSince1970 = millisecondsSince1970
    }

    /// From a `Date`, cut to the millisecond.
    public init(_ date: Date) {
        let micros = (date.timeIntervalSince1970 * 1_000_000).rounded()
        millisecondsSince1970 = Int64((micros / 1000).rounded(.down))
    }

    public static func now() -> Timestamp { Timestamp(Date()) }

    public var date: Date { Date(timeIntervalSince1970: Double(millisecondsSince1970) / 1000) }

    /// The canonical wire form.
    public var rfc3339: String { Self.format(millisecondsSince1970) }
    public var description: String { rfc3339 }

    public static func < (a: Timestamp, b: Timestamp) -> Bool {
        a.millisecondsSince1970 < b.millisecondsSince1970
    }

    /// Read an RFC 3339 time; `nil` when `string` is not one.
    public init?(rfc3339 string: String) {
        guard let ms = Self.parse(string) else { return nil }
        millisecondsSince1970 = ms
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.singleValueContainer()
        let s = try c.decode(String.self)
        guard let t = Timestamp(rfc3339: s) else {
            throw DecodingError.dataCorruptedError(in: c, debugDescription: "not an RFC 3339 time: \(s)")
        }
        self = t
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.singleValueContainer()
        try c.encode(rfc3339)
    }

    // `YYYY-MM-DD(T|t| )HH:MM:SS[.fraction](Z|z|±HH:MM)`
    static func parse(_ string: String) -> Int64? {
        let b = Array(string.utf8)
        var i = 0
        func digits(_ n: Int) -> Int64? {
            guard i + n <= b.count else { return nil }
            var v: Int64 = 0
            for k in i..<(i + n) {
                guard b[k] >= 0x30, b[k] <= 0x39 else { return nil }
                v = v * 10 + Int64(b[k] - 0x30)
            }
            i += n
            return v
        }
        func expect(_ c: UInt8) -> Bool {
            guard i < b.count, b[i] == c else { return false }
            i += 1
            return true
        }
        guard let year = digits(4), expect(0x2D), let month = digits(2), expect(0x2D), let day = digits(2)
        else { return nil }
        guard i < b.count, b[i] == 0x54 || b[i] == 0x74 || b[i] == 0x20 else { return nil }
        i += 1
        guard let hour = digits(2), expect(0x3A), let minute = digits(2), expect(0x3A), let second = digits(2)
        else { return nil }
        var millis: Int64 = 0
        if i < b.count, b[i] == 0x2E {
            i += 1
            var count = 0
            while i < b.count, b[i] >= 0x30, b[i] <= 0x39 {
                if count < 3 { millis = millis * 10 + Int64(b[i] - 0x30) }
                count += 1
                i += 1
            }
            guard count > 0 else { return nil }
            var scaled = min(count, 3)
            while scaled < 3 {
                millis *= 10
                scaled += 1
            }
        }
        var offsetMinutes: Int64 = 0
        guard i < b.count else { return nil }
        if b[i] == 0x5A || b[i] == 0x7A {
            i += 1
        } else if b[i] == 0x2B || b[i] == 0x2D {
            let sign: Int64 = b[i] == 0x2D ? -1 : 1
            i += 1
            guard let oh = digits(2), expect(0x3A), let om = digits(2), oh < 24, om < 60 else { return nil }
            offsetMinutes = sign * (oh * 60 + om)
        } else {
            return nil
        }
        guard i == b.count else { return nil }
        guard (1...12).contains(month), day >= 1, day <= daysInMonth(year, month), hour < 24, minute < 60,
            second <= 60
        else { return nil }
        let days = daysFromCivil(year, month, day)
        let secs = days * 86_400 + hour * 3600 + minute * 60 + second - offsetMinutes * 60
        return secs * 1000 + millis
    }

    static func format(_ ms: Int64) -> String {
        let (secsTotal, millis) = floorDivMod(ms, 1000)
        let (days, secOfDay) = floorDivMod(secsTotal, 86_400)
        let (y, m, d) = civilFromDays(days)
        func pad(_ v: Int64, _ width: Int) -> String {
            let s = String(v)
            return s.count >= width ? s : String(repeating: "0", count: width - s.count) + s
        }
        return "\(pad(y, 4))-\(pad(m, 2))-\(pad(d, 2))T\(pad(secOfDay / 3600, 2)):\(pad(secOfDay / 60 % 60, 2)):"
            + "\(pad(secOfDay % 60, 2)).\(pad(millis, 3))Z"
    }

    private static func floorDivMod(_ a: Int64, _ b: Int64) -> (Int64, Int64) {
        var q = a / b
        var r = a % b
        if r < 0 {
            q -= 1
            r += b
        }
        return (q, r)
    }

    private static func daysInMonth(_ y: Int64, _ m: Int64) -> Int64 {
        switch m {
        case 2: (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 ? 29 : 28
        case 4, 6, 9, 11: 30
        default: 31
        }
    }

    // Howard Hinnant's days_from_civil and civil_from_days.
    private static func daysFromCivil(_ year: Int64, _ m: Int64, _ d: Int64) -> Int64 {
        let y = m <= 2 ? year - 1 : year
        let era = (y >= 0 ? y : y - 399) / 400
        let yoe = y - era * 400
        let mp = (m + 9) % 12
        let doy = (153 * mp + 2) / 5 + d - 1
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy
        return era * 146_097 + doe - 719_468
    }

    private static func civilFromDays(_ days: Int64) -> (Int64, Int64, Int64) {
        let z = days + 719_468
        let era = (z >= 0 ? z : z - 146_096) / 146_097
        let doe = z - era * 146_097
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365
        let y = yoe + era * 400
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100)
        let mp = (5 * doy + 2) / 153
        let d = doy - (153 * mp + 2) / 5 + 1
        let m = mp < 10 ? mp + 3 : mp - 9
        return (m <= 2 ? y + 1 : y, m, d)
    }
}

// MARK: - Secrets

/// A credential on the wire: an access token, a signed URL, an APNs token,
/// a secret's value, a GitHub link code. Encoded as the plain string;
/// printed, dumped and interpolated as `[redacted]`, so it does not end up
/// in a log by accident. Read `value` to use it.
public struct Secret: Codable, Hashable, Sendable, CustomStringConvertible, CustomDebugStringConvertible,
    CustomReflectable, ExpressibleByStringLiteral
{
    public var value: String

    public init(_ value: String) { self.value = value }
    public init(stringLiteral value: String) { self.value = value }

    public var description: String { "[redacted]" }
    public var debugDescription: String { "[redacted]" }
    public var customMirror: Mirror { Mirror(self, children: [], displayStyle: .struct) }

    public init(from decoder: any Decoder) throws {
        value = try decoder.singleValueContainer().decode(String.self)
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.singleValueContainer()
        try c.encode(value)
    }
}
