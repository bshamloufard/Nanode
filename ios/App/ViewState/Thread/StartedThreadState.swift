/// A thread this thread's agent started, in the parent's timeline.
nonisolated struct StartedThreadState: Identifiable, Sendable, Equatable {
    var id: String
    var threadID: String
    /// The title it was given, kept for when the thread is gone.
    var title: String
    /// The thread as the list has it now; nil once it left the list.
    var row: ThreadRowState?
    /// It left the list by being archived, not deleted.
    var archived = false
}

/// Where a thread came from: the chip under a child thread's header.
nonisolated struct ThreadOriginState: Sendable, Equatable {
    var threadID: String
    var title: String
}
