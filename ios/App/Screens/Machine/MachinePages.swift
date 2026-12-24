import SwiftUI

// What is behind the machine's rows. Almost all of it is in the thread's
// log, so it is there at once, with the machine asleep or away.

/// One sentence, where a row has nothing behind it or could not read it.
struct Said: View {
    let text: String
    var isBusy = false
    var retry: (() -> Void)?

    init(_ text: String, isBusy: Bool = false, retry: (() -> Void)? = nil) {
        (self.text, self.isBusy, self.retry) = (text, isBusy, retry)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.m) {
            HStack(spacing: Spacing.s) {
                if isBusy { Spinner() }
                Text(text)
                    .type(.rowTitle, weight: .regular, leading: .prose)
                    .foregroundStyle(Palette.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if let retry { Button("Try again", action: retry).buttonStyle(.action(.secondary, size: .small)) }
        }
        .padding(.leading, CodeBehind.textX)
        .padding(.trailing, Layout.machineTrailing)
        .padding(.top, Spacing.m)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }
}

/// A page of rows behind a row. What the gap hides can be scrolled to.
private struct RowScroll<Content: View>: View {
    let row: MachineRow
    let motion: MachineMotion
    @ViewBuilder let content: Content

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) { content }
                .padding(.leading, CodeBehind.textX)
                .padding(.trailing, Layout.machineTrailing)
        }
        .scrollIndicators(.hidden)
        .contentMargins(.bottom, motion.rows.hidden(row) + Spacing.xl, for: .scrollContent)
    }
}

/// A name, and something of it at the other end.
private struct PlainRow: View {
    let name: String
    var value = ""
    var isQuiet = false

    private static let height: CGFloat = 42

    var body: some View {
        HStack(spacing: Spacing.m) {
            Text(name).foregroundStyle(isQuiet ? Palette.textTertiary : Palette.text).truncationMode(.middle)
            Spacer(minLength: 0)
            Text(value).foregroundStyle(Palette.textTertiary).monospacedDigit()
        }
        .type(.rowTitle, weight: .regular)
        .lineLimit(1)
        .frame(minHeight: Self.height)
        .contentShape(.rect)
    }
}

/// A document that is made off the main thread, and the last one until it is.
private struct Made<ID: Equatable>: ViewModifier {
    let id: ID
    @Binding var document: CodeDocument?
    let make: () async -> CodeDocument?

    func body(content: Content) -> some View {
        content.task(id: id) {
            let made = await make()
            guard !Task.isCancelled else { return }
            withAnimation(Motion.swapIn) { document = made }
        }
    }
}

// MARK: - Files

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
        if path.isEmpty, case .success(.directory(let entries, _)) = answer, entries.count == 1, entries[0].kind == .directory {
            root = entries[0].name
            return self.path = root
        }
        if case .success(.file(let path, _, let text?, _)) = answer {
            document = await .file(text, language: CodeLanguage.of(fileName: path))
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
                        Button { path = [path ?? "", entry.name].filter { !$0.isEmpty }.joined(separator: "/") } label: {
                            PlainRow(name: DisplayText.name(entry.name) + (entry.kind == .directory ? "/" : ""), value: entry.size ?? "")
                        }
                        .buttonStyle(.press(.row))
                    // A link is listed, not followed.
                    case .symlink, .other: PlainRow(name: DisplayText.name(entry.name), value: entry.kind == .symlink ? "link" : "other", isQuiet: true)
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
                    Button { stepID = step.id } label: { PlainRow(name: words.object, value: words.outcome ?? "") }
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
                Glyph("chevron.left", size: .small).frame(width: CodeBehind.textX - Layout.machineEdge, alignment: .leading)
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
                return await .commands([CodeRun(command: "", output: output ?? "")])
            }
            return await .file(text, language: CodeLanguage.of(fileName: path), firstLine: firstLine, under: path)
        }
    }
}

// MARK: - Changes

/// The run's edits, file under file. Made larger with the machine on, the
/// whole diff takes their place once it is read: that can take a minute.
struct ChangesPage: View {
    let thread: MachineThread
    let motion: MachineMotion
    let diff: (_ threadID: String) async -> Result<[RepoDiffState], WorkspaceProblem>

    @State private var document: CodeDocument?
    @State private var whole: [RepoDiffState]?
    @State private var problem: WorkspaceProblem?
    @State private var attempt = 0

    private struct Shown: Equatable {
        var edits: [StepState]
        var changes: ChangesState?
        var whole: [RepoDiffState]?
    }
    private struct Asked: Equatable {
        var isAsked: Bool
        var attempt: Int
    }

    /// What went wrong, over the changes that were read before.
    private static let problemRoom: CGFloat = 96

    /// The thread has the whole diff only once a turn has ended.
    private var asks: Bool {
        motion.open == .changes && motion.isWhole && thread.isOn && thread.work.changes == nil && whole == nil
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if asks, let problem {
                Said(problem.text) { attempt += 1 }.frame(maxHeight: Self.problemRoom)
            }
            if let document, !document.text.isEmpty {
                RowCode(document: document, row: .changes, motion: motion)
            } else if thread.work.hasChanges {
                Color.clear
            } else {
                Said("Nothing has been changed yet.")
            }
        }
        .task(id: Asked(isAsked: asks, attempt: attempt)) {
            guard asks else { return }
            problem = nil
            switch await diff(thread.id) {
            case .success(let repos) where !Task.isCancelled: whole = repos
            case .failure(let found) where !Task.isCancelled: problem = found
            default: break
            }
        }
        // What it read stands for the moment it was read at.
        .onChange(of: motion.isWhole) { _, on in if !on { whole = nil } }
        .modifier(Made(id: Shown(edits: thread.work.edits, changes: thread.work.changes, whole: whole), document: $document) {
            let work = thread.work, whole = whole
            return await Task.detached(priority: .userInitiated) {
                CodeDocument(whole.map { DiffState(files: $0.files) } ?? work.diff)
            }.value
        })
    }
}

// MARK: - Terminal

/// What the agent ran and what it printed. It is no shell; made larger with
/// the machine on, the terminal is.
struct TerminalPage: View {
    let thread: MachineThread
    let motion: MachineMotion
    let shell: TerminalAccess?
    @State private var document: CodeDocument?

    private var isLive: Bool { thread.work.commands.last?.status == .running }

    var body: some View {
        ZStack(alignment: .topLeading) {
            if let shell {
                TerminalScreen(terminal: shell)
                    .frame(height: max(0, motion.rows.tallRoom - motion.rows.lift.goal))
                    .transition(.words)
            } else if let document, !document.text.isEmpty {
                RowCode(document: document, row: .terminal, motion: motion, isLive: isLive, startsAtEnd: true)
                    .transition(.words)
            } else if thread.work.commands.isEmpty {
                Said("Nothing has run yet.")
            }
        }
        .animation(Motion.swapIn, value: shell == nil)
        .modifier(Made(id: thread.work.commands, document: $document) {
            await .commands(thread.work.commands.map { CodeRun(command: $0.command ?? "", output: $0.output ?? "") })
        })
    }
}

// MARK: - Tasks

/// The helpers and how each is doing, then the tasks that run on.
struct TasksPage: View {
    let thread: MachineThread
    let motion: MachineMotion
    let actions: TaskActions
    @Environment(\.openWork) private var openWork

    var body: some View {
        let tasks = thread.tasks, helpers = thread.work.helpers
        if tasks.isEmpty, helpers.isEmpty {
            Said("No tasks. A process the agent leaves running, like a dev server or a test run, shows here.")
        } else {
            RowScroll(row: .tasks, motion: motion) {
                ForEach(helpers) { helper in
                    Button { openWork.wrappedValue = .helper(helper.id) } label: {
                        PlainRow(name: helper.title, value: helper.standing)
                    }
                    .buttonStyle(.press(.row))
                    .accessibilityHint("Shows its steps")
                }
                if tasks.reach == .asleep, !tasks.running.isEmpty {
                    Text("The machine is paused. Its tasks are frozen with it and carry on when it wakes.")
                        .type(.subtitle)
                        .foregroundStyle(Tone.user.color)
                        .padding(.vertical, Spacing.s)
                }
                ForEach(tasks.running + tasks.ended) { task in
                    TaskRow(threadID: thread.id, task: task, reach: tasks.reach, actions: actions) { openWork.wrappedValue = .task(task.id) }
                }
            }
        }
    }
}

private extension AgentState {
    var standing: String {
        switch status {
        case .running: steps.last.map { StepWords($0.action).now } ?? "Working"
        case .ok: durationText ?? "Done"
        case .error: "Failed"
        case .interrupted: "Stopped"
        }
    }
}

/// What a tap at the machine opens over it: a helper's steps, a task's output.
enum MachineWorkRoute: Identifiable, Hashable {
    case helper(String)
    case task(String)
    var id: Self { self }
}

extension EnvironmentValues {
    @Entry var openWork: Binding<MachineWorkRoute?> = .constant(nil)
}

struct MachineSheets: ViewModifier {
    let thread: MachineThread
    let actions: MachineSideActions
    let openTerminal: (_ terminalID: String) -> Void
    @State private var route: MachineWorkRoute?

    func body(content: Content) -> some View {
        content
            .environment(\.openWork, $route)
            .glassSheet($route) { route in
                switch route {
                case .helper(let id):
                    if let helper = thread.work.helpers.first(where: { $0.id == id }) {
                        AgentSheet(
                            agent: helper,
                            openTerminal: { id in
                                self.route = nil
                                openTerminal(id)
                            },
                            openTask: { self.route = .task($0) })
                    }
                case .task(let id): TaskSheet(threadID: thread.id, taskID: id, tasks: thread.tasks, actions: actions.tasks)
                }
            }
    }
}

// MARK: - Power and cost

/// What it has cost, what its state means, and pausing it now.
struct PowerPage: View {
    let power: MachinePowerState
    let pause: () async -> Bool
    let stopTurn: () -> Void
    let motion: MachineMotion

    /// The pause request is in flight, or was taken and its state is on its way.
    @State private var pausing = false

    var body: some View {
        RowScroll(row: .power, motion: motion) {
            if let cost = power.cost {
                Text(cost).type(.sum).monospacedDigit().accessibilityLabel("Cost so far, \(cost)")
            }
            Text(power.explanation)
                .type(.rowTitle, weight: .regular, leading: .prose)
                .foregroundStyle(Palette.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.vertical, Spacing.s)
            if power.counts {
                TimelineView(.periodic(from: .now, by: 1)) { context in facts(now: context.date) }
            } else {
                facts(now: .now)
            }
            act
        }
        .onChange(of: power.phase) { _, _ in pausing = false }
    }

    private func facts(now: Date) -> some View {
        VStack(spacing: 0) {
            if let pauses = power.pausesValue(now: now) { PlainRow(name: "Pauses", value: pauses) }
            if let shutsDown = power.shutsDownValue(now: now) { PlainRow(name: "Shuts down", value: shutsDown) }
            if let repo = power.repo { PlainRow(name: "Repository", value: repo) }
        }
    }

    @ViewBuilder private var act: some View {
        if power.canPause {
            Button {
                pausing = true
                Task { if await !pause() { pausing = false } }
            } label: { BusyLabel("Pause now", busy: pausing).type(.button).frame(minHeight: Layout.tapTarget) }
                .buttonStyle(.press())
                .disabled(pausing)
                .accessibilityHint("Stops the machine and keeps its disk")
        } else if power.turnOpen {
            Button("Stop the turn", action: stopTurn)
                .type(.button)
                .frame(minHeight: Layout.tapTarget)
                .buttonStyle(.press())
        }
    }
}
