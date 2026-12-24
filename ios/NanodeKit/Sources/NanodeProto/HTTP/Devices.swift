// Devices and secrets.

/// The largest secret value, in bytes.
public let maxSecretValueBytes = 64 * 1024

/// Which APNs environment a device token belongs to.
public struct APNSEnvironment: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    /// Development builds.
    public static let sandbox: Self = "sandbox"
    /// App Store and TestFlight builds.
    public static let production: Self = "production"

    public static let known: [Self] = [.sandbox, .production]
}

/// `PUT /v1/devices/{device_id}`.
public struct RegisterDeviceRequest: Codable, Hashable, Sendable {
    /// The APNs device token, in hex.
    public var apnsToken: Secret
    public var environment: APNSEnvironment
    /// The app's bundle id.
    public var bundleID: String

    public init(apnsToken: Secret, environment: APNSEnvironment, bundleID: String) {
        self.apnsToken = apnsToken
        self.environment = environment
        self.bundleID = bundleID
    }

    enum CodingKeys: String, CodingKey {
        case apnsToken = "apns_token"
        case environment
        case bundleID = "bundle_id"
    }
}

/// `GET /v1/secrets`. Values are never returned.
public struct SecretList: Codable, Hashable, Sendable {
    public var secrets: [SecretInfo]

    public init(secrets: [SecretInfo]) { self.secrets = secrets }
}

/// A secret's name and age.
public struct SecretInfo: Codable, Hashable, Sendable {
    /// Matches `[A-Z_][A-Z0-9_]{0,63}`.
    public var name: String
    public var updatedAt: Timestamp

    public init(name: String, updatedAt: Timestamp) {
        self.name = name
        self.updatedAt = updatedAt
    }

    enum CodingKeys: String, CodingKey {
        case name
        case updatedAt = "updated_at"
    }
}

/// `PUT /v1/secrets/{name}`.
public struct PutSecretRequest: Codable, Hashable, Sendable {
    /// 1 byte to 64 KiB, no NUL byte.
    public var value: Secret

    public init(value: Secret) { self.value = value }
}

public enum SecretName {
    /// Whether `name` is a valid secret name: `[A-Z_][A-Z0-9_]{0,63}`.
    public static func isValid(_ name: String) -> Bool {
        let bytes = Array(name.utf8)
        guard let first = bytes.first, bytes.count <= 64 else { return false }
        func upper(_ b: UInt8) -> Bool { b >= 0x41 && b <= 0x5A }
        func digit(_ b: UInt8) -> Bool { b >= 0x30 && b <= 0x39 }
        return (upper(first) || first == 0x5F) && bytes.dropFirst().allSatisfy { upper($0) || digit($0) || $0 == 0x5F }
    }

    /// Whether `name` is one a secret may not have (client-protocol.md, Secrets).
    public static func isReserved(_ name: String) -> Bool {
        let names: Set<String> = [
            "PATH", "HOME", "USER", "SHELL", "TERM", "ENV", "BASH_ENV", "PROMPT_COMMAND", "PS0", "PS1", "HTTP_PROXY",
            "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY", "NODE_OPTIONS", "NODE_EXTRA_CA_CERTS", "SSL_CERT_FILE",
            "SSL_CERT_DIR", "CURL_CA_BUNDLE", "REQUESTS_CA_BUNDLE", "GIT_SSH_COMMAND", "GIT_PROXY_COMMAND",
            "GIT_ASKPASS", "GIT_TERMINAL_PROMPT",
        ]
        let prefixes = ["NANODE_", "PI_", "LD_", "GIT_CONFIG_"]
        return names.contains(name) || prefixes.contains { name.hasPrefix($0) }
    }
}
