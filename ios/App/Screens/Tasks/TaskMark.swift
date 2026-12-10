import SwiftUI

/// A task's mark. Running, it is the trace of what it wrote lately: a
/// process is grey, and what moves is evidence. Ended, it is how it ended,
/// in the marks a step uses; only a failure takes a hue.
struct TaskMark: View {
    let status: TaskStatus
    var activity: [Double] = []
    /// The machine is paused, and the task with it.
    var frozen = false

    var body: some View {
        ZStack {
            switch status {
            case .running:
                if frozen {
                    Image(systemName: "pause.fill")
                        .icon(.micro)
                        .foregroundStyle(Palette.textTertiary)
                } else {
                    ActivityTrace(samples: activity)
                }
            case .finished:
                StepMark(status: .ok)
            case .failed, .timedOut:
                StepMark(status: .error)
            case .stopped:
                Circle().fill(Palette.fill)
                RoundedRectangle(cornerRadius: 1.5, style: .continuous)
                    .fill(Palette.textStrong)
                    .frame(width: 6, height: 6)
            case .lost:
                StepMark(status: .interrupted)
            }
        }
        .frame(width: StepMark.size, height: StepMark.size)
        .animation(Motion.tone, value: status)
        .accessibilityHidden(true)
    }
}

/// A running task's state with its clock: "Running · 3:12", or "Paused"
/// while the machine sleeps.
struct TaskStatusText: View {
    let task: TaskRowState
    var frozen = false

    var body: some View {
        if task.status.isRunning && frozen {
            Text("Paused with the machine")
        } else if task.status.isRunning {
            TimelineView(.periodic(from: task.startedAt, by: 1)) { context in
                Text("Running · \(StatusPill.clock(context.date.timeIntervalSince(task.startedAt)))")
                    .monospacedDigit()
            }
        } else {
            Text(task.statusText)
        }
    }
}
