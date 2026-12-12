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
        case "art-video": return await video().map { .video(file: $0) }
        case "art-shot": return image().map { .image(file: $0) }
        case "art-diff": return .text(diff, diff: true, truncated: false)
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
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        switch id {
        case "art-shot": return image()
        case "art-video", "art-run": return poster()
        default: return nil
        }
    }

    /// The recording's frame a second in: the green field after the lockout.
    private static func poster() -> URL? {
        let file = directory.appendingPathComponent("lockout-poster.jpg")
        if FileManager.default.fileExists(atPath: file.path) { return file }
        let size = CGSize(width: 640, height: 400)
        let jpeg = UIGraphicsImageRenderer(size: size).jpegData(withCompressionQuality: 0.8) { ctx in
            UIColor(red: 0.06, green: 0.63, blue: 0.06, alpha: 1).setFill()
            ctx.fill(CGRect(origin: .zero, size: size))
            UIColor(white: 1, alpha: 0.9).setFill()
            ctx.fill(CGRect(x: 270, y: 180, width: 40, height: 40))
        }
        try? jpeg.write(to: file)
        return file
    }

    // MARK: A screenshot

    private static func image() -> URL? {
        let file = directory.appendingPathComponent("shot.png")
        if FileManager.default.fileExists(atPath: file.path) { return file }
        let size = CGSize(width: 1280, height: 800)
        let png = UIGraphicsImageRenderer(size: size).pngData { ctx in
            UIColor(red: 0.86, green: 0.86, blue: 0.88, alpha: 1).setFill()
            ctx.fill(CGRect(origin: .zero, size: size))
            UIColor.white.setFill()
            UIBezierPath(roundedRect: CGRect(x: 240, y: 140, width: 800, height: 520), cornerRadius: 18).fill()
            let title: [NSAttributedString.Key: Any] = [.font: UIFont.boldSystemFont(ofSize: 44), .foregroundColor: UIColor.black]
            ("Too many attempts" as NSString).draw(at: CGPoint(x: 300, y: 220), withAttributes: title)
            let body: [NSAttributedString.Key: Any] = [.font: UIFont.systemFont(ofSize: 28), .foregroundColor: UIColor.darkGray]
            ("Try again in 60 seconds." as NSString).draw(at: CGPoint(x: 300, y: 300), withAttributes: body)
            UIColor(red: 0.75, green: 0.06, blue: 0.06, alpha: 1).setFill()
            UIBezierPath(roundedRect: CGRect(x: 300, y: 400, width: 680, height: 80), cornerRadius: 12).fill()
        }
        try? png.write(to: file)
        return file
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
            let link: [NSAttributedString.Key: Any] = [.font: UIFont.systemFont(ofSize: 13), .foregroundColor: UIColor.systemBlue,
                                                       .underlineStyle: NSUnderlineStyle.single.rawValue]
            let linkRect = CGRect(x: 56, y: 190, width: 400, height: 20)
            ("Rate limiting guide (example.com)" as NSString).draw(in: linkRect, withAttributes: link)
            // The link's rectangle is in PDF space (origin at the bottom).
            let pdfRect = CGRect(x: linkRect.minX, y: page.height - linkRect.maxY, width: linkRect.width, height: linkRect.height)
            if let url = URL(string: "https://example.com/rate-limits") { ctx.setURL(url, for: pdfRect) }
        }
        try? data.write(to: file)
        return file
    }

    // MARK: A video (two seconds, drawn frame by frame)

    private static func video() async -> URL? {
        let file = directory.appendingPathComponent("lockout.mp4")
        if FileManager.default.fileExists(atPath: file.path) { return file }
        return await Task.detached { () -> URL? in
            try? FileManager.default.removeItem(at: file)
            let size = CGSize(width: 640, height: 400)
            guard let writer = try? AVAssetWriter(outputURL: file, fileType: .mp4) else { return nil }
            let input = AVAssetWriterInput(mediaType: .video, outputSettings: [
                AVVideoCodecKey: AVVideoCodecType.h264,
                AVVideoWidthKey: Int(size.width), AVVideoHeightKey: Int(size.height),
            ])
            let adaptor = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: input, sourcePixelBufferAttributes: [
                kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32ARGB,
                kCVPixelBufferWidthKey as String: Int(size.width), kCVPixelBufferHeightKey as String: Int(size.height),
            ])
            writer.add(input)
            writer.startWriting()
            writer.startSession(atSourceTime: .zero)
            let frames = 60
            for i in 0..<frames {
                while !input.isReadyForMoreMediaData { try? await Task.sleep(for: .milliseconds(5)) }
                guard let pool = adaptor.pixelBufferPool else { break }
                var buffer: CVPixelBuffer?
                CVPixelBufferPoolCreatePixelBuffer(nil, pool, &buffer)
                guard let buffer else { break }
                CVPixelBufferLockBaseAddress(buffer, [])
                if let context = CGContext(
                    data: CVPixelBufferGetBaseAddress(buffer), width: Int(size.width), height: Int(size.height),
                    bitsPerComponent: 8, bytesPerRow: CVPixelBufferGetBytesPerRow(buffer),
                    space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipFirst.rawValue)
                {
                    let after = i >= frames / 2
                    context.setFillColor(after ? CGColor(red: 0.06, green: 0.63, blue: 0.06, alpha: 1)
                                         : CGColor(red: 0.75, green: 0.06, blue: 0.06, alpha: 1))
                    context.fill(CGRect(origin: .zero, size: size))
                    context.setFillColor(CGColor(gray: 1, alpha: 0.9))
                    context.fill(CGRect(x: 60 + CGFloat(i) * 7, y: 180, width: 40, height: 40))
                }
                CVPixelBufferUnlockBaseAddress(buffer, [])
                adaptor.append(buffer, withPresentationTime: CMTime(value: CMTimeValue(i), timescale: 30))
            }
            input.markAsFinished()
            await writer.finishWriting()
            return writer.status == .completed ? file : nil
        }.value
    }

    // MARK: Text

    static let diff = """
        diff --git a/src/auth/limiter.ts b/src/auth/limiter.ts
        new file mode 100644
        --- /dev/null
        +++ b/src/auth/limiter.ts
        @@ -0,0 +1,12 @@
        +import { redis } from "../redis";
        +
        +export async function allow(key: string, limit = 5, windowSecs = 60) {
        +  const now = Date.now();
        +  await redis.zremrangebyscore(key, 0, now - windowSecs * 1000);
        +  const count = await redis.zcard(key);
        +  if (count >= limit) return false;
        +  await redis.zadd(key, now, `${now}`);
        +  return true;
        +}
        diff --git a/src/auth/routes.ts b/src/auth/routes.ts
        @@ -14,7 +14,9 @@ router.post("/login", async (req, res) => {
        -  const user = await verify(req.body);
        +  if (!(await allow(`ip:${req.ip}`)) || !(await allow(`acct:${req.body.email}`))) {
        +    return res.status(429).set("Retry-After", "60").end();
        +  }
        +  const user = await verify(req.body);
        """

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
