import SwiftUI

/// A line of the timeline where a background task ended (or started with
/// no step of its own to say so). It leads to the task's output. Only a
/// failure takes a hue, and only on its mark.
struct TaskMomentRow: View {
    let state: TaskMomentState
    let open: (_ taskID: String) -> Void

    var body: some View {
        MomentRow(text: DisplayText.line(state.text, limit: 200), isLoud: failed) {
            open(state.taskID)
        } mark: {
            Group {
                switch state.kind {
                case .started: StepMark.Sign("play.fill")
                case .ended(let status): TaskMark(status: status)
                }
            }
            .besideWords()
        }
        .accessibilityHint("Shows the task's output")
    }

    private var failed: Bool {
        switch state.kind {
        case .ended(.failed), .ended(.timedOut): true
        default: false
        }
    }
}
