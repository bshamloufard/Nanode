import Foundation

/// A place in the app a Live Activity opens: `nanode://thread/<id>`, with
/// `?reply=1` or `/artifact/<id>` after it. Only ids are read from one, so a
/// link from anywhere else can do no more than open a thread.
nonisolated struct LiveLink: Equatable, Sendable {
    enum Place: Equatable, Sendable {
        case thread
        /// The composer, ready to type in.
        case reply
        case artifact(String)
    }

    var threadID: String
    var place: Place = .thread

    var url: URL {
        var parts = URLComponents()
        parts.scheme = "nanode"
        parts.host = "thread"
        parts.path = "/\(threadID)"
        switch place {
        case .thread: break
        case .reply: parts.queryItems = [URLQueryItem(name: "reply", value: "1")]
        case .artifact(let id): parts.path += "/artifact/\(id)"
        }
        // Built from ids alone: always a URL.
        return parts.url ?? URL(filePath: "/")
    }
}

nonisolated extension LiveLink {
    init?(_ url: URL) {
        guard url.scheme == "nanode", url.host() == "thread" else { return nil }
        let path = url.pathComponents.dropFirst()
        func id(_ text: String?) -> String? {
            guard let text, text.count == 36 else { return nil }
            return UUID(uuidString: text)?.uuidString.lowercased()
        }
        guard let thread = id(path.first) else { return nil }
        threadID = thread
        switch path.count {
        case 1:
            let query = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems ?? []
            place = query.contains { $0.name == "reply" && $0.value == "1" } ? .reply : .thread
        case 3 where path.dropFirst().first == "artifact":
            guard let artifact = id(path.last) else { return nil }
            place = .artifact(artifact)
        default: return nil
        }
    }
}
