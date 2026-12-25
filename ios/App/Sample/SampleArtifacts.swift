import AVFoundation
import UIKit

/// Bytes for the demo's artifact viewers, made on the phone: a short video,
/// a screenshot, a diff, a text file, a PDF and a zip. Written to
/// `Caches/DemoArtifacts`.
enum SampleArtifacts {
    static var directory: URL {
        FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("DemoArtifacts", isDirectory: true)
    }

    /// The content for a sample artifact id, or nil for one that is not stored.
    static func content(for id: String) async -> ArtifactContent? {
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        switch id {
        case "art-video": return await video(id, lockout).map { .video(file: $0) }
        case "art-run": return await video(id, checkout).map { .video(file: $0) }
        case "art-shot": return thumbnail(for: id).map { .image(file: $0) }
        case "art-diff": return .text(SampleData.rateLimit().diff, diff: true, truncated: false)
        case "art-file": return .text(loadTest, diff: false, truncated: false)
        case "art-pdf": return pdf().map { .pdf(file: $0) }
        case "art-zip":
            let file = directory.appendingPathComponent("traces.zip")
            let data = Data([0x50, 0x4B, 0x05, 0x06] + Array(repeating: 0, count: 18))
            try? data.write(to: file)
            return .file(file: file, name: "playwright-traces.zip", bytes: 2_412_544)
        default: return nil
        }
    }

    /// A sample screenshot's or recording's thumbnail, as the live app
    /// would have made it.
    static func thumbnail(for id: String) -> URL? {
        let page: SamplePage
        switch id {
        case "art-shot": page = .login(tries: 6)
        case "art-video": page = .login(tries: 4)
        case "art-run": page = .cart(total: "$75.60")
        default: return nil
        }
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let file = directory.appendingPathComponent("\(id).jpg")
        if !FileManager.default.fileExists(atPath: file.path) {
            try? page.image().jpegData(compressionQuality: 0.85)?.write(to: file)
        }
        return file
    }

    // MARK: Recordings: what each is of, half a second a page

    private static var lockout: [SamplePage] { (0...9).map { .login(tries: min($0, 6)) } }
    private static var checkout: [SamplePage] {
        ["$84.00", "…", "…", "$75.60", "$75.60", "$75.60"].map { .cart(total: $0) }
    }

    // MARK: A PDF

    private static func pdf() -> URL? {
        let file = directory.appendingPathComponent("report.pdf")
        let page = CGRect(x: 0, y: 0, width: 612, height: 792)
        let data = UIGraphicsPDFRenderer(bounds: page).pdfData { ctx in
            ctx.beginPage()
            let title: [NSAttributedString.Key: Any] = [.font: UIFont.boldSystemFont(ofSize: 24)]
            ("Load test: POST /login" as NSString).draw(at: CGPoint(x: 56, y: 64), withAttributes: title)
            let body: [NSAttributedString.Key: Any] = [.font: UIFont.systemFont(ofSize: 13)]
            ("1,000 requests from 50 addresses. 5 per minute per address accepted; the rest answered 429 with Retry-After."
                as NSString).draw(in: CGRect(x: 56, y: 110, width: 500, height: 80), withAttributes: body)
            // A link, to show that it is not opened without asking.
            let link: [NSAttributedString.Key: Any] = [
                .font: UIFont.systemFont(ofSize: 13), .foregroundColor: UIColor.systemBlue,
                .underlineStyle: NSUnderlineStyle.single.rawValue,
            ]
            let linkRect = CGRect(x: 56, y: 190, width: 400, height: 20)
            ("Rate limiting guide (example.com)" as NSString).draw(in: linkRect, withAttributes: link)
            // The link's rectangle is in PDF space (origin at the bottom).
            let pdfRect = CGRect(
                x: linkRect.minX, y: page.height - linkRect.maxY, width: linkRect.width, height: linkRect.height)
            if let url = URL(string: "https://example.com/rate-limits") { ctx.setURL(url, for: pdfRect) }
        }
        try? data.write(to: file)
        return file
    }

    // MARK: A video

    private static func video(_ id: String, _ pages: [SamplePage]) async -> URL? {
        let file = directory.appendingPathComponent("\(id).mp4")
        if FileManager.default.fileExists(atPath: file.path) { return file }
        let images = pages.compactMap { $0.image().cgImage }
        return await Task.detached { () -> URL? in
            let size = CGSize(width: 640, height: 400), framesAPage = 15
            guard let writer = try? AVAssetWriter(outputURL: file, fileType: .mp4) else { return nil }
            let input = AVAssetWriterInput(
                mediaType: .video,
                outputSettings: [
                    AVVideoCodecKey: AVVideoCodecType.h264,
                    AVVideoWidthKey: Int(size.width), AVVideoHeightKey: Int(size.height),
                ])
            let adaptor = AVAssetWriterInputPixelBufferAdaptor(
                assetWriterInput: input,
                sourcePixelBufferAttributes: [
                    kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32ARGB,
                    kCVPixelBufferWidthKey as String: Int(size.width),
                    kCVPixelBufferHeightKey as String: Int(size.height),
                ])
            writer.add(input)
            writer.startWriting()
            writer.startSession(atSourceTime: .zero)
            for i in 0..<(images.count * framesAPage) {
                while !input.isReadyForMoreMediaData { try? await Task.sleep(for: .milliseconds(5)) }
                guard let pool = adaptor.pixelBufferPool else { break }
                var buffer: CVPixelBuffer?
                CVPixelBufferPoolCreatePixelBuffer(nil, pool, &buffer)
                guard let buffer else { break }
                CVPixelBufferLockBaseAddress(buffer, [])
                CGContext(
                    data: CVPixelBufferGetBaseAddress(buffer), width: Int(size.width), height: Int(size.height),
                    bitsPerComponent: 8, bytesPerRow: CVPixelBufferGetBytesPerRow(buffer),
                    space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipFirst.rawValue)?
                    .draw(images[i / framesAPage], in: CGRect(origin: .zero, size: size))
                CVPixelBufferUnlockBaseAddress(buffer, [])
                adaptor.append(buffer, withPresentationTime: CMTime(value: CMTimeValue(i), timescale: 30))
            }
            input.markAsFinished()
            await writer.finishWriting()
            return writer.status == .completed ? file : nil
        }.value
    }

    // MARK: Text

    static let loadTest = """
        target: POST /login
        duration: 60s, 50 addresses, 1000 requests

        status   count
        200        250
        401          0
        429        750

        p50 12ms   p95 31ms   p99 48ms
        """
}
