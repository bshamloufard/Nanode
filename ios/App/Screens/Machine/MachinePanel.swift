import SwiftUI

/// The thread's machine, the third place. The top is the machine: a header
/// that says who is driving, and one screen frame that never moves. The
/// bottom is the user's hands: the terminal's dock and "Take control"
/// while watching; a key row over a trackpad, or over the system keyboard,
/// while in control. The terminal can come in front, in the frame's place;
/// the screen then stays live as a tile in the terminal's top bar.
///
/// The first "Take control" of a visit shows the warning handoff 8.1
/// requires; only its own "Take control" asks the backend. In control is
/// what the backend says, never what was asked: then the focus ring is
/// around the screen, and the header says "You're in control" and holds
/// "Hand back", the one primary button.
///
/// The panel itself is grey whatever the machine is doing. Its state is the
/// header's dot and words; the hues on a surface are the focus ring and the
/// user's own pointer, there only while the user's input goes to the screen.
struct MachinePanel<Screen: View, Terminal: View>: View {
    let state: MachineState
    let view: MachineViewState
    let actions: MachineActions
    let close: () -> Void
    /// Whether the panel is settled on screen; a new visit shows the
    /// warning again.
    let visible: Bool
    /// The page's keyboard and mouse: keys, text and the pointer go here
    /// while in control.
    let remote: LiveViewRemote?
    /// The screen is connected and can be driven.
    var screenConnected = true
    /// How much of the panel the keyboard covers, from its bottom safe
    /// edge up; zero while the keyboard is down.
    var keyboard: CGFloat = 0
    @ViewBuilder var screen: (ScreenStage) -> Screen
    /// The terminal area; its binding says whether it is in front.
    @ViewBuilder var terminal: (Binding<Bool>) -> Terminal

    @State private var warned = false
    @State private var warningUp = false
    @State private var keyboardUp = false
    @State private var latched: Set<LiveViewRemote.Key> = []
    /// The terminal in the screen's place; the screen is its live tile.
    @State private var terminalFront = false
    @State private var camera = ScreenCamera()
    /// The user's pointer, in desktop pixels.
    @State private var pointer = CGPoint.zero
    /// The left button is down: a hold on the trackpad, or its Click key.
    @State private var buttonDown = false
    /// The pointer has moved this visit: the trackpad's legend has gone.
    @State private var pointerMoved = false
    /// The system keyboard's height above the bottom safe edge, as last
    /// measured: the room the lower half always keeps for it.
    @AppStorage("machineKeyboardHeight") private var keyboardHeight: Double = 302
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.scenePhase) private var scenePhase

    /// This visit drives: the backend says so, this visit asked after its
    /// warning, and the screen is connected.
    private var inControl: Bool { view.userInControl && screenConnected }
    /// The backend says the user holds control, whatever the page shows:
    /// Hand back stays reachable.
    private var userHolds: Bool { view.control == .user }
    /// The user's hands are on the screen: the key row and the trackpad.
    private var driving: Bool { inControl && !terminalFront }

    var body: some View {
        ZStack {
            Palette.backdrop.ignoresSafeArea()

            VStack(spacing: 0) {
                header
                GeometryReader { geo in
                    deck(DeckLayout(size: geo.size, keyboard: max(keyboardHeight, keyboard)))
                }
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
            if scenePhase != .active {
                EmptyState(mark: .symbol("display"), title: "")
                    .background(Palette.backdrop)
                    .ignoresSafeArea()
            }
        }
        .sensoryFeedback(.impact(weight: .light), trigger: inControl) { _, now in now }
        .sensoryFeedback(.impact(weight: .light), trigger: buttonDown) { _, down in down }
        .sensoryFeedback(.impact(weight: .light), trigger: latched) { old, new in new.count > old.count }
        .onChange(of: visible) { _, now in
            if !now {
                terminalFront = false
                warned = false
                warningUp = false
                pointerMoved = false
                letGo()
                camera = ScreenCamera(viewport: camera.viewport)
            }
        }
        .onChange(of: inControl) { _, now in
            if now {
                // The pointer starts in the middle of what the user sees.
                pointer = camera.centre
                remote?.movePointer(to: pointer)
            } else {
                letGo()
            }
            withAnimation(reduceMotion ? nil : Motion.navigation()) { camera.go(to: now ? .close : .fill) }
        }
        .onChange(of: terminalFront) { _, front in
            if front { letGo() }
        }
        .onChange(of: scenePhase) { _, phase in
            if phase != .active { letGo() }
        }
        .onChange(of: keyboard) { _, height in
            // The machine's own keyboard, on screen (not a hardware
            // keyboard's bar): the lower half keeps this much for it.
            if keyboardUp, height > 100 { keyboardHeight = max(keyboardHeight, height) }
        }
    }

    // MARK: Header: who is driving

    private var header: some View {
        let words = headerWords
        return ScreenHeader(
            title: words.title, titleTone: words.tone, titlePulsing: userHolds || state.pulsing,
            detail: view.offline ? "Offline" : words.detail
        ) {
            IconButton("chevron.left", label: "Back to thread", action: close)
        } trailing: {
            if inControl {
                handBackButton(fullWidth: false)
            } else {
                HeaderSpacer()
            }
        }
    }

    private var headerWords: (tone: Tone, title: String, detail: String?) {
        if view.handBackPending { return (.user, "Handing back…", "Nanode keeps trying") }
        if view.controlFromElsewhere { return (.user, "In control from elsewhere", "Hand back, or continue here") }
        if userHolds, !inControl { return (.user, "You're in control", "The screen isn't showing") }
        if inControl { return (.user, "You're in control", "The agent sees this too") }
        if view.control == .agent, view.showsScreen { return (state.tone, "Agent is driving", state.detail) }
        return (state.tone, state.statusText, state.detail)
    }

    // MARK: The deck: the frame, and what is under it

    private func deck(_ layout: DeckLayout) -> some View {
        ZStack(alignment: .topLeading) {
            // Always there, so its session is not opened again each time
            // it comes back; out of sight while the hands are on the screen.
            terminal($terminalFront)
                .opacity(driving ? 0 : 1)
                .allowsHitTesting(!driving)
                .accessibilityHidden(driving)
                .placed(in: terminalFront ? layout.front : layout.dock)

            // One view, in the frame or as the terminal's tile: the page
            // is never loaded a second time.
            screen(ScreenStage(
                camera: terminalFront ? .constant(ScreenTile.camera) : $camera,
                isTile: terminalFront,
                tap: driving ? { point in
                    place(point)
                    remote?.click()
                } : nil,
                pointer: driving ? pointer : nil))
                // One layer, so the corners are one clip on the whole
                // screen. Clipped piece by piece, SwiftUI loses the
                // pointer's arrow near the frame's bottom edge.
                .compositingGroup()
                .clipShape(.rounded(terminalFront ? Radius.inset : Radius.card))
                .outlined(in: .rounded(terminalFront ? Radius.inset : Radius.card), focused: driving)
                .opacity(view.offline ? 0.5 : 1)
                .overlay {
                    if terminalFront {
                        Color.clear
                            .contentShape(.rect)
                            .onTapGesture { terminalFront = false }
                            .accessibilityElement()
                            .accessibilityLabel("The screen, live. Brings the screen back")
                            .accessibilityAddTraits(.isButton)
                    }
                }
                .placed(in: terminalFront ? layout.tile : layout.screen)

            if driving {
                Trackpad(
                    showsLegend: !pointerMoved,
                    move: { slide in
                        pointerMoved = true
                        place(CGPoint(x: pointer.x + slide.width * camera.pointerGain,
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
                    },
                    showTerminal: { terminalFront = true })
                    // The keyboard rises over the same rectangle.
                    .opacity(keyboardUp ? 0 : 1)
                    .allowsHitTesting(!keyboardUp)
                    .accessibilityHidden(keyboardUp)
                    .placed(in: layout.hands)
                    .transition(.opacity)
                    .zIndex(1)

                // Last: the arrow key's pad opens over the frame.
                keyRow
                    .placed(in: layout.keys)
                    .transition(.opacity)
                    .zIndex(2)
            }
        }
        .frame(width: layout.size.width, height: layout.size.height, alignment: .topLeading)
        .overlay(alignment: .bottom) {
            if !inControl { bar }
        }
        .animation(Motion.arrive(reduced: reduceMotion), value: inControl)
        .animation(Motion.arrive(reduced: reduceMotion), value: userHolds)
        .animation(Motion.arrive(reduced: reduceMotion), value: terminalFront)
        .animation(Motion.rise(reduced: reduceMotion), value: keyboardUp)
        .onChange(of: layout.screen.size, initial: true) { _, size in camera.resize(to: size) }
    }

    /// Puts the pointer on a desktop pixel: on the machine, and in the
    /// frame, which pans to keep it in sight.
    private func place(_ point: CGPoint) {
        pointer = ScreenCamera.clamped(point)
        remote?.movePointer(to: pointer)
        camera.follow(pointer)
    }

    // MARK: Watching: Take control. Held without a live screen here: Hand back, or Continue

    private var bar: some View {
        ZStack {
            if userHolds {
                heldBar
                    .transition(.opacity.combined(with: .offset(y: Spacing.m)))
            } else if !terminalFront {
                // In front, the terminal's key row is the bar.
                watchBar
                    .transition(.opacity.combined(with: .offset(y: Spacing.m)))
            }
        }
        .floatingBarInset()
    }

    private var canTakeControl: Bool {
        guard !view.offline, !view.controlPending, screenConnected, view.showsScreen else { return false }
        return view.control != .user
    }

    private var watchBar: some View {
        Button {
            if warned {
                actions.takeControl()
            } else {
                withAnimation(Motion.arrive(reduced: reduceMotion)) { warningUp = true }
            }
        } label: {
            BusyLabel("Take control", busy: view.controlPending)
        }
        .buttonStyle(.action(.primary, fullWidth: true))
        .disabled(!canTakeControl)
        .padding(.horizontal, Layout.barInset)
        .floatingBar()
    }

    private var heldBar: some View {
        HStack(spacing: Spacing.s) {
            if !view.takenHere {
                Button("Continue") {
                    withAnimation(Motion.arrive(reduced: reduceMotion)) { warningUp = true }
                }
                .buttonStyle(.action(.secondary, fullWidth: true))
                .disabled(!screenConnected || view.controlPending)
            }
            handBackButton(fullWidth: view.takenHere)
        }
        .padding(.horizontal, Layout.barInset)
        .floatingBar()
    }

    private func handBackButton(fullWidth: Bool) -> some View {
        Button(action: actions.handBack) {
            BusyLabel("Hand back", busy: view.controlPending)
        }
        .buttonStyle(.action(.primary, fullWidth: fullWidth))
        .disabled(view.controlPending)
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

    /// Control was lost, the terminal came in front, the panel closed or
    /// the app went inactive: the keyboard goes, what was still queued is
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
    /// The screen is the terminal's live tile: it only shows.
    var isTile: Bool
    /// In control: a tap on the screen, as a desktop pixel.
    var tap: ((CGPoint) -> Void)?
    /// The user's pointer, in desktop pixels, while it is drawn.
    var pointer: CGPoint?
}

/// The screen as a live tile in the terminal's top bar, while the terminal
/// is in front.
enum ScreenTile {
    static let size = CGSize(width: 64, height: 40)
    /// From the terminal's top and trailing edges.
    static let inset: CGFloat = 10
    /// The whole desktop: the tile has the desktop's shape, so Fill is Fit.
    static let camera = ScreenCamera(viewport: size)
}

/// Where the deck's parts sit under the header. The frame is 16:15 unless
/// the phone is too short for it over the key row and the keyboard; then it
/// is shorter in every state, so it never resizes.
private struct DeckLayout {
    let size: CGSize
    /// The screen frame.
    let screen: CGRect
    /// The key row, 8 under the frame.
    let keys: CGRect
    /// Under the key row: the trackpad, over the keyboard's rectangle.
    let hands: CGRect
    /// The terminal docked: under the frame, above the bottom bar.
    let dock: CGRect
    /// The terminal in front: the frame's place, and its key row's.
    let front: CGRect
    /// The screen as the terminal's tile.
    let tile: CGRect

    init(size: CGSize, keyboard: CGFloat) {
        self.size = size
        let width = max(0, size.width - Layout.sheetInset * 2)
        let rowHeight = Spacing.s + Layout.tapTarget
        let height = max(0, min(width * 15 / 16, size.height - rowHeight - Layout.edgeVertical - keyboard))
        let bottom = size.height - Layout.edgeVertical
        screen = CGRect(x: Layout.sheetInset, y: 0, width: width, height: height)
        keys = CGRect(x: Layout.edge, y: height + Spacing.s, width: max(0, size.width - Layout.edge * 2),
                      height: Layout.tapTarget)
        hands = CGRect(x: Layout.sheetInset, y: keys.maxY + Spacing.s, width: width,
                       height: max(0, bottom - keys.maxY - Spacing.s))
        dock = CGRect(x: Layout.sheetInset, y: height + Spacing.s, width: width,
                      height: max(0, bottom - Layout.barHeight - Spacing.s - height - Spacing.s))
        front = CGRect(x: Layout.sheetInset, y: 0, width: width, height: keys.maxY)
        tile = CGRect(origin: CGPoint(x: screen.maxX - ScreenTile.inset - ScreenTile.size.width, y: ScreenTile.inset),
                      size: ScreenTile.size)
    }
}

private extension View {
    /// At a rectangle of the deck, measured from its top-left corner.
    func placed(in rect: CGRect) -> some View {
        frame(width: rect.width, height: rect.height).offset(x: rect.minX, y: rect.minY)
    }
}

/// What taking control means, in plain words (handoff 8.1). Presented
/// with `bottomSheet`, which brings the chrome.
private struct TakeControlWarning: View {
    let confirm: () -> Void
    let cancel: () -> Void

    var body: some View {
        SheetHeading(status: StatusLabel("Before you take control", tone: .user, mark: .ringing)) {
            Text("The agent still sees this machine")
                .type(.sheetTitle)
                .foregroundStyle(Palette.text)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityAddTraits(.isHeader)
        }

        VStack(alignment: .leading, spacing: Spacing.m) {
            point("eye", "The agent can see the screen and everything you type here.")
            point("person.badge.key", "Whatever you sign in to stays in the agent's browser.")
            point("stop.circle", "Taking control doesn't stop the agent. Stop in the thread does.")
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .panel()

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
                .type(.callout, weight: .regular)
                .foregroundStyle(Palette.textStrong)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

// MARK: - The screen area's states

/// What the screen area shows for each phase but the live page. Asleep, a
/// tap on the frame (or its button) starts the machine: looking at the
/// panel never does.
struct MachineScreenMessage: View {
    let phase: LiveViewPhase
    let retry: () -> Void
    var allowsRetry = true
    var wake: () -> Void = {}

    var body: some View {
        EmptyState(mark: mark, title: title, detail: detail) {
            if canRetry {
                Button("Try again", action: retry)
                    .buttonStyle(.action(.secondary, size: .small))
            } else if phase == .asleep {
                Button("Start the machine", action: wake)
                    .buttonStyle(.action(.secondary, size: .small))
            }
        }
        .background(Palette.card)
        // Asleep, a tap anywhere on the frame starts it too.
        .contentShape(.rect)
        .onTapGesture { if phase == .asleep { wake() } }
    }

    private var mark: EmptyMark {
        switch phase {
        case .loading, .starting, .waitingForMachine: .progress
        default: .symbol(symbol)
        }
    }

    private var symbol: String {
        switch phase {
        case .asleep: "moon.zzz"
        case .unavailable: "display.trianglebadge.exclamationmark"
        case .failed: "exclamationmark.triangle"
        case .error: "exclamationmark.circle"
        default: "display"
        }
    }

    private var title: String {
        switch phase {
        case .idle: ""
        case .loading: "Opening the screen…"
        case .starting: "Starting the machine…"
        case .waitingForMachine: "Waiting for a machine"
        case .asleep: "The machine isn't running"
        case .unavailable: "No screen right now"
        case .failed: "The thread failed"
        case .error(let text): text
        case .showing, .sample: ""
        }
    }

    private var detail: String? {
        switch phase {
        case .waitingForMachine: "It starts by itself when one is free."
        case .asleep: "Tap to start it. A message starts it too."
        case .unavailable: "The machine has no screen to show at the moment."
        case .failed: "Its next message tries again on a new machine."
        default: nil
        }
    }

    private var canRetry: Bool {
        guard allowsRetry else { return false }
        switch phase {
        case .unavailable, .error: return true
        default: return false
        }
    }
}
