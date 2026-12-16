import SwiftUI

/// What the turn changed, as its work adds up: how many files and lines,
/// then each file. A tap opens the whole diff, at the file that was tapped.
struct ChangesCard: View {
    let state: ChangesState
    let open: (_ path: String?) -> Void

    /// More than this many files: the rest are counted in one line.
    private static let shownFiles = 5
    /// How far in a row's highlight is: its corners follow the card's.
    private static let inset = Radius.card - Radius.row

    var body: some View {
        let files = state.files
        VStack(spacing: 0) {
            line(opens: nil, padding: Layout.cardPadding - Self.inset) { heading }
                .accessibilityHint("Shows the whole diff")
            ForEach(files.prefix(Self.shownFiles)) { file in
                line(opens: file.path) { row(file) }
                    .accessibilityLabel("\(DisplayText.name(file.path)), \(file.added) added, \(file.removed) removed")
                    .accessibilityHint("Shows what changed in it")
            }
            if files.count > Self.shownFiles {
                line(opens: files[Self.shownFiles].path) {
                    Text("and \(files.count - Self.shownFiles) more")
                        .type(.subtitle)
                        .foregroundStyle(Palette.textTertiary)
                }
            }
        }
        .padding(.bottom, Spacing.xs)
        .card(padding: Self.inset)
    }

    private func line(
        opens path: String?, padding: CGFloat = Spacing.s - Spacing.xxs, @ViewBuilder label: () -> some View
    ) -> some View {
        Button { open(path) } label: {
            label()
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, Layout.cardPadding - Self.inset)
                .padding(.vertical, padding)
        }
        .buttonStyle(.row())
    }

    private var heading: some View {
        let files = state.files
        return HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
            Text(Formats.plural(Int64(files.count), "file") + " changed")
                .type(.rowTitle)
                .foregroundStyle(Palette.text)
            Spacer(minLength: Spacing.s)
            // With one file its own row says it.
            if files.count > 1 {
                LineCounts(added: files.added, removed: files.removed)
                    .type(.subtitle, weight: .medium)
            }
            Image(systemName: "chevron.right")
                .icon(.micro)
                .foregroundStyle(Palette.textFaint)
        }
    }

    /// The file's name first, since that is what is looked for; its folder
    /// after it, for two of the same name.
    private func row(_ file: FileChangeState) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
            Text(StepWords.name(file.path))
                .type(.callout, weight: .regular)
                .foregroundStyle(Palette.textStrong)
                .lineLimit(1)
                .truncationMode(.middle)
                .layoutPriority(1)
            Text(StepWords.folder(of: file.path))
                .type(.caption)
                .foregroundStyle(Palette.textFaint)
                .lineLimit(1)
                .truncationMode(.head)
            Spacer(minLength: Spacing.s)
            LineCounts(added: file.added, removed: file.removed)
                .type(.caption)
                .fixedSize()
                .layoutPriority(2)
        }
    }
}
