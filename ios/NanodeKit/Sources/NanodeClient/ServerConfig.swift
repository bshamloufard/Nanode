import CryptoKit
import Foundation

/// Where the app points: the control plane, and the Supabase project it
/// signs in with. Comes from `Local.xcconfig` or the sign-in screen.
public struct ServerConfig: Codable, Hashable, Sendable {
    /// The control plane, e.g. `https://api.nanode.example` (no path).
    public var nanodeURL: URL
    /// The Supabase project (sign-in and refresh only).
    public var supabaseURL: URL
    /// Its publishable key, sent as `apikey` to Supabase Auth.
    public var publishableKey: String

    public init(nanodeURL: URL, supabaseURL: URL, publishableKey: String) {
        self.nanodeURL = nanodeURL
        self.supabaseURL = supabaseURL
        self.publishableKey = publishableKey
    }

    enum CodingKeys: String, CodingKey {
        case nanodeURL = "nanode_url"
        case supabaseURL = "supabase_url"
        case publishableKey = "publishable_key"
    }

    /// A stable key for everything kept per server (the Keychain session
    /// item, the store's directory): the first 16 bytes of the SHA-256 of
    /// the control plane's address, lower-cased and without a trailing `/`,
    /// in hex.
    public var cacheKey: String {
        let normal = Self.normalized(nanodeURL)
        let digest = SHA256.hash(data: Data(normal.utf8))
        return digest.prefix(16).map { String(format: "%02x", $0) }.joined()
    }

    static func normalized(_ url: URL) -> String {
        var s = url.absoluteString.lowercased()
        while s.hasSuffix("/") { s.removeLast() }
        return s
    }

    /// `base` with `path` (which starts with `/`) after its own path.
    static func join(_ base: URL, _ path: String) -> URL {
        var s = base.absoluteString
        while s.hasSuffix("/") { s.removeLast() }
        return URL(string: s + path) ?? base
    }

    /// The client socket's URL for `deviceID` (`ws`/`wss` for `http`/`https`).
    func socketURL(deviceID: String) -> URL? {
        guard var parts = URLComponents(url: Self.join(nanodeURL, "/v1/ws"), resolvingAgainstBaseURL: false)
        else { return nil }
        switch parts.scheme?.lowercased() {
        case "https": parts.scheme = "wss"
        case "http": parts.scheme = "ws"
        case "wss", "ws": break
        default: return nil
        }
        parts.queryItems = [URLQueryItem(name: "device_id", value: deviceID)]
        return parts.url
    }
}
