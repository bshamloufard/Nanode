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
        .presentationDetents([.large])
        .presentationDragIndicator(.visible)
        .presentationBackground(Palette.background)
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
            ProgressView().tint(Palette.text(0.5)).frame(maxWidth: .infinity, maxHeight: .infinity)
        case .failed(let problem):
            WorkspaceProblemView(problem: problem, retry: problem == .unavailable || problem == .offline ? { attempt += 1 } : nil)
        case .loaded(.directory(let entries, let truncated)):
            directory(entries, truncated: truncated)
        case .loaded(.file(_, let size, let text, let truncated)):
            file(size: size, text: text, truncated: truncated)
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
        List {
            if let notice {
                Text(notice)
                    .type(.caption)
                    .foregroundStyle(Palette.amber)
                    .listRowBackground(Color.clear)
            }
            if entries.isEmpty {
                Text("Empty")
                    .type(.subtitle)
                    .foregroundStyle(Palette.text(0.45))
                    .listRowBackground(Palette.card)
            }
            ForEach(entries) { entry in
                entryRow(entry)
                    .listRowBackground(Palette.card)
            }
            if truncated {
                Text("This directory has more entries than are shown (at most 2,000).")
                    .type(.caption)
                    .foregroundStyle(Palette.text(0.45))
                    .listRowBackground(Color.clear)
            }
        }
        .listStyle(.insetGrouped)
        .scrollContentBackground(.hidden)
        .refreshable { attempt += 1 }
    }

    @ViewBuilder
    private func entryRow(_ entry: WorkspaceEntry) -> some View {
        let child = route.path.isEmpty ? entry.name : "\(route.path)/\(entry.name)"
        let label = HStack(spacing: 12) {
            Image(systemName: symbol(entry.kind))
                .font(.system(size: 15))
                .foregroundStyle(entry.kind == .directory ? Palette.blue : Palette.text(0.5))
                .frame(width: 22)
                .accessibilityHidden(true)
            Text(DisplayText.name(entry.name))
                .type(.mono)
                .foregroundStyle(Palette.text(entry.kind == .other ? 0.5 : 1))
                .lineLimit(1)
                .truncationMode(.middle)
            Spacer(minLength: 8)
            Text(entry.kind == .symlink ? "link" : entry.kind == .other ? "other" : entry.size ?? "")
                .type(.monoTiny)
                .foregroundStyle(Palette.text(0.4))
        }
        .frame(minHeight: 36)
        switch entry.kind {
        case .directory:
            Button { open(.directory(child)) } label: { label.contentShape(.rect) }
                .accessibilityHint("Opens the folder")
        case .file:
            Button { open(.file(child)) } label: { label.contentShape(.rect) }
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

    @ViewBuilder
    private func file(size: String, text: String?, truncated: Bool) -> some View {
        if let text {
            // A final newline ends the last line; it does not start another.
            let body = text.hasSuffix("\n") ? String(text.dropLast()) : text
            let lines = body.split(separator: "\n", omittingEmptySubsequences: false)
            ScrollView([.vertical, .horizontal]) {
                LazyVStack(alignment: .leading, spacing: 0) {
                    HStack(spacing: 6) {
                        Text(size)
                        if truncated { Text("· Showing the first 256 KB") }
                    }
                    .type(.caption)
                    .foregroundStyle(truncated ? Palette.amber : Palette.text(0.45))
                    .padding(.bottom, 10)
                    ForEach(Array(lines.enumerated()), id: \.offset) { index, line in
                        HStack(alignment: .firstTextBaseline, spacing: 12) {
                            Text("\(index + 1)")
                                .foregroundStyle(Palette.text(0.25))
                                .frame(minWidth: 28, alignment: .trailing)
                            // Escaped invisibles; a very long line is cut (D7).
                            Text(DisplayText.line(line))
                                .foregroundStyle(Palette.text(0.88))
                                .fixedSize()
                        }
                        .type(.monoSmall)
                        .frame(minHeight: 17)
                    }
                }
                .padding(16)
                .textSelection(.enabled)
            }
            .defaultScrollAnchor(.topLeading)
        } else {
            WorkspaceMessage(symbol: "doc", title: "Not a text file", detail: "\(size). Only text files can be shown; there is no download.")
        }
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
            VStack(spacing: 14) {
                ProgressView().tint(Palette.text(0.6))
                Text("Reading the changes")
                    .type(.callout)
                    .foregroundStyle(Palette.text(0.8))
                TimelineView(.periodic(from: started, by: 1)) { context in
                    let seconds = Int(context.date.timeIntervalSince(started))
                    Text(seconds < 5 ? " " : "\(seconds)s · a large workspace can take a minute or more")
                        .type(.caption)
                        .foregroundStyle(Palette.text(0.45))
                        .monospacedDigit()
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        case .failed(let problem):
            WorkspaceProblemView(problem: problem, retry: problem == .unavailable || problem == .offline ? { attempt += 1 } : nil)
        case .loaded(let repos):
            if repos.isEmpty {
                WorkspaceMessage(symbol: "square.stack.3d.up.slash", title: "No repository", detail: "The workspace holds no git repository.")
            } else if repos.allSatisfy({ $0.lines.isEmpty }) {
                WorkspaceMessage(symbol: "checkmark", title: "No changes", detail: "Nothing differs from where the work branched off.")
            } else {
                DiffList(repos: repos)
                    .refreshable { attempt += 1 }
            }
        }
    }
}

/// The unified diffs, one section per repository, monospaced, added lines
/// green and removed lines red.
private struct DiffList: View {
    let repos: [RepoDiffState]
    @State private var width: CGFloat = 0

    var body: some View {
        ScrollView([.vertical, .horizontal]) {
            LazyVStack(alignment: .leading, spacing: 0, pinnedViews: []) {
                ForEach(repos) { repo in
                    VStack(alignment: .leading, spacing: 4) {
                        HStack(spacing: 8) {
                            Text(DisplayText.name(repo.path))
                                .type(.mono, weight: .semibold)
                                .foregroundStyle(Palette.text)
                            Text("from \(repo.base)")
                                .type(.monoTiny)
                                .foregroundStyle(Palette.text(0.45))
                        }
                        Text(summary(repo))
                            .type(.caption)
                            .foregroundStyle(Palette.text(0.5))
                        if repo.truncated {
                            Text("This diff was cut at 1 MB.")
                                .type(.caption)
                                .foregroundStyle(Palette.amber)
                        }
                    }
                    .padding(.horizontal, 16)
                    .padding(.top, 18)
                    .padding(.bottom, 10)
                    ForEach(repo.lines) { line in
                        DiffLineRow(line: line, minWidth: width)
                    }
                }
            }
            .padding(.bottom, 30)
            .textSelection(.enabled)
        }
        .defaultScrollAnchor(.topLeading)
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
    }

    private func summary(_ repo: RepoDiffState) -> String {
        let added = repo.files.reduce(0) { $0 + $1.added }
        let removed = repo.files.reduce(0) { $0 + $1.removed }
        let files = repo.files.count
        return "\(files) \(files == 1 ? "file" : "files") · +\(added) −\(removed)"
    }
}

private struct DiffLineRow: View, Equatable {
    let line: DiffLine
    let minWidth: CGFloat

    var body: some View {
        // Escaped invisibles; a very long line is cut (D7).
        Text(line.text.isEmpty ? " " : DisplayText.line(line.text))
            .type(.monoSmall, weight: line.kind == .header ? .semibold : .regular)
            .foregroundStyle(foreground)
            .fixedSize()
            .padding(.horizontal, 16)
            .frame(minWidth: minWidth, minHeight: 17, alignment: .leading)
            .background(background)
            .padding(.top, line.kind == .header && line.text.hasPrefix("diff --git") ? 10 : 0)
    }

    private var foreground: Color {
        switch line.kind {
        case .added: Palette.green
        case .removed: Palette.red
        case .hunk: Palette.blue.opacity(0.85)
        case .header: Palette.text(0.75)
        case .context: Palette.text(0.7)
        }
    }

    private var background: Color {
        switch line.kind {
        case .added: Palette.green.opacity(0.10)
        case .removed: Palette.red.opacity(0.10)
        case .hunk: Palette.blue.opacity(0.06)
        default: .clear
        }
    }
}

// MARK: Messages

private struct WorkspaceProblemView: View {
    let problem: WorkspaceProblem
    let retry: (() -> Void)?

    var body: some View {
        VStack(spacing: 16) {
            WorkspaceMessage(
                symbol: problem == .asleep ? "moon.zzz" : "exclamationmark.triangle",
                title: problem == .asleep ? "Asleep" : "Not read",
                detail: problem.text)
                .frame(maxHeight: 260)
            if let retry {
                Button("Try again", action: retry)
                    .buttonStyle(SecondaryButtonStyle(height: 44))
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

private struct WorkspaceMessage: View {
    let symbol: String
    let title: String
    let detail: String

    var body: some View {
        VStack(spacing: 10) {
            Image(systemName: symbol)
                .font(.system(size: 28, weight: .light))
                .foregroundStyle(Palette.text(0.4))
                .accessibilityHidden(true)
            Text(title)
                .type(.headline, weight: .semibold)
                .foregroundStyle(Palette.text)
            Text(detail)
                .type(.subtitle)
                .foregroundStyle(Palette.text(0.55))
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.horizontal, 40)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}
