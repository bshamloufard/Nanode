import SwiftUI

/// The thread's machine, the third place: the header, a 16:10 screen area
/// (the live view), the status line, the terminal area (compact, or at full
/// height in place of the screen) and the bottom bar.
///
/// Watching: "Take control" (amber ring) and "Back to thread". The first
/// "Take control" of a visit shows the warning handoff 8.1 requires; only
/// its own "Take control" asks the backend. In control (as the backend says,
/// not as asked): the amber ring, "You're in control", and the control bar
/// arriving with an overshoot, with "Hand back" as the one primary button.
struct MachinePanel<Screen: View, Terminal: View>: View {
    let state: MachineState
    let view: MachineViewState
    let actions: MachineActions
    let close: () -> Void
    /// Whether the panel is settled on screen; a new visit shows the
    /// warning again.
    let visible: Bool
    /// The page's keyboard: keys and text go here while in control.
    let remote: LiveViewRemote?
    /// The screen is connected and can be driven.
    var screenConnected = true
    @ViewBuilder var screen: () -> Screen
    /// The terminal area; its binding says whether it is at full height.
    @ViewBuilder var terminal: (Binding<Bool>) -> Terminal

    @State private var warned = false
    @State private var warningUp = false
    @State private var keyboardUp = false
    @State private var typed = ""
    /// What the page has been sent of `typed` (onChange may skip states).
    @State private var sent = ""
    @State private var latched: Set<LiveViewRemote.Key> = []
    /// The terminal at full height, in place of the screen and the status.
    @State private var terminalFull = false
    @FocusState private var fieldFocused: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.scenePhase) private var scenePhase

    /// This visit drives: the backend says so, this visit asked after its
    /// warning, and the screen is connected.
    private var inControl: Bool { view.userInControl && screenConnected }
    /// The backend says the user holds control, whatever the page shows:
    /// Hand back stays reachable.
    private var userHolds: Bool { view.control == .user }
    private var tone: Tone { userHolds ? .user : state.tone }

    var body: some View {
        ZStack {
            Palette.backdrop.ignoresSafeArea()
            RadialGradient(colors: [tone.color, .clear], center: UnitPoint(x: 0.5, y: 0.3),
                           startRadius: 0, endRadius: 420)
                .opacity(0.22)
                .ignoresSafeArea()
                .animation(Motion.hueFade, value: tone)
                .allowsHitTesting(false)

            VStack(spacing: 0) {
                header

                screen()
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .aspectRatio(16 / 10, contentMode: .fit)
                    .clipShape(.rounded(Radius.card))
                    .outline(ringColor, in: .rounded(Radius.card), lineWidth: inControl ? 2 : 1)
                    .shadow(color: inControl ? Palette.outline(of: Palette.amber) : .clear, radius: 20)
                    .opacity(view.offline ? 0.5 : 1)
                    .padding(.horizontal, Layout.edge)
                    .padding(.top, Spacing.s)
                    .animation(Motion.tone, value: inControl)
                    // Full width first; only the keyboard may squeeze it.
                    .layoutPriority(keyboardUp && fieldFocused ? 0 : 2)
                    // At full height the terminal takes the room; the
                    // screen stays (hidden) so the live view is not torn down.
                    .frame(maxHeight: terminalFull ? 0 : nil)
                    .opacity(terminalFull ? 0 : 1)
                    .clipped()
                    .accessibilityHidden(terminalFull)

                if !terminalFull {
                    statusLine
                        .padding(.horizontal, Layout.margin)
                        .padding(.top, Spacing.l)
                        .layoutPriority(1)
                        .transition(.opacity)
                }

                if keyboardUp && fieldFocused {
                    // The keyboard needs the room; the screen stays.
                    Spacer(minLength: Spacing.s)
                } else {
                    terminal($terminalFull)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                        .clipShape(.rounded(Radius.card))
                        .padding(.horizontal, Layout.edge)
                        .padding(.top, terminalFull ? Spacing.s : Spacing.l)
                        .padding(.bottom, terminalFull ? Spacing.xs : Spacing.m)
                }
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            ZStack {
                if inControl {
                    controlBar
                        .transition(.asymmetric(
                            insertion: .scale(scale: 0.92, anchor: .bottom).combined(with: .opacity),
                            removal: .opacity))
                } else if userHolds {
                    heldBar
                        .transition(.opacity.combined(with: .offset(y: Spacing.m)))
                } else if !terminalFull {
                    // At full height the terminal's key row is the bar.
                    watchBar
                        .transition(.opacity.combined(with: .offset(y: Spacing.m)))
                }
            }
            .floatingBarInset()
            .animation(Motion.arrive(reduced: reduceMotion), value: inControl)
            .animation(Motion.arrive(reduced: reduceMotion), value: userHolds)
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
        // The app switcher's snapshot shows neither the desktop nor what was
        // typed: covered whenever the app is not active.
        .overlay {
            if scenePhase != .active {
                EmptyState(mark: .symbol("display"), title: "")
                    .background(Palette.backdrop)
                    .ignoresSafeArea()
            }
        }
        .onChange(of: visible) { _, now in
            if !now {
                terminalFull = false
                warned = false
                warningUp = false
                keyboardUp = false
                typed = ""
                sent = ""
                latched = []
            }
        }
        .onChange(of: inControl) { _, now in
            if !now {
                remote?.cancelTyping()
                keyboardUp = false
                fieldFocused = false
                typed = ""
                sent = ""
                latched = []
            }
        }
    }

    // MARK: Header and status

    private var ringColor: Color {
        if inControl { return Palette.amber }
        switch state.status {
        case .agentDriving, .waking, .waitingForMachine: return Palette.outline(of: Palette.blue)
        case .userInControl: return Palette.outline(of: Palette.amber)
        case .asleep: return Palette.hairline
        case .failed: return Palette.outline(of: Palette.red)
        }
    }

    private var header: some View {
        ScreenHeader(title: state.title, subtitle: state.subtitle) {
            IconButton("chevron.left", label: "Back to thread", action: close)
        }
    }

    private var statusLine: some View {
        VStack(alignment: .leading, spacing: Spacing.xs) {
            HStack(spacing: Spacing.s) {
                StatusDot(color: tone.color, pulsing: userHolds || state.pulsing)
                Text(userHolds ? (view.takenHere ? "You're in control" : "In control from elsewhere") : statusText)
                    .type(.button)
                    .foregroundStyle(state.status == .asleep && !userHolds ? Palette.textSecondary : tone.color)
                if view.offline {
                    Text("· Offline").type(.button).foregroundStyle(Palette.textTertiary)
                }
            }
            Text(detailText)
                .type(.subtitle)
                .foregroundStyle(Palette.textSecondary)
                .lineLimit(2)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .fixedSize(horizontal: false, vertical: true)
        .animation(Motion.tone, value: inControl)
        .accessibilityElement(children: .combine)
    }

    private var statusText: String {
        if view.control == .agent, case .showing = view.phase { return "Agent is driving" }
        return state.statusText
    }

    private var detailText: String {
        if view.handBackPending { return "Control has not been handed back yet. Nanode keeps trying." }
        if userHolds && !view.takenHere {
            return "Control was taken on another device or in an earlier visit. Hand it back, or continue here."
        }
        if userHolds && !inControl { return "The screen is not showing. You can still hand control back." }
        if inControl {
            return keyboardUp ? "Typing goes to the machine. The agent sees it too."
                : "Tap the screen to click. The agent still sees everything here."
        }
        return state.detail ?? " "
    }

    // MARK: Watching: Take control, Back to thread

    private var canTakeControl: Bool {
        guard !view.offline, !view.controlPending, screenConnected else { return false }
        switch view.phase {
        case .showing, .sample: return view.control != .user
        default: return false
        }
    }

    private var watchBar: some View {
        VStack(spacing: Spacing.s) {
            HStack(spacing: Spacing.s) {
                Button {
                    if warned {
                        actions.takeControl()
                    } else {
                        withAnimation(Motion.arrive(reduced: reduceMotion)) { warningUp = true }
                    }
                } label: {
                    BusyLabel("Take control", busy: view.controlPending)
                }
                .buttonStyle(.action(.attention, fullWidth: true))
                .disabled(!canTakeControl)

                Button("Back to thread", action: close)
                    .buttonStyle(.action(.secondary))
            }
            .padding(.horizontal, Spacing.s - Spacing.xxs)
            .floatingBar()

            Text("Swipe right to return")
                .type(.caption)
                .foregroundStyle(Palette.textFaint)
                .accessibilityHidden(true)
        }
    }

    // MARK: Held without a live screen here: Hand back, or Continue

    private var heldBar: some View {
        HStack(spacing: Spacing.s) {
            if !view.takenHere {
                Button("Continue") {
                    withAnimation(Motion.arrive(reduced: reduceMotion)) { warningUp = true }
                }
                .buttonStyle(.action(.attention, fullWidth: true))
                .disabled(!screenConnected || view.controlPending)
            }
            handBackButton(fullWidth: view.takenHere)
        }
        .padding(.horizontal, Spacing.s - Spacing.xxs)
        .floatingBar()
    }

    private func handBackButton(fullWidth: Bool) -> some View {
        Button(action: actions.handBack) {
            BusyLabel("Hand back", busy: view.controlPending)
        }
        .buttonStyle(.action(.primary, fullWidth: fullWidth))
        .disabled(view.controlPending)
    }

    // MARK: In control: keys, text, Hand back

    private var controlBar: some View {
        VStack(spacing: Spacing.s) {
            if keyboardUp {
                TextField("", text: $typed, prompt: Text("Type into the machine").foregroundStyle(Palette.textTertiary))
                    .type(.mono)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .submitLabel(.return)
                    .focused($fieldFocused)
                    .inputField()
                    .onChange(of: typed) { _, new in send(to: new) }
                    .onSubmit {
                        remote?.press(.enter, modifiers: takeLatched())
                        remote?.resetCount()
                        typed = ""
                        sent = ""
                        fieldFocused = true
                    }
                    .transition(.rise)
                    .accessibilityLabel("Type into the machine")
            }
            KeyRow {
                ForEach(Self.keyRow, id: \.key) { item in
                    KeyCap(item.label, spoken: item.spoken, latched: latched.contains(item.key)) { tap(item.key) }
                }
            }

            HStack(spacing: Spacing.s) {
                IconButton(
                    "keyboard", label: keyboardUp ? "Hide the keyboard" : "Type into the machine",
                    surface: .fill, isOn: keyboardUp
                ) {
                    withAnimation(Motion.rise(reduced: reduceMotion)) { keyboardUp.toggle() }
                    fieldFocused = keyboardUp
                }

                Text("Tap to click · two fingers to scroll")
                    .type(.caption)
                    .foregroundStyle(Palette.textTertiary)
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
                    .frame(maxWidth: .infinity)

                handBackButton(fullWidth: false)
            }
        }
        .padding(Spacing.s)
        // The bar keeps its rows; the screen above gives way instead.
        .fixedSize(horizontal: false, vertical: true)
        .floatingBar(ring: Palette.outline(of: Palette.amber))
    }

    private static var keyRow: [(key: LiveViewRemote.Key, label: String, spoken: String)] { machineKeyRow }

    /// A modifier latches until the next key; any other key goes at once.
    private func tap(_ key: LiveViewRemote.Key) {
        if key.isModifier {
            if latched.contains(key) { latched.remove(key) } else { latched.insert(key) }
        } else {
            remote?.press(key, modifiers: takeLatched())
        }
    }

    private func takeLatched() -> [LiveViewRemote.Key] {
        defer { latched = [] }
        return [LiveViewRemote.Key.ctrl, .alt, .cmd].filter { latched.contains($0) }
    }

    /// Sends what changed in the field: new characters typed, deletions as
    /// Backspace (as noVNC's own keyboard field does).
    private func send(to new: String) {
        let old = sent
        sent = new
        if new.isEmpty, !old.isEmpty, let remote {
            // Cleared: stop what is still queued, and take back only what
            // reached the page.
            remote.backspace(remote.cancelTyping())
            remote.resetCount()
            return
        }
        let common = zip(old, new).prefix { $0 == $1 }.count
        let removed = old.count - common
        let added = String(new.dropFirst(common))
        remote?.backspace(removed)
        if !added.isEmpty { remote?.type(added, modifiers: takeLatched()) }
    }

    // MARK: The warning before taking control

    private func dismissWarning() {
        withAnimation(Motion.dismiss(reduced: reduceMotion)) { warningUp = false }
    }
}

/// The design's key row: esc, tab, ctrl, ⌥, ⌘ and the arrows.
private let machineKeyRow: [(key: LiveViewRemote.Key, label: String, spoken: String)] = [
        (.escape, "esc", "Escape"), (.tab, "tab", "Tab"), (.ctrl, "ctrl", "Control"),
        (.alt, "⌥", "Option"), (.cmd, "⌘", "Command"), (.left, "←", "Left arrow"),
        (.up, "↑", "Up arrow"), (.down, "↓", "Down arrow"), (.right, "→", "Right arrow"),
    ]

/// What taking control means, in plain words (handoff 8.1). Presented
/// with `bottomSheet`, which brings the chrome.
private struct TakeControlWarning: View {
    let confirm: () -> Void
    let cancel: () -> Void

    var body: some View {
        SheetHeading(status: StatusLabel("Before you take control", color: Palette.amber, mark: .ringing)) {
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
            Glyph(symbol, size: .small, color: Palette.amber)
                .frame(width: 20)
            Text(text)
                .type(.callout, weight: .regular)
                .foregroundStyle(Palette.textStrong)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

// MARK: - The screen area's states

/// What the screen area shows for each phase but the live page.
struct MachineScreenMessage: View {
    let phase: LiveViewPhase
    let retry: () -> Void
    var allowsRetry = true

    var body: some View {
        EmptyState(mark: mark, title: title, detail: detail) {
            if canRetry {
                Button("Try again", action: retry)
                    .buttonStyle(.action(.secondary, size: .small))
            }
        }
        .background(Palette.well)
    }

    private var mark: EmptyMark {
        switch phase {
        case .loading, .waking, .waitingForMachine: .progress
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
        case .waking: "Waking the machine…"
        case .waitingForMachine: "Waiting for a machine"
        case .asleep: "The thread is asleep"
        case .unavailable: "No screen right now"
        case .failed: "The thread failed"
        case .error(let text): text
        case .showing, .sample: ""
        }
    }

    private var detail: String? {
        switch phase {
        case .waitingForMachine: "It starts by itself when one is free."
        case .asleep: "Send a message to wake it, then come back to watch."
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
