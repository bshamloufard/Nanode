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

    var body: some View {
        NavigationStack {
            TaskOutputView(
                threadID: threadID, taskID: taskID, task: tasks.task(taskID), reach: tasks.reach, actions: actions
            )
            .leaves()
        }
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

    @State private var stopping = TaskStopping()

    /// Two lines, and room for a finger.
    private static let height: CGFloat = 52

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
                    .frame(maxWidth: .infinity, minHeight: Self.height, alignment: .leading)
                    .contentShape(.rect)
                }
                .buttonStyle(.press(.row))
                .accessibilityElement(children: .combine)
                .accessibilityHint("Shows its output")

                if task.status.isRunning && reach == .live {
                    StopTaskButton(stopping: stopping) {
                        stopping.stop(animation: Motion.disclose) { await actions.stop(threadID, task.id) }
                    }
                    .accessibilityLabel("Stop \(task.title)")
                }
            }
            if let problem = stopping.problem {
                Text(problem.text)
                    .flagged(.failed)
                    .type(.caption)
                    .foregroundStyle(Palette.textSecondary)
                    .padding(.bottom, Spacing.m)
                    .transition(.opacity)
            }
        }
        .sensoryFeedback(.impact(weight: .light), trigger: stopping.taps)
        .onChange(of: task.status) { stopping.ended() }
    }
}

/// Stop, beside a task that runs.
struct StopTaskButton: View {
    let stopping: TaskStopping
    var title = "Stop"
    let stop: () -> Void

    var body: some View {
        Button(action: stop) { BusyLabel(stopping.isStopping ? "Stopping" : title, busy: stopping.isStopping) }
            .buttonStyle(.action(.secondary, size: .small))
            .disabled(stopping.isStopping)
    }
}
