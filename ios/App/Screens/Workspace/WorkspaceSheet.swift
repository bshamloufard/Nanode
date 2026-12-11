import SwiftUI

/// What the workspace sheet shows.
enum WorkspaceMode: String, Identifiable {
    case files
    case changes
    var id: String { rawValue }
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
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button(role: .close, action: close)
                }
            }
            .task(id: attempt) { await load() }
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
    @State private var copies = 0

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
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                CodeOptions(wraps: $wraps) {
                    UIPasteboard.general.string = text
                    copies += 1
                }
            }
        }
        .sensoryFeedback(.success, trigger: copies)
        .task(id: text) { document = await CodeDocument.file(text, language: language) }
    }

    /// "Python · 124 lines · 5 KB"; a cut file says so.
    private var subtitle: String {
        var parts = [language?.name ?? "Text"]
        if let document { parts.append(document.lineCount == 1 ? "1 line" : "\(document.lineCount) lines") }
        parts.append(truncated ? "first 256 KB of \(size)" : size)
        return parts.joined(separator: " · ")
    }
}

// MARK: Changes

private struct ChangesView: View {
    let threadID: String
    let asleep: Bool
    let actions: WorkspaceActions
    @State private var phase: Phase = .loading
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
                .toolbar {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button(role: .close) { dismiss() }
                    }
                }
        }
        .task(id: attempt) { await load() }
    }

    private func load() async {
        if asleep {
            phase = .failed(.asleep)
            return
        }
        started = Date()
        phase = .loading
        switch await actions.diff(threadID) {
        case .success(let repos): phase = .loaded(repos)
        case .failure(let problem): phase = .failed(problem)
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
            } else if repos.allSatisfy({ $0.lines.isEmpty }) {
                EmptyState(mark: .symbol("checkmark"), title: "No changes",
                           detail: "Nothing differs from where the work branched off.")
            } else {
                DiffReader(repos: repos)
            }
        }
    }
}

/// The unified diffs, one section per repository: its name, where it
/// branched from and what changed, then its lines, added ones green and
/// removed ones red.
private struct DiffReader: View {
    let repos: [RepoDiffState]
    @AppStorage(CodeReader.wrapsKey) private var wraps = true
    @State private var document: CodeDocument?
    @State private var copies = 0

    var body: some View {
        Group {
            if let document {
                CodeReader(document: document, wraps: wraps)
                    .ignoresSafeArea(edges: .bottom)
            } else {
                EmptyState(mark: .progress, title: "")
            }
        }
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                CodeOptions(wraps: $wraps) {
                    UIPasteboard.general.string = repos.map { $0.lines.map(\.text).joined(separator: "\n") }
                        .joined(separator: "\n")
                    copies += 1
                }
            }
        }
        .sensoryFeedback(.success, trigger: copies)
        .task(id: repos) { document = await CodeDocument.lines(lines) }
    }

    private var lines: [(text: String, tone: CodeTone)] {
        var out: [(text: String, tone: CodeTone)] = []
        for repo in repos {
            if !out.isEmpty { out.append(("", .plain)) }
            out.append(("\(repo.path) · from \(repo.base) · \(summary(repo))", .header))
            if repo.truncated { out.append(("This diff was cut at 1 MB.", .hunk)) }
            for line in repo.lines {
                // A new file's diff stands apart from the last one's.
                if line.kind == .header, line.text.hasPrefix("diff --git") { out.append(("", .plain)) }
                out.append((line.text, CodeTone(line.kind)))
            }
        }
        return out
    }

    private func summary(_ repo: RepoDiffState) -> String {
        let added = repo.files.reduce(0) { $0 + $1.added }
        let removed = repo.files.reduce(0) { $0 + $1.removed }
        let files = repo.files.count
        return "\(files) \(files == 1 ? "file" : "files") +\(added) −\(removed)"
    }
}

private extension CodeTone {
    init(_ kind: DiffLineKind) {
        switch kind {
        case .added: self = .added
        case .removed: self = .removed
        case .hunk: self = .hunk
        case .header: self = .header
        case .context: self = .plain
        }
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
