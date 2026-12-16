import SwiftUI
import UIKit

/// The three places, joined by drags:
///
/// - the thread list, over the main panel (drag right anywhere; drag left
///   to come back): first the panel goes out of focus where it is, the
///   left edge most, then the list appears and slides in over it with the
///   finger. Closing runs the same steps backwards;
/// - the main panel: a thread, or the new-thread screen;
/// - the thread's machine (drag left in a thread; drag right in the machine
///   to come back).
///
/// Panels track the finger and settle when it lets go: the list always over
/// its own whole curve, the machine on the navigation curve from the
/// finger's speed, so a flick works as well as a full drag.
///
/// Where the panels are lives in `PanelMotion`, and only the modifiers that
/// move a panel read it (`SidebarHaze`, `SidebarFocus`, `MainPanelSlide`,
/// `MachineSlide`, `Displaced`, and the list's own `ListArrival` and
/// `BottomRowArrival`). A drag therefore re-evaluates those alone, 120
/// times a second: never this body, a panel's content, the thread list's
/// rows or the timeline (docs/ios-motion.md).
struct PanelNavigator: View {
    let model: any AppModel

    @State private var motion = PanelMotion()
    @State private var sidebarSettle = SidebarSettle()
    /// The machine panel is on screen: from when it settles open until it
    /// has gone, close animation included. Only then do its live view and
    /// terminal attach. What it says never waits for this: that comes from
    /// the thread's state, so it is the same while it is dragged in and out.
    @State private var machineShown = false
    @State private var decisionSheetUp = false
    /// The settings sheet, and the page it opens on.
    @State private var settingsSheet: SettingsPresentation?
    @State private var githubSheet = false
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
            let travel = width * Stage.sidebarTravel
            // Not `model.thread`: reading it here would re-render the
            // navigator (and the sidebar) on every streamed character.
            let hasThread = model.sidebar.selectedID != nil

            ZStack(alignment: .topLeading) {
                // The backdrop every panel moves over.
                Palette.backdrop

                mainPanel(size: size, insets: panelInsets)

                SidebarHaze(motion: motion)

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
                    },
                    openGitHub: { githubSheet = true }
                )
                .safeAreaPadding(panelInsets)
                .modifier(SidebarFocus(motion: motion) { settle(sidebar: 0) })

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
                    shouldBegin: { direction in dragMode(direction: direction, hasThread: hasThread) != nil },
                    onBegan: { direction in
                        if let mode = dragMode(direction: direction, hasThread: hasThread) { begin(mode) }
                    },
                    onChanged: { t in track(t, width: width, travel: travel) },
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

    // MARK: The main panel

    /// The main panel is one card: its surface and its content share one
    /// shape and move together. Its content keeps the screen's safe areas
    /// wherever the card is (see `FullScreenStage`).
    private func mainPanel(size: CGSize, insets: EdgeInsets) -> some View {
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
                openGitHub: { githubSheet = true }
            )
            .safeAreaPadding(insets)
            .modifier(Displaced(motion: motion))
        }
        .modifier(MainPanelSlide(motion: motion, size: size, insets: insets))
    }

    // MARK: Dragging

    /// Which panel a sideways drag would move, if any.
    private func dragMode(direction: CGFloat, hasThread: Bool) -> PanelMotion.Drag.Mode? {
        // Over the decision sheet only the machine panel, if it is out,
        // follows a drag.
        guard !decisionSheetUp || motion.machine > 0 else { return nil }
        if motion.machine > 0 { return .machine }
        if motion.sidebar > 0 || direction > 0 { return .sidebar }
        return hasThread ? .machine : nil
    }

    /// Only once the drag has really started: asked first, the pan can
    /// still lose the touch to another gesture and never end, which would
    /// leave the panels marked moving and every touch held off.
    private func begin(_ mode: PanelMotion.Drag.Mode) {
        dismissKeyboard()
        if mode == .sidebar { sidebarSettle.stop() }
        let start = mode == .sidebar ? motion.sidebar : motion.machine
        motion.drag = PanelMotion.Drag(mode: mode, start: start)
        // Until the settle that ends the drag takes over.
        FullFrameRate.shared.hold()
    }

    private func track(_ translation: CGFloat, width: CGFloat, travel: CGFloat) {
        guard let drag = motion.drag else { return }
        unanimated {
            switch drag.mode {
            case .sidebar: motion.sidebar = clamp(drag.start + translation / travel)
            case .machine: motion.machine = clamp(drag.start - translation / width)
            }
        }
    }

    private func unanimated(_ change: () -> Void) {
        var t = Transaction()
        t.disablesAnimations = true
        withTransaction(t, change)
    }

    private func end(velocity: CGFloat, width: CGFloat) {
        guard let session = motion.drag else { return }
        motion.drag = nil
        defer { FullFrameRate.shared.release() }
        switch session.mode {
        case .sidebar:
            let open = opens(motion.sidebar, from: session.start, velocity: velocity)
            settle(sidebar: open ? 1 : 0, velocity: velocity / (width * Stage.sidebarTravel))
        case .machine:
            let open = opens(motion.machine, from: session.start, velocity: -velocity)
            settle(machine: open ? 1 : 0, velocity: -velocity, span: width)
        }
    }

    /// Where a released panel goes: the way the finger was moving, or, let
    /// go still, the other end once it has come `Stage.commit` of the way.
    private func opens(_ progress: CGFloat, from start: CGFloat, velocity: CGFloat) -> Bool {
        if abs(velocity) > Stage.flick { return velocity > 0 }
        return start < 0.5 ? progress > Stage.commit : progress > 1 - Stage.commit
    }

    /// The list settles over one length however it was let go, so an
    /// opening or a closing always plays whole, its blur and its list in
    /// turn, leaving at the finger's speed. It is played frame by frame
    /// through the same values a drag sets: a SwiftUI animation would ease
    /// the list's offset but hand the blur, a UIKit view, its end value at
    /// once.
    ///
    /// `velocity` is the finger's, in progress (0 to 1) a second.
    private func settle(sidebar target: CGFloat, velocity: CGFloat = 0) {
        if target > 0 { dismissKeyboard() }
        motion.sidebarTarget = target
        let opening = target > motion.sidebar
        let duration = reduceMotion ? Motion.reducedDuration : Motion.sidebarDuration(opening: opening)
        let distance = abs(target - motion.sidebar)
        // A finger going the other way, or a tap, leaves it at the curve's
        // own pace.
        let toward = (target - motion.sidebar) * velocity > 0
        let speed = toward && distance > 0 ? abs(velocity) * duration / distance : 0
        sidebarSettle.run(
            from: motion.sidebar, to: target, duration: duration,
            curve: Motion.sidebarCurve(startSpeed: speed, opening: opening),
            apply: { value in unanimated { motion.sidebar = value } })
    }

    /// The machine settles on the navigation curve, shortened by a flick so
    /// it starts at the finger's speed (never longer than 500 ms).
    private func settle(machine target: CGFloat, velocity: CGFloat = 0, span: CGFloat = 400) {
        if target > 0 { dismissKeyboard() }
        // Opening, it attaches as the panel arrives; closing, it stays
        // attached until the panel is out of sight.
        if target == 1 { machineShown = true }
        let animation = settleAnimation(from: motion.machine, to: target, velocity: velocity, span: span)
        FullFrameRate.shared.hold()
        motion.machineSettles += 1
        withAnimation(animation) {
            motion.machine = target
        } completion: {
            motion.machineSettles -= 1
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

/// Plays the list's settle on its curve (`Motion.sidebarCurve`), one value
/// a frame, at the display's full rate (as `FullFrameRate` asks for it).
@MainActor
private final class SidebarSettle {
    private var link: CADisplayLink?
    private var from: CGFloat = 0
    private var to: CGFloat = 0
    private var start: CFTimeInterval = 0
    private var duration: CFTimeInterval = 0
    private var curve = UnitCurve.linear
    private var apply: (CGFloat) -> Void = { _ in }

    func run(
        from: CGFloat, to: CGFloat, duration: Double, curve: UnitCurve,
        apply: @escaping (CGFloat) -> Void
    ) {
        stop()
        (self.from, self.to, self.duration, self.curve) = (from, to, duration, curve)
        self.apply = apply
        start = CACurrentMediaTime()
        let link = CADisplayLink(target: self, selector: #selector(tick))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 80, maximum: 120, preferred: 120)
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    /// Ends the settle where it is (a finger took the panel, or it arrived).
    func stop() {
        link?.invalidate()
        link = nil
    }

    @objc private func tick(_ link: CADisplayLink) {
        let t = min(1, (link.targetTimestamp - start) / duration)
        // Exactly the target at the end: the curve can land a hair short,
        // and a list a hair open still holds the panel's touches.
        apply(t < 1 ? from + (to - from) * CGFloat(curve.value(at: t)) : to)
        if t >= 1 { stop() }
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
    /// The end the thread list is at or settling to: 0 or 1.
    var sidebarTarget: CGFloat = 0
    /// 0 closed … 1 open. Settling, it is already the end: SwiftUI animates
    /// the way there, so its settles are counted.
    var machine: CGFloat = 0
    var machineSettles = 0
    /// The drag in progress.
    var drag: Drag?

    /// Between rest points, a drag or a settle: nothing but the panels
    /// takes a touch, so the motion runs whole.
    ///
    /// The list is settling while it is not at its target. That is read off
    /// where it is, never kept beside it: arriving is then one change. Kept
    /// as a second one, made after the last position, the main panel redrew
    /// between the two, read "still moving", was not told otherwise, and
    /// took no touch until a panel next moved.
    var moving: Bool { drag != nil || sidebar != sidebarTarget || machineSettles > 0 }

    struct Drag {
        enum Mode { case sidebar, machine }
        var mode: Mode
        var start: CGFloat
    }

    // MARK: The thread list's opening, in turn

    /// Opening, the main panel blurs on its own until `listStart`, where the
    /// list appears while the panel goes on blurring, fully by `blurEnd`.
    /// Closing runs it back: the list goes there, before the panel is sharp.
    static let listStart: CGFloat = 0.3
    static let blurEnd: CGFloat = 0.45

    /// The list is to be seen. It comes and goes in its own time
    /// (`Motion.listAppear`), not the finger's: held anywhere, it is either
    /// there or not.
    var listShown: Bool { sidebar > Self.listStart }

    /// The list's bottom row is to be seen: with the list, but not while
    /// the list is leaving. It goes at once, ahead of the list, and is back
    /// as soon as the list is staying after all.
    var bottomRowShown: Bool { listShown && !listLeaving }

    /// The list is on its way out: a finger has pulled it back from where
    /// it took hold, or it is settling shut.
    private var listLeaving: Bool {
        if let drag, drag.mode == .sidebar { return sidebar < drag.start }
        return sidebarTarget == 0
    }
}

/// How the panels sit and move against each other.
private enum Stage {
    /// How far a finger travels to open the thread list, as a share of the
    /// screen's width: first it blurs the panel, then the list comes in
    /// through the blur (`PanelMotion.listStart`), slower than the finger.
    static let sidebarTravel: CGFloat = 0.75
    /// A released panel follows the finger's direction above this speed
    /// (points a second); below it, it goes to the other end once dragged
    /// this share of the way.
    static let flick: CGFloat = 80
    static let commit: CGFloat = 0.2
    /// How much the main panel shrinks behind the machine.
    static let machineRecede: CGFloat = 0.03
    /// How far the main panel slides left under the machine.
    static let machineShift: CGFloat = 110
    /// The gap that keeps the machine's shadow off screen while it is away.
    static let machineGap: CGFloat = 40
}

// MARK: What moves

/// The main panel going out of focus under the thread list, steadily over
/// the first part of the opening (`SidebarBlur`). The panel itself stays as
/// it is, neither dimmed nor moved: anything darker around or over it would
/// spread through the blur as a grey frame.
private struct SidebarHaze: View {
    let motion: PanelMotion

    var body: some View {
        SidebarBlur(amount: min(1, motion.sidebar / PanelMotion.blurEnd))
            .ignoresSafeArea()
            .allowsHitTesting(false)
    }
}

/// The thread list over the blurred main panel (it shows and moves itself:
/// its `ListArrival`). Closed, it takes no touches. VoiceOver's escape
/// closes it.
private struct SidebarFocus: ViewModifier {
    let motion: PanelMotion
    let close: () -> Void

    func body(content: Content) -> some View {
        let progress = motion.sidebar
        content
            .allowsHitTesting(progress > 0 && !motion.moving)
            .accessibilityHidden(progress < 0.5)
            .accessibilityAction(.escape, close)
    }
}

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
            .accessibilityHidden(motion.sidebar > 0.5 || machine > 0.5)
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

/// The main panel's content, while the panel is moved: it takes no taps (a
/// tap meant for the sliding sidebar must not land on a composer) and its
/// fields give up the keyboard. Both change once a drag starts and once
/// the panel is back, not on every frame between.
private struct Displaced: ViewModifier {
    let motion: PanelMotion

    func body(content: Content) -> some View {
        let displaced = motion.sidebar > 0 || motion.machine > 0 || motion.moving
        content
            .allowsHitTesting(!displaced)
            .environment(\.mainPanelDisplaced, displaced)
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
    /// The thread list or the machine panel is opening or open: the main
    /// panel's text fields resign.
    @Entry var mainPanelDisplaced = false
}
