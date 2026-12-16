import SwiftUI
import UIKit

/// The thread's machine, the third place: one thing on the page, its screen
/// live on its face (`Slab`, decision 0035).
///
/// Its screen faces the user, whole, from the moment the page opens
/// (`MachineStance`). A tap brings it near enough to read; taking control
/// brings it to the top and slides the trackpad out from under it; off, it
/// is a block lying on its back. Under it are the words (`MachineStory`), and in the
/// composer's place the one thing to do next.
///
/// The first "Take control" of a visit shows the warning handoff 8.1
/// requires; only its own "Take control" asks the backend. In control is
/// what the backend says, never what was asked.
struct MachinePanel<Screen: View>: View {
    let state: MachineState
    let power: MachinePowerState
    let view: MachineViewState
    /// What the screen shows, the page's own connection counted in.
    let shown: LiveViewPhase
    /// Asking for the page again may help.
    var canRetry = true
    let actions: MachineActions
    let close: () -> Void
    /// Whether the panel is settled on screen; a new visit shows the
    /// warning again.
    let visible: Bool
    /// The page's keyboard and mouse: keys, text and the pointer go here
    /// while in control.
    let remote: LiveViewRemote?
    /// How much of the panel the keyboard covers, from its bottom safe
    /// edge up; zero while the keyboard is down.
    var keyboard: CGFloat = 0
    @ViewBuilder var screen: (ScreenStage) -> Screen

    /// How the user looks at the machine. What it is doing may still stand
    /// it otherwise: see `stance`.
    @State private var place = Place.whole
    /// The stance on the page, with the camera that goes with it: the two
    /// change together.
    @State private var stance = MachineStance.whole
    @State private var camera = ScreenCamera()
    @State private var warned = false
    @State private var warningUp = false
    @State private var keyboardUp = false
    @State private var latched: Set<LiveViewRemote.Key> = []
    /// The user's pointer, in desktop pixels.
    @State private var pointer = CGPoint.zero
    /// What the user tapped to see nearer, in desktop pixels.
    @State private var looksAt: CGPoint?
    /// The left button is down: a hold on the trackpad.
    @State private var buttonDown = false
    /// The pointer has moved this visit: the trackpad's legend has gone.
    @State private var pointerMoved = false
    /// The system keyboard's height above the bottom safe edge, as last
    /// measured: the room the lower half always keeps for it.
    @AppStorage("machineKeyboardHeight") private var keyboardHeight: Double = 302
    @ScaledMetric(relativeTo: .title2) private var wordsHeight: CGFloat = 52
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.scenePhase) private var scenePhase

    private enum Place: Equatable {
        case whole, near
        case level(clockwise: Bool)
    }

    /// The machine's screen is on and live.
    private var lit: Bool {
        switch shown {
        case .showing, .sample: true
        default: false
        }
    }
    /// This visit drives: the backend says so, this visit asked after its
    /// warning, and the screen is connected.
    private var inControl: Bool { view.userInControl && lit }
    /// The user's hands are on the screen: the key row and the trackpad.
    private var driving: Bool { stance == .hands }

    private var story: MachineStory {
        MachineStory(power: power, view: view, shown: shown, canRetry: canRetry, detail: state.detail)
    }

    /// How the machine should stand, from what it is doing and where the
    /// user looks at it.
    private var wanted: MachineStance {
        if shown == .asleep { return .asleep }
        guard lit else { return .whole }
        if inControl { return .hands }
        return switch place {
        case .near: .near
        case .level(let clockwise): .level(clockwise: clockwise)
        case .whole: .whole
        }
    }

    var body: some View {
        ZStack {
            Palette.background.ignoresSafeArea()
            GeometryReader { geo in
                page(MachineLayout(
                    size: geo.size, keyboard: keyboard > 100 ? keyboard : 0, keyboardRoom: max(keyboardHeight, keyboard),
                    words: wordsHeight))
            }
        }
        // Over the bottom bar too.
        .bottomSheet(isPresented: warningUp, dismiss: dismissWarning) {
            TakeControlWarning(
                confirm: {
                    warned = true
                    dismissWarning()
                    actions.takeControl()
                },
                cancel: dismissWarning
            )
        }
        // The app switcher's snapshot does not show the desktop: covered
        // whenever the app is not active.
        .overlay {
            if scenePhase != .active { Palette.background.ignoresSafeArea() }
        }
        .sensoryFeedback(.impact(weight: .light), trigger: inControl) { _, now in now }
        .sensoryFeedback(.impact(weight: .light), trigger: buttonDown) { _, down in down }
        .sensoryFeedback(.impact(weight: .light), trigger: latched) { old, new in new.count > old.count }
        .sensoryFeedback(.impact(weight: .medium), trigger: place) { _, _ in visible }
        .onChange(of: visible) { _, now in
            if now {
                UIDevice.current.beginGeneratingDeviceOrientationNotifications()
            } else {
                UIDevice.current.endGeneratingDeviceOrientationNotifications()
                place = .whole
                warned = false
                warningUp = false
                pointerMoved = false
                letGo()
            }
        }
        .onChange(of: inControl) { _, now in
            if now {
                place = .whole
            } else {
                letGo()
            }
        }
        .onChange(of: scenePhase) { _, phase in
            if phase != .active { letGo() }
        }
        .onChange(of: keyboard) { _, height in
            // The machine's own keyboard, on screen (not a hardware
            // keyboard's bar): the lower half keeps this much for it.
            if keyboardUp, height > 100 { keyboardHeight = max(keyboardHeight, height) }
        }
        .onReceive(NotificationCenter.default.publisher(for: UIDevice.orientationDidChangeNotification)) { _ in
            phoneTurned(to: UIDevice.current.orientation)
        }
    }

    /// The machine stays level while the phone turns round it.
    private func phoneTurned(to orientation: UIDeviceOrientation) {
        guard visible, lit, !inControl else { return }
        switch orientation {
        case .landscapeLeft: place = .level(clockwise: true)
        case .landscapeRight: place = .level(clockwise: false)
        case .portrait:
            if case .level = place { place = .whole }
        default: break
        }
    }

    // MARK: The page

    private func page(_ layout: MachineLayout) -> some View {
        let story = story
        return ZStack(alignment: .topLeading) {
            // Wherever nothing else takes it, a tap ends a machine that fills
            // the phone.
            Color.clear.contentShape(.rect)
                .onTapGesture { if isLevel { place = .whole } }

            trackpad(layout)
            machine(layout)

            VStack(spacing: 0) {
                header
                Spacer(minLength: 0)
            }
            .opacity(isLevel ? 0 : 1)
            .allowsHitTesting(!isLevel)

            foot(layout, story)
                .frame(width: layout.size.width, height: layout.size.height, alignment: .bottomLeading)
        }
        .frame(width: layout.size.width, height: layout.size.height, alignment: .topLeading)
        .onChange(of: wanted, initial: true) { old, new in
            withAnimation(old == new || !visible ? nil : Motion.turn(reduced: reduceMotion)) { stand(new, in: layout) }
        }
        .onChange(of: layout.face(stance)) { _, size in camera.resize(to: size) }
        .animation(Motion.tone, value: lit)
        .animation(Motion.rise(reduced: reduceMotion), value: layout.bar)
        .animation(Motion.rise(reduced: reduceMotion), value: keyboardUp)
    }

    private var isLevel: Bool {
        if case .level = stance { true } else { false }
    }

    /// Takes a stance, and the camera that goes with it.
    private func stand(_ new: MachineStance, in layout: MachineLayout) {
        stance = new
        camera.resize(to: layout.face(new))
        switch new {
        case .hands:
            // The pointer starts in the middle of what the user sees.
            camera.go(to: new.stop)
            pointer = camera.centre
            remote?.movePointer(to: pointer)
        default:
            camera.go(to: new.stop, centredOn: new == .near ? looksAt : nil)
        }
    }

    // MARK: The machine

    private func machine(_ layout: MachineLayout) -> some View {
        Slab(pose: layout.pose(stance)) {
            screen(ScreenStage(
                camera: $camera,
                gestures: stance == .near || stance == .hands || isLevel,
                tap: tapped,
                pointer: driving ? pointer : nil))
                .opacity(lit ? (view.offline ? 0.5 : 1) : 0)
                .background(Palette.card)
                .contentShape(.rect)
                // Off, a tap on it starts it.
                .onTapGesture { if shown == .asleep { actions.wake() } }
                .accessibilityElement(children: .contain)
                .accessibilityLabel(lit ? "The machine's screen" : story.title)
        }
    }

    private func tapped(_ point: CGPoint) {
        switch stance {
        case .hands:
            place(pointerAt: point)
            remote?.click()
        case .whole:
            looksAt = point
            place = .near
        case .near, .level: place = .whole
        case .asleep: break
        }
    }

    private func trackpad(_ layout: MachineLayout) -> some View {
        let open = driving && !keyboardUp
        return Trackpad(
            showsLegend: !pointerMoved,
            move: { slide in
                pointerMoved = true
                place(pointerAt: CGPoint(x: pointer.x + slide.width * camera.pointerGain,
                                         y: pointer.y + slide.height * camera.pointerGain))
            },
            click: { remote?.click() },
            rightClick: { remote?.click(.right) },
            // The page follows the fingers, as on a laptop.
            scroll: { slide in
                remote?.scroll(dx: -slide.width * camera.pointerGain, dy: -slide.height * camera.pointerGain)
            },
            hold: { down in
                buttonDown = down
                remote?.button(.left, down: down)
            })
            .frame(width: layout.pad.width, height: layout.pad.height)
            // It slides out from under the screen, and back to make room
            // for the keyboard.
            .offset(x: layout.pad.minX, y: open ? layout.pad.minY : layout.pad.minY - Spacing.xxl)
            .opacity(open ? 1 : 0)
            .allowsHitTesting(open)
            .accessibilityHidden(!open)
    }

    /// Puts the pointer on a desktop pixel: on the machine, and in the
    /// frame, which pans to keep it in sight.
    private func place(pointerAt point: CGPoint) {
        pointer = ScreenCamera.clamped(point)
        remote?.movePointer(to: pointer)
        camera.follow(pointer)
    }

    // MARK: Over it

    private var header: some View {
        ScreenHeader(
            title: driving ? "You're driving" : nil, detail: driving ? "The agent sees this too" : nil, overContent: false
        ) {
            IconButton("chevron.left", label: "Back to thread", action: close)
        } trailing: {
            if driving {
                Button(action: actions.handBack) { BusyLabel("Hand back", busy: view.controlPending) }
                    .buttonStyle(.action(.primary, fullWidth: false))
                    .disabled(view.controlPending)
                    .transition(.swap)
            }
        }
    }

    // MARK: Under it: the words, and the bar

    @ViewBuilder
    private func foot(_ layout: MachineLayout, _ story: MachineStory) -> some View {
        VStack(alignment: .leading, spacing: MachineLayout.gap) {
            switch stance {
            case .hands:
                keyRow
                    .padding(.horizontal, Layout.barInset + Spacing.xxs)
                    .floatingBar()
                    .transition(.foot)
            case .level:
                EmptyView()
            case .asleep, .whole, .near:
                MachineWords(story: story, height: wordsHeight)
                    .transition(.words)
                HStack(spacing: Spacing.s) {
                    bar(story.next)
                    if lit {
                        IconButton(
                            "arrow.up.left.and.arrow.down.right", label: "Fill the phone, sideways",
                            diameter: Layout.barHeight
                        ) { place = .level(clockwise: true) }
                            .transition(.swap)
                    }
                }
                .transition(.foot)
            }
        }
        .padding(.horizontal, Layout.edge)
        .padding(.bottom, layout.size.height - layout.bar - Layout.barHeight)
    }

    private func bar(_ next: MachineStory.Next) -> some View {
        MachineBar(title: next.title, symbol: next.symbol, enabled: next != .wait, busy: view.controlPending) {
            switch next {
            case .takeControl: takeControl(asks: !warned)
            case .continueHere: takeControl(asks: true)
            case .handBack: actions.handBack()
            case .start: actions.wake()
            case .retry: actions.retry()
            case .wait: break
            }
        }
    }

    private func takeControl(asks: Bool) {
        if asks {
            withAnimation(Motion.arrive(reduced: reduceMotion)) { warningUp = true }
        } else {
            actions.takeControl()
        }
    }

    // MARK: In control: the key row and typing

    private var keyRow: some View {
        KeyRow {
            ForEach(machineKeyRow, id: \.key) { item in
                KeyCap(item.label, spoken: item.spoken, latched: latched.contains(item.key)) { tap(item.key) }
            }
            KeyCap(systemImage: "return", spoken: "Return") { tap(.enter) }
            // Latched modifiers go with every arrow of a hold.
            ArrowKey(press: { remote?.press($0.key, modifiers: held) }, lifted: { latched = [] })
            KeyCap(
                systemImage: keyboardUp ? "keyboard.chevron.compact.down" : "keyboard",
                spoken: keyboardUp ? "Hide the keyboard" : "Type into the machine", isOn: keyboardUp
            ) { keyboardUp.toggle() }
        }
        // What the keyboard types goes straight to the machine: there is
        // no field to see it in twice.
        .background {
            KeyInput(isActive: $keyboardUp, insert: send, backspace: { tap(.backspace) }, enter: { tap(.enter) })
                .frame(width: 1, height: 1)
        }
    }

    /// A modifier latches until the next key; any other key goes at once.
    private func tap(_ key: LiveViewRemote.Key) {
        if key.isModifier {
            if latched.contains(key) { latched.remove(key) } else { latched.insert(key) }
        } else {
            remote?.press(key, modifiers: takeLatched())
        }
    }

    private func send(_ text: String) {
        let modifiers = takeLatched()
        // The machine types the character it is sent, whatever is held: a
        // latched shift asks for the capital.
        remote?.type(modifiers.contains(.shift) ? text.prefix(1).uppercased() + text.dropFirst() : text,
                     modifiers: modifiers)
    }

    /// The latched modifiers, in the order they are pressed.
    private var held: [LiveViewRemote.Key] {
        [LiveViewRemote.Key.ctrl, .alt, .shift].filter { latched.contains($0) }
    }

    private func takeLatched() -> [LiveViewRemote.Key] {
        defer { latched = [] }
        return held
    }

    /// Control was lost, the panel closed or the app went inactive: the keyboard goes, what was still queued is
    /// dropped, and a button held on the trackpad is released.
    private func letGo() {
        keyboardUp = false
        latched = []
        remote?.cancelTyping()
        if buttonDown {
            buttonDown = false
            remote?.button(.left, down: false)
        }
    }

    // MARK: The warning before taking control

    private func dismissWarning() {
        withAnimation(Motion.dismiss(reduced: reduceMotion)) { warningUp = false }
    }
}

private extension AnyTransition {
    /// One bar giving way to another at the foot of the page: out, then in,
    /// and the new one rises into its place.
    static var foot: AnyTransition {
        .asymmetric(
            insertion: .opacity.combined(with: .offset(y: Motion.riseDistance)).animation(Motion.swapIn),
            removal: .opacity.animation(Motion.swapOut))
    }
}

/// The machine's key row, before Return, the arrow key and the keyboard key.
private let machineKeyRow: [(key: LiveViewRemote.Key, label: String, spoken: String)] = [
    (.escape, "esc", "Escape"), (.tab, "tab", "Tab"), (.ctrl, "ctrl", "Control"),
    (.alt, "⌥", "Option"), (.shift, "⇧", "Shift"),
]

private extension ArrowKey.Direction {
    var key: LiveViewRemote.Key {
        switch self {
        case .up: .up
        case .down: .down
        case .left: .left
        case .right: .right
        }
    }
}

/// What the panel hands its screen: the camera it is seen through, and the
/// user's pointer over it.
struct ScreenStage {
    var camera: Binding<ScreenCamera>
    /// Two fingers zoom and one pans.
    var gestures: Bool
    /// A tap on the screen, as a desktop pixel.
    var tap: (CGPoint) -> Void
    /// The user's pointer, in desktop pixels, while it is drawn.
    var pointer: CGPoint?
}

/// What taking control means, in plain words (handoff 8.1). Presented
/// with `bottomSheet`, which brings the chrome.
private struct TakeControlWarning: View {
    let confirm: () -> Void
    let cancel: () -> Void

    var body: some View {
        SheetHeading(mark: .ask, title: "The agent still sees this machine")

        VStack(alignment: .leading, spacing: Spacing.m) {
            point("eye", "The agent can see the screen and everything you type here.")
            point("person.badge.key", "Whatever you sign in to stays in the agent's browser.")
            point("stop.circle", "Taking control doesn't stop the agent. Stop in the thread does.")
        }

        VStack(spacing: Spacing.xs) {
            Button("Take control", action: confirm)
                .buttonStyle(.action(.primary, size: .large))
            Button("Not now", action: cancel)
                .buttonStyle(.action(.plain, fullWidth: true))
        }
    }

    private func point(_ symbol: String, _ text: String) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: Spacing.m) {
            Glyph(symbol, size: .small, color: Palette.textSecondary)
                .frame(width: 20)
            Text(text)
                .type(.body)
                .foregroundStyle(Palette.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}
