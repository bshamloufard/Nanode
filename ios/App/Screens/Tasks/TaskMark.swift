import SwiftUI

/// A task's mark. Running, it is the trace of what it wrote lately: a
/// process is grey, and what moves is evidence. Ended badly, a sign says so;
/// one that finished has its words alone.
struct TaskMark: View {
    static let size: CGFloat = 18

    let status: TaskStatus
    var activity: [Double] = []
    /// The machine is paused, and the task with it.
    var frozen = false

    var body: some View {
        ZStack {
            switch status {
            case .running:
                if frozen {
                    Sign("pause.fill")
                        .transition(.swap)
                } else {
                    ActivityTrace(samples: activity)
                        .transition(.swap)
                }
            case .finished:
                EmptyView()
            case .failed, .timedOut:
                Sign("xmark", tone: .failed)
                    .transition(.swap)
            case .stopped:
                Sign("stop.fill")
                    .transition(.swap)
            case .lost:
                Sign("minus")
                    .transition(.swap)
            }
        }
        .frame(width: Self.size, height: Self.size)
        .animation(Motion.tone, value: status)
        .accessibilityHidden(true)
    }

    private struct Sign: View {
        let name: String
        var tone = Tone.idle

        init(_ name: String, tone: Tone = .idle) {
            self.name = name
            self.tone = tone
        }

        var body: some View {
            Image(systemName: name)
                .icon(.small, weight: .semibold)
                .foregroundStyle(tone == .idle ? Palette.textTertiary : tone.color)
        }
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
                Text("Running · \(Formats.clock(context.date.timeIntervalSince(task.startedAt)))")
                    .monospacedDigit()
            }
        } else {
            Text(task.statusText)
        }
    }
}
