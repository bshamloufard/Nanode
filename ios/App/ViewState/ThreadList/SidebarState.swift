import Foundation

/// The thread's activity is independent of where it appears in the sidebar.
nonisolated enum ThreadGroup: Sendable, Hashable {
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
    /// What the thread is doing, as the status mark.
    var mark: StatusMarkState
    var unread: Bool
    var group: ThreadGroup
    /// The title of the thread whose agent started this one, while that
    /// thread exists.
    var origin: String? = nil
}

nonisolated extension ThreadRowState {
    /// The row, read out: where it came from, its title, what is happening.
    var accessibilityText: String {
        var parts: [String] = []
        if let origin { parts.append("Started by \(origin)") }
        parts += [title, subtitle]
        if unread { parts.append("unread") }
        return parts.joined(separator: ", ")
    }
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
    var connection: ConnectionStatus
    /// Most recently pinned first. Activity updates leave this order alone.
    var pinnedIDs: [String] = []

    mutating func setPinned(_ id: String, _ pinned: Bool) {
        pinnedIDs.removeAll { $0 == id }
        if pinned { pinnedIDs.insert(id, at: 0) }
    }

    struct Section {
        enum Kind: String {
            case pinned = "Pinned"
            case needsYou = "Needs you"
            case chats = "Chats"
        }
        let kind: Kind
        let rows: [ThreadRowState]
    }

    /// A pinned chat stays in place even when it needs attention. Its
    /// status mark still shows the approval or failure there.
    func sections(matching query: String) -> [Section] {
        let pins = Set(pinnedIDs)
        var pinned: [String: ThreadRowState] = [:]
        var needsYou: [ThreadRowState] = []
        var chats: [ThreadRowState] = []
        for row in rows where query.isEmpty || row.title.localizedCaseInsensitiveContains(query) {
            if pins.contains(row.id) {
                pinned[row.id] = row
            } else if row.group == .needsYou {
                needsYou.append(row)
            } else {
                chats.append(row)
            }
        }
        return [
            Section(kind: .pinned, rows: pinnedIDs.compactMap { pinned[$0] }),
            Section(kind: .needsYou, rows: needsYou),
            Section(kind: .chats, rows: chats),
        ].filter { !$0.rows.isEmpty }
    }
}
