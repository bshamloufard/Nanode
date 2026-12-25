import Observation

/// What was typed, on its way: one send at a time, and why it was not
/// taken. It keeps no value: a secret is taken out of its field by the
/// form, and lives only in the call.
@MainActor
@Observable
final class Sending {
    private(set) var isSending = false
    /// Why the last one was not taken.
    private(set) var problem: String?

    /// `call` answers a problem to show, or nil when it was taken; `taken`
    /// follows then. One that `ends` the session goes on sending after it:
    /// its page leaves with the app's, and must not offer it a second time.
    func send(
        ends: Bool = false, _ call: @escaping @MainActor () async -> String?, taken: @escaping () -> Void = {}
    ) {
        guard !isSending else { return }
        isSending = true
        problem = nil
        Task {
            problem = await call()
            if problem != nil || !ends { isSending = false }
            if problem == nil { taken() }
        }
    }
}
