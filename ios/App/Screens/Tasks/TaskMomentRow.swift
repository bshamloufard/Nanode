import SwiftUI

/// A line of the timeline where a background task ended (or started with
/// no step of its own to say so). It leads to the task's output. Only a
/// failure takes a hue.
struct TaskMomentRow: View {
    let state: TaskMomentState
    let open: (_ taskID: String) -> Void

    var body: some View {
        MomentRow(text: DisplayText.line(state.text, limit: 200), tone: failed ? .failed : nil) { open(state.taskID) }
            .accessibilityHint("Shows the task's output")
    }

    private var failed: Bool {
        switch state.kind {
        case .ended(.failed), .ended(.timedOut): true
        default: false
        }
    }
}
