import SwiftUI

/// One task's output: its command, its log, and at the bottom a pill like
/// the thread's own, with the task's state and the one action that fits.
///
/// The log is read from the machine while the page is open and kept
/// nowhere else. It opens at the end and follows it; scrolling up stops
/// following, so reading is never pulled away, and "Latest" returns.
struct TaskOutputView: View {
    let threadID: String
    let taskID: String
    /// The task as the thread knows it now; nil once it is no longer listed.
    let task: TaskRowState?
    let reach: TaskReach
    let actions: TaskActions

    @State private var log = TaskLog()
    @State private var phase: Phase = .loading
    /// The log's size and the task's state, as the last read said.
    @State private var totalBytes: Int64 = 0
    @State private var readStatus: TaskStatus?
    /// A read failed after some output was shown: said above the pill.
    @State private var stale: TaskProblem?
    @State private var loadingEarlier = false
    @State private var attempt = 0
    @State private var commandOpen = false

    @State private var stopping = false
    @State private var stopProblem: TaskProblem?
    @State private var stops = 0

    @State private var position = ScrollPosition(idType: Int.self)
    @State private var following = true
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private enum Phase: Equatable {
        case loading
        case loaded
        case failed(TaskProblem)
    }

    /// One read. Small enough to arrive quickly on a phone's connection.
    private static let page = 64 * 1024
    private static let interval: Duration = .milliseconds(1500)
    private static let retryInterval: Duration = .seconds(4)

    /// The thread's word on the task wins: it hears the end as it happens.
    private var status: TaskStatus { task?.status ?? readStatus ?? .running }

    var body: some View {
        VStack(spacing: 0) {
            command
            content
        }
        .safeAreaBar(edge: .bottom, spacing: 0) { bottomBar }
        .navigationTitle(task?.title ?? "Task")
        .navigationBarTitleDisplayMode(.inline)
        .task(id: ReadKey(attempt: attempt, reach: reach)) { await read() }
        .sensoryFeedback(trigger: status) { old, new in
            guard old == .running else { return nil }
            switch new {
            case .finished: return .success
            case .failed, .timedOut: return .error
            case .running, .stopped, .lost: return nil
            }
        }
        .sensoryFeedback(.impact(weight: .light), trigger: stops)
        .onChange(of: status) { _, _ in
            stopping = false
            stopProblem = nil
        }
    }

    private struct ReadKey: Equatable {
        var attempt: Int
        var reach: TaskReach
    }

    // MARK: The command

    @ViewBuilder
    private var command: some View {
        if let task {
            Button {
                withAnimation(Motion.disclose) { commandOpen.toggle() }
            } label: {
                Text(DisplayText.visible(task.command))
                    .type(.monoSmall)
                    .foregroundStyle(Palette.textStrong)
                    .lineLimit(commandOpen ? nil : 2)
                    .multilineTextAlignment(.leading)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, Spacing.m)
                    .padding(.vertical, Spacing.s + Spacing.xxs)
                    .background(Palette.card, in: .rounded(Radius.inset))
            }
            .buttonStyle(.press(.row))
            .padding(.horizontal, Layout.pageMargin)
            .padding(.top, Spacing.s)
            .padding(.bottom, Spacing.s)
            .accessibilityLabel("Command: \(task.command)")
            .accessibilityHint(commandOpen ? "Shows less of the command" : "Shows the whole command")
        }
    }

    // MARK: The log

    @ViewBuilder
    private var content: some View {
        switch phase {
        case .loading:
            EmptyState(mark: .progress, title: "")
        case .failed(let problem):
            problemView(problem)
        case .loaded:
            if log.isEmpty {
                if status.isRunning {
                    EmptyState(mark: .symbol("text.alignleft"), title: "No output yet",
                               detail: "What it prints shows here as it runs.")
                } else {
                    EmptyState(mark: .symbol("text.alignleft"), title: "It printed nothing",
                               detail: task?.statusText)
                }
            } else {
                lines
            }
        }
    }

    private var lines: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                ForEach(log.lines) { line in
                    // A line keeps its margin inside, so holding the
                    // page's place on a line never shifts it sideways.
                    LogLineView(line: line).equatable()
                        .padding(.horizontal, Layout.pageMargin)
                }
                ScrollEnd(height: Spacing.l)
            }
            .scrollTargetLayout()
            .padding(.top, Spacing.s)
            .textSelection(.enabled)
        }
        .followsEnd(position: $position, following: $following, shown: log.endOffset)
        .overlay(alignment: .topLeading) {
            // Reading back a log held only in part: how much is above, and
            // a way to it. It floats, so a long tail need not be scrolled
            // to its top to find it.
            if !following, log.startOffset > 0 {
                floatingChip("\(ThreadMapper.size(log.startOffset)) earlier", systemImage: "arrow.up", busy: loadingEarlier,
                             hint: "Loads the output before what is shown") {
                    Task { await loadEarlier() }
                }
                .disabled(loadingEarlier || reach != .live)
                .padding(.leading, Layout.pageMargin)
                .padding(.top, Spacing.xs)
                .transition(.opacity.combined(with: .offset(y: -Spacing.s)))
            }
        }
        .overlay(alignment: .bottomTrailing) {
            if !following {
                floatingChip("Latest", systemImage: "arrow.down", hint: "Goes to the end of the output and follows it") {
                    following = true
                }
                .padding(.trailing, Layout.pageMargin)
                .padding(.bottom, Spacing.xs)
                .transition(.opacity.combined(with: .offset(y: Spacing.s)))
            }
        }
        .animation(Motion.pop(reduced: reduceMotion), value: following)
    }

    /// A control that floats over the log while reading back.
    private func floatingChip(
        _ text: String, systemImage: String, busy: Bool = false, hint: String, action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(spacing: Spacing.xs) {
                if busy {
                    ProgressView().controlSize(.mini)
                }
                ChipLabel(text: text, systemImage: busy ? nil : systemImage).chipContent()
            }
            .foregroundStyle(Palette.text)
            .padding(.horizontal, Spacing.m)
            .frame(height: 36)
            .navGlass(in: .capsule, interactive: true)
            .frame(minHeight: Layout.tapTarget)
        }
        .buttonStyle(.press())
        .accessibilityHint(hint)
    }

    @ViewBuilder
    private func problemView(_ problem: TaskProblem) -> some View {
        switch problem {
        case .asleep:
            EmptyState(mark: .symbol("moon.zzz"), title: "Paused", detail: problem.text)
        case .gone where status == .lost:
            EmptyState(mark: .symbol("questionmark.folder"), title: "Output lost",
                       detail: "The machine was replaced and this task's output went with it.")
        case .gone:
            EmptyState(mark: .symbol("questionmark.folder"), title: "No output", detail: problem.text)
        case .unavailable, .offline, .other:
            EmptyState(mark: .symbol("exclamationmark.triangle"), title: "Not read", detail: problem.text) {
                Button("Try again") { attempt += 1 }
                    .buttonStyle(.action(.secondary))
            }
        }
    }

    // MARK: The pill

    private var bottomBar: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            if let said = stopProblem ?? (phase == .loaded ? stale : nil) {
                Text(said.text)
                    .flagged(.user)
                    .type(.caption)
                    .foregroundStyle(Palette.textSecondary)
                    .padding(.horizontal, Spacing.l)
                    .padding(.vertical, Spacing.s)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .navGlass(in: .rounded(Radius.row))
                    .transition(.opacity)
            }
            if let task {
                HStack(spacing: Spacing.m) {
                    TaskMark(status: task.status, activity: task.activity, frozen: reach == .asleep)
                    TaskStatusText(task: task, frozen: reach == .asleep)
                        .type(.callout)
                        .foregroundStyle(Palette.text)
                        .lineLimit(1)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    if task.status.isRunning && reach == .live {
                        Button { stop() } label: { BusyLabel(stopping ? "Stopping" : "Stop task", busy: stopping) }
                            .buttonStyle(.action(.secondary, size: .small))
                            .disabled(stopping)
                            .accessibilityHint("Stops this task. The agent's turn carries on.")
                    }
                }
                .padding(.leading, Spacing.xl)
                .padding(.trailing, task.status.isRunning && reach == .live ? Spacing.s : Spacing.xl)
                .floatingBar()
                .accessibilityElement(children: .contain)
            }
        }
        .floatingBarInset()
        .animation(Motion.tone, value: status)
        .animation(Motion.disclose, value: stopProblem)
    }

    private func stop() {
        stops += 1
        stopping = true
        stopProblem = nil
        Task {
            let failed = await actions.stop(threadID, taskID)
            if let failed {
                stopping = false
                stopProblem = failed
            }
        }
    }

    // MARK: Reading

    /// Reads the end of the log, then follows it while the task runs, and
    /// once more after it ends so the last lines are not missed.
    private func read() async {
        stale = nil
        guard reach == .live else {
            // Nothing is asked of a paused machine. What was read stays.
            if log.isEmpty { phase = .failed(reach == .asleep ? .asleep : .offline) }
            return
        }
        if status == .lost && log.isEmpty {
            phase = .failed(.gone)
            return
        }
        if log.isEmpty {
            phase = .loading
            switch await actions.read(threadID, taskID, nil, Self.page) {
            case .success(let page):
                log.reset(text: page.text, offset: page.offset, nextOffset: page.nextOffset)
                took(page)
                phase = .loaded
            case .failure(let problem):
                phase = .failed(problem)
                return
            }
        }
        var readAfterEnd = false
        while !Task.isCancelled {
            if log.endOffset >= totalBytes {
                // Caught up: wait for more, or stop once the end is read.
                if !status.isRunning {
                    if readAfterEnd { return }
                    readAfterEnd = true
                } else {
                    try? await Task.sleep(for: Self.interval)
                    if Task.isCancelled { return }
                }
            }
            switch await actions.read(threadID, taskID, log.endOffset, Self.page) {
            case .success(let page):
                stale = nil
                // Reading back, nothing held is dropped; following again trims to the cap.
                log.append(text: page.text, offset: page.offset, nextOffset: page.nextOffset, following: following)
                took(page)
            case .failure(.asleep), .failure(.gone):
                return
            case .failure(let problem):
                // Kept quiet and tried again: a missed read loses nothing.
                stale = problem
                try? await Task.sleep(for: Self.retryInterval)
            }
        }
    }

    private func took(_ page: TaskOutputPage) {
        totalBytes = page.totalBytes
        readStatus = page.status
    }

    private func loadEarlier() async {
        guard !loadingEarlier, log.startOffset > 0 else { return }
        loadingEarlier = true
        defer { loadingEarlier = false }
        let from = max(0, log.startOffset - Int64(Self.page))
        let limit = Int(log.startOffset - from)
        // The user is reading back: do not pull them to the end.
        following = false
        guard case .success(let page) = await actions.read(threadID, taskID, from, limit) else { return }
        // What was loaded goes above; the scroll position holds on to the
        // line being read, so the page does not move.
        log.prepend(text: page.text, offset: page.offset, nextOffset: page.nextOffset)
    }
}

/// One line of a log: its runs in the terminal's colours, wrapped to the
/// page's width.
private struct LogLineView: View, Equatable {
    let line: LogLine

    var body: some View {
        Text(Self.attributed(line))
            .type(.monoSmall)
            .lineSpacing(2)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.vertical, 1)
    }

    private static func attributed(_ line: LogLine) -> AttributedString {
        var out = AttributedString()
        for run in line.runs {
            var piece = AttributedString(run.text)
            piece.foregroundColor = color(run)
            if run.bold { piece.inlinePresentationIntent = .stronglyEmphasized }
            out.append(piece)
        }
        // An empty line still takes a line's height.
        if out.characters.isEmpty { out = AttributedString(" ") }
        return out
    }

    /// The terminal's sixteen colours. Backgrounds are not drawn, so black
    /// (0) would vanish into the page: it reads as the default instead.
    private static func color(_ run: LogRun) -> Color {
        if let index = run.color, index > 0, TerminalPalette.ansi.indices.contains(index) {
            return TerminalPalette.ansi[index]
        }
        return run.dim ? Palette.textTertiary : Palette.textStrong
    }
}
