import SwiftUI

/// The thread's machine, the third place: the header, a 16:10 screen area
/// (the live view), the status line, the terminal area (a placeholder until
/// phase D, showing the newest tool line) and the bottom bar.
///
/// Watching: "Take control" (amber ring) and "Back to thread". The first
/// "Take control" of a visit shows the warning handoff 8.1 requires; only
/// its own "Take control" asks the backend. In control (as the backend says,
/// not as asked): the amber ring, "You're in control", and the control bar
/// arriving with an overshoot, with "Hand back" as the one primary button.
struct MachinePanel<Screen: View>: View {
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

    @State private var warned = false
    @State private var warningUp = false
    @State private var keyboardUp = false
    @State private var typed = ""
    /// What the page has been sent of `typed` (onChange may skip states).
    @State private var sent = ""
    @State private var latched: Set<LiveViewRemote.Key> = []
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
            Palette.machineBackground.ignoresSafeArea()
            RadialGradient(colors: [tone.color, .clear], center: UnitPoint(x: 0.5, y: 0.3),
                           startRadius: 0, endRadius: 420)
                .opacity(0.22)
                .ignoresSafeArea()
                .animation(.easeInOut(duration: 1), value: tone)
                .allowsHitTesting(false)

            VStack(spacing: 0) {
                header
                    .padding(.horizontal, 16)
                    .padding(.top, 4)

                screen()
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .aspectRatio(16 / 10, contentMode: .fit)
                    .clipShape(.rect(cornerRadius: 20, style: .continuous))
                    .overlay {
                        RoundedRectangle(cornerRadius: 20, style: .continuous)
                            .strokeBorder(ringColor, lineWidth: inControl ? 2 : 1)
                    }
                    .shadow(color: inControl ? Palette.amber.opacity(0.35) : .clear, radius: 20)
                    .opacity(view.offline ? 0.5 : 1)
                    .padding(.horizontal, 8)
                    .padding(.top, 16)
                    .animation(.easeInOut(duration: 0.6), value: inControl)
                    // Full width first; only the keyboard may squeeze it.
                    .layoutPriority(keyboardUp && fieldFocused ? 0 : 2)

                statusLine
                    .padding(.horizontal, 20)
                    .padding(.top, 16)
                    .layoutPriority(1)

                if keyboardUp && fieldFocused {
                    // The keyboard needs the room; the screen stays.
                    Spacer(minLength: 8)
                } else {
                    MachineTerminalPlaceholder(lastLine: view.lastToolLine)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                        .clipShape(.rect(cornerRadius: 20, style: .continuous))
                        .padding(.horizontal, 8)
                        .padding(.top, 16)
                        .padding(.bottom, 12)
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
                        .transition(.opacity.combined(with: .offset(y: 12)))
                } else {
                    watchBar
                        .transition(.opacity.combined(with: .offset(y: 12)))
                }
            }
            .animation(Motion.arrive(reduced: reduceMotion), value: inControl)
            .animation(Motion.arrive(reduced: reduceMotion), value: userHolds)
        }
        // Over the bottom bar too.
        .overlay { warningSheet }
        // The app switcher's snapshot shows neither the desktop nor what was
        // typed: covered whenever the app is not active.
        .overlay {
            if scenePhase != .active {
                ZStack {
                    Palette.machineBackground
                    Image(systemName: "display")
                        .font(.system(size: 28, weight: .light))
                        .foregroundStyle(Palette.text(0.3))
                }
                .ignoresSafeArea()
            }
        }
        .onChange(of: visible) { _, now in
            if !now {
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
        case .agentDriving, .waking, .waitingForMachine: return Palette.blue.opacity(0.35)
        case .userInControl: return Palette.amber.opacity(0.6)
        case .asleep: return Color.white.opacity(0.08)
        case .failed: return Palette.red.opacity(0.35)
        }
    }

    private var header: some View {
        HStack(spacing: 10) {
            GlassIconButton(accessibilityLabel: "Back to thread", action: close) {
                Image(systemName: "chevron.left")
                    .font(.system(size: 17, weight: .semibold))
                    .foregroundStyle(Palette.text)
            }
            VStack(spacing: 3) {
                Text(state.title)
                    .type(.rowTitle, weight: .semibold)
                    .foregroundStyle(Palette.text)
                    .lineLimit(1)
                Text(state.subtitle)
                    .type(.monoSmall)
                    .foregroundStyle(Palette.text(0.45))
                    .lineLimit(1)
            }
            .frame(maxWidth: .infinity)
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isHeader)
            Color.clear.frame(width: 44, height: 44)
        }
    }

    private var statusLine: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                StatusDot(color: tone.color, size: 8, pulsing: userHolds || state.pulsing)
                Text(userHolds ? (view.takenHere ? "You're in control" : "In control from elsewhere") : statusText)
                    .type(.button)
                    .foregroundStyle(state.status == .asleep && !userHolds ? Palette.text(0.5) : tone.color)
                if view.offline {
                    Text("· Offline").type(.button).foregroundStyle(Palette.text(0.45))
                }
            }
            Text(detailText)
                .type(.subtitle, size: 13.5)
                .foregroundStyle(Palette.text(0.6))
                .lineLimit(2)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .fixedSize(horizontal: false, vertical: true)
        .animation(.easeInOut(duration: 0.5), value: inControl)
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
        VStack(spacing: 10) {
            HStack(spacing: 8) {
                Button {
                    if warned {
                        actions.takeControl()
                    } else {
                        withAnimation(Motion.arrive(reduced: reduceMotion)) { warningUp = true }
                    }
                } label: {
                    HStack(spacing: 8) {
                        if view.controlPending { ProgressView().controlSize(.small).tint(Palette.amber) }
                        Text("Take control")
                    }
                }
                .buttonStyle(AmberRingButtonStyle(height: 46, weight: .semibold))
                .disabled(!canTakeControl)

                Button("Back to thread", action: close)
                    .buttonStyle(SecondaryButtonStyle(height: 46))
            }
            .padding(.horizontal, 8)
            .frame(height: 62)
            .navGlass(in: .capsule)

            Text("Swipe right to return")
                .type(.caption)
                .foregroundStyle(Palette.text(0.35))
                .accessibilityHidden(true)
        }
        .padding(.horizontal, 10)
        .padding(.bottom, 4)
    }

    // MARK: Held without a live screen here: Hand back, or Continue

    private var heldBar: some View {
        HStack(spacing: 8) {
            if !view.takenHere {
                Button("Continue") {
                    withAnimation(Motion.arrive(reduced: reduceMotion)) { warningUp = true }
                }
                .buttonStyle(AmberRingButtonStyle(height: 46, weight: .semibold))
                .disabled(!screenConnected || view.controlPending)
            }
            Button(action: actions.handBack) {
                HStack(spacing: 6) {
                    if view.controlPending { ProgressView().controlSize(.small).tint(Palette.onPrimary) }
                    Text("Hand back")
                }
            }
            .buttonStyle(PrimaryButtonStyle(height: 46, fullWidth: view.takenHere))
            .disabled(view.controlPending)
        }
        .padding(.horizontal, 8)
        .frame(height: 62)
        .navGlass(in: .capsule)
        .padding(.horizontal, 10)
        .padding(.bottom, 4)
    }

    // MARK: In control: keys, text, Hand back

    private var controlBar: some View {
        VStack(spacing: 10) {
            if keyboardUp {
                TextField("", text: $typed, prompt: Text("Type into the machine").foregroundStyle(Palette.text(0.4)))
                    .type(.callout, weight: .regular)
                    .fontDesign(.monospaced)
                    .foregroundStyle(Palette.text)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .submitLabel(.return)
                    .focused($fieldFocused)
                    .padding(.horizontal, 14)
                    .frame(height: 40)
                    .background(Color.black.opacity(0.3), in: .capsule)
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
            ScrollView(.horizontal) {
                HStack(spacing: 6) {
                    ForEach(Self.keyRow, id: \.key) { item in
                        Button {
                            tap(item.key)
                        } label: {
                            Text(item.label)
                                .type(.label)
                                .fontDesign(.monospaced)
                                .foregroundStyle(latched.contains(item.key) ? Palette.onPrimary : Palette.text)
                                .frame(minWidth: 34)
                                .padding(.horizontal, 9)
                                .frame(height: 34)
                                .background(
                                    latched.contains(item.key) ? Palette.amber : Color.white.opacity(0.09),
                                    in: .rect(cornerRadius: 10, style: .continuous))
                                .frame(minHeight: 44)
                        }
                        .buttonStyle(.press(0.88))
                        .accessibilityLabel(item.spoken)
                        .accessibilityAddTraits(latched.contains(item.key) ? .isSelected : [])
                    }
                }
            }
            .scrollIndicators(.hidden)
            // Its own row: a horizontal scroll view would otherwise give up
            // its height when the keyboard squeezes the bar.
            .frame(height: 44)

            HStack(spacing: 8) {
                Button {
                    withAnimation(Motion.rise(reduced: reduceMotion)) { keyboardUp.toggle() }
                    fieldFocused = keyboardUp
                } label: {
                    Text("Aa")
                        .type(.label)
                        .fontDesign(.monospaced)
                        .foregroundStyle(Palette.text)
                        .frame(width: 40, height: 40)
                        .background(keyboardUp ? Color.white.opacity(0.22) : Color.white.opacity(0.09), in: .circle)
                        .frame(width: 44, height: 44)
                }
                .buttonStyle(.press(0.88))
                .accessibilityLabel(keyboardUp ? "Hide the keyboard" : "Type into the machine")

                Text("Tap to click · two fingers to scroll")
                    .type(.caption)
                    .foregroundStyle(Palette.text(0.45))
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
                    .frame(maxWidth: .infinity)

                Button(action: actions.handBack) {
                    HStack(spacing: 6) {
                        if view.controlPending { ProgressView().controlSize(.small).tint(Palette.onPrimary) }
                        Text("Hand back")
                    }
                }
                .buttonStyle(PrimaryButtonStyle(height: 40, fullWidth: false))
                .disabled(view.controlPending)
            }
        }
        .padding(10)
        // The bar keeps its rows; the screen above gives way instead.
        .fixedSize(horizontal: false, vertical: true)
        .navGlass(in: .rect(cornerRadius: 30, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 30, style: .continuous).strokeBorder(Palette.amber.opacity(0.35), lineWidth: 1)
        }
        .padding(.horizontal, 10)
        .padding(.bottom, 4)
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

    @ViewBuilder
    private var warningSheet: some View {
        ZStack(alignment: .bottom) {
            if warningUp {
                Color.black.opacity(0.45)
                    .ignoresSafeArea()
                    .onTapGesture { dismissWarning() }
                    .transition(.opacity)
                    .accessibilityLabel("Close")
                    .accessibilityAddTraits(.isButton)
                TakeControlWarning(
                    confirm: {
                        warned = true
                        dismissWarning()
                        actions.takeControl()
                    },
                    cancel: dismissWarning
                )
                .padding(.horizontal, 8)
                .padding(.bottom, 8)
                .transition(.move(edge: .bottom).combined(with: .offset(y: 40)))
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
        .ignoresSafeArea(edges: .bottom)
    }

    private func dismissWarning() {
        withAnimation(Motion.navigation(reduced: reduceMotion, duration: 0.45)) { warningUp = false }
    }
}

/// The design's key row: esc, tab, ctrl, ⌥, ⌘ and the arrows.
private let machineKeyRow: [(key: LiveViewRemote.Key, label: String, spoken: String)] = [
        (.escape, "esc", "Escape"), (.tab, "tab", "Tab"), (.ctrl, "ctrl", "Control"),
        (.alt, "⌥", "Option"), (.cmd, "⌘", "Command"), (.left, "←", "Left arrow"),
        (.up, "↑", "Up arrow"), (.down, "↓", "Down arrow"), (.right, "→", "Right arrow"),
    ]

/// What taking control means, in plain words (handoff 8.1).
private struct TakeControlWarning: View {
    let confirm: () -> Void
    let cancel: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Capsule()
                .fill(Color.white.opacity(0.25))
                .frame(width: 38, height: 5)
                .frame(maxWidth: .infinity)
                .padding(.top, 2)
                .accessibilityHidden(true)

            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 8) {
                    RingingDot()
                    Text("Before you take control").foregroundStyle(Palette.amber)
                }
                .type(.label, weight: .semibold)
                Text("The agent still sees this machine")
                    .type(.sheetTitle)
                    .foregroundStyle(Palette.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityAddTraits(.isHeader)
            }
            .padding(.horizontal, 6)

            VStack(alignment: .leading, spacing: 12) {
                point("eye", "The agent can see the screen and everything you type here.")
                point("person.badge.key", "Whatever you sign in to stays in the agent's browser.")
                point("stop.circle", "Taking control doesn't stop the agent. Stop in the thread does.")
            }
            .padding(16)
            .background(Color.white.opacity(0.05), in: .rect(cornerRadius: 18, style: .continuous))

            VStack(spacing: 10) {
                Button("Take control", action: confirm)
                    .buttonStyle(PrimaryButtonStyle(height: 52))
                Button("Not now", action: cancel)
                    .type(.rowTitle)
                    .foregroundStyle(Palette.text(0.6))
                    .frame(maxWidth: .infinity, minHeight: 44)
                    .buttonStyle(.press(0.95))
            }
        }
        .padding(.horizontal, 16)
        .padding(.top, 10)
        .padding(.bottom, 26)
        .glassEffect(.regular.tint(Color(hex: 0x1C1C20, opacity: 0.7)), in: .rect(cornerRadius: 40, style: .continuous))
        .shadow(color: .black.opacity(0.5), radius: 20, y: -10)
        .accessibilityAddTraits(.isModal)
        .accessibilityAction(.escape, cancel)
    }

    private func point(_ symbol: String, _ text: String) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Image(systemName: symbol)
                .font(.system(size: 14, weight: .semibold))
                .foregroundStyle(Palette.amber)
                .frame(width: 20)
                .accessibilityHidden(true)
            Text(text)
                .type(.callout, weight: .regular)
                .foregroundStyle(Palette.text(0.85))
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
        ZStack {
            Palette.well
            VStack(spacing: 10) {
                icon
                Text(title)
                    .type(.subtitle, weight: .semibold)
                    .foregroundStyle(Palette.text(0.75))
                if let detail {
                    Text(detail)
                        .type(.caption)
                        .foregroundStyle(Palette.text(0.5))
                        .multilineTextAlignment(.center)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if canRetry {
                    Button("Try again", action: retry)
                        .buttonStyle(SecondaryButtonStyle(height: 34))
                        .padding(.top, 2)
                }
            }
            .padding(.horizontal, 24)
        }
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder
    private var icon: some View {
        switch phase {
        case .loading, .waking, .waitingForMachine:
            ProgressView().tint(Palette.text(0.5))
        default:
            Image(systemName: symbol)
                .font(.system(size: 24, weight: .light))
                .foregroundStyle(Palette.text(0.4))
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

/// The terminal area until the real terminal arrives (phase D): the newest
/// tool line.
struct MachineTerminalPlaceholder: View {
    var lastLine: String?

    var body: some View {
        ZStack(alignment: .bottomLeading) {
            Palette.well
            VStack(alignment: .leading, spacing: 4) {
                Text("$ " + (lastLine ?? "nanode terminal"))
                    .foregroundStyle(Palette.text(0.75))
                    .lineLimit(3)
                Text("The terminal arrives in the next phase.")
                    .foregroundStyle(Palette.text(0.4))
                BlinkingCaret()
                    .padding(.top, 2)
            }
            .type(.monoTiny)
            .padding(14)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(lastLine.map { "Newest step: \($0)" } ?? "The terminal arrives in the next phase")
    }
}
