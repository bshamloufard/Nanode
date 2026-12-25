import Foundation
import NanodeClient
import NanodeProto

/// Opens a stored artifact: asks for its signed URL at that moment,
/// downloads the bytes with no `Authorization` header, and hands back how
/// to show them natively (handoff 8.2). The URL is used once and dropped:
/// it is held only inside `fetch` and never logged or stored. The bytes are
/// kept in `Caches/Artifacts`, named by artifact id, until sign-out.
@MainActor
final class ArtifactOpener {
    private(set) var state: ArtifactViewerState? {
        didSet { if state != oldValue { onChange(state) } }
    }
    var onChange: (ArtifactViewerState?) -> Void = { _ in }
    /// Told when the server says the artifact is gone (404), so its card
    /// can read "Expired".
    var onExpired: (String) -> Void = { _ in }

    private var task: Task<Void, Never>?

    func open(api: APIClient, threadID: UUIDString, artifact: ArtifactCreated) {
        task?.cancel()
        let id = artifact.artifactID.rawValue
        let isVideo = artifact.kind == .video || artifact.mime?.lowercased() == "video/mp4"
        state = ArtifactViewerState(id: id, title: artifact.title, isVideo: isVideo, phase: .loading)
        if let expires = artifact.expiresAt?.date, expires < Date() {
            state?.phase = .expired
            return
        }
        task = Task {
            let phase = await Self.fetch(api: api, threadID: threadID, artifact: artifact)
            guard !Task.isCancelled, self.state?.id == id else { return }
            if phase == .expired { self.onExpired(id) }
            self.state?.phase = phase
        }
    }

    func close() {
        task?.cancel()
        task = nil
        state = nil
    }

    // MARK: Fetching

    private static func fetch(api: APIClient, threadID: UUIDString, artifact: ArtifactCreated) async
        -> ArtifactViewerState.Phase
    {
        do {
            let (file, mime) = try await file(api: api, threadID: threadID, artifact: artifact)
            guard let content = content(of: artifact, file: file, mime: mime) else {
                return .failed("This file can't be shown.")
            }
            return .ready(content)
        } catch let error as APIError {
            if error.code == .artifactNotFound || error.status == 404 { return .expired }
            if error.isNetwork { return .failed("Can't reach the server.") }
            if error.code == .payloadTooLarge { return .failed("This file is too large to open on the phone.") }
            return .failed(error.code.words(error.message))
        } catch {
            return .failed("The file could not be saved on this phone.")
        }
    }

    /// The artifact's bytes in the cache, downloaded first if they are not
    /// there, and their media type. Throws `APIError` from the server.
    static func file(api: APIClient, threadID: UUIDString, artifact: ArtifactCreated) async throws
        -> (file: URL, mime: String?)
    {
        let id = artifact.artifactID.rawValue
        if let cached = cachedFile(id, thread: threadID) {
            return (cached, artifact.mime ?? mime(ofExtension: cached.pathExtension))
        }
        // Fetched each time it is needed, used for this one download.
        let signed = try await api.artifactURL(threadID, artifactID: artifact.artifactID)
        // Streamed to the cache file (never whole in memory), at most
        // 256 MiB; it replaces the destination only once whole.
        let destination = try cacheFile(
            id: id, thread: threadID, expires: artifact.expiresAt?.date,
            mime: artifact.mime)
        let (_, served) = try await api.download(signed.url, to: destination, maxBytes: maxBytes)
        let mime = artifact.mime ?? served.map { $0.split(separator: ";")[0].trimmingCharacters(in: .whitespaces) }
        let file = try named(destination, id: id, thread: threadID, expires: artifact.expiresAt?.date, mime: mime)
        return (file, mime)
    }

    /// How the bytes are shown: by media type first, then by kind.
    private static func content(of artifact: ArtifactCreated, file: URL, mime: String?) -> ArtifactContent? {
        let type = (mime ?? "").lowercased()
        let size =
            (try? FileManager.default.attributesOfItem(atPath: file.path)[.size] as? NSNumber)?.int64Value
            ?? artifact.bytes ?? 0
        switch type {
        case "video/mp4": return .video(file: file)
        case "image/png", "image/jpeg": return image(artifact, file: file, size: size)
        case "application/pdf": return .pdf(file: file)
        case "text/plain":
            // At most the first MiB is read and shown, with a line saying so.
            let limit = 1 << 20
            guard let handle = try? FileHandle(forReadingFrom: file) else { return nil }
            defer { try? handle.close() }
            let data = (try? handle.read(upToCount: limit)) ?? Data()
            let text = String(decoding: data, as: UTF8.self)
            return .text(text, diff: artifact.kind == .diff, truncated: size > Int64(limit))
        default:
            if type.isEmpty {
                switch artifact.kind {
                case .video: return .video(file: file)
                case .screenshot: return image(artifact, file: file, size: size)
                default: break
                }
            }
            return .file(file: file, name: Self.fileName(artifact, mime: type), bytes: size)
        }
    }

    /// An image is decoded only when its bytes are a PNG or a JPEG
    /// (`ImageCheck`); anything else is offered to "Save to Files".
    private static func image(_ artifact: ArtifactCreated, file: URL, size: Int64) -> ArtifactContent {
        guard ImageCheck.shownType(of: file) != nil else {
            return .file(file: file, name: Self.fileName(artifact, mime: ""), bytes: size)
        }
        return .image(file: file)
    }

    // MARK: The cache
    //
    // Caches/Artifacts/<thread id>/<artifact id>.<expiry seconds>.<ext>: by
    // thread, so a thread's bytes go with it; with the expiry in the name,
    // so expired bytes are swept without reading anything.

    static var cacheDirectory: URL {
        FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Artifacts", isDirectory: true)
    }

    /// Removes every downloaded artifact (at sign-out).
    static func wipeCache() {
        try? FileManager.default.removeItem(at: cacheDirectory)
    }

    /// Removes a thread's downloaded artifacts (the thread is gone).
    static func removeCache(thread: String) {
        guard UUID(uuidString: thread) != nil else { return }
        try? FileManager.default.removeItem(at: cacheDirectory.appendingPathComponent(thread, isDirectory: true))
    }

    /// Removes bytes whose `expires_at` has passed (at launch).
    static func sweepExpired(now: Date = Date()) {
        let fm = FileManager.default
        for thread in (try? fm.contentsOfDirectory(atPath: cacheDirectory.path)) ?? [] {
            let dir = cacheDirectory.appendingPathComponent(thread, isDirectory: true)
            for name in (try? fm.contentsOfDirectory(atPath: dir.path)) ?? [] {
                let parts = name.split(separator: ".")
                if parts.count == 3, let expiry = TimeInterval(parts[1]), expiry > 0, expiry < now.timeIntervalSince1970
                {
                    try? fm.removeItem(at: dir.appendingPathComponent(name))
                }
            }
        }
    }

    private static func cachedFile(_ id: String, thread: UUIDString) -> URL? {
        guard isSafeID(id), isSafeID(thread.rawValue) else { return nil }
        let dir = cacheDirectory.appendingPathComponent(thread.rawValue, isDirectory: true)
        guard let names = try? FileManager.default.contentsOfDirectory(atPath: dir.path),
            let name = names.first(where: { $0.hasPrefix(id + ".") })
        else { return nil }
        let parts = name.split(separator: ".")
        if parts.count == 3, let expiry = TimeInterval(parts[1]), expiry > 0, expiry < Date().timeIntervalSince1970 {
            try? FileManager.default.removeItem(at: dir.appendingPathComponent(name))
            return nil
        }
        return dir.appendingPathComponent(name)
    }

    /// Where an artifact's thumbnail (a JPEG) is kept: beside its bytes,
    /// under the same expiry, so it is swept and removed with them.
    static func thumbnailFile(id: String, thread: UUIDString, expires: Date?) -> URL? {
        guard isSafeID(id), isSafeID(thread.rawValue) else { return nil }
        let expiry = Int64(expires?.timeIntervalSince1970 ?? 0)
        return cacheDirectory.appendingPathComponent(thread.rawValue, isDirectory: true)
            .appendingPathComponent("\(id)-thumb.\(expiry).jpg")
    }

    /// The media type a cached file's extension stands for.
    private static func mime(ofExtension ext: String) -> String? {
        switch ext {
        case "mp4": "video/mp4"
        case "png": "image/png"
        case "jpg": "image/jpeg"
        case "txt": "text/plain"
        case "pdf": "application/pdf"
        case "zip": "application/zip"
        default: nil
        }
    }

    /// The most an artifact may be to open on the phone.
    static let maxBytes: Int64 = 256 << 20

    /// Where an artifact's bytes go (the directory is made).
    private static func cacheFile(id: String, thread: UUIDString, expires: Date?, mime: String?) throws -> URL {
        guard isSafeID(id), isSafeID(thread.rawValue) else { throw CocoaError(.fileWriteInvalidFileName) }
        let dir = cacheDirectory.appendingPathComponent(thread.rawValue, isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let expiry = Int64(expires?.timeIntervalSince1970 ?? 0)
        return dir.appendingPathComponent("\(id).\(expiry).\(fileExtension(mime))")
    }

    /// The downloaded file under the name its served type gives it (when
    /// the artifact named no type, the extension comes from the answer).
    private static func named(_ file: URL, id: String, thread: UUIDString, expires: Date?, mime: String?) throws -> URL
    {
        let target = try cacheFile(id: id, thread: thread, expires: expires, mime: mime)
        guard target != file else { return file }
        try? FileManager.default.removeItem(at: target)
        try FileManager.default.moveItem(at: file, to: target)
        return target
    }

    /// Artifact and thread ids are UUIDs; anything else never names a file.
    private static func isSafeID(_ id: String) -> Bool {
        UUID(uuidString: id) != nil
    }

    private static func fileExtension(_ mime: String?) -> String {
        switch mime?.lowercased() {
        case "video/mp4": "mp4"
        case "image/png": "png"
        case "image/jpeg": "jpg"
        case "text/plain": "txt"
        case "application/pdf": "pdf"
        case "application/zip": "zip"
        default: "bin"
        }
    }

    /// The name offered to "Save to Files": the title without path
    /// separators, control characters or bidirectional overrides (which
    /// could disguise the extension), at most 80 characters.
    static func fileName(_ artifact: ArtifactCreated, mime: String) -> String {
        let banned = CharacterSet(charactersIn: "/\\:?%*|\"<>")
            .union(.controlCharacters)
            .union(
                CharacterSet(
                    charactersIn:
                        "\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2066}\u{2067}\u{2068}\u{2069}\u{061C}"
                ))
        let cleaned = String(
            String.UnicodeScalarView(artifact.title.unicodeScalars.map { banned.contains($0) ? "-" : $0 })
        )
        .trimmingCharacters(in: .whitespaces)
        let base = String((cleaned.isEmpty ? "artifact" : cleaned).prefix(80))
        return base + "." + fileExtension(mime)
    }
}
