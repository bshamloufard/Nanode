import Foundation

/// A stored artifact opened from its card, shown natively by kind and media
/// type (handoff, section 6, Artifacts). Never in a web view.
nonisolated struct ArtifactViewerState: Sendable, Equatable, Identifiable {
    var id: String
    var title: String
    /// A recording: it opens in the system's full-screen player, straight
    /// over the thread, from the tap (its bytes may still be coming).
    var isVideo: Bool
    var phase: Phase

    /// Shown in the system player rather than the viewer: a recording, or
    /// bytes that turned out to be one.
    var opensInPlayer: Bool {
        if case .ready(.video) = phase { return true }
        return isVideo
    }

    nonisolated enum Phase: Sendable, Equatable {
        /// Asking for the signed URL and downloading.
        case loading
        /// The bytes, in a local file in Caches, and how to show them.
        case ready(ArtifactContent)
        /// 404 `artifact_not_found` or a passed `expires_at`.
        case expired
        case failed(String)
    }
}

/// How a downloaded artifact is shown.
nonisolated enum ArtifactContent: Sendable, Equatable {
    /// `video/mp4`: the system player.
    case video(file: URL)
    /// `image/png`, `image/jpeg`: a zoomable image.
    case image(file: URL)
    /// `text/plain`: a monospaced text view; `diff` colours the lines.
    case text(String, diff: Bool, truncated: Bool)
    /// `application/pdf`.
    case pdf(file: URL)
    /// Anything else (`application/zip`, `application/octet-stream`): its
    /// name and size, and "Save to Files". Never opened.
    case file(file: URL, name: String, bytes: Int64)
}

/// What the viewer can ask for.
struct ArtifactViewerActions {
    var close: @MainActor () -> Void

    static let none = ArtifactViewerActions(close: {})
}
