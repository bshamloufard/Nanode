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
                    CardHeader("Changes") {
                        Image(systemName: "chevron.right")
                            .icon(.micro)
                            .foregroundStyle(Palette.textFaint)
                    }
                    ForEach(files.prefix(Self.shownFiles)) { file in
                        HStack(spacing: Spacing.s) {
                            Text(DisplayText.name(file.path))
                                .foregroundStyle(Palette.textStrong)
                                .lineLimit(1)
                                .truncationMode(.head)
                            Spacer(minLength: Spacing.s)
                            HStack(spacing: Spacing.s) {
                                Text("+\(file.added)").foregroundStyle(Palette.green)
                                Text("−\(file.removed)").foregroundStyle(Palette.red)
                            }
                        }
                        .type(.mono)
                        .padding(.horizontal, Layout.rowPadding)
                        .padding(.vertical, Spacing.m)
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel("\(DisplayText.name(file.path)), \(file.added) added, \(file.removed) removed")
                    }
                    if files.count > Self.shownFiles {
                        Text("and \(files.count - Self.shownFiles) more")
                            .type(.caption)
                            .foregroundStyle(Palette.textTertiary)
                            .padding(.horizontal, Layout.rowPadding)
                            .padding(.vertical, Spacing.m)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .card(padding: CardHeader<EmptyView>.rowsInset)
            }
            .buttonStyle(.press(.row))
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
