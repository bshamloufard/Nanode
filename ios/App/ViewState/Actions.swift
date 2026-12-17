import Foundation

/// What the user can do inside a thread. The UI calls these; the model does
/// the work and updates the state it publishes.
struct ThreadActions {
    /// Send a message. `mode` matters only while a turn is open.
    var send: @MainActor (_ text: String, _ mode: SendMode) -> Void
    /// Abort the open turn (safe to repeat).
    var abort: @MainActor () -> Void
    /// Pause the idle machine now. False when it was refused (the model
    /// says why); true once the server took it and the state will follow.
    var pause: @MainActor () async -> Bool
    /// Approve or deny one approval. Only ever called from an explicit tap
    /// on that approval's card or sheet.
    var decide: @MainActor (_ approvalID: String, _ approve: Bool) -> Void
    /// Open a stored artifact (the model fetches a fresh URL and shows it natively).
    var openArtifact: @MainActor (_ artifactID: String) -> Void
    /// Load events before the first entry.
    var loadOlder: @MainActor () -> Void
    /// The machine panel opened.
    var openMachine: @MainActor () -> Void
    /// The thread is on screen: mark everything shown as read.
    var markRead: @MainActor () -> Void
    /// The "Changes" card after `turnEndID` came on screen: read the diff
    /// (at most once per turn end, never for a sleeping thread).
    var loadChanges: @MainActor (_ turnEndID: String) -> Void
    /// A step's "Open in terminal": the one the terminal sheet shows.
    var openTerminal: @MainActor (_ terminalID: String) -> Void
    /// Run the thread's next turns on this model; nil effort is its default.
    var changeModel: @MainActor (_ modelID: String, _ effort: String?) -> Void
    /// Open another thread from this one: a thread its agent started, or
    /// the thread that started it.
    var openThread: @MainActor (_ threadID: String) -> Void = { _ in }
    /// The screen has done what its `arrival` asked.
    var arrived: @MainActor () -> Void = {}

    static let none = ThreadActions(
        send: { _, _ in }, abort: {}, pause: { false }, decide: { _, _ in }, openArtifact: { _ in },
        loadOlder: {}, openMachine: {}, markRead: {}, loadChanges: { _ in }, openTerminal: { _ in },
        changeModel: { _, _ in }
    )
}

/// App-wide actions.
struct AppActions {
    var selectThread: @MainActor (_ id: String) -> Void
    /// Show the new-thread screen.
    var newThread: @MainActor () -> Void
    var createThread: @MainActor (_ repo: RepoChoice?, _ branch: String?, _ modelID: String?, _ effort: String?, _ text: String) -> Void
    var setPinned: @MainActor (_ id: String, _ pinned: Bool) -> Void
    var archive: @MainActor (_ id: String) -> Void
    var delete: @MainActor (_ id: String) -> Void
    /// Throws an error whose `localizedDescription` is shown inline.
    var signIn: @MainActor (_ email: String, _ password: String, _ server: ServerConfig) async throws -> Void
    var signOut: @MainActor () -> Void
    /// The settings sheet opened (refresh what it shows).
    var openSettings: @MainActor () -> Void

    static let none = AppActions(
        selectThread: { _ in }, newThread: {}, createThread: { _, _, _, _, _ in },
        setPinned: { _, _ in }, archive: { _ in }, delete: { _ in },
        signIn: { _, _, _ in }, signOut: {}, openSettings: {}
    )
}
