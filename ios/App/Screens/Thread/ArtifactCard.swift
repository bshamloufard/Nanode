import SwiftUI

/// Something the agent made: a video, a screenshot, a file, a diff, a pull
/// request, a preview. Stored artifacts open natively through the model;
/// linked ones show their URL first and open outside the app.
struct ArtifactCard: View {
    let state: ArtifactState
    let open: () -> Void

    var body: some View {
        Button(action: open) {
            HStack(spacing: Spacing.m) {
                Image(systemName: symbol)
                    .icon(.large)
                    .foregroundStyle(state.expired ? Palette.textFaint : Palette.textStrong)
                    .frame(width: 56, height: 56)
                    .background(Palette.raised, in: .rounded(Radius.inset))
                    .accessibilityHidden(true)

                VStack(alignment: .leading, spacing: Spacing.xs) {
                    Text(state.title)
                        .type(.rowTitle)
                        .foregroundStyle(state.expired ? Palette.textTertiary : Palette.text)
                        .lineLimit(2)
                        .multilineTextAlignment(.leading)
                    HStack(spacing: Spacing.xs) {
                        Text(kindName)
                        if state.expired {
                            Text("· Expired")
                        } else if let detail = state.detail {
                            Text("·")
                            Text(detail).fontDesign(.monospaced)
                        }
                    }
                    .type(.caption)
                    .foregroundStyle(Palette.textTertiary)
                    .lineLimit(1)
                }
                Spacer(minLength: 0)
                if !state.expired {
                    Glyph(state.link != nil ? "arrow.up.right" : "chevron.right", size: .small, color: Palette.textFaint)
                        .padding(.trailing, Spacing.s)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            // Tighter than a text card, so the thumbnail's corners sit
            // inside the card's.
            .card(padding: Spacing.m)
        }
        // Expired, it is still a record of what was made: the greys above
        // say it cannot be opened, and nothing fades.
        .buttonStyle(.press(.row, dimsWhenDisabled: false))
        .disabled(state.expired)
        .accessibilityLabel("\(kindName): \(state.title)\(state.expired ? ", expired" : state.detail.map { ", \($0)" } ?? "")")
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
