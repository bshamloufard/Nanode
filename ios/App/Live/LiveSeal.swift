import CryptoKit
import Foundation
import NanodeProto

/// The lock on the activity's news: AES-256-GCM with a key this phone made
/// for it (`LiveAttributes.key`). The control plane holds the same key and
/// seals with it; whoever carries the news in between, Apple included,
/// cannot open it.
nonisolated enum LiveSeal {
    static func makeKey() -> Data { SymmetricKey(size: .bits256).withUnsafeBytes { Data($0) } }

    static func open(_ sealed: Data, with key: Data) -> LiveNews? {
        guard let box = try? AES.GCM.SealedBox(combined: sealed),
            let plain = try? AES.GCM.open(box, using: SymmetricKey(data: key), authenticating: liveNewsSealContext)
        else { return nil }
        return try? JSONDecoder().decode(LiveNews.self, from: plain)
    }

    /// For what the app itself puts up, before the control plane has news.
    static func seal(_ news: LiveNews, with key: Data) throws -> Data {
        try AES.GCM.seal(
            JSONEncoder().encode(news), using: SymmetricKey(data: key), authenticating: liveNewsSealContext
        ).combined ?? Data()
    }
}
