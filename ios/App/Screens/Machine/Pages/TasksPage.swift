import SwiftUI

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
                    Button {
                        openWork.wrappedValue = .helper(helper.id)
                    } label: {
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
                    TaskRow(threadID: thread.id, task: task, reach: tasks.reach, actions: actions) {
                        openWork.wrappedValue = .task(task.id)
                    }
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
