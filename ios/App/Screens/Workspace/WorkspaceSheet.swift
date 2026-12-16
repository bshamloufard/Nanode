import SwiftUI

/// What the workspace sheet shows.
enum WorkspaceMode: Identifiable {
    case files
    /// What has changed by now.
    case changes
    /// What had changed as a turn ended, from the top or at one of the
    /// files: its card's, so the machine is not asked again.
    case turnChanges(ChangesState, at: String?)

    var id: String {
        switch self {
        case .files: "files"
        case .changes: "changes"
        case .turnChanges(let card, _): "changes:\(card.id)"
        }
    }
}

/// A thread's workspace, read from its running machine: the files as a
/// browser, or the changes as a diff. Read-only, nothing kept on disk.
struct WorkspaceSheet: View {
    let threadID: String
    let mode: WorkspaceMode
    /// The thread is asleep: say so without asking the machine.
    let asleep: Bool
    let actions: WorkspaceActions

    var body: some View {
        Group {
            switch mode {
            case .files: FilesBrowser(threadID: threadID, asleep: asleep, actions: actions)
            case .changes: ChangesView(threadID: threadID, asleep: asleep, actions: actions)
            case .turnChanges(let card, let path):
                ChangesView(threadID: threadID, read: card.repos, path: path, asleep: asleep, actions: actions)
            }
        }
        .appSheet()
    }
}

// MARK: Files

private enum FileRoute: Hashable {
    case directory(String)
    case file(String)

    var path: String {
        switch self {
        case .directory(let p), .file(let p): p
        }
    }
}

private struct FilesBrowser: View {
    let threadID: String
    let asleep: Bool
    let actions: WorkspaceActions
    @State private var path: [FileRoute] = []
    @State private var notice: String?
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack(path: $path) {
            page(.directory(""))
                .navigationDestination(for: FileRoute.self) { route in page(route) }
        }
    }

    private func page(_ route: FileRoute) -> some View {
        WorkspacePage(
            threadID: threadID, route: route, asleep: asleep, actions: actions, notice: route == path.last || (path.isEmpty && route.path.isEmpty) ? notice : nil,
            open: { child in
                notice = nil
                path.append(child)
            },
            goUp: {
                // 404 `path_not_found`: back to the directory above.
                notice = "That is no longer there."
                if !path.isEmpty { path.removeLast() }
            },
            close: { dismiss() })
    }
}

private struct WorkspacePage: View {
    let threadID: String
    let route: FileRoute
    let asleep: Bool
    let actions: WorkspaceActions
    let notice: String?
    let open: (FileRoute) -> Void
    let goUp: () -> Void
    let close: () -> Void

    @State private var phase: Phase = .loading
    @State private var attempt = 0

    private enum Phase: Equatable {
        case loading
        case loaded(WorkspaceListing)
        case failed(WorkspaceProblem)
    }

    private var title: String {
        let p = route.path
        if p.isEmpty { return "Workspace" }
        return DisplayText.name(p.split(separator: "/").last.map(String.init) ?? p)
    }

    var body: some View {
        content
            .background(Palette.background)
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .modifier(PageButtons(text: text, goesBack: true, close: close))
            .task(id: attempt) { await load() }
    }

    /// The file's, once it is read.
    private var text: String? {
        if case .loaded(.file(_, _, let text, _)) = phase { text } else { nil }
    }

    @ViewBuilder
    private var content: some View {
        switch phase {
        case .loading:
            EmptyState(mark: .progress, title: "")
        case .failed(let problem):
            WorkspaceProblemView(problem: problem, retry: problem == .unavailable || problem == .offline ? { attempt += 1 } : nil)
        case .loaded(.directory(let entries, let truncated)):
            directory(entries, truncated: truncated)
        case .loaded(.file(let path, let size, let text?, let truncated)):
            FileReader(path: path, size: size, text: text, truncated: truncated)
        case .loaded(.file(_, let size, nil, _)):
            EmptyState(mark: .symbol("doc"), title: "Not a text file",
                       detail: "\(size). Only text files can be shown; there is no download.")
        }
    }

    private func load() async {
        if asleep {
            phase = .failed(.asleep)
            return
        }
        phase = .loading
        switch await actions.list(threadID, route.path) {
        case .success(let listing): phase = .loaded(listing)
        case .failure(.notFound) where !route.path.isEmpty: goUp()
        case .failure(let problem): phase = .failed(problem)
        }
    }

    private func directory(_ entries: [WorkspaceEntry], truncated: Bool) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Spacing.s) {
                if let notice {
                    Text(notice).cardCaption(flag: .user)
                }
                // Lazy: a directory lists up to 2,000 entries.
                LazyVStack(spacing: 0) {
                    if entries.isEmpty {
                        Text("Empty")
                            .type(.subtitle)
                            .foregroundStyle(Palette.textTertiary)
                            .listRow(alignment: .leading)
                    }
                    ForEach(Array(entries.enumerated()), id: \.element.id) { index, entry in
                        if index > 0 { RowDivider() }
                        entryRow(entry)
                    }
                }
                .card()
                if truncated {
                    Text("This directory has more entries than are shown (at most 2,000).").cardCaption()
                }
            }
            .pageContent()
        }
        .refreshable { attempt += 1 }
    }

    @ViewBuilder
    private func entryRow(_ entry: WorkspaceEntry) -> some View {
        let child = route.path.isEmpty ? entry.name : "\(route.path)/\(entry.name)"
        let label = HStack(spacing: Spacing.m) {
            // A directory opens, so its glyph is at full strength; no hue.
            Glyph(symbol(entry.kind), color: entry.kind == .directory ? Palette.text : Palette.textSecondary)
                .frame(width: 22)
            Text(DisplayText.name(entry.name))
                .type(.mono)
                .foregroundStyle(entry.kind == .other ? Palette.textTertiary : Palette.text)
                .lineLimit(1)
                .truncationMode(.middle)
            Spacer(minLength: Spacing.s)
            Text(entry.kind == .symlink ? "link" : entry.kind == .other ? "other" : entry.size ?? "")
                .type(.monoTiny)
                .foregroundStyle(Palette.textTertiary)
        }
        .listRow()
        switch entry.kind {
        case .directory:
            Button { open(.directory(child)) } label: { label }
                .buttonStyle(.press(.row))
                .accessibilityHint("Opens the folder")
        case .file:
            Button { open(.file(child)) } label: { label }
                .buttonStyle(.press(.row))
                .accessibilityHint("Shows the file")
        case .symlink, .other:
            // A link is listed, not followed.
            label
        }
    }

    private func symbol(_ kind: WorkspaceEntryKind) -> String {
        switch kind {
        case .directory: "folder.fill"
        case .file: "doc.text"
        case .symlink: "arrow.turn.up.right"
        case .other: "questionmark.square.dashed"
        }
    }
}

/// A text file, full page: coloured as its language reads, its lines
/// numbered, wrapped or scrolled sideways as the user last chose.
private struct FileReader: View {
    let path: String
    let size: String
    let text: String
    let truncated: Bool
    @AppStorage(CodeReader.wrapsKey) private var wraps = true
    @State private var document: CodeDocument?

    private var language: CodeLanguage? { CodeLanguage.of(fileName: path) }

    var body: some View {
        Group {
            if let document {
                CodeReader(document: document, wraps: wraps)
                    .ignoresSafeArea(edges: .bottom)
            } else {
                EmptyState(mark: .progress, title: "")
            }
        }
        .navigationSubtitle(subtitle)
        .task(id: text) { document = await CodeDocument.file(text, language: language) }
    }

    /// "Python · 124 lines · 5 KB"; a cut file says so.
    private var subtitle: String {
        var parts = [language?.name ?? "Text"]
        if let document, !text.isEmpty {
            parts.append(document.lineCount == 1 ? "1 line" : "\(document.lineCount) lines")
        }
        parts.append(truncated ? "first 256 KB of \(size)" : size)
        return parts.joined(separator: " · ")
    }
}

// MARK: Changes

private struct ChangesView: View {
    let threadID: String
    /// What was read already; nil asks the machine.
    var read: [RepoDiffState]?
    /// The file to start at; nil: the top.
    var path: String?
    let asleep: Bool
    let actions: WorkspaceActions
    @State private var asked: Phase = .loading
    @State private var attempt = 0
    @State private var started = Date()
    @Environment(\.dismiss) private var dismiss

    private enum Phase: Equatable {
        case loading
        case loaded([RepoDiffState])
        case failed(WorkspaceProblem)
    }

    var body: some View {
        NavigationStack {
            content
                .background(Palette.background)
                .navigationTitle("Changes")
                .navigationBarTitleDisplayMode(.inline)
                .modifier(PageButtons(text: text, close: { dismiss() }))
        }
        .task(id: attempt) { if read == nil { await load() } }
    }

    private var phase: Phase { read.map(Phase.loaded) ?? asked }

    private var text: String? {
        guard case .loaded(let repos) = phase, !repos.files.isEmpty else { return nil }
        return repos.map(\.text).joined(separator: "\n")
    }

    private func load() async {
        if asleep {
            asked = .failed(.asleep)
            return
        }
        started = Date()
        asked = .loading
        switch await actions.diff(threadID) {
        case .success(let repos): asked = .loaded(repos)
        case .failure(let problem): asked = .failed(problem)
        }
    }

    @ViewBuilder
    private var content: some View {
        switch phase {
        case .loading:
            EmptyState(mark: .progress, title: "Reading the changes") {
                TimelineView(.periodic(from: started, by: 1)) { context in
                    let seconds = Int(context.date.timeIntervalSince(started))
                    Text(seconds < 5 ? " " : "\(seconds)s · a large workspace can take a minute or more")
                        .type(.caption)
                        .foregroundStyle(Palette.textTertiary)
                        .monospacedDigit()
                }
            }
        case .failed(let problem):
            WorkspaceProblemView(problem: problem, retry: problem == .unavailable || problem == .offline ? { attempt += 1 } : nil)
        case .loaded(let repos):
            if repos.isEmpty {
                EmptyState(mark: .symbol("square.stack.3d.up.slash"), title: "No repository",
                           detail: "The workspace holds no git repository.")
            } else if repos.files.isEmpty {
                EmptyState(mark: .symbol("checkmark"), title: "No changes",
                           detail: "Nothing differs from where the work branched off.")
            } else {
                DiffReader(repos: repos, path: path)
            }
        }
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

// MARK: Around the content

/// The way out at the right edge, where it is on every page, and what can be
/// done with the page's text: at the left one, unless the way back is there.
private struct PageButtons: ViewModifier {
    let text: String?
    var goesBack = false
    let close: () -> Void
    @AppStorage(CodeReader.wrapsKey) private var wraps = true
    @State private var copies = 0

    func body(content: Content) -> some View {
        content
            .toolbar {
                if let text, !text.isEmpty {
                    ToolbarItem(placement: goesBack ? .topBarTrailing : .topBarLeading) {
                        CodeOptions(wraps: $wraps) {
                            UIPasteboard.general.string = text
                            copies += 1
                        }
                    }
                    if goesBack { ToolbarSpacer(.fixed, placement: .topBarTrailing) }
                }
                ToolbarItem(placement: .topBarTrailing) {
                    Button(role: .close, action: close)
                }
            }
            .sensoryFeedback(.success, trigger: copies)
    }
}

// MARK: Messages

private struct WorkspaceProblemView: View {
    let problem: WorkspaceProblem
    let retry: (() -> Void)?

    var body: some View {
        EmptyState(
            mark: .symbol(problem == .asleep ? "moon.zzz" : "exclamationmark.triangle"),
            title: problem == .asleep ? "Not running" : "Not read",
            detail: problem.text
        ) {
            if let retry {
                Button("Try again", action: retry)
                    .buttonStyle(.action(.secondary))
            }
        }
    }
}
