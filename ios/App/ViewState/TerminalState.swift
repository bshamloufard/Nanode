import Foundation

// The machine panel's terminal: which terminals the thread has, which one
// is on screen, and how its attach stands. The bytes themselves never go
// through view state: they flow from the model to the emulator through a
// `TerminalPipe`, and nothing keeps them.

/// The terminal area of the machine panel.
nonisolated struct TerminalPanelState: Sendable, Equatable {
    /// The thread's terminals, the agent's first.
    var terminals: [TerminalTabState]
    /// The terminal on screen (`agent` is the agent's).
    var selectedID: String
    var phase: TerminalPhase
    /// A line about the last terminal that ended ("Exited with code 0").
    var notice: String?
    /// Bumped when something asks for the terminal at full height (a
    /// step's "Open in terminal").
    var expandRequest: Int

    static let agentID = "agent"
    static let idle = TerminalPanelState(
        terminals: [TerminalTabState(id: agentID, title: "Agent's terminal", isAgent: true)],
        selectedID: agentID, phase: .idle, notice: nil, expandRequest: 0)

    var isAgent: Bool { selectedID == Self.agentID }
    var selectedTitle: String {
        terminals.first { $0.id == selectedID }?.title ?? (isAgent ? "Agent's terminal" : "Terminal")
    }
}

nonisolated struct TerminalTabState: Identifiable, Sendable, Equatable {
    var id: String
    /// "Agent's terminal", "Terminal 1".
    var title: String
    var isAgent: Bool
}

nonisolated enum TerminalPhase: Sendable, Equatable {
    /// Not on screen: nothing attached.
    case idle
    /// Attaching. `wakes`: the machine is starting, and the attach waits
    /// for it.
    case opening(wakes: Bool)
    /// The machine is not running. Nothing attaches, and nothing starts it,
    /// until the user does (``TerminalActions/wake``) or a message does.
    case asleep
    /// Waiting for the connection to come back.
    case connecting
    /// Attached: output arrives, typing goes in.
    case live
    /// Not attached, and why. `retry` offers to attach again.
    case stopped(message: String, retry: Bool)
}

/// What the terminal area can do.
struct TerminalActions {
    /// The terminal area is on screen (the panel settled, the app active).
    var visible: @MainActor (Bool) -> Void
    var select: @MainActor (_ terminalID: String) -> Void
    /// Opens a new terminal of the user's own (once per tap).
    var newTerminal: @MainActor () -> Void
    /// Attach again after a stop.
    var retry: @MainActor () -> Void
    /// Bytes the emulator produced from the keyboard (or its allowed answers).
    var send: @MainActor (Data) -> Void
    /// The emulator's grid changed size.
    var resize: @MainActor (_ cols: Int, _ rows: Int) -> Void
    /// Start the machine (`POST …/wake`): the user's tap, never by itself.
    var wake: @MainActor () -> Void = {}

    static let none = TerminalActions(
        visible: { _ in }, select: { _ in }, newTerminal: {}, retry: {}, send: { _ in }, resize: { _, _ in })
}

/// The emulator on screen, as the model and the key row see it.
@MainActor
protocol TerminalSurface: AnyObject {
    /// Output for the emulator, as bytes (UTF-8 may be split across calls).
    func feed(_ data: Data)
    /// Empties the screen and the scrollback (before every attach: the
    /// server replays the scrollback from the start).
    func reset()
    /// The grid's size now.
    var gridSize: (cols: Int, rows: Int) { get }
    /// A key of the key row, through the emulator's own key handling.
    func press(_ key: TerminalKey)
    /// Text to paste (bracketed when the program asked for it).
    func paste(_ text: String)
    /// Takes the keyboard.
    func focus()
}

/// Carries output from the model to the emulator on screen, through
/// `TerminalOutputFilter` (no image sequence reaches the emulator). Holds
/// no output: with no emulator on screen, output is dropped (the next
/// attach replays the scrollback); the filter holds at most the start of
/// one sequence.
@MainActor
final class TerminalPipe {
    weak var surface: (any TerminalSurface)?
    /// The surface came or went (the model attaches only with one).
    var onSurfaceChange: () -> Void = {}
    /// Follows the emulator's parser; starts over with every emulator and
    /// every reset.
    private var outputFilter = TerminalOutputFilter()

    func connect(_ surface: any TerminalSurface) {
        self.surface = surface
        outputFilter = TerminalOutputFilter()
        onSurfaceChange()
    }

    func disconnect(_ surface: any TerminalSurface) {
        guard self.surface === surface else { return }
        self.surface = nil
        outputFilter = TerminalOutputFilter()
        onSurfaceChange()
    }

    var hasSurface: Bool { surface != nil }

    func feed(_ data: Data) {
        guard let surface else { return }
        let bytes = outputFilter.filter(data)
        if !bytes.isEmpty { surface.feed(Data(bytes)) }
    }

    /// Empties the emulator, before every attach and when the thread or
    /// the terminal on screen changes.
    func reset() {
        outputFilter = TerminalOutputFilter()
        surface?.reset()
    }
    var gridSize: (cols: Int, rows: Int) { surface?.gridSize ?? (80, 24) }
    func press(_ key: TerminalKey) { surface?.press(key) }
    func paste(_ text: String) { surface?.paste(text) }
    func focus() { surface?.focus() }
}
