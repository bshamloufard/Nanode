import SwiftUI

/// Something the agent made: a video, a screenshot, a file, a diff, a pull
/// request, a preview. Stored artifacts open natively through the model;
/// linked ones show their URL first and open outside the app. A screenshot
/// or a recording shows its picture (``MediaCard``) for as long as there is
/// one to show. The others are rows, and several in a row share a card.
struct ArtifactCard: View {
    let state: ArtifactState
    /// The edges at which its card goes on into the next row's.
    var joins: Edge.Set = []
    let open: () -> Void

    /// How far in a row's highlight is, and how far in that the tile: the
    /// corners follow each other.
    private static let inset = Radius.card - Radius.row
    private static let rowInset = Radius.row - Radius.inset
    private static let tile: CGFloat = 40

    var body: some View {
        if state.isPicture {
            MediaCard(state: state, kindName: kindName, open: open)
        } else {
            row
        }
    }

    private var row: some View {
        Button(action: open) {
            HStack(spacing: Spacing.m) {
                Image(systemName: symbol)
                    .icon(.medium)
                    .foregroundStyle(state.expired ? Palette.textFaint : Palette.textStrong)
                    .frame(width: Self.tile, height: Self.tile)
                    .background(Palette.raised, in: .rounded(Radius.inset))
                    .accessibilityHidden(true)

                VStack(alignment: .leading, spacing: Spacing.xxs) {
                    Text(state.title)
                        .type(.rowTitle)
                        .foregroundStyle(state.expired ? Palette.textTertiary : Palette.text)
                        .lineLimit(2)
                        .multilineTextAlignment(.leading)
                    Text(
                        ([kindName] + [state.expired ? "Expired" : state.detail].compactMap { $0 })
                            .joined(separator: " · ")
                    )
                    .type(.caption)
                    .foregroundStyle(Palette.textTertiary)
                    .lineLimit(1)
                }
                Spacer(minLength: 0)
                if !state.expired {
                    Glyph(
                        state.link != nil ? "arrow.up.right" : "chevron.right", size: .small, color: Palette.textFaint
                    )
                    .padding(.trailing, Spacing.s)
                }
            }
            .padding(Self.rowInset)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        // Expired, it is still a record of what was made: the greys above
        // say it cannot be opened, and nothing fades.
        .buttonStyle(.row())
        .disabled(state.expired)
        .card(padding: Self.inset, joins: joins)
        .accessibilityLabel(
            "\(kindName): \(state.title)\(state.expired ? ", expired" : state.detail.map { ", \($0)" } ?? "")"
        )
        .accessibilityHint(state.link != nil ? "Shows the link before opening it" : "Opens it")
    }

    private var symbol: String {
        switch state.kind {
        case .video: "play.fill"
        case .screenshot: "photo"
        case .file: "doc.text"
        case .diff: "plus.forwardslash.minus"
        case .pullRequest: "arrow.triangle.pull"
        case .preview: "globe"
        case .other: "shippingbox"
        }
    }

    private var kindName: String {
        switch state.kind {
        case .video: "Recording"
        case .screenshot: "Screenshot"
        case .file: "File"
        case .diff: "Diff"
        case .pullRequest: "Pull request"
        case .preview: "Preview"
        case .other: "Artifact"
        }
    }
}

/// A screenshot or a recording as its picture, the width of the timeline,
/// with its title under it. A recording carries a play mark and its length.
/// Until the thumbnail is made the plate shows the kind's glyph.
private struct MediaCard: View {
    let state: ArtifactState
    let kindName: String
    let open: () -> Void
    @State private var image: UIImage?

    /// A desktop's shape, until the picture says its own.
    private static let defaultAspect: CGFloat = 16 / 10
    /// The plate of a video's play sign.
    private static let play: CGFloat = 52

    var body: some View {
        Button(action: open) {
            VStack(alignment: .leading, spacing: Spacing.s) {
                plate
                VStack(alignment: .leading, spacing: Spacing.xxs) {
                    Text(state.title)
                        .type(.rowTitle)
                        .foregroundStyle(Palette.text)
                        .lineLimit(2)
                        .multilineTextAlignment(.leading)
                    Text(kindName)
                        .type(.caption)
                        .foregroundStyle(Palette.textTertiary)
                        .lineLimit(1)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(.rect)
        }
        .buttonStyle(.press(.row))
        .task(id: state.thumbnail) { image = await Self.load(state.thumbnail) }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(kindName): \(state.title)\(state.detail.map { ", \($0)" } ?? "")")
        .accessibilityHint(state.kind == .video ? "Plays it" : "Opens it")
        .accessibilityAddTraits(state.kind == .video ? .startsMediaSession : [])
    }

    private var plate: some View {
        Palette.raised
            .aspectRatio(aspect, contentMode: .fit)
            .overlay {
                if let image {
                    Image(uiImage: image)
                        .resizable()
                        .scaledToFill()
                } else {
                    Glyph(state.kind == .video ? "play.rectangle" : "photo", size: .large, color: Palette.textFaint)
                }
            }
            .overlay {
                if state.kind == .video, image != nil {
                    Glyph("play.fill", size: .medium, color: Palette.text)
                        .frame(width: Self.play, height: Self.play)
                        .background(Palette.background, in: .circle)
                }
            }
            .overlay(alignment: .bottomLeading) {
                if let length = state.length {
                    Text(length)
                        .type(.caption)
                        .monospacedDigit()
                        .foregroundStyle(Palette.text)
                        .padding(.horizontal, Spacing.s)
                        .padding(.vertical, Spacing.xxs)
                        .background(Palette.background, in: .capsule)
                        .padding(Spacing.s)
                }
            }
            .clipShape(.rounded(Radius.card))
            .outlined(in: .rounded(Radius.card))
    }

    /// The picture's own shape, kept between a portrait phone and a wide
    /// banner so the card stays a card.
    private var aspect: CGFloat {
        guard let size = image?.size, size.height > 0 else { return Self.defaultAspect }
        return min(max(size.width / size.height, 3 / 4), 2)
    }

    /// The thumbnail, decoded off the main thread.
    private static func load(_ file: URL?) async -> UIImage? {
        guard let file else { return nil }
        return await Task.detached(priority: .userInitiated) {
            UIImage(contentsOfFile: file.path)?.preparingForDisplay()
        }.value
    }
}
