import Observation

/// What the UI reads. The demo model in `Sample/` implements it today; the
/// real model replaces it (see `AppEnvironment` in `NanodeApp.swift`).
///
/// Implementations are `@Observable` classes: the UI reads these properties
/// in its views and SwiftUI tracks them. Keep `thread` separate from the
/// rest so what happens in it does not touch the sidebar.
@MainActor
protocol AppModel: AnyObject, Observable {
    var session: SessionState { get }
    var sidebar: SidebarState { get }
    var newThread: NewThreadState { get }
    /// The open thread, or nil for the new-thread screen.
    var thread: ThreadScreenState? { get }
    /// What the open thread's words have grown to since `thread` was set;
    /// nil when `thread` is set again with every word.
    var liveWords: LiveWords? { get }
    var settings: SettingsState { get }
    var toast: ToastState? { get }
    /// The open thread's machine panel: its live view and who holds control.
    var machineView: MachineViewState { get }
    /// A stored artifact being shown, or nil.
    var artifactViewer: ArtifactViewerState? { get }

    var appActions: AppActions { get }
    var threadActions: ThreadActions { get }
    var machineActions: MachineActions { get }
    var artifactActions: ArtifactViewerActions { get }
    var settingsActions: SettingsActions { get }
    var workspaceActions: WorkspaceActions { get }
    /// A thread's background tasks: their output, and Stop.
    var taskActions: TaskActions { get }
    /// The thread's terminal.
    var terminal: TerminalPanelState { get }
    var terminalActions: TerminalActions { get }
    /// Carries the terminal's output to the emulator on screen.
    var terminalPipe: TerminalPipe { get }
}

extension AppModel {
    var liveWords: LiveWords? { nil }
}
