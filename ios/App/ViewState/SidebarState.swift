import Foundation

/// The thread list's three groups.
nonisolated enum ThreadGroup: Sendable, Hashable, CaseIterable {
    /// A pending approval (amber), or a failed thread (red).
    case needsYou
    /// The machine is awake or waking, or the thread waits for a free machine.
    case running
    /// Asleep.
    case earlier
}

/// One row of the thread list: a title, one subtitle line and an unread mark.
nonisolated struct ThreadRowState: Identifiable, Sendable, Hashable {
    var id: String
    var title: String
    /// One line: what is happening and how long ago ("Running tests · 12m").
    var subtitle: String
    /// The dot's colour.
    var tone: Tone
    /// A pulsing dot: something is happening right now.
    var pulsing: Bool
    var unread: Bool
    var group: ThreadGroup
    /// The title of the thread whose agent started this one, while that
    /// thread exists.
    var origin: String? = nil
}

/// The sidebar: the thread list and the account footer.
nonisolated struct SidebarState: Sendable, Equatable {
    /// Every visible thread, newest activity first. The UI groups them.
    var rows: [ThreadRowState]
    var selectedID: String?
    /// The signed-in account, as shown in the footer.
    var accountName: String
    /// This month's spend, formatted ("$12.40 this month").
    var spendText: String
    /// Spend as a fraction of the budget, when a budget is set; nil hides the bar.
    var budgetFraction: Double?
    var connection: ConnectionState
}
