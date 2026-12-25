import Foundation
import ImageIO
import Testing
import UniformTypeIdentifiers

/// D5 and D7: what a link confirmation and the file viewers show.
@Suite("Display text")
nonisolated struct DisplayTextTests {
    @Test func escapesBidiAndInvisibles() {
        #expect(DisplayText.visible("report\u{202E}fdp.exe") == "report[U+202E]fdp.exe")
        #expect(
            DisplayText.visible("a\u{2066}b\u{2069}\u{200B}c\u{FEFF}\u{061C}")
                == "a[U+2066]b[U+2069][U+200B]c[U+FEFF][U+061C]")
        #expect(DisplayText.visible("bell\u{07}\u{1b}[31m") == "bell[U+0007][U+001B][31m")
        // Kept: tab, letters of any direction, joiners inside emoji.
        #expect(DisplayText.visible("a\tb عربي 👩‍💻") == "a\tb عربي 👩‍💻")
        #expect(DisplayText.name("src/\u{202E}gpj.sh") == "src/[U+202E]gpj.sh")
    }

    @Test func aTextKeepsItsLines() {
        #expect(DisplayText.text("a\n\n  b\r\nc\n") == "a\n\n  b\nc\n")
        #expect(DisplayText.text("a\nb\u{202E}c\rd\u{2028}e") == "a\nb[U+202E]c[U+000D]d[U+2028]e")
        // What is one line has none to keep.
        #expect(DisplayText.visible("ls\nrm -rf .") == "ls[U+000A]rm -rf .")
    }

    @Test func capsLongLines() {
        let short = "let x = 1\r"
        #expect(DisplayText.line(short) == "let x = 1")
        let long = String(repeating: "a", count: 5_000_000)
        let start = Date()
        let shown = DisplayText.line(long)
        #expect(Date().timeIntervalSince(start) < 0.5)
        #expect(shown.hasPrefix(String(repeating: "a", count: DisplayText.lineLimit)))
        #expect(shown.contains("more on this line]"))
        #expect(shown.count < DisplayText.lineLimit + 60)
    }

    /// One character can hold any number of scalars: the cut counts scalars.
    @Test func capsOneHugeCharacter() {
        let huge = "a" + String(repeating: "\u{0301}", count: 200_000)
        #expect(huge.count == 1)
        let shown = DisplayText.line(huge)
        #expect(shown.unicodeScalars.count < DisplayText.lineLimit + 60)
        #expect(shown.utf8.count < 3 * DisplayText.lineLimit)
        #expect(shown.contains("more on this line]"))
        // A line of exactly the limit passes whole; one scalar more is cut.
        let exact = String(repeating: "é", count: DisplayText.lineLimit / 2)  // 2 bytes each
        #expect(DisplayText.line(exact) == exact)
        let over = String(repeating: "\u{1F600}", count: DisplayText.lineLimit + 1)
        #expect(DisplayText.line(over).contains("more on this line]"))
        #expect(
            DisplayText.line(String(repeating: "\u{1F600}", count: DisplayText.lineLimit)).contains("more") == false)
    }

    struct LinkCase: CustomTestStringConvertible, Sendable {
        let raw: String
        let opens: Bool
        let host: String?
        let address: String
        var testDescription: String { raw.debugDescription }
    }

    static let links: [LinkCase] = [
        LinkCase(
            raw: "https://github.com/acme/web/pull/1", opens: true, host: "github.com",
            address: "https://github.com/acme/web/pull/1"),
        // A Cyrillic "а": the host is shown as sent, in punycode.
        LinkCase(
            raw: "https://\u{0430}pple.com/login", opens: true, host: "xn--pple-43d.com",
            address: "https://xn--pple-43d.com/login"),
        // A right-to-left override in the path is escaped as it is sent.
        LinkCase(
            raw: "https://example.com/\u{202E}gpj.exe", opens: true, host: "example.com",
            address: "https://example.com/%E2%80%AEgpj.exe"),
        // The user part does not hide the host.
        LinkCase(
            raw: "https://github.com@evil.example/x", opens: true, host: "evil.example",
            address: "https://github.com@evil.example/x"),
        // A percent escape in the host is not a web address.
        LinkCase(
            raw: "https://google.com%2Eevil.com/", opens: false, host: nil, address: "https://google.com%2Eevil.com/"),
        LinkCase(raw: "https://google%E3%80%82com/", opens: false, host: nil, address: "https://google%E3%80%82com/"),
        LinkCase(raw: "file:///etc/passwd", opens: false, host: nil, address: "file:///etc/passwd"),
        LinkCase(raw: "javascript:alert(1)\u{202E}", opens: false, host: nil, address: "javascript:alert(1)[U+202E]"),
    ]

    @Test(arguments: links)
    func link(_ c: LinkCase) {
        let shown = DisplayText.link(c.raw)
        #expect((shown.url != nil) == c.opens)
        #expect(shown.host == c.host)
        #expect(shown.address == c.address)
        let message = DisplayText.message(shown)
        if let host = c.host { #expect(message.hasPrefix("Site: \(host)\n\n")) }
    }

    /// A long host keeps its end (whose site it is) and loses its front.
    @Test func longHostsKeepTheirEnd() throws {
        let host = (0..<20).map { "sub\($0)" }.joined(separator: ".") + ".github.com.evil.example"
        let shown = DisplayText.link("https://\(host)/x")
        let shownHost = try #require(shown.host)
        #expect(shown.url != nil)
        #expect(shownHost.count == DisplayText.hostLimit)
        #expect(shownHost.hasPrefix("…"))
        #expect(shownHost.hasSuffix(".github.com.evil.example"))
        #expect(DisplayText.message(shown).hasPrefix("Site: \(shownHost)\n\n"))
        #expect(DisplayText.link("https://short.example/").host == "short.example")
    }

    @Test func longLinksAreShortenedInTheMiddle() {
        let raw = "https://example.com/" + String(repeating: "x", count: 2_000) + "/end"
        let shown = DisplayText.link(raw)
        #expect(shown.address.count <= DisplayText.addressLimit + 3)
        #expect(shown.address.hasPrefix("https://example.com/"))
        #expect(shown.address.hasSuffix("/end"))
        #expect(shown.url?.absoluteString == raw)
    }
}

/// D3: an image artifact is decoded only when its bytes are a PNG or a JPEG.
@Suite("Image check")
struct ImageCheckTests {
    static func encoded(_ type: UTType) -> Data {
        let context = CGContext(
            data: nil, width: 4, height: 4, bitsPerComponent: 8, bytesPerRow: 16,
            space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
        context.setFillColor(red: 1, green: 0, blue: 0, alpha: 1)
        context.fill(CGRect(x: 0, y: 0, width: 4, height: 4))
        let image = context.makeImage()!
        let data = NSMutableData()
        let destination = CGImageDestinationCreateWithData(data, type.identifier as CFString, 1, nil)!
        CGImageDestinationAddImage(destination, image, nil)
        CGImageDestinationFinalize(destination)
        return data as Data
    }

    static func file(_ data: Data, ext: String) -> URL {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString + "." + ext)
        try! data.write(to: url)
        return url
    }

    @Test func pngAndJpegAreShown() {
        #expect(ImageCheck.shownType(of: Self.file(Self.encoded(.png), ext: "png")) == UTType.png.identifier)
        #expect(ImageCheck.shownType(of: Self.file(Self.encoded(.jpeg), ext: "jpg")) == UTType.jpeg.identifier)
        // The name does not matter, the bytes do.
        #expect(ImageCheck.shownType(of: Self.file(Self.encoded(.png), ext: "bin")) == UTType.png.identifier)
    }

    @Test func othersAreOnlySaved() {
        #expect(ImageCheck.shownType(of: Self.file(Self.encoded(.gif), ext: "png")) == nil)
        #expect(ImageCheck.shownType(of: Self.file(Self.encoded(.tiff), ext: "png")) == nil)
        #expect(ImageCheck.shownType(of: Self.file(Self.encoded(.bmp), ext: "jpg")) == nil)
        #expect(ImageCheck.shownType(of: Self.file(Data("<svg/>".utf8), ext: "png")) == nil)
        #expect(ImageCheck.shownType(of: Self.file(Data(), ext: "png")) == nil)
        #expect(ImageCheck.shownType(of: Self.file(Data([0x89, 0x50, 0x4E, 0x47]), ext: "png")) == nil)
    }
}
