import AVFoundation
import Foundation
import ImageIO
import NanodeClient
import NanodeProto
import UniformTypeIdentifiers

/// Thumbnails for the open thread's screenshots and recordings, so their
/// cards show what was made. A screenshot's thumbnail is made from its
/// downloaded bytes; a recording's from a frame of its downloaded file,
/// only when it is at most ``maxVideoBytes`` (the download is also what a
/// tap plays, at once). Both go through ``ArtifactOpener/file(api:threadID:artifact:)``,
/// so the signed URL never leaves the app's own transport.
///
/// A thumbnail is a JPEG beside the artifact's bytes in the cache, under the
/// same expiry: swept, removed with the thread and wiped at sign-out with
/// them. One that cannot be made is not tried again until the thread is
/// opened again.
@MainActor
final class ArtifactThumbnails {
    /// A thumbnail was made for the thread named.
    var onChange: (UUIDString) -> Void = { _ in }

    /// The largest recording downloaded for its thumbnail.
    nonisolated static let maxVideoBytes: Int64 = 32 << 20
    /// A thumbnail's longer side, in pixels: a card's width on the largest
    /// phone, at 3x.
    nonisolated static let maxPixels = 1290
    /// Thumbnails made at a time.
    private static let concurrent = 2

    private var threadID: UUIDString?
    /// Made, by artifact id.
    private var made: [String: URL] = [:]
    /// Looked at once: made, being made, waiting, or given up on.
    private var seen: Set<String> = []
    private var queue: [ArtifactCreated] = []
    private var running = 0
    private var api: APIClient?

    /// The thumbnails made for the open thread, by artifact id.
    var files: [String: URL] { made }

    /// Asks for the thumbnails of `artifacts` (the open thread's): those not
    /// seen yet are found in the cache or made. Opening another thread
    /// forgets the last one's.
    func want(api: APIClient, threadID: UUIDString, artifacts: [ArtifactCreated]) {
        if self.threadID != threadID { forget(); self.threadID = threadID }
        self.api = api
        for artifact in artifacts where !seen.contains(artifact.artifactID.rawValue) && Self.wanted(artifact) {
            let id = artifact.artifactID.rawValue
            seen.insert(id)
            if let file = ArtifactOpener.thumbnailFile(id: id, thread: threadID, expires: artifact.expiresAt?.date),
                FileManager.default.fileExists(atPath: file.path)
            {
                made[id] = file
            } else {
                queue.append(artifact)
            }
        }
        pump()
    }

    /// Forgets the thread (it was closed, or the user signed out).
    func forget() {
        threadID = nil
        made = [:]
        seen = []
        queue = []
    }

    /// Stored media whose bytes are still kept, and a recording small
    /// enough to fetch for its frame.
    private static func wanted(_ artifact: ArtifactCreated) -> Bool {
        guard artifact.stored else { return false }
        if let expires = artifact.expiresAt?.date, expires < Date() { return false }
        switch artifact.kind {
        case .screenshot: return true
        case .video: return (artifact.bytes ?? .max) <= maxVideoBytes
        default: return false
        }
    }

    private func pump() {
        while running < Self.concurrent, !queue.isEmpty, let api, let threadID {
            let artifact = queue.removeFirst()
            running += 1
            Task {
                let file = await Self.make(api: api, threadID: threadID, artifact: artifact)
                self.running -= 1
                if let file, self.threadID == threadID {
                    self.made[artifact.artifactID.rawValue] = file
                    self.onChange(threadID)
                }
                self.pump()
            }
        }
    }

    // MARK: Making one

    private static func make(api: APIClient, threadID: UUIDString, artifact: ArtifactCreated) async -> URL? {
        let id = artifact.artifactID.rawValue
        guard let target = ArtifactOpener.thumbnailFile(id: id, thread: threadID, expires: artifact.expiresAt?.date),
            let (file, mime) = try? await ArtifactOpener.file(api: api, threadID: threadID, artifact: artifact)
        else { return nil }
        let isVideo = mime?.lowercased() == "video/mp4" || (mime == nil && artifact.kind == .video)
        return await Task.detached(priority: .utility) {
            let image = isVideo ? await frame(of: file, durationMs: artifact.durationMs) : picture(file)
            guard let image, write(image, to: target) else { return nil }
            return target
        }.value
    }

    /// A screenshot, shrunk; only a PNG or a JPEG is decoded (``ImageCheck``).
    nonisolated private static func picture(_ file: URL) -> CGImage? {
        guard ImageCheck.shownType(of: file) != nil,
            let source = CGImageSourceCreateWithURL(file as CFURL, [kCGImageSourceShouldCache: false] as CFDictionary)
        else { return nil }
        return CGImageSourceCreateThumbnailAtIndex(
            source, 0,
            [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceCreateThumbnailWithTransform: true,
                kCGImageSourceThumbnailMaxPixelSize: maxPixels,
            ] as CFDictionary)
    }

    /// A frame a second in (or halfway through a shorter recording), so the
    /// card shows what was recorded rather than its first blank frame.
    nonisolated private static func frame(of file: URL, durationMs: Int64?) async -> CGImage? {
        let asset = AVURLAsset(url: file)
        let generator = AVAssetImageGenerator(asset: asset)
        generator.appliesPreferredTrackTransform = true
        generator.maximumSize = CGSize(width: maxPixels, height: maxPixels)
        let seconds = durationMs.map { min(1, Double($0) / 2000) } ?? 1
        let time = CMTime(seconds: seconds, preferredTimescale: 600)
        return try? await generator.image(at: time).image
    }

    nonisolated private static func write(_ image: CGImage, to file: URL) -> Bool {
        try? FileManager.default.createDirectory(
            at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        let part = file.appendingPathExtension("part")
        guard let out = CGImageDestinationCreateWithURL(part as CFURL, UTType.jpeg.identifier as CFString, 1, nil)
        else { return false }
        CGImageDestinationAddImage(out, image, [kCGImageDestinationLossyCompressionQuality: 0.8] as CFDictionary)
        guard CGImageDestinationFinalize(out) else { return false }
        try? FileManager.default.removeItem(at: file)
        return (try? FileManager.default.moveItem(at: part, to: file)) != nil
    }
}
