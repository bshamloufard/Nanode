import SwiftUI
import UIKit

/// The thread and the machine are SwiftUI's, on one stage. The thread list
/// moves over that stage in UIKit, with its own gesture and animation.
struct PanelNavigator: View {
    let model: any AppModel

    @State private var motion = PanelMotion()
    /// The machine panel is on screen: from when it settles open until it
    /// has gone, close animation included. Only then do its live view and
    /// terminal attach. What it says never waits for this: that comes from
    /// the thread's state, so it is the same while it is dragged in and out.
    @State private var machineShown = false
    @State private var decisionSheetUp = false
    /// The settings sheet, and the page it opens on.
    @State private var settingsSheet: SettingsPresentation?
    @State private var githubSheet = false
    @State private var pendingDelete: ThreadRowState?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        SidebarHost(
            state: model.sidebar,
            motion: motion,
            canOpen: { !decisionSheetUp && motion.machine == 0 && !motion.moving },
            actions: model.appActions,
            openSettings: {
                model.appActions.openSettings()
                settingsSheet = SettingsPresentation(startPage: nil)
            },
            confirmDelete: { pendingDelete = $0 }
        ) {
            panels
                .environment(motion)
                .environment(\.scenePhase, scenePhase)
                .tint(Palette.text)
                .appTextSizes()
                .scrollEdgeEffectStyle(.soft, for: .all)
        }
        .ignoresSafeArea()
        .alert(
            "Delete this thread?",
            isPresented: Binding(get: { pendingDelete != nil }, set: { if !$0 { pendingDelete = nil } }),
            presenting: pendingDelete
        ) { row in
            Button("Delete", role: .destructive) { model.appActions.delete(row.id) }
            Button("Cancel", role: .cancel) {}
        } message: { row in
            Text("“\(row.title)” and its machine will be deleted. This cannot be undone.")
        }
        // A recording opens in the system player alone; everything else in
        // the viewer. Never both, so one presentation comes and goes.
        .fullScreenCover(item: Binding(
            get: { model.artifactViewer.flatMap { $0.opensInPlayer ? nil : $0 } },
            set: { if $0 == nil { model.artifactActions.close() } }
        )) { viewer in
            ArtifactViewer(state: viewer, close: model.artifactActions.close)
        }
        .background {
            ArtifactVideoPlayer(
                state: { model.artifactViewer.flatMap { $0.opensInPlayer ? $0 : nil } },
                close: model.artifactActions.close)
            .accessibilityHidden(true)
        }
        .task {
            // The demo's machine scenes open the panel at launch.
            if DemoLaunch.opensMachine { settle(machine: 1) }
            if DemoLaunch.settings.open {
                settingsSheet = SettingsPresentation(startPage: DemoLaunch.settings.page)
            }
            githubSheet = DemoLaunch.opensGitHub
        }
        .sheet(item: $settingsSheet) { presentation in
            SettingsSheet(state: model.settings, actions: model.settingsActions, signOut: {
                settingsSheet = nil
                model.appActions.signOut()
            }, startPage: presentation.startPage)
        }
        .sheet(isPresented: $githubSheet) {
            GitHubSheet(state: model.settings.github, actions: model.settingsActions.github)
        }
    }

    private var panels: some View {
        FullScreenStage { size, insets, keyboard in
            let width = size.width
            let keyboardUp = keyboard > 1
            // A panel that ends where the stage does ends on the keyboard
            // while it is up: the home indicator's inset is under the
            // keyboard, and kept, it would hold the panel's bottom bars a
            // home indicator's height above the keys.
            let panelInsets = EdgeInsets(
                top: insets.top, leading: insets.leading,
                bottom: keyboardUp ? 0 : insets.bottom, trailing: insets.trailing)
            let hasThread = model.sidebar.selectedID != nil

            ZStack(alignment: .topLeading) {
                Palette.backdrop
                mainPanel(size: size, insets: panelInsets)

                if hasThread {
                    // The machine panel keeps its whole height under the
                    // keyboard, which rises over its lower half: it is told
                    // how far, and nothing in it moves.
                    MachineHost(
                        model: model, visible: machineShown, keyboard: max(0, keyboard - insets.bottom),
                        close: { settle(machine: 0) })
                        .safeAreaPadding(insets)
                        .frame(width: width, height: size.height + keyboard)
                        .ignoresSafeArea(.keyboard)
                        .clipShape(.rect(cornerRadius: Radius.display, style: .continuous))
                        // In the layout it is the stage's height, or the
                        // panels beside it would be laid out as tall as
                        // it is, their composers under the keyboard.
                        .frame(height: size.height, alignment: .top)
                        .modifier(MachineSlide(motion: motion, width: width))
                }
            }
            .gesture(
                HorizontalPan(
                    shouldBegin: { direction in
                        !motion.sidebarVisible && (motion.machine > 0 || (direction < 0 && hasThread && !decisionSheetUp))
                    },
                    onBegan: beginMachineDrag,
                    onChanged: { t in track(t, width: width) },
                    onEnded: { _, v in end(velocity: v, width: width) }
                )
            )
            .onChange(of: hasThread) { _, has in
                if !has { closeMachineAtOnce() }
            }
            // Another thread (from the list or a push): the machine panel
            // belongs to the old one and closes.
            .onChange(of: model.sidebar.selectedID) { _, _ in
                if motion.machine > 0 { closeMachineAtOnce() }
            }
            // The live view is asked for only while the panel is shown, and
            // leaving hands back. Not animated: nothing it changes moves.
            .onChange(of: machineShown) { _, shown in
                var t = Transaction()
                t.disablesAnimations = true
                withTransaction(t) { model.machineActions.panelVisible(shown) }
            }
        }
    }

    // MARK: The main panel

    /// The main panel is one card: its surface and its content share one
    /// shape and move together. Its content keeps the screen's safe areas
    /// wherever the card is (see `FullScreenStage`).
    private func mainPanel(size: CGSize, insets: EdgeInsets) -> some View {
        ZStack {
            Palette.background
            MainPanel(
                model: model,
                openSidebar: { motion.sidebar?.setOpen(true) },
                openMachine: {
                    model.threadActions.openMachine()
                    settle(machine: 1)
                },
                decisionSheetUp: $decisionSheetUp,
                openGitHub: { githubSheet = true }
            )
            .safeAreaPadding(insets)
            .modifier(Displaced(motion: motion))
        }
        .modifier(MainPanelSlide(motion: motion, size: size, insets: insets))
    }

    // MARK: Machine gestures

    private func beginMachineDrag() {
        dismissKeyboard()
        motion.dragStart = motion.machine
        FullFrameRate.shared.hold()
    }

    private func track(_ translation: CGFloat, width: CGFloat) {
        guard let start = motion.dragStart, width > 0 else { return }
        var t = Transaction()
        t.disablesAnimations = true
        withTransaction(t) {
            motion.machine = clamp(start - translation / width)
        }
    }

    private func end(velocity: CGFloat, width: CGFloat) {
        guard let start = motion.dragStart else { return }
        motion.dragStart = nil
        defer { FullFrameRate.shared.release() }
        // The machine commits on a flick or a fifth of its width.
        let open = abs(velocity) > 80 ? velocity < 0 : motion.machine > (start < 0.5 ? 0.2 : 0.8)
        settle(machine: open ? 1 : 0, velocity: -velocity, span: width)
    }

    private func settle(machine target: CGFloat, velocity: CGFloat = 0, span: CGFloat = 400) {
        if target > 0 { dismissKeyboard() }
        // Opening, it attaches as the panel arrives; closing, it stays
        // attached until the panel is out of sight.
        if target == 1 { machineShown = true }
        let animation = settleAnimation(from: motion.machine, to: target, velocity: velocity, span: span)
        FullFrameRate.shared.hold()
        motion.settling += 1
        withAnimation(animation) {
            motion.machine = target
        } completion: {
            motion.settling -= 1
            FullFrameRate.shared.release()
            if motion.machine == 0 { machineShown = false }
        }
    }

    private func closeMachineAtOnce() {
        motion.machine = 0
        machineShown = false
    }

    private func settleAnimation(from: CGFloat, to: CGFloat, velocity: CGFloat, span: CGFloat) -> Animation {
        guard !reduceMotion else { return Motion.navigation(reduced: true) }
        let distance = abs(to - from) * span
        let towardTarget = (to - from) * velocity > 0
        guard towardTarget, abs(velocity) > 1, distance > 1 else { return Motion.navigation() }
        let duration = Motion.navInitialSlope * distance / abs(velocity)
        return Motion.navigation(duration: min(Motion.navDuration, max(0.22, duration)))
    }

    private func clamp(_ v: CGFloat) -> CGFloat { min(1, max(0, v)) }

    private func dismissKeyboard() {
        UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
    }
}

/// Where the panels are. Each value is read only by what it moves or
/// changes, so a frame of motion costs that view and nothing else.
@Observable
final class PanelMotion {
    @ObservationIgnored weak var sidebar: SidebarTransition?
    /// SwiftUI needs only the sidebar's visibility, never its position.
    var sidebarVisible = false { didSet { updateDisplaced() } }
    var machine: CGFloat = 0 { didSet { updateDisplaced() } }
    var dragStart: CGFloat? { didSet { updateDisplaced() } }
    var settling = 0 { didSet { updateDisplaced() } }
    var moving: Bool { dragStart != nil || settling > 0 }

    /// The thread list or the machine panel is opening or open: the main
    /// panel takes no taps and its text fields resign. Stored, so it
    /// changes once as a drag starts and once when the panel is back, not
    /// on every frame between. Its few readers observe it here: in the
    /// environment, a change would visit every view in the thread.
    private(set) var mainPanelDisplaced = false

    private func updateDisplaced() {
        let displaced = sidebarVisible || machine > 0 || moving
        if displaced != mainPanelDisplaced { mainPanelDisplaced = displaced }
    }
}

private enum Stage {
    /// How much the main panel shrinks behind the machine.
    static let machineRecede: CGFloat = 0.03
    /// How far the main panel slides left under the machine.
    static let machineShift: CGFloat = 110
    /// The gap that keeps the machine's shadow off screen while it is away.
    static let machineGap: CGFloat = 40
}

// MARK: What moves

/// The main panel's card: its corners, and how it recedes and slides under
/// the machine.
private struct MainPanelSlide: ViewModifier {
    let motion: PanelMotion
    let size: CGSize
    let insets: EdgeInsets

    func body(content: Content) -> some View {
        let machine = motion.machine
        // At rest the card fills the screen, whose own corners round it, and
        // over the keyboard its bottom corners must stay square: it is not
        // clipped at all. Moved, it rounds from the display's corners to a
        // sheet's. A plain rounded rectangle, all corners alike, is a clip
        // Core Animation does without drawing the panel off screen.
        let away = min(1, machine * 4)
        let radius = away == 0 ? 0 : Radius.display - (Radius.display - Radius.sheet) * away
        // It recedes about its header's row, so its header stays level.
        let headerRow = insets.top + Layout.edgeVertical + Layout.tapTarget / 2
        let anchor = UnitPoint(x: 0.5, y: size.height > 0 ? headerRow / size.height : 0)
        content
            .clipShape(.rect(cornerRadius: radius, style: .continuous))
            .scaleEffect(1 - machine * Stage.machineRecede, anchor: anchor)
            .offset(x: -machine * Stage.machineShift)
            .accessibilityHidden(machine > 0.5)
    }
}

/// The machine panel, sliding in from the right edge over the main panel.
private struct MachineSlide: ViewModifier {
    let motion: PanelMotion
    let width: CGFloat

    func body(content: Content) -> some View {
        let machine = motion.machine
        content
            .background { PanelShadow(radius: Radius.display, strength: machine > 0 ? 1 : 0) }
            .offset(x: (1 - machine) * (width + Stage.machineGap))
            .allowsHitTesting(!motion.moving)
            .accessibilityHidden(machine < 0.5)
    }
}

/// The main panel takes no taps while it is moved: one meant for the
/// machine sliding over it must not land on the composer.
private struct Displaced: ViewModifier {
    let motion: PanelMotion

    func body(content: Content) -> some View {
        content.allowsHitTesting(!motion.mainPanelDisplaced)
    }
}

struct SettingsPresentation: Identifiable {
    var startPage: SettingsPage?
    let id = UUID()
}

/// The main panel's content: a thread or the new-thread screen.
/// Reads `model.thread` itself so streaming does not re-render the navigator.
private struct MainPanel: View {
    let model: any AppModel
    let openSidebar: () -> Void
    let openMachine: () -> Void
    @Binding var decisionSheetUp: Bool
    let openGitHub: () -> Void
    @Environment(PanelMotion.self) private var motion

    var body: some View {
        let thread = model.thread
        ZStack {
            if let thread {
                ThreadView(
                    state: thread,
                    actions: model.threadActions,
                    workspace: model.workspaceActions,
                    tasks: model.taskActions,
                    openSidebar: openSidebar,
                    openMachine: openMachine,
                    sheetUp: $decisionSheetUp
                )
                .id(thread.id)
                .transition(PageChange())
            } else {
                NewThreadView(
                    state: model.newThread,
                    openSidebar: openSidebar,
                    selectThread: model.appActions.selectThread,
                    create: model.appActions.createThread,
                    linkGitHub: openGitHub
                )
                .transition(PageChange())
            }
        }
        .modifier(ThreadChange(id: thread?.id, motion: motion))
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

/// The machine panel for the open thread. It reads the thread here and
/// hands on only its machine, so a streaming reply does not draw the panel
/// again off screen.
private struct MachineHost: View {
    let model: any AppModel
    let visible: Bool
    let keyboard: CGFloat
    let close: () -> Void

    var body: some View {
        if let machine = model.thread?.machine {
            ThreadMachine(model: model, machine: machine, visible: visible, keyboard: keyboard, close: close)
                .equatable()
        }
    }
}

private struct ThreadMachine: View, Equatable {
    let model: any AppModel
    let machine: MachineState
    let visible: Bool
    let keyboard: CGFloat
    let close: () -> Void
    @State private var remote = LiveViewRemote()
    @State private var pageState: LiveViewRemote.PageState = .loading
    @Environment(\.scenePhase) private var scenePhase

    /// The model is the app's one; what is read of it here is observed.
    nonisolated static func == (a: ThreadMachine, b: ThreadMachine) -> Bool {
        a.machine == b.machine && a.visible == b.visible && a.keyboard == b.keyboard
    }

    var body: some View {
        let view = model.machineView
        MachinePanel(
            state: machine, view: view, actions: model.machineActions, close: close,
            visible: visible, remote: remote, screenConnected: screenConnected(view), keyboard: keyboard
        ) { stage in
            MachineScreen(
                view: view, stage: stage, remote: remote, pageState: $pageState,
                retry: model.machineActions.retry, wake: model.machineActions.wake)
        } terminal: { inFront in
            TerminalPane(
                state: model.terminal, actions: model.terminalActions, pipe: model.terminalPipe,
                onScreen: visible && scenePhase == .active, inFront: inFront)
        }
    }

    /// Whether the screen can take control: the page is connected (or the
    /// demo's sample is showing).
    private func screenConnected(_ view: MachineViewState) -> Bool {
        switch view.phase {
        case .showing: pageState == .ready
        case .sample: true
        default: false
        }
    }
}

/// The screen area: the live page or the demo's sample, seen through the
/// panel's camera, or what is said when there is nothing to show.
private struct MachineScreen: View {
    let view: MachineViewState
    let stage: ScreenStage
    let remote: LiveViewRemote
    @Binding var pageState: LiveViewRemote.PageState
    let retry: () -> Void
    let wake: () -> Void

    var body: some View {
        switch view.phase {
        case .showing(let page):
            ZStack {
                camera {
                    LiveViewScreen(page: page, interactive: view.userInControl && pageState == .ready, remote: remote,
                                   onState: { state in pageState = state })
                        .id(page.id)
                }
                switch pageState {
                case .ready:
                    EmptyView()
                case .loading:
                    message(.loading).allowsHitTesting(false)
                case .failed:
                    message(.error("The screen stopped answering"))
                case .disconnected:
                    // noVNC's own overlay is hidden; nothing to do but wait or leave.
                    message(.unavailable, allowsRetry: false)
                }
            }
            .onChange(of: page.id) { _, _ in pageState = .loading }
        case .sample:
            camera { SampleMachineScreen() }
        default:
            message(view.phase)
        }
    }

    private func camera(@ViewBuilder _ content: @escaping () -> some View) -> some View {
        CameraStage(camera: stage.camera, gestures: !stage.isTile, tap: stage.tap, pointer: stage.pointer,
                    content: content)
    }

    /// What the frame says in place of the screen. A tile has no room for
    /// words: it is the frame's grey, and the terminal says the rest.
    @ViewBuilder
    private func message(_ phase: LiveViewPhase, allowsRetry: Bool = true) -> some View {
        if stage.isTile {
            Palette.card
        } else {
            MachineScreenMessage(phase: phase, retry: retry, allowsRetry: allowsRetry, wake: wake)
        }
    }
}
