import CryptoKit
import Foundation
import NanodeClient
import NanodeProto

/// The lock on the activity's news: AES-256-GCM with a key this phone made.
/// The control plane holds the same key and seals with it; whoever carries
/// the news in between, Apple included, cannot open it.
nonisolated enum LiveSeal {
    private static let keychain = SystemKeychain(accessGroup: LiveGroup.id)
    private static let account = "live_key"

    /// The key as it is now; nil when there is none, or the phone has not
    /// been unlocked since it started.
    private static var key: SymmetricKey? {
        (try? keychain.read(account)).flatMap { $0 }.map { SymmetricKey(data: $0) }
    }

    /// The key's bytes for the control plane, made the first time.
    static func makeKey() throws -> Data {
        if let data = try keychain.read(account) { return data }
        let data = SymmetricKey(size: .bits256).withUnsafeBytes { Data($0) }
        try keychain.write(account, data)
        return data
    }

    static func forgetKey() { try? keychain.delete(account) }

    static func open(_ sealed: Data) -> LiveNews? { key.flatMap { open(sealed, with: $0) } }

    static func open(_ sealed: Data, with key: SymmetricKey) -> LiveNews? {
        guard let box = try? AES.GCM.SealedBox(combined: sealed),
              let plain = try? AES.GCM.open(box, using: key, authenticating: liveNewsSealContext) else { return nil }
        return try? JSONDecoder().decode(LiveNews.self, from: plain)
    }

    /// For what the app itself puts up, before the control plane has news.
    static func seal(_ news: LiveNews) throws -> Data {
        let key = SymmetricKey(data: try makeKey())
        return try AES.GCM.seal(JSONEncoder().encode(news), using: key, authenticating: liveNewsSealContext).combined ?? Data()
    }
}
