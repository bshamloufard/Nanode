import Foundation

/// A short message shown at the top of the screen. A new `id` shows it
/// again even when the text repeats; the UI hides it by itself.
nonisolated struct ToastState: Sendable, Hashable, Identifiable {
    var id: UUID = UUID()
    var text: String
}
