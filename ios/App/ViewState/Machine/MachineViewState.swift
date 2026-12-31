import Foundation

/// The live view's page: the URL the control plane handed out, which is the
/// whole credential to the desktop (handoff 8.3). It lives in memory while
/// the machine panel shows it and nowhere else. Nothing prints it: its
/// description names only its id.
nonisolated struct LiveViewPage: Sendable, Hashable, CustomStringConvertible, CustomDebugStringConvertible,
    CustomReflectable
{
    /// New for every URL: a new page means a new web view.
    let id: UUID
    /// The page to load. Read only by the web view that shows it.
    let url: URL
    /// `scheme://host[:port]`: the only origin the web view may reach.
    let origin: String

    init?(url: URL) {
        guard let scheme = url.scheme?.lowercased(), scheme == "https" || scheme == "http",
            let host = url.host(percentEncoded: false), !host.isEmpty
        else { return nil }
        self.id = UUID()
        self.url = url
        self.origin = "\(scheme)://\(host)" + (url.port.map { ":\($0)" } ?? "")
    }

    var description: String { "LiveViewPage(\(id.uuidString.prefix(8)))" }
    var debugDescription: String { description }
    var customMirror: Mirror { Mirror(self, children: [], displayStyle: .struct) }
}

/// Who holds the desktop's keyboard and mouse, as the backend last said
/// (`desktop.state`, `caught_up.desktop`), never as the app last asked.
nonisolated enum ControlState: Sendable, Hashable {
    case agent
    case user
    /// No desktop is running, or nothing has been said yet.
    case none
}

/// What the machine panel's screen area shows.
nonisolated enum LiveViewPhase: Sendable, Hashable {
    /// The panel is not on screen; nothing is asked for.
    case idle
    /// Asking for a live view (also while waiting out a rate limit).
    case loading
    /// The page, live.
    case showing(LiveViewPage)
    /// The sample screen of the demo (no network, no web view).
    case sample
    /// `thread_not_active`: the thread is asleep; a message wakes it.
    case asleep
    /// The thread's machine is starting.
    case starting
    /// The thread waits for a free machine.
    case waitingForMachine
    /// `desktop_unavailable`: the machine has no screen right now.
    case unavailable
    /// The thread failed; its next message retries it.
    case failed
    /// Something else went wrong; the text says what.
    case error(String)
}

/// The machine panel's live part.
nonisolated struct MachineViewState: Sendable, Equatable {
    var phase: LiveViewPhase
    var control: ControlState
    /// A take-control or hand-back request is on its way.
    var controlPending: Bool
    /// The connection is lost: the last state is shown, dimmed.
    var offline: Bool
    /// This visit asked for control, after its warning.
    var takenHere = false
    /// A hand-back has not been confirmed yet.
    var handBackPending = false

    static let idle = MachineViewState(phase: .idle, control: .none, controlPending: false, offline: false)

    /// Handed back here, and the backend has not said so yet: it still
    /// says the user holds control.
    var isHandingBack: Bool { control == .user && !takenHere && controlPending }

    /// The backend says the user holds control, but not because this visit
    /// asked (an earlier run, or another device).
    var controlFromElsewhere: Bool { control == .user && !takenHere && !isHandingBack }

    /// Whether the user may type and touch: the backend says the user
    /// holds control, this visit asked for it after the warning, and a page
    /// is showing.
    var userInControl: Bool { control == .user && takenHere && showsScreen }

    /// The machine's screen is in the frame (the live page, or the demo's).
    var showsScreen: Bool {
        switch phase {
        case .showing, .sample: true
        default: false
        }
    }
}

/// What the machine panel can ask for.
struct MachineActions {
    /// The panel settled on screen (true) or went away (false). Leaving
    /// hands control back and drops the page, every time.
    var panelVisible: @MainActor (_ visible: Bool) -> Void
    /// `POST …/desktop/control {holder: "user"}`, after the warning.
    var takeControl: @MainActor () -> Void
    /// `POST …/desktop/control {holder: "agent"}`.
    var handBack: @MainActor () -> Void
    /// Ask for the page again (after an error).
    var retry: @MainActor () -> Void
    /// Start the machine (`POST …/wake`): only from a tap on the asleep
    /// screen. Showing the panel never starts it.
    var wake: @MainActor () -> Void = {}

    static let none = MachineActions(panelVisible: { _ in }, takeControl: {}, handBack: {}, retry: {})
}
