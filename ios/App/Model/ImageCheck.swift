import Foundation
import ImageIO
import UniformTypeIdentifiers

/// Whether a downloaded image artifact is shown (decoded) or only offered
/// to "Save to Files" (the review's D3). The served type says nothing
/// about the bytes, so the bytes are checked: shown only when they start
/// as a PNG or a JPEG does and ImageIO, reading the header alone, agrees.
/// Every other format (HEIC, TIFF, GIF, WebP, …) has its own decoder; the
/// agent's screenshots are PNG or JPEG, so nothing else is decoded.
nonisolated enum ImageCheck {
    static let shownTypes: Set<String> = [UTType.png.identifier, UTType.jpeg.identifier]

    /// The bytes' own type, when it is one that is shown.
    static func shownType(of file: URL) -> String? {
        guard let handle = try? FileHandle(forReadingFrom: file) else { return nil }
        let header = (try? handle.read(upToCount: 8)) ?? Data()
        try? handle.close()
        guard let signature = signatureType(header) else { return nil }
        // The header alone: a source is made, nothing is decoded.
        guard let source = CGImageSourceCreateWithURL(file as CFURL, [kCGImageSourceShouldCache: false] as CFDictionary),
              let type = CGImageSourceGetType(source) as String?,
              type == signature else { return nil }
        return type
    }

    /// PNG (`89 50 4E 47 0D 0A 1A 0A`) or JPEG (`FF D8 FF`), from the first bytes.
    static func signatureType(_ header: Data) -> String? {
        let bytes = [UInt8](header.prefix(8))
        if bytes == [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A] { return UTType.png.identifier }
        if bytes.count >= 3, bytes[0] == 0xFF, bytes[1] == 0xD8, bytes[2] == 0xFF { return UTType.jpeg.identifier }
        return nil
    }
}
