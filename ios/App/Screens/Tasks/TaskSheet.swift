import SwiftUI

/// One task's output, over the thread or its machine: the dock, a step, a
/// line of the timeline and the machine's row all open it at the task they
/// point at.
struct TaskSheet: View {
    let threadID: String
    let taskID: String
    /// The thread's tasks as they stand now: the sheet follows them.
    let tasks: TasksState
    let actions: TaskActions
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            TaskOutputView(threadID: threadID, taskID: taskID, task: tasks.task(taskID), reach: tasks.reach, actions: actions)
                .background(Palette.background)
                .toolbar {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button(role: .close) { dismiss() }
                    }
                }
        }
        .appSheet()
    }
}

/// One task behind the machine's row: its name, how it stands, and Stop
/// while it runs.
struct TaskRow: View {
    let threadID: String
    let task: TaskRowState
    let reach: TaskReach
    let actions: TaskActions
    let open: () -> Void

    @State private var stopping = false
    @State private var problem: TaskProblem?
    @State private var stops = 0

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .center, spacing: Spacing.s) {
                Button(action: open) {
                    VStack(alignment: .leading, spacing: Spacing.xxs) {
                        Text(task.title)
                            .type(.rowTitle, weight: .regular)
                            .foregroundStyle(Palette.text)
                        TaskStatusText(task: task, frozen: reach == .asleep)
                            .type(.subtitle)
                            .foregroundStyle(Palette.textTertiary)
                    }
                    .lineLimit(1)
                    .padding(.vertical, Spacing.xs)
                    .frame(maxWidth: .infinity, minHeight: 52, alignment: .leading)
                    .contentShape(.rect)
                }
                .buttonStyle(.press(.row))
                .accessibilityElement(children: .combine)
                .accessibilityHint("Shows its output")

                if task.status.isRunning && reach == .live {
                    Button { stop() } label: { BusyLabel(stopping ? "Stopping" : "Stop", busy: stopping) }
                        .buttonStyle(.action(.secondary, size: .small))
                        .disabled(stopping)
                        .accessibilityLabel("Stop \(task.title)")
                }
            }
            if let problem {
                Text(problem.text)
                    .flagged(.failed)
                    .type(.caption)
                    .foregroundStyle(Palette.textSecondary)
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
