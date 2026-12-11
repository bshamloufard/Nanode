import AVKit
import ImageIO
import PDFKit
import SwiftUI
import UniformTypeIdentifiers

/// A stored artifact, shown natively: a video in the system player, a
/// screenshot zoomable, text and diffs monospaced, a PDF in a PDF view, and
/// anything else as its name and size with "Save to Files". Never a web
/// view, never a share sheet: the bytes came from the agent's machine.
struct ArtifactViewer: View {
    let state: ArtifactViewerState
    let close: () -> Void
    @State private var pendingLink: String?
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.openURL) private var openURL

    var body: some View {
        ZStack {
            Palette.background.ignoresSafeArea()
            content
        }
        .safeAreaBar(edge: .top, spacing: 0) { header }
        // The app switcher's snapshot shows no artifact.
        .overlay {
            if scenePhase != .active {
                Palette.background.ignoresSafeArea()
            }
        }
        .linkConfirmation($pendingLink) { url in openURL(url) }
        .preferredColorScheme(.dark)
    }

    private var header: some View {
        ScreenHeader(title: state.title) {
            IconButton("xmark", label: "Close", action: close)
        }
    }

    @ViewBuilder
    private var content: some View {
        switch state.phase {
        case .loading:
            EmptyState(mark: .progress, title: "", detail: "Downloading…")
        case .expired:
            EmptyState(mark: .symbol("clock.badge.xmark"), title: "Expired",
                       detail: "Stored files are kept for 30 days. This one is gone.")
        case .failed(let text):
            EmptyState(mark: .symbol("exclamationmark.triangle"), title: "Couldn't open it", detail: text)
        case .ready(let content):
            switch content {
            case .video(let file): ArtifactVideo(file: file)
            case .image(let file): ZoomableImage(file: file).ignoresSafeArea(edges: .bottom)
            case .text(let text, let diff, let truncated):
                ArtifactText(name: state.title, text: text, diff: diff, truncated: truncated)
            case .pdf(let file):
                PDFKitView(file: file, link: { url in
                    // A link in the PDF shows its URL first; only http(s) is offered.
                    if let scheme = url.scheme?.lowercased(), scheme == "https" || scheme == "http" { pendingLink = url.absoluteString }
                })
                .ignoresSafeArea(edges: .bottom)
            case .file(let file, let name, let bytes): ArtifactFile(file: file, name: name, bytes: bytes)
            }
        }
    }
}

/// The system player, playing from the downloaded file.
private struct ArtifactVideo: View {
    let file: URL
    @State private var player: AVPlayer?

    var body: some View {
        VideoPlayer(player: player)
            .ignoresSafeArea(edges: .bottom)
            .onAppear {
                let player = AVPlayer(url: file)
                self.player = player
                player.play()
            }
            .onDisappear {
                player?.pause()
                player = nil
            }
            .accessibilityLabel("Video")
    }
}

/// An image that zooms with a pinch and a double tap.
private struct ZoomableImage: UIViewRepresentable {
    let file: URL

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeUIView(context: Context) -> UIScrollView {
        let scroll = UIScrollView()
        scroll.backgroundColor = .clear
        scroll.minimumZoomScale = 1
        scroll.maximumZoomScale = 8
        scroll.showsVerticalScrollIndicator = false
        scroll.showsHorizontalScrollIndicator = false
        scroll.delegate = context.coordinator
        let image = UIImageView(image: Self.downsampled(file))
        image.contentMode = .scaleAspectFit
        image.isAccessibilityElement = true
        image.accessibilityLabel = "Screenshot"
        image.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(image)
        NSLayoutConstraint.activate([
            image.leadingAnchor.constraint(equalTo: scroll.contentLayoutGuide.leadingAnchor),
            image.trailingAnchor.constraint(equalTo: scroll.contentLayoutGuide.trailingAnchor),
            image.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor),
            image.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor),
            image.widthAnchor.constraint(equalTo: scroll.frameLayoutGuide.widthAnchor),
            image.heightAnchor.constraint(equalTo: scroll.frameLayoutGuide.heightAnchor),
        ])
        context.coordinator.image = image
        let doubleTap = UITapGestureRecognizer(target: context.coordinator, action: #selector(Coordinator.doubleTap(_:)))
        doubleTap.numberOfTapsRequired = 2
        scroll.addGestureRecognizer(doubleTap)
        return scroll
    }

    func updateUIView(_ scroll: UIScrollView, context: Context) {}

    /// Decoded at most 4096 pixels on its longer side, without reading the
    /// whole full-size bitmap into memory.
    static func downsampled(_ file: URL) -> UIImage? {
        guard let source = CGImageSourceCreateWithURL(file as CFURL, [kCGImageSourceShouldCache: false] as CFDictionary),
              let image = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                  kCGImageSourceCreateThumbnailFromImageAlways: true,
                  kCGImageSourceCreateThumbnailWithTransform: true,
                  kCGImageSourceShouldCacheImmediately: true,
                  kCGImageSourceThumbnailMaxPixelSize: 4096,
              ] as CFDictionary) else { return nil }
        return UIImage(cgImage: image)
    }

    final class Coordinator: NSObject, UIScrollViewDelegate {
        weak var image: UIImageView?

        func viewForZooming(in scrollView: UIScrollView) -> UIView? { image }

        @objc func doubleTap(_ gesture: UITapGestureRecognizer) {
            guard let scroll = gesture.view as? UIScrollView else { return }
            if scroll.zoomScale > 1 {
                scroll.setZoomScale(1, animated: true)
            } else {
                let point = gesture.location(in: image)
                let size = CGSize(width: scroll.bounds.width / 3, height: scroll.bounds.height / 3)
                scroll.zoom(to: CGRect(origin: CGPoint(x: point.x - size.width / 2, y: point.y - size.height / 2),
                                       size: size), animated: true)
            }
        }
    }
}

/// Text in the code reader: coloured as its name says it reads, or, for a
/// diff, by what each line changed.
private struct ArtifactText: View {
    let name: String
    let text: String
    let diff: Bool
    let truncated: Bool
    @AppStorage(CodeReader.wrapsKey) private var wraps = true
    @State private var document: CodeDocument?

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if truncated {
                Text("Only the first megabyte is shown.")
                    .cardCaption(flag: .user)
                    .padding(.horizontal, Layout.pageMargin)
                    .padding(.vertical, Spacing.s)
            }
            if let document {
                CodeReader(document: document, wraps: wraps)
                    .ignoresSafeArea(edges: .bottom)
            } else {
                Spacer()
            }
        }
        .task(id: text) {
            if diff {
                let lines = text.split(separator: "\n", omittingEmptySubsequences: false)
                document = await CodeDocument.lines(lines.map { (String($0), CodeTone(diffLine: $0)) })
            } else {
                document = await CodeDocument.file(text, language: CodeLanguage.of(fileName: name))
            }
        }
    }
}

private struct PDFKitView: UIViewRepresentable {
    let file: URL
    let link: (URL) -> Void

    func makeCoordinator() -> Coordinator { Coordinator(link: link) }

    func makeUIView(context: Context) -> PDFView {
        let view = PDFView()
        view.autoScales = true
        view.displayMode = .singlePageContinuous
        view.backgroundColor = UIColor(Palette.background)
        view.delegate = context.coordinator
        view.document = PDFDocument(url: file)
        return view
    }

    func updateUIView(_ view: PDFView, context: Context) {
        context.coordinator.link = link
    }

    /// Takes every link tap: PDFKit's default would open it at once.
    final class Coordinator: NSObject, PDFViewDelegate {
        var link: (URL) -> Void
        init(link: @escaping (URL) -> Void) { self.link = link }

        func pdfViewWillClick(onLink sender: PDFView, with url: URL) {
            link(url)
        }
    }
}

/// Anything that is not shown: its name and size, and "Save to Files".
private struct ArtifactFile: View {
    let file: URL
    let name: String
    let bytes: Int64
    @State private var exporting = false
    @State private var saved = false

    var body: some View {
        EmptyState(
            mark: .symbol("doc.zipper"), title: name,
            detail: "\(ByteCountFormatter.string(fromByteCount: bytes, countStyle: .file)). Nanode doesn't open files like this one. Save it to Files to look at it elsewhere."
        ) {
            Button(saved ? "Saved" : "Save to Files") { exporting = true }
                .buttonStyle(.action(.primary, size: .large))
                .padding(.top, Spacing.s)
        }
        .fileExporter(
            isPresented: $exporting,
            document: SavedFile(url: file),
            contentTypes: [.data],
            defaultFilename: name
        ) { result in
            if case .success = result { saved = true }
        }
    }
}

/// The downloaded bytes, for the system's export dialog.
private struct SavedFile: FileDocument {
    static let readableContentTypes: [UTType] = [.data]
    let url: URL?

    init(url: URL) { self.url = url }
    init(configuration: ReadConfiguration) throws { url = nil }

    /// Read from the cached file when the export writes it, not before.
    func fileWrapper(configuration: WriteConfiguration) throws -> FileWrapper {
        guard let url else { throw CocoaError(.fileReadNoSuchFile) }
        return try FileWrapper(url: url, options: [])
    }
}
