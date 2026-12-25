import SwiftUI

/// A tap on a task's Stop: sent once, and then it says "Stopping" until the
/// task's end arrives, or why it was not stopped.
@MainActor
@Observable
final class TaskStopping {
    private(set) var isStopping = false
    private(set) var problem: TaskProblem?
    /// How often it was tapped, for the tap to be felt.
    private(set) var taps = 0

    /// The problem lands with `animation`, for a row that makes room for it;
    /// nil where the page has one of its own for that.
    func stop(animation: Animation? = nil, _ stop: @escaping @MainActor () async -> TaskProblem?) {
        taps += 1
        isStopping = true
        problem = nil
        Task {
            guard let refused = await stop() else { return }
            isStopping = false
            withAnimation(animation) { problem = refused }
        }
    }

    /// The task ended: whatever was said about stopping it is over.
    func ended() {
        isStopping = false
        problem = nil
    }
}
