import SwiftUI

/// The folder on the machine. With the machine off, the files the run read.
struct FilesPage: View {
    let thread: MachineThread
    let motion: MachineMotion
    let list: (_ threadID: String, _ path: String) async -> Result<WorkspaceListing, WorkspaceProblem>

    /// The folder or the file the user is in, once the row was opened.
    @State private var path: String?
    /// Where the files are: the one repository, or the folder over several.
    @State private var root = ""
    @State private var listing: Result<WorkspaceListing, WorkspaceProblem>?
    @State private var attempt = 0
    /// One of the run's own files, by its step.
    @State private var stepID: String?
    @State private var document: CodeDocument?

    private struct Asked: Equatable {
        var path: String?
        var attempt: Int
    }

    /// The step whose file is shown.
    private var step: StepState? { thread.isOn ? nil : thread.work.reads.first { $0.id == stepID } }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let place { up(place) }
            content.frame(maxHeight: .infinity)
        }
        .onChange(of: [motion.open == .files, thread.isOn], initial: true) { _, _ in
            guard motion.open == .files else { return }
            path = thread.isOn ? root : nil
            stepID = nil
            attempt += 1
        }
        .task(id: Asked(path: path, attempt: attempt)) { await read() }
        .modifier(Made(id: step, document: $document) { await step?.document })
    }

    @ViewBuilder private var content: some View {
        if thread.isOn {
            folder
        } else if step == nil {
            runs
        } else if let document, let step {
            RowCode(document: document, row: .files, motion: motion).id(step.id).transition(.words)
        }
    }

    // MARK: The machine's

    private func read() async {
        guard let path else { return }
        listing = nil
        let answer = await list(thread.id, path)
        guard !Task.isCancelled else { return }
        // It is gone: back to the folder it was in.
        if case .failure(.notFound) = answer, !path.isEmpty { return self.path = Self.parent(of: path) }
        if path.isEmpty, case .success(.directory(let entries, _)) = answer, entries.count == 1,
            entries[0].kind == .directory
        {
            root = entries[0].name
            return self.path = root
        }
        if case .success(.file(let path, _, let text?, _)) = answer {
            document = await .made { CodeDocument(file: text, language: .of(fileName: path)) }
        }
        withAnimation(Motion.swapIn) { listing = answer }
    }

    @ViewBuilder private var folder: some View {
        switch listing {
        case nil: Said("Reading", isBusy: true)
        case .failure(let problem): Said(problem.text) { attempt += 1 }
        case .success(.file(_, let size, nil, _)): Said("\(size). Only text files can be shown; there is no download.")
        case .success(.file(_, let size, _, let truncated)):
            VStack(alignment: .leading, spacing: 0) {
                if truncated { note("The first 256 KB of \(size).") }
                if let document { RowCode(document: document, row: .files, motion: motion) }
            }
        case .success(.directory(let entries, let truncated)):
            RowScroll(row: .files, motion: motion) {
                if entries.isEmpty { PlainRow(name: "Empty", isQuiet: true) }
                ForEach(entries) { entry in
                    switch entry.kind {
                    case .directory, .file:
                        Button {
                            path = [path ?? "", entry.name].filter { !$0.isEmpty }.joined(separator: "/")
                        } label: {
                            PlainRow(
                                name: DisplayText.name(entry.name) + (entry.kind == .directory ? "/" : ""),
                                value: entry.size ?? "")
                        }
                        .buttonStyle(.press(.row))
                    // A link is listed, not followed.
                    case .symlink, .other:
                        PlainRow(
                            name: DisplayText.name(entry.name), value: entry.kind == .symlink ? "link" : "other",
                            isQuiet: true)
                    }
                }
                if truncated { PlainRow(name: "There is more than is shown here.", isQuiet: true) }
            }
        }
    }

    private func note(_ text: String) -> some View {
        Text(text).type(.caption).foregroundStyle(Palette.textTertiary).padding(.leading, CodeBehind.textX)
    }

    // MARK: The run's

    @ViewBuilder private var runs: some View {
        if thread.work.reads.isEmpty {
            Said("The machine isn't running. Send a message to wake it.")
        } else {
            RowScroll(row: .files, motion: motion) {
                ForEach(thread.work.reads.reversed()) { step in
                    let words = StepWords(step)
                    Button {
                        stepID = step.id
                    } label: {
                        PlainRow(name: words.object, value: words.outcome ?? "")
                    }
                    .buttonStyle(.press(.row))
                }
            }
        }
    }

    // MARK: The way up

    /// Where the user is, while that is not the first page.
    private var place: String? {
        if let path, path != root { return path }
        return stepID == nil ? nil : step.map { StepWords($0).object }
    }

    private func up(_ place: String) -> some View {
        Button {
            if let path { self.path = Self.parent(of: path) } else { stepID = nil }
        } label: {
            HStack(spacing: 0) {
                Glyph("chevron.left", size: .small)
                    .frame(width: CodeBehind.textX - Layout.machineEdge, alignment: .leading)
                Text(DisplayText.name(place)).type(.rowTitle, weight: .regular).lineLimit(1).truncationMode(.head)
                Spacer(minLength: Layout.machineTrailing)
            }
            .padding(.leading, Layout.machineEdge)
            .frame(height: Layout.tapTarget)
            .contentShape(.rect)
        }
        .buttonStyle(.press(.row))
        .accessibilityLabel("Back from \(DisplayText.name(place))")
    }

    private static func parent(of path: String) -> String {
        path.split(separator: "/").dropLast().joined(separator: "/")
    }
}

private extension StepState {
    /// What it read, or what it answered.
    var document: CodeDocument {
        get async {
            guard case .file(let path, let text, let firstLine)? = StepEvidence.all(of: [.step(self)]).first else {
                return await .made { CodeDocument([CodeRun(command: "", output: output ?? "")]) }
            }
            return await .made {
                CodeDocument(file: text, language: .of(fileName: path), firstLine: firstLine, under: path)
            }
        }
    }
}
