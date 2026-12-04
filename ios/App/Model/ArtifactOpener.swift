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
        state = ArtifactViewerState(id: id, title: artifact.title, phase: .loading)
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
        let id = artifact.artifactID.rawValue
        if let cached = cachedFile(id), let content = content(of: artifact, file: cached, mime: artifact.mime) {
            return .ready(content)
        }
        do {
            // Fetched each time it is opened, used for this one download.
            let signed = try await api.artifactURL(threadID, artifactID: artifact.artifactID)
            let (data, served) = try await api.download(signed.url)
            let mime = artifact.mime ?? served.map { $0.split(separator: ";")[0].trimmingCharacters(in: .whitespaces) }
            let file = try store(data, id: id, mime: mime)
            guard let content = content(of: artifact, file: file, mime: mime) else {
                return .failed("This file can't be shown.")
            }
            return .ready(content)
        } catch let error as APIError {
            if error.code.rawValue == "artifact_not_found" || error.status == 404 { return .expired }
            if error.isNetwork { return .failed("Can't reach the server.") }
            return .failed(error.message.isEmpty ? error.code.rawValue : error.message)
        } catch {
            return .failed("The file could not be saved on this phone.")
        }
    }

    /// How the bytes are shown: by media type first, then by kind.
    private static func content(of artifact: ArtifactCreated, file: URL, mime: String?) -> ArtifactContent? {
        let type = (mime ?? "").lowercased()
        let size = (try? FileManager.default.attributesOfItem(atPath: file.path)[.size] as? NSNumber)?.int64Value
            ?? artifact.bytes ?? 0
        switch type {
        case "video/mp4": return .video(file: file)
        case "image/png", "image/jpeg": return .image(file: file)
        case "application/pdf": return .pdf(file: file)
        case "text/plain":
            guard let data = try? Data(contentsOf: file) else { return nil }
            let limit = 1_000_000
            let text = String(decoding: data.prefix(limit), as: UTF8.self)
            return .text(text, diff: artifact.kind == .diff, truncated: data.count > limit)
        default:
            if type.isEmpty {
                switch artifact.kind {
                case .video: return .video(file: file)
                case .screenshot: return .image(file: file)
                default: break
                }
            }
            return .file(file: file, name: fileName(artifact, mime: type), bytes: size)
        }
    }

    // MARK: The cache

    static var cacheDirectory: URL {
        FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Artifacts", isDirectory: true)
    }

    /// Removes every downloaded artifact (at sign-out).
    static func wipeCache() {
        try? FileManager.default.removeItem(at: cacheDirectory)
    }

    private static func cachedFile(_ id: String) -> URL? {
        guard isSafeID(id), let names = try? FileManager.default.contentsOfDirectory(atPath: cacheDirectory.path) else {
            return nil
        }
        return names.first { $0.hasPrefix(id + ".") }.map { cacheDirectory.appendingPathComponent($0) }
    }

    private static func store(_ data: Data, id: String, mime: String?) throws -> URL {
        guard isSafeID(id) else { throw CocoaError(.fileWriteInvalidFileName) }
        try FileManager.default.createDirectory(at: cacheDirectory, withIntermediateDirectories: true)
        let file = cacheDirectory.appendingPathComponent("\(id).\(fileExtension(mime))")
        try data.write(to: file, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
        return file
    }

    /// Artifact ids are UUIDs; anything else never names a file.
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

    private static func fileName(_ artifact: ArtifactCreated, mime: String) -> String {
        let base = artifact.title
            .components(separatedBy: CharacterSet(charactersIn: "/\\:?%*|\"<>"))
            .joined(separator: "-")
            .trimmingCharacters(in: .whitespaces)
        let ext = fileExtension(mime)
        return (base.isEmpty ? "artifact" : base) + "." + ext
    }
}
