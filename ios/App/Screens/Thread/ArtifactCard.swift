import SwiftUI

/// Something the agent made: a video, a screenshot, a file, a diff, a pull
/// request, a preview. Stored artifacts open natively through the model;
/// linked ones show their URL first and open outside the app.
struct ArtifactCard: View {
    let state: ArtifactState
    let open: () -> Void

    var body: some View {
        Button(action: open) {
            HStack(spacing: 12) {
                ZStack {
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .fill(Palette.userBubble)
                    Image(systemName: symbol)
                        .font(.system(size: 20, weight: .medium))
                        .foregroundStyle(Palette.text(state.expired ? 0.3 : 0.75))
                }
                .frame(width: 56, height: 56)
                .accessibilityHidden(true)

                VStack(alignment: .leading, spacing: 5) {
                    Text(state.title)
                        .type(.rowTitle)
                        .foregroundStyle(Palette.text(state.expired ? 0.5 : 1))
                        .lineLimit(2)
                        .multilineTextAlignment(.leading)
                    HStack(spacing: 6) {
                        Text(kindName)
                        if state.expired {
                            Text("· Expired")
                        } else if let detail = state.detail {
                            Text("·")
                            Text(detail).fontDesign(.monospaced)
                        }
                    }
                    .type(.caption)
                    .foregroundStyle(Palette.text(0.45))
                    .lineLimit(1)
                }
                Spacer(minLength: 0)
                if !state.expired {
                    Image(systemName: state.link != nil ? "arrow.up.right" : "chevron.right")
                        .font(.system(size: 14, weight: .semibold))
                        .foregroundStyle(Palette.text(0.35))
                        .padding(.trailing, 6)
                        .accessibilityHidden(true)
                }
            }
            .padding(10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Palette.card, in: .rect(cornerRadius: 22, style: .continuous))
        }
        .buttonStyle(.press(0.97))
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
