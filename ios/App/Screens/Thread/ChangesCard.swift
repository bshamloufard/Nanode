import SwiftUI

/// The prototype's "Changes" card after a turn: each file with its lines
/// added and removed. Until the diff is read it takes no space; coming on
/// screen asks for it once. A tap opens the whole diff.
struct ChangesCard: View {
    let state: ChangesState
    let load: () -> Void
    let open: () -> Void

    /// More than this many files: the rest are counted in one line.
    private static let shownFiles = 6

    var body: some View {
        if let files = state.files, !files.isEmpty {
            Button(action: open) {
                VStack(alignment: .leading, spacing: 0) {
                    HStack {
                        Text("Changes")
                            .type(.label)
                            .foregroundStyle(Palette.text(0.45))
                        Spacer()
                        Image(systemName: "chevron.right")
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(Palette.text(0.3))
                    }
                    .padding(.horizontal, 12)
                    .padding(.top, 12)
                    .padding(.bottom, 6)
                    ForEach(files.prefix(Self.shownFiles)) { file in
                        HStack(spacing: 8) {
                            Text(DisplayText.name(file.path))
                                .foregroundStyle(Palette.text(0.85))
                                .lineLimit(1)
                                .truncationMode(.head)
                            Spacer(minLength: 8)
                            HStack(spacing: 6) {
                                Text("+\(file.added)").foregroundStyle(Palette.green)
                                Text("−\(file.removed)").foregroundStyle(Palette.red)
                            }
                        }
                        .type(.mono)
                        .padding(.horizontal, 12)
                        .padding(.vertical, 10)
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel("\(DisplayText.name(file.path)), \(file.added) added, \(file.removed) removed")
                    }
                    if files.count > Self.shownFiles {
                        Text("and \(files.count - Self.shownFiles) more")
                            .type(.caption)
                            .foregroundStyle(Palette.text(0.45))
                            .padding(.horizontal, 12)
                            .padding(.vertical, 10)
                    }
                }
                .padding(6)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Palette.card, in: .rect(cornerRadius: 22, style: .continuous))
            }
            .buttonStyle(.press(0.97))
            .transition(.pop)
            .accessibilityHint("Shows the whole diff")
        } else {
            Color.clear
                .frame(height: 1)
                .onAppear { if state.files == nil { load() } }
                .accessibilityHidden(true)
        }
    }
}
