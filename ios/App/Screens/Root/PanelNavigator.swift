import SwiftUI
import UIKit

/// The three places, joined by drags:
///
/// - the thread list, a sidebar the main panel slides and scales away from
///   (drag right anywhere);
/// - the main panel: a thread, or the new-thread screen;
/// - the thread's machine (drag left in a thread; drag right in the machine
///   to come back).
///
/// Panels track the finger 1:1 and settle with velocity, on the navigation
/// curve, so a flick works as well as a full drag.
///
/// Where the panels are lives in `PanelMotion`, and only the modifiers that
/// move a panel read it (`SidebarSlide`, `MainPanelSlide`, `MachineSlide`,
/// the scrim and the list's rows). A drag therefore re-evaluates those
/// alone, 120 times a second: never this body, a panel's content, the
/// thread list's rows or the timeline (docs/ios-motion.md).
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
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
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
            let sidebarWidth = (width * Stage.sidebarFraction).rounded()
            // Not `model.thread`: reading it here would re-render the
            // navigator (and the sidebar) on every streamed character.
            let hasThread = model.sidebar.selectedID != nil

            ZStack(alignment: .topLeading) {
                // The backdrop every panel slides over. The thread list
                // sits directly on it.
                Palette.backdrop

                SidebarView(
                    state: model.sidebar,
                    motion: motion,
                    select: { id in
                        model.appActions.selectThread(id)
                        settle(sidebar: 0)
                    },
                    newThread: {
                        model.appActions.newThread()
                        settle(sidebar: 0)
                    },
                    archive: model.appActions.archive,
                    delete: model.appActions.delete,
                    openSettings: {
                        model.appActions.openSettings()
                        settingsSheet = SettingsPresentation(startPage: nil)
                    }
                )
                .safeAreaPadding(panelInsets)
                .frame(width: sidebarWidth)
                .modifier(SidebarSlide(motion: motion, width: sidebarWidth))

                mainPanel(size: size, insets: panelInsets, sidebarWidth: sidebarWidth)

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
                    shouldBegin: { direction in begin(direction: direction, hasThread: hasThread) },
                    onChanged: { t in track(t, width: width, sidebarWidth: sidebarWidth) },
                    onEnded: { t, v in end(velocity: v, width: width, sidebarWidth: sidebarWidth) }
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
        }
        .sheet(item: $settingsSheet) { presentation in
            SettingsSheet(state: model.settings, actions: model.settingsActions, signOut: {
                settingsSheet = nil
                model.appActions.signOut()
            }, startPage: presentation.startPage)
        }
    }

    // MARK: The main panel

    /// The main panel is one card: its surface, its content and the scrim
    /// over it share one shape and move together. Its content keeps the
    /// screen's safe areas wherever the card is (see `FullScreenStage`).
    private func mainPanel(size: CGSize, insets: EdgeInsets, sidebarWidth: CGFloat) -> some View {
        ZStack {
            Palette.background
            MainPanel(
                model: model,
                openSidebar: { settle(sidebar: 1) },
                openMachine: {
                    model.threadActions.openMachine()
                    settle(machine: 1)
                },
                decisionSheetUp: $decisionSheetUp,
                openGitHub: {
                    model.appActions.openSettings()
                    settingsSheet = SettingsPresentation(startPage: .github)
                }
            )
            .safeAreaPadding(insets)
            .modifier(Displaced(motion: motion))
            SidebarScrim(motion: motion) { settle(sidebar: 0) }
        }
        .modifier(MainPanelSlide(motion: motion, size: size, insets: insets, sidebarWidth: sidebarWidth))
    }

    // MARK: Dragging

    private func begin(direction: CGFloat, hasThread: Bool) -> Bool {
        // Over the decision sheet only the machine panel, if it is out,
        // follows a drag.
        guard !decisionSheetUp || motion.machine > 0 else { return false }
        dismissKeyboard()
        if motion.machine > 0 {
            motion.drag = PanelMotion.Drag(mode: .machine, start: motion.machine)
        } else if motion.sidebar > 0 {
            motion.drag = PanelMotion.Drag(mode: .sidebar, start: motion.sidebar)
        } else if direction > 0 {
            motion.drag = PanelMotion.Drag(mode: .sidebar, start: 0)
        } else if hasThread {
            motion.drag = PanelMotion.Drag(mode: .machine, start: 0)
        } else {
            return false
        }
        // Until the settle that ends the drag takes over.
        FullFrameRate.shared.hold()
        return true
    }

    private func track(_ translation: CGFloat, width: CGFloat, sidebarWidth: CGFloat) {
        guard let drag = motion.drag else { return }
        var t = Transaction()
        t.disablesAnimations = true
        withTransaction(t) {
            switch drag.mode {
            case .sidebar: motion.sidebar = clamp(drag.start + translation / sidebarWidth)
            case .machine: motion.machine = clamp(drag.start - translation / width)
            }
        }
    }

    private func end(velocity: CGFloat, width: CGFloat, sidebarWidth: CGFloat) {
        guard let session = motion.drag else { return }
        motion.drag = nil
        defer { FullFrameRate.shared.release() }
        // The prototype's threshold: 0.35 px/ms.
        let flick: CGFloat = 350
        switch session.mode {
        case .sidebar:
            let open = velocity > flick ? true : velocity < -flick ? false : motion.sidebar > 0.5
            settle(sidebar: open ? 1 : 0, velocity: velocity, span: sidebarWidth)
        case .machine:
            let open = velocity < -flick ? true : velocity > flick ? false : motion.machine > 0.5
            settle(machine: open ? 1 : 0, velocity: -velocity, span: width)
        }
    }

    /// Settles on the navigation curve. A flick shortens the curve so it
    /// starts at the finger's speed (never longer than 500 ms).
    private func settle(sidebar target: CGFloat, velocity: CGFloat = 0, span: CGFloat = 320) {
        if target > 0 { dismissKeyboard() }
        let animation = settleAnimation(from: motion.sidebar, to: target, velocity: velocity, span: span)
        FullFrameRate.shared.hold()
        withAnimation(animation) {
            motion.sidebar = target
        } completion: {
            FullFrameRate.shared.release()
        }
    }

    private func settle(machine target: CGFloat, velocity: CGFloat = 0, span: CGFloat = 400) {
        if target > 0 { dismissKeyboard() }
        // Opening, it attaches as the panel arrives; closing, it stays
        // attached until the panel is out of sight.
        if target == 1 { machineShown = true }
        let animation = settleAnimation(from: motion.machine, to: target, velocity: velocity, span: span)
        FullFrameRate.shared.hold()
        withAnimation(animation) {
            motion.machine = target
        } completion: {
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

/// Where the panels are, and the drag moving them.
///
/// Its own observable, read only by what moves, so that a drag invalidates
/// the transforms alone and not the views whose content they move.
@Observable
final class PanelMotion {
    /// 0 closed … 1 open.
    var sidebar: CGFloat = 0
    /// 0 closed … 1 open.
    var machine: CGFloat = 0
    /// The drag in progress.
    var drag: Drag?

    struct Drag {
        enum Mode { case sidebar, machine }
        var mode: Mode
        var start: CGFloat
    }
}

/// How the panels sit and move against each other.
private enum Stage {
    /// The thread list's share of the screen's width.
    static let sidebarFraction: CGFloat = 0.815
    /// The list slides in a little behind the main panel rather than with it.
    static let sidebarParallax: CGFloat = 0.3
    /// How much the main panel shrinks behind the list, and behind the machine.
    static let sidebarRecede: CGFloat = 0.04
    static let machineRecede: CGFloat = 0.03
    /// How far the main panel slides left under the machine.
    static let machineShift: CGFloat = 110
    /// The gap that keeps the machine's shadow off screen while it is away.
    static let machineGap: CGFloat = 40
}

// MARK: What moves

/// The thread list, sliding in a little behind the main panel.
private struct SidebarSlide: ViewModifier {
    let motion: PanelMotion
    let width: CGFloat

    func body(content: Content) -> some View {
        let progress = motion.sidebar
        content
            .offset(x: (progress - 1) * width * Stage.sidebarParallax)
            // Closed, it is not drawn: the main panel's rounded corners
            // would show slivers of it.
            .opacity(progress > 0 ? 1 : 0)
            .accessibilityHidden(progress < 0.5)
    }
}

/// The main panel's card: its corners, its shadow, and how it slides and
/// recedes from the thread list or the machine.
private struct MainPanelSlide: ViewModifier {
    let motion: PanelMotion
    let size: CGSize
    let insets: EdgeInsets
    let sidebarWidth: CGFloat

    func body(content: Content) -> some View {
        let sidebar = motion.sidebar, machine = motion.machine
        let away = min(1, (sidebar + machine) * 4)
        // At rest the card fills the screen, whose own corners round it, and
        // over the keyboard its bottom corners must stay square: it is not
        // clipped at all. Moved, it rounds from the display's corners to a
        // sheet's. A plain rounded rectangle, all corners alike, is a clip
        // Core Animation does without drawing the panel off screen.
        let radius = away == 0 ? 0 : Radius.display - (Radius.display - Radius.sheet) * away
        // The panel recedes about its header's row, so its header controls
        // stay level with the thread list's while the list is open.
        let headerRow = insets.top + Layout.edgeVertical + Layout.tapTarget / 2
        let anchor = UnitPoint(x: machine > 0 ? 0.5 : 0, y: size.height > 0 ? headerRow / size.height : 0)
        content
            .clipShape(.rect(cornerRadius: radius, style: .continuous))
            .background { PanelShadow(radius: radius, strength: sidebar > 0 ? 1 : 0) }
            .scaleEffect(1 - sidebar * Stage.sidebarRecede - machine * Stage.machineRecede, anchor: anchor)
            .offset(x: sidebar * sidebarWidth - machine * Stage.machineShift)
            .accessibilityHidden(sidebar > 0.5 || machine > 0.5)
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
            .accessibilityHidden(machine < 0.5)
    }
}

/// The main panel's content, while the panel is moved: it takes no taps (a
/// tap meant for the sliding sidebar must not land on a composer) and its
/// fields give up the keyboard. Both change once a drag starts and once
/// the panel is back, not on every frame between.
private struct Displaced: ViewModifier {
    let motion: PanelMotion

    func body(content: Content) -> some View {
        let displaced = motion.sidebar > 0 || motion.machine > 0
        content
            .allowsHitTesting(!displaced)
            .environment(\.mainPanelDisplaced, displaced)
    }
}

/// The scrim over the main panel while the thread list is out: tap to
/// close it. Its colour fades in from nothing, so a clear layer with a
/// shape takes the taps.
private struct SidebarScrim: View {
    let motion: PanelMotion
    let close: () -> Void

    var body: some View {
        let progress = motion.sidebar
        ZStack {
            Palette.scrim
                .opacity(progress)
                .allowsHitTesting(false)
            Color.clear
                .contentShape(.rect)
                .allowsHitTesting(progress > 0)
                .onTapGesture(perform: close)
                .accessibilityAddTraits(.isButton)
                .accessibilityLabel("Close threads")
                .accessibilityHidden(progress < 0.5)
        }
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
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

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
                .transition(
                    .asymmetric(
                        insertion: .opacity.combined(with: .offset(y: 30))
                            .animation(Motion.navigation(reduced: reduceMotion, duration: 0.6).delay(0.1)),
                        removal: .opacity.animation(.easeOut(duration: 0.3))
                    )
                )
            } else {
                NewThreadView(
                    state: model.newThread,
                    openSidebar: openSidebar,
                    selectThread: model.appActions.selectThread,
                    create: model.appActions.createThread,
                    linkGitHub: openGitHub
                )
                .transition(
                    .asymmetric(
                        insertion: .opacity.combined(with: .scale(scale: 0.97)).combined(with: .offset(y: -20))
                            .animation(Motion.navigation(reduced: reduceMotion, duration: 0.6)),
                        removal: .opacity.combined(with: .scale(scale: 0.97)).combined(with: .offset(y: -20))
                            .animation(.easeOut(duration: 0.35))
                    )
                )
            }
        }
        .animation(Motion.navigation(reduced: reduceMotion, duration: 0.6), value: thread?.id)
    }
}

/// The machine panel for the open thread.
private struct MachineHost: View {
    let model: any AppModel
    let visible: Bool
    let keyboard: CGFloat
    let close: () -> Void
    @State private var remote = LiveViewRemote()
    @State private var pageState: LiveViewRemote.PageState = .loading
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        if let thread = model.thread {
            let view = model.machineView
            MachinePanel(
                state: thread.machine, view: view, actions: model.machineActions, close: close,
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

extension EnvironmentValues {
    /// The sidebar or the machine panel is opening or open: the main
    /// panel's text fields resign.
    @Entry var mainPanelDisplaced = false
}
