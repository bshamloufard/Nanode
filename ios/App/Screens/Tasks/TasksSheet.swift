import SwiftUI

/// A thread's background tasks: the list, and each task's output. It is
/// the one place a task lives; the dock, the status line, a step and a
/// line of the timeline all open it at the task they point at.
struct TasksSheet: View {
    let threadID: String
    /// The thread's tasks as they stand now: the sheet follows them.
    let tasks: TasksState
    let actions: TaskActions

    @State private var path: [String]
    @Environment(\.dismiss) private var dismiss

    init(threadID: String, route: TasksRoute, tasks: TasksState, actions: TaskActions) {
        self.threadID = threadID
        self.tasks = tasks
        self.actions = actions
        // Opened at a task: its output is on top, with the list behind it.
        switch route {
        case .list: _path = State(initialValue: [])
        case .output(let taskID): _path = State(initialValue: [taskID])
        }
    }

    var body: some View {
        NavigationStack(path: $path) {
            TaskList(threadID: threadID, tasks: tasks, actions: actions, open: { path.append($0) })
                .background(Palette.background)
                .navigationTitle("Tasks")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar { closeButton }
                .navigationDestination(for: String.self) { taskID in
                    TaskOutputView(
                        threadID: threadID, taskID: taskID, task: tasks.task(taskID),
                        reach: tasks.reach, actions: actions
                    )
                    .background(Palette.background)
                    .toolbar { closeButton }
                }
        }
        .appSheet()
    }

    private var closeButton: some ToolbarContent {
        ToolbarItem(placement: .topBarTrailing) {
            Button(role: .close) { dismiss() }
        }
    }
}

// MARK: The list

private struct TaskList: View {
    let threadID: String
    let tasks: TasksState
    let actions: TaskActions
    let open: (String) -> Void

    var body: some View {
        if tasks.isEmpty {
            EmptyState(
                mark: .symbol("square.stack.3d.up"), title: "No tasks",
                detail: "A process the agent leaves running, like a dev server or a test run, shows here.")
        } else {
            ScrollView {
                VStack(alignment: .leading, spacing: Spacing.xl) {
                    if tasks.reach == .asleep && !tasks.running.isEmpty {
                        Text("The machine is paused. Its tasks are frozen with it and carry on when it wakes.")
                            .cardCaption(flag: .user)
                    }
                    section("Running", tasks.running)
                    section("Ended", tasks.ended)
                }
                .pageContent()
            }
        }
    }

    @ViewBuilder
    private func section(_ title: String, _ rows: [TaskRowState]) -> some View {
        if !rows.isEmpty {
            VStack(alignment: .leading, spacing: Spacing.s) {
                SectionLabel(title).padding(.horizontal, Layout.cardPadding)
                VStack(spacing: 0) {
                    ForEach(Array(rows.enumerated()), id: \.element.id) { index, task in
                        if index > 0 { RowDivider(inset: TaskRow.textInset) }
                        TaskRow(threadID: threadID, task: task, reach: tasks.reach, actions: actions) {
                            open(task.id)
                        }
                    }
                }
                .card()
            }
        }
    }
}

/// One task: its mark, its title, how it stands, its command; and Stop
/// while it runs.
private struct TaskRow: View {
    let threadID: String
    let task: TaskRowState
    let reach: TaskReach
    let actions: TaskActions
    let open: () -> Void

    @State private var stopping = false
    @State private var problem: TaskProblem?
    @State private var stops = 0

    /// Where a row's text starts: past the mark.
    static let textInset = Layout.cardPadding + StepMark.size + Spacing.m

    private var frozen: Bool { reach == .asleep }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .center, spacing: Spacing.s) {
                Button(action: open) {
                    HStack(alignment: .top, spacing: Spacing.m) {
                        TaskMark(status: task.status, activity: task.activity, frozen: frozen)
                            .padding(.top, 1)
                        VStack(alignment: .leading, spacing: Spacing.xxs) {
                            Text(task.title)
                                .type(.rowTitle)
                                .foregroundStyle(Palette.text)
                                .lineLimit(2)
                                .multilineTextAlignment(.leading)
                            TaskStatusText(task: task, frozen: frozen)
                                .type(.caption)
                                .foregroundStyle(Palette.textSecondary)
                                .lineLimit(1)
                            Text(DisplayText.line(task.command, limit: 200))
                                .type(.monoSmall)
                                .foregroundStyle(Palette.textTertiary)
                                .lineLimit(1)
                                .truncationMode(.tail)
                                .padding(.top, Spacing.xxs)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .padding(.leading, Layout.cardPadding)
                    .padding(.vertical, Spacing.m)
                }
                .buttonStyle(.press(.row))
                .accessibilityElement(children: .combine)
                .accessibilityHint("Shows its output")

                if task.status.isRunning && reach == .live {
                    Button { stop() } label: { BusyLabel(stopping ? "Stopping" : "Stop", busy: stopping) }
                        .buttonStyle(.action(.secondary, size: .small))
                        .disabled(stopping)
                        .accessibilityLabel("Stop \(task.title)")
                        .padding(.trailing, Spacing.m)
                } else {
                    Image(systemName: "chevron.right")
                        .icon(.micro)
                        .foregroundStyle(Palette.textFaint)
                        .padding(.trailing, Layout.cardPadding)
                        .accessibilityHidden(true)
                }
            }
            if let problem {
                Text(problem.text)
                    .flagged(.failed)
                    .type(.caption)
                    .foregroundStyle(Palette.textSecondary)
                    .padding(.leading, Self.textInset)
                    .padding(.trailing, Layout.cardPadding)
                    .padding(.bottom, Spacing.m)
                    .transition(.opacity)
            }
        }
        .sensoryFeedback(.impact(weight: .light), trigger: stops)
        // The task ended: whatever was said about stopping it is over.
        .onChange(of: task.status) { _, _ in
            stopping = false
            problem = nil
        }
    }

    private func stop() {
        stops += 1
        stopping = true
        problem = nil
        Task {
            let failed = await actions.stop(threadID, task.id)
            // Taken: the row stays "Stopping" until the task's end arrives.
            if let failed {
                stopping = false
                withAnimation(Motion.disclose) { problem = failed }
            }
        }
    }
}
