import SwiftUI
import UIKit

/// The thread's machine, history's twin: six rows on glass, coming in from
/// the right. The rows part at the screen, or at the row the user opened;
/// the glass is clear there, and the work is seen through it.
///
/// The first "Take control" of a visit shows the warning handoff 8.1
/// requires; only its own "Take control" asks the backend. In control is
/// what the backend says, never what was asked.
struct MachineSide: View, Equatable {
    let thread: MachineThread
    let view: MachineViewState
    /// The side has settled on screen; a new visit shows the warning again.
    let isShown: Bool
    let size: CGSize
    let safeTop: CGFloat
    let keyboard: CGFloat
    let motion: PanelMotion
    let actions: MachineSideActions

    @State private var hands = MachineHands()
    @State private var pageState = LiveViewRemote.PageState.loading
    /// The last the screen showed, in memory only.
    @State private var picture: UIImage?
    /// What the user tapped to see nearer.
    @State private var isNear = false
    @State private var turned: ScreenTurn?
    @State private var warned = false
    @State private var asking = false
    /// The warning has stood for a moment. A second tap where the first
    /// "Take control" was must not get past it.
    @State private var hasStood = false
    @State private var copied = 0
    @AppStorage(CodeReader.wrapsKey) private var wraps = true
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.scenePhase) private var scenePhase

    /// `motion` is watched by itself, and the actions are stable in effect.
    nonisolated static func == (a: MachineSide, b: MachineSide) -> Bool {
        a.thread == b.thread && a.view == b.view && a.isShown == b.isShown && a.size == b.size && a.safeTop == b.safeTop
            && a.keyboard == b.keyboard
    }

    private var rows: MachineMotion { motion.rows }

    /// The phase with the page's own connection in it: there is a screen
    /// to see and to drive only once the page has it.
    private var shown: LiveViewPhase {
        guard case .showing = view.phase else { return view.phase }
        return switch pageState {
        case .ready: view.phase
        case .loading: .loading
        case .failed: .error("The screen stopped answering")
        // noVNC's own overlay is hidden; nothing to do but wait or leave.
        case .disconnected: .unavailable
        }
    }
    private var isLit: Bool {
        switch shown {
        case .showing, .sample: true
        default: false
        }
    }
    /// Off, its last picture is out of focus. Without one there are words
    /// in its place, to be read.
    private var isMisty: Bool { !isLit && !(view.phase == .asleep && picture == nil) }
    /// This visit drives: the backend says so, this visit asked after its
    /// warning, and the screen is connected.
    private var isDriving: Bool { view.userInControl && isLit }
    /// The terminal itself, not what the agent ran in one.
    private var hasShell: Bool { rows.open == .terminal && rows.isWhole && thread.isOn }

    private var story: MachineStory {
        MachineStory(power: thread.power, view: view, shown: shown, canRetry: pageState != .disconnected, doing: thread.work.doing)
    }

    var body: some View {
        ZStack(alignment: .topLeading) {
            pages
            MachineGlass(motion: rows)
            ZStack(alignment: .topLeading) {
                MachineTitle(story: story, motion: rows)
                    .accessibilitySortPriority(100)
                MachineRowsView(motion: rows, values: values, tapped: tapped, menu: menu)
                    .allowsHitTesting(!asking && !isDriving && turned == nil)
                    .accessibilityHidden(asking || isDriving || turned != nil)
            }
            .modifier(WordsPlace(motion: rows))
            HandsView(hands: hands, motion: rows, isDriving: isDriving)
            TakeControlWarning(motion: rows).accessibilityHidden(!asking)
            back
            MachineFoot(
                story: story, motion: rows, asking: asking, isDriving: isDriving, isTurned: turned != nil, isLit: isLit,
                isBusy: view.controlPending, keyboardUp: $hands.keyboardUp, shell: hasShell ? actions.terminal : nil,
                act: act, dismiss: { asking = false }, confirm: confirm, enlarge: enlarge, rest: rest)
                .accessibilitySortPriority(10)
        }
        .foregroundStyle(Palette.text)
        // The app switcher's snapshot shows nothing of the machine: covered
        // whenever the app is not active.
        .overlay { if scenePhase != .active { Palette.background } }
        .sensoryFeedback(.success, trigger: copied)
        .modifier(MachineSheets(thread: thread, actions: actions, openTerminal: openTerminal))
        .onChange(of: size, initial: true) { _, _ in fit() }
        .onChange(of: safeTop) { _, _ in fit() }
        .onChange(of: isShown) { _, now in if now { arrive() } else { leave() } }
        .onChange(of: rows.leaves) { _, _ in takePicture() }
        .onChange(of: isDriving, initial: true) { _, now in drive(now) }
        .onChange(of: isMisty, initial: true) { _, now in rows.change { $0.setMist(now, still: $1) } }
        .onChange(of: isLit) { _, lit in if !lit { turn(nil) } }
        .onChange(of: asking) { _, now in rows.change { $0.setAsks(now, still: $1) } }
        .task(id: asking) {
            hasStood = false
            guard asking, (try? await Task.sleep(for: Motion.guardDelay)) != nil else { return }
            hasStood = true
        }
        .onChange(of: keyboard) { _, height in lift(height) }
        .onChange(of: rows.open) { _, row in if row != .screen { look(near: nil) } }
        .onChange(of: scenePhase) { _, phase in if phase != .active { hands.letGo() } }
        .onReceive(NotificationCenter.default.publisher(for: UIDevice.orientationDidChangeNotification)) { _ in
            phoneTurned(to: UIDevice.current.orientation)
        }
    }

    // MARK: Behind the rows

    private var pages: some View {
        ZStack(alignment: .topLeading) {
            MachineScreen(
                view: view, hands: hands, motion: rows, isLit: isLit, isDriving: isDriving, turned: turned, tap: tappedScreen,
                gestures: isNear || isDriving || turned != nil, picture: picture, pageState: $pageState)
                .modifier(BehindRow(row: .screen, motion: rows))
            FilesPage(thread: thread, motion: rows, list: actions.workspace.list)
                .modifier(BehindRow(row: .files, motion: rows))
            ChangesPage(thread: thread, motion: rows, diff: actions.workspace.diff)
                .modifier(BehindRow(row: .changes, motion: rows))
            TerminalPage(thread: thread, motion: rows, shell: hasShell ? actions.terminal : nil)
                .modifier(BehindRow(row: .terminal, motion: rows))
            TasksPage(thread: thread, motion: rows, actions: actions.tasks)
                .modifier(BehindRow(row: .tasks, motion: rows))
            PowerPage(power: thread.power, pause: actions.pause, stopTurn: actions.stopTurn, motion: rows)
                .modifier(BehindRow(row: .power, motion: rows))
        }
    }

    private var values: [MachineRow: MachineValue] {
        let open = rows.open, here = thread.isBusy ? thread.work.here : nil
        var out = thread.values(isLit: isLit)
        for row in MachineRow.allCases { out[row]?.isAgents = row == here }
        // Open, these two say it in the gap.
        for row in [MachineRow.files, .power] where open == row { out[row] = nil }
        if hasShell { out[.terminal] = .done }
        return out
    }

    // MARK: A visit

    private func arrive() {
        UIDevice.current.beginGeneratingDeviceOrientationNotifications()
    }

    private func leave() {
        UIDevice.current.endGeneratingDeviceOrientationNotifications()
        asking = false
        warned = false
        turn(nil)
        look(near: nil)
        hands.reset()
        rows.reset()
    }

    /// Going, the live view leaves its last picture behind.
    private func takePicture() {
        guard isLit else { return }
        Task { if let taken = await hands.remote.picture() { picture = taken } }
    }

    private func fit() {
        rows.fit(size, safeTop: safeTop)
        frameScreen(at: .rest)
    }

    /// Less than this is a hardware keyboard's bar, and moves nothing.
    private static let leastKeyboard: CGFloat = 100

    private func lift(_ keyboard: CGFloat) {
        let height = keyboard > Self.leastKeyboard ? keyboard : 0
        rows.change { $0.setLift(keyboard: height, still: $1) }
        frameScreen(at: nil)
    }

    // MARK: Looking

    /// The machine stays level while the phone turns round it.
    private func phoneTurned(to orientation: UIDeviceOrientation) {
        guard isShown, isLit, !isDriving, !asking else { return }
        switch orientation {
        case .landscapeLeft: turn(.right)
        case .landscapeRight: turn(.left)
        case .portrait: turn(nil)
        default: break
        }
    }

    private func turn(_ way: ScreenTurn?) {
        guard way != turned else { return }
        if way != nil { rows.pick(.screen) }
        // It goes back the way it came.
        turned = way
        isNear = false
        rows.change { $0.setTurned(way != nil, still: $1) }
        frameScreen(at: way == nil ? .rest : .fill)
    }

    /// Nearer to a spot, or back to all of it.
    private func look(near point: CGPoint?) {
        guard isNear || point != nil else { return }
        isNear = point != nil
        frameScreen(at: point == nil ? .rest : .close, on: point)
    }

    private func frameScreen(at stop: ScreenCamera.Stop?, on point: CGPoint? = nil) {
        let size = rows.rows.screenSize(
            turned: turned == nil ? 0 : 1, hands: rows.rows.hands.goal, lift: rows.rows.lift.goal)
        withAnimation(reduceMotion || !isShown ? nil : .spring(Motion.answers)) {
            hands.camera.resize(to: size)
            if let stop { hands.camera.go(to: stop, centredOn: point ?? (stop == .rest ? ScreenCamera.top : nil)) }
        }
    }

    private func tappedScreen(_ point: CGPoint) {
        if isDriving {
            hands.place(pointerAt: point)
            hands.remote.click()
        } else if turned != nil {
            turn(nil)
        } else if isLit {
            look(near: isNear ? nil : point)
        }
    }

    // MARK: Driving

    private func drive(_ now: Bool) {
        motion.isDriving = now
        if now {
            rows.setWhole(false)
            rows.pick(.screen)
            turn(nil)
            isNear = false
        } else {
            hands.letGo()
        }
        rows.change { $0.setHands(now, still: $1) }
        frameScreen(at: .rest)
        if now { hands.start() }
    }

    private func act() {
        switch story.next {
        case .takeControl: if warned { actions.machine.takeControl() } else { ask() }
        case .continueHere: ask()
        case .handBack: actions.machine.handBack()
        case .start: actions.machine.wake()
        case .retry: actions.machine.retry()
        case .wait: break
        }
    }

    private func ask() {
        rows.setWhole(false)
        asking = true
    }

    private func confirm() {
        guard hasStood else { return }
        warned = true
        asking = false
        actions.machine.takeControl()
    }

    // MARK: Rows and the bar

    private func tapped(_ row: MachineRow) {
        if rows.open != row { rows.pick(row) } else { enlarge() }
    }

    /// The open row over the whole page, or back. The screen turns.
    private func enlarge() {
        if turned != nil {
            turn(nil)
        } else if rows.open == .screen {
            if isLit { turn(.right) }
        } else {
            rows.setWhole(!rows.isWhole)
        }
    }

    /// The moon: it pauses a machine that nothing uses, and else says why not.
    private func rest() {
        if thread.power.canPause {
            Task { _ = await actions.pause() }
        } else {
            rows.setWhole(false)
            rows.pick(.power)
        }
    }

    private func openTerminal(_ id: String) {
        actions.openTerminal(id)
        rows.pick(.terminal)
        rows.setWhole(true)
    }

    private func menu(_ row: MachineRow) -> RowMenu? {
        let work = thread.work
        func copy(_ text: String?) -> (() -> Void)? {
            text.map { text in {
                UIPasteboard.general.string = text
                copied += 1
            } }
        }
        switch row {
        case .files: return RowMenu(wraps: $wraps)
        case .changes: return RowMenu(wraps: $wraps, copy: copy(work.changes?.repos.map(\.text).joined(separator: "\n")))
        case .terminal:
            guard hasShell else { return RowMenu(wraps: $wraps, copy: copy(work.commands.last?.output)) }
            return RowMenu(terminals: actions.terminal)
        case .screen, .tasks, .power: return nil
        }
    }

    private static let backWidth: CGFloat = 22

    /// The thread's edge: the way back for who does not swipe.
    private var back: some View {
        Button { motion.showMachine(false, true) } label: { Color.clear.frame(width: Self.backWidth).contentShape(.rect) }
            .accessibilityLabel("Back to thread")
            .disabled(isDriving || turned != nil)
            .accessibilitySortPriority(1)
    }
}

// MARK: - What it is given

/// What the machine's side reads of a thread.
nonisolated struct MachineThread: Equatable {
    var id: String
    var power: MachinePowerState
    var tasks: TasksState
    var work: MachineWork
    var isOn: Bool { power.isOn }
    /// The agent is at work.
    var isBusy: Bool

    func values(isLit: Bool) -> [MachineRow: MachineValue] {
        let helping = work.helpers.filter { $0.status == .running }.count
        let screen = power.phase == .starting || power.phase == .waitingForMachine ? "Starting" : isOn ? work.page ?? "On" : "Off"
        let task = tasks.running.last?.title ?? (helping > 0 ? Formats.plural(Int64(helping), "helper") : "None")
        return [
            .screen: MachineValue(text: screen),
            .files: MachineValue(text: work.lastRead ?? power.repo?.split(separator: "/").last.map(String.init) ?? ""),
            .changes: work.hasChanges ? MachineValue(added: work.added, removed: work.removed) : MachineValue(text: "None"),
            .terminal: MachineValue(text: work.lastCommand ?? "None"),
            .tasks: MachineValue(text: task),
            .power: MachineValue(text: power.cost ?? ""),
        ]
    }
}

struct MachineSideActions {
    let machine: MachineActions
    let workspace: WorkspaceActions
    let tasks: TaskActions
    let terminal: TerminalAccess
    /// Which terminal the row shows, before it opens.
    let openTerminal: (_ terminalID: String) -> Void
    let pause: () async -> Bool
    let stopTurn: () -> Void
}

// MARK: - The words over the rows

private struct MachineTitle: View {
    let story: MachineStory
    let motion: MachineMotion

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.xxs) {
            ZStack(alignment: .leading) {
                Text(story.title)
                    .type(.place)
                    .lineLimit(1)
                    .minimumScaleFactor(0.7)
                    .id(story.title)
                    .transition(.words)
            }
            ZStack(alignment: .leading) {
                detail
                    .type(.rowTitle, weight: .regular)
                    .lineLimit(1)
                    .foregroundStyle(Palette.textSecondary)
                    .id(story.detail)
                    .transition(.words)
            }
        }
        .padding(.horizontal, Layout.machineEdge)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
        .modifier(TitlePlace(motion: motion))
    }

    @ViewBuilder private var detail: some View {
        if let pausesAt = story.pausesAt {
            TimelineView(.periodic(from: .now, by: 1)) { context in
                let left = MachinePowerState.countdown(pausesAt.timeIntervalSince(context.date))
                Text(left.map { "It pauses in \($0)." } ?? "It pauses soon.").monospacedDigit()
            }
        } else {
            Text(story.detail ?? " ")
        }
    }
}

/// The words, and the work behind them, come in from the edge and fade as
/// history's do.
struct WordsPlace: ViewModifier {
    let motion: MachineMotion

    func body(content: Content) -> some View {
        content.offset(x: motion.arrival.offset).opacity(motion.arrival.words)
    }
}

private struct TitlePlace: ViewModifier {
    let motion: MachineMotion

    private static let top: CGFloat = 25

    func body(content: Content) -> some View {
        let place = motion.rows.title
        content
            .soft(1 - place.presence, blur: RowPlace.blur)
            .offset(y: motion.rows.safeTop + Self.top + place.y)
            .accessibilityHidden(place.presence < 0.5)
    }
}

/// What taking control means, in plain words (handoff 8.1), over the rows
/// gone soft.
private struct TakeControlWarning: View {
    let motion: MachineMotion

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.m) {
            Text("The agent still sees this machine")
                .type(.glance)
                .accessibilityAddTraits(.isHeader)
            Group {
                Text("The agent can see the screen and everything you type here.")
                Text("Whatever you sign in to stays in the agent's browser.")
                Text("Taking control doesn't stop the agent. Stop in the thread does.")
            }
            .type(.body)
            .foregroundStyle(Palette.textSecondary)
        }
        .fixedSize(horizontal: false, vertical: true)
        .padding(.horizontal, Layout.machineEdge)
        .modifier(WarningPlace(motion: motion))
        .allowsHitTesting(false)
    }
}

private struct WarningPlace: ViewModifier {
    let motion: MachineMotion

    private static let blur: CGFloat = 12
    /// Clear of the bar with Take control in it.
    private static let bottom: CGFloat = 108

    func body(content: Content) -> some View {
        let place = motion.rows.warning
        content
            .frame(maxWidth: .infinity, alignment: .leading)
            .soft(1 - place.presence, blur: Self.blur)
            .offset(y: place.y)
            .padding(.bottom, Self.bottom)
            .frame(maxHeight: .infinity, alignment: .bottom)
    }
}
