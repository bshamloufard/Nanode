import Foundation

/// What the user has just done on the activity, until the news says how it
/// went.
///
/// The app keeps it beside the activity and not in it: the control plane
/// replaces the activity's content whenever it has news, and a question
/// must not vanish under the finger that is about to answer it. Each names
/// what it is about, so it goes void by itself once the news has moved on.
/// A turn goes by when it began, in milliseconds: iOS rounds a button's date
/// to the second.
nonisolated enum LiveHand: Codable, Hashable, Sendable {
    /// Asked to stop this turn: is it sure? A question left alone is taken
    /// back by the first news after `patience`.
    case askedToStop(thread: String, turn: Int, at: Date)
    case stopping(thread: String, turn: Int)
    case answered(approval: String, approved: Bool)

    static let patience: TimeInterval = 30
}

nonisolated extension LiveHand {
    /// Where the app leaves it and the widget finds it.
    static var current: LiveHand? {
        get {
            guard let data = LiveGroup.defaults?.data(forKey: "live.hand") else { return nil }
            return try? JSONDecoder().decode(LiveHand.self, from: data)
        }
        set { LiveGroup.defaults?.set(newValue.flatMap { try? JSONEncoder().encode($0) }, forKey: "live.hand") }
    }
}

/// What the app and its widget extension share: some defaults, and the
/// Keychain items kept under the group's name.
nonisolated enum LiveGroup {
    static let id = "group.dev.nanode.app"
    static var defaults: UserDefaults? { UserDefaults(suiteName: id) }
}
