import ActivityKit
import Foundation

/// The one Live Activity: every thread the user has running.
nonisolated struct LiveAttributes: ActivityAttributes {
    /// When the app put it up.
    var began: Date
    /// What opens its news (`LiveSeal`). It is here because iOS keeps a
    /// widget from the Keychain while it draws an activity. No push carries
    /// it: they have the content alone.
    var key: Data

    /// What Apple's servers carry. They can tell that there is news, and
    /// not what it is.
    struct ContentState: Codable, Hashable, Sendable {
        /// A `LiveNews`, sealed for this phone (`LiveSeal`).
        var sealed: Data
        /// Set by the app to have the activity drawn again after the user's
        /// own tap (`LiveHand`). Never sent.
        var touched: Date?
    }
}
