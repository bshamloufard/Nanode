import SwiftUI
import UIKit

/// The thread, with its threads on one side and its machine on the other.
/// The two come over it in UIKit, under one gesture (`PanelHost`).
struct PanelNavigator: View {
    let model: any AppModel

    @State private var motion = PanelMotion()
    /// The settings sheet, and the page it opens on.
    @State private var settingsSheet: SettingsPresentation?
    @State private var githubSheet = false
    @State private var pendingDelete: ThreadRowState?
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        PanelHost(
            state: model.sidebar,
            motion: motion,
            hasMachine: model.sidebar.selectedID != nil,
            actions: model.appActions,
            openSettings: {
                model.appActions.openSettings()
                settingsSheet = SettingsPresentation(startPage: nil)
            },
            confirmDelete: { pendingDelete = $0 },
            thread: { hosted(mainPanel) },
            machine: { hosted(machine) }
        )
        .ignoresSafeArea()
        // The machine's screen fills the phone.
        .statusBarHidden(motion.rows.isTurned)
        .alert(
            "Delete this thread?",
            isPresented: Binding(isPresent: $pendingDelete),
            presenting: pendingDelete
        ) { row in
            Button("Delete", role: .destructive) { model.appActions.delete(row.id) }
            Button("Cancel", role: .cancel) {}
        } message: { row in
            Text("“\(row.title)” and its machine will be deleted. This cannot be undone.")
        }
        // A recording opens in the system player alone; everything else in
        // the viewer. Never both, so one presentation comes and goes.
        .fullScreenCover(
            item: Binding(
                get: { model.artifactViewer.flatMap { $0.opensInPlayer ? nil : $0 } },
                set: { if $0 == nil { model.artifactActions.close() } }
            )
        ) { viewer in
            ArtifactViewer(state: viewer, close: model.artifactActions.close)
        }
        .background {
            ArtifactVideoPlayer(
                state: { model.artifactViewer.flatMap { $0.opensInPlayer ? $0 : nil } },
                close: model.artifactActions.close
            )
            .accessibilityHidden(true)
        }
        .task {
            // The demo's machine scenes open its side at launch.
            if let demo = DemoLaunch.machine { motion.openMachine(at: demo.row, whole: demo.isWhole) }
            if DemoLaunch.settings.open {
                settingsSheet = SettingsPresentation(startPage: DemoLaunch.settings.page)
            }
            githubSheet = DemoLaunch.opensGitHub
        }
        .glassSheet($settingsSheet) { presentation in
            SettingsSheet(
                state: model.settings, actions: model.settingsActions,
                signOut: {
                    settingsSheet = nil
                    model.appActions.signOut()
                }, startPage: presentation.startPage)
        }
        .glassSheet(isPresented: $githubSheet) {
            GitHubSheet(state: model.settings.github, actions: model.settingsActions.github)
        }
    }

    /// What a hosting controller of its own needs handed on.
    private func hosted(_ side: some View) -> some View {
        side
            .environment(motion)
            .environment(\.scenePhase, scenePhase)
            .tint(Palette.text)
            .appTextSizes()
            .scrollEdgeEffectStyle(.soft, for: .all)
    }

    private var mainPanel: some View {
        ZStack {
            Palette.background.ignoresSafeArea()
            MainPanel(model: model, openGitHub: { githubSheet = true })
        }
    }

    private var machine: some View {
        MachineHost(model: model, motion: motion)
            // Another thread (from the list or a push): the machine was the
            // old one's, and its side goes with it.
            .onChange(of: model.sidebar.selectedID) { _, _ in motion.showMachine(false, false) }
    }
}

/// What is over the thread. Each value is read only by what it changes.
@Observable
final class PanelMotion {
    let rows = MachineMotion()
    @ObservationIgnored var showThreads: (_ open: Bool) -> Void = { _ in }
    @ObservationIgnored var showMachine: (_ open: Bool, _ animated: Bool) -> Void = { _, _ in }

    /// On screen, from the first point of the way in to the last one out.
    var threadsVisible = false { didSet { updateDisplaced() } }
    var machineVisible = false { didSet { updateDisplaced() } }
    /// The machine's side is on screen, from when it settles open until it
    /// has gone. Only then does its live view attach. What it says never
    /// waits for this: that comes from the thread's state.
    var machineShown = false
    /// The user drives: a swipe does not lead away.
    @ObservationIgnored var isDriving = false

    /// Something is over the thread, or on its way: its text fields resign.
    /// Stored, so it changes once as that starts and once as it is over.
    /// Its few readers observe it here: in the environment, a change would
    /// visit every view in the thread.
    private(set) var mainPanelDisplaced = false

    private func updateDisplaced() {
        let displaced = threadsVisible || machineVisible
        if displaced != mainPanelDisplaced { mainPanelDisplaced = displaced }
    }

    /// Opens the machine's side: the screen, or a row.
    func openMachine(at row: MachineRow? = nil, whole: Bool = false) {
        if let row {
            rows.pick(row)
            rows.setWhole(whole)
        }
        showMachine(true, true)
    }
}

struct SettingsPresentation: Identifiable {
    var startPage: SettingsPage?
    let id = UUID()
}

/// The main panel's content: a thread or the new-thread screen.
/// Reads `model.thread` itself so what happens in it does not re-render the
/// navigator.
private struct MainPanel: View {
    let model: any AppModel
    let openGitHub: () -> Void
    @Environment(PanelMotion.self) private var motion

    var body: some View {
        let thread = model.thread
        ZStack {
            if let thread {
                ThreadView(
                    state: thread,
                    actions: model.threadActions,
                    tasks: model.taskActions,
                    openSidebar: { motion.showThreads(true) },
                    openMachine: { motion.openMachine(at: $0, whole: $1) }
                )
                .id(thread.id)
                .transition(PageChange())
            } else {
                NewThreadView(
                    state: model.newThread,
                    openSidebar: { motion.showThreads(true) },
                    selectThread: model.appActions.selectThread,
                    create: model.appActions.createThread,
                    linkGitHub: openGitHub
                )
                .transition(PageChange())
            }
        }
        .modifier(ThreadChange(id: thread?.id, motion: motion))
        .environment(model.liveWords)
    }
}

/// One page is gone before the next one comes: over each other, neither can
/// be read. Out of sight, the next one is there at once.
///
/// The page itself does not move. Its bars are where the other's were, and
/// what is on it rises by itself, inside its scroll view: one that comes to
/// rest at the screen's edge has its edge effect made anew, and until that
/// is there, what is under the header shows through it.
private struct PageChange: Transition {
    func body(content: Content, phase: TransitionPhase) -> some View {
        content.transaction { change in
            guard change.turnsPage else { return }
            change.animation = phase == .didDisappear ? Motion.swapOut : Motion.swapIn
        } body: {
            $0.opacity(phase.isIdentity ? 1 : 0)
        }
    }
}

private extension Transaction {
    /// One page gives way to another in sight. An animation would reach all
    /// that is on the new page, which lays itself out as it comes.
    @Entry var turnsPage = false
}

/// Another thread fades in, but for one picked behind the thread list: that
/// is in place already as the list clears. Apart from `MainPanel`, so a
/// moving panel does not evaluate the thread.
private struct ThreadChange: ViewModifier {
    let id: String?
    let motion: PanelMotion

    func body(content: Content) -> some View {
        content.transaction(value: id) { $0.turnsPage = !motion.mainPanelDisplaced }
    }
}

/// The machine of the open thread. It reads the thread here and hands on
/// only what is of its machine, so a streaming reply does not draw the side
/// again off screen.
private struct MachineHost: View {
    let model: any AppModel
    let motion: PanelMotion
    @State private var hands = TerminalHands()
    @State private var reading = WorkReading()

    var body: some View {
        FullScreenStage { size, insets, keyboard in
            if let thread = model.thread {
                // It keeps its whole height under the keyboard, and is told
                // how far that rises: only what has to make way does.
                let whole = CGSize(width: size.width, height: size.height + keyboard)
                MachineSide(
                    thread: read(thread), view: model.machineView, isShown: motion.machineShown, size: whole,
                    safeTop: insets.top, keyboard: keyboard, motion: motion, actions: actions
                )
                .equatable()
                .id(thread.id)
                .frame(width: whole.width, height: whole.height)
                .frame(height: size.height, alignment: .top)
            }
        }
        // The live view is asked for only while the side is shown, and
        // leaving hands back. Not animated: nothing it changes moves.
        .onChange(of: motion.machineShown) { _, shown in
            var change = Transaction()
            change.disablesAnimations = true
            withTransaction(change) { model.machineActions.panelVisible(shown) }
        }
    }

    private func read(_ thread: ThreadScreenState) -> MachineThread {
        MachineThread(
            id: thread.id, power: thread.power, tasks: thread.tasks,
            work: reading.work(
                now: motion.machineVisible ? thread.with(model.liveWords?.texts ?? [:]) : nil, of: thread.id),
            isBusy: thread.status?.isUnderWay == true)
    }

    private var actions: MachineSideActions {
        MachineSideActions(
            machine: model.machineActions, workspace: model.workspaceActions, tasks: model.taskActions,
            terminal: TerminalAccess(
                state: { model.terminal }, actions: model.terminalActions, pipe: model.terminalPipe, hands: hands),
            openTerminal: model.threadActions.openTerminal, pause: model.threadActions.pause,
            stopTurn: model.threadActions.abort)
    }
}

/// Reads the thread's log for its machine while that is in sight, and keeps
/// what it read last while it is not.
private final class WorkReading {
    private var threadID: String?
    private var reader = WorkReader()
    private var last = MachineWork()

    /// `thread` is nil while its machine is out of sight.
    func work(now thread: ThreadScreenState?, of id: String) -> MachineWork {
        if threadID != id { (threadID, reader, last) = (id, WorkReader(), MachineWork()) }
        if let thread { last = MachineWork(thread.entries, status: thread.status, words: reader.words(of:)) }
        return last
    }
}
