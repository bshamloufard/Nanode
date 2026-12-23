import SwiftUI

/// What had changed as a turn ended, from the top or at one of the files:
/// its card's, so the machine is not asked again.
struct TurnChanges: Identifiable {
    let card: ChangesState
    let path: String?
    var id: String { card.id }
}

/// A turn's changes as a diff. Read-only.
struct ChangesSheet: View {
    let changes: TurnChanges
    @AppStorage(CodeReader.wrapsKey) private var wraps = true
    @State private var copies = 0
    @Environment(\.dismiss) private var dismiss

    private var repos: [RepoDiffState] { changes.card.repos }

    var body: some View {
        NavigationStack {
            DiffReader(repos: repos, path: changes.path)
                .background(Palette.background)
                .navigationTitle("Changes")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .topBarLeading) {
                        CodeOptions(wraps: $wraps) {
                            UIPasteboard.general.string = repos.map(\.text).joined(separator: "\n")
                            copies += 1
                        }
                    }
                    ToolbarItem(placement: .topBarTrailing) {
                        Button(role: .close) { dismiss() }
                    }
                }
                .sensoryFeedback(.success, trigger: copies)
        }
        .appSheet()
    }
}

/// What changed, file by file, added lines green and removed ones red.
private struct DiffReader: View {
    let repos: [RepoDiffState]
    let path: String?
    @AppStorage(CodeReader.wrapsKey) private var wraps = true
    @State private var document: CodeDocument?

    var body: some View {
        Group {
            if let document {
                CodeReader(document: document, wraps: wraps, path: path)
                    .ignoresSafeArea(edges: .bottom)
            } else {
                EmptyState(mark: .progress, title: "")
            }
        }
        .navigationSubtitle(subtitle)
        .task(id: repos) { document = await .diff(DiffState(files: repos.files)) }
    }

    /// "8 files · +10 −8 · since 8f3a2c1"; a cut diff says so.
    private var subtitle: String {
        let files = repos.files.map(\.change)
        var parts = [Formats.plural(Int64(files.count), "file")]
        if let lines = Formats.lines(added: files.added, removed: files.removed) { parts.append(lines) }
        if repos.contains(where: \.truncated) {
            parts.append("first 1 MB")
        } else if repos.count == 1 {
            parts.append("since \(repos[0].base)")
        }
        return parts.joined(separator: " · ")
    }
}
