import SwiftUI

/// The thread's machine, the third place. Phase B ships the shell: the
/// header, a 16:10 screen area, the status line, a terminal area and the
/// bottom bar. The screen and the terminal are slots, so the live view and
/// the real terminal can replace the placeholders without touching the rest.
struct MachinePanel<Screen: View, Terminal: View>: View {
    let state: MachineState
    let tone: Tone
    let close: () -> Void
    /// Taking control arrives with the live view; nil shows the button disabled.
    var takeControl: (() -> Void)? = nil
    @ViewBuilder var screen: () -> Screen
    @ViewBuilder var terminal: () -> Terminal

    var body: some View {
        ZStack {
            Palette.machineBackground.ignoresSafeArea()
            RadialGradient(
                colors: [tone.color, .clear],
                center: UnitPoint(x: 0.5, y: 0.3),
                startRadius: 0,
                endRadius: 420
            )
            .opacity(0.22)
            .ignoresSafeArea()
            .animation(.easeInOut(duration: 1), value: tone)
            .allowsHitTesting(false)

            VStack(spacing: 0) {
                header
                    .padding(.horizontal, 16)
                    .padding(.top, 4)

                screen()
                    .aspectRatio(16 / 10, contentMode: .fit)
                    .frame(maxWidth: .infinity)
                    .clipShape(.rect(cornerRadius: 20, style: .continuous))
                    .overlay {
                        RoundedRectangle(cornerRadius: 20, style: .continuous)
                            .strokeBorder(ringColor, lineWidth: state.status == .userInControl ? 2 : 1)
                    }
                    .padding(.horizontal, 8)
                    .padding(.top, 16)

                statusLine
                    .padding(.horizontal, 20)
                    .padding(.top, 16)

                terminal()
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .clipShape(.rect(cornerRadius: 20, style: .continuous))
                    .padding(.horizontal, 8)
                    .padding(.top, 16)
                    .padding(.bottom, 12)
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) { bottomBar }
    }

    private var ringColor: Color {
        switch state.status {
        case .userInControl: Palette.amber
        case .agentDriving, .waking, .waitingForMachine: Palette.blue.opacity(0.35)
        case .asleep: Color.white.opacity(0.08)
        case .failed: Palette.red.opacity(0.35)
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
            // Balances the back button so the title stays centred.
            Color.clear.frame(width: 44, height: 44)
        }
    }

    private var statusLine: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                StatusDot(color: tone.color, size: 8, pulsing: state.pulsing)
                Text(state.statusText)
                    .type(.button)
                    .foregroundStyle(state.status == .asleep ? Palette.text(0.5) : tone.color)
            }
            if let detail = state.detail {
                Text(detail)
                    .type(.subtitle, size: 13.5)
                    .foregroundStyle(Palette.text(0.6))
                    .lineLimit(2)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .animation(.easeInOut(duration: 0.5), value: state.status)
        .accessibilityElement(children: .combine)
    }

    private var bottomBar: some View {
        VStack(spacing: 10) {
            HStack(spacing: 8) {
                Button {
                    takeControl?()
                } label: {
                    Text("Take control")
                }
                .buttonStyle(AmberRingButtonStyle(height: 46, weight: .semibold))
                .disabled(takeControl == nil)
                .accessibilityHint(takeControl == nil ? "Arrives with the live view" : "")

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
}

/// The screen area until the live view arrives.
struct MachineScreenPlaceholder: View {
    var body: some View {
        ZStack {
            Palette.well
            // A faint grid: a screen, not a card.
            Canvas { ctx, size in
                let step: CGFloat = 22
                var path = Path()
                var x: CGFloat = 0
                while x < size.width { path.move(to: .init(x: x, y: 0)); path.addLine(to: .init(x: x, y: size.height)); x += step }
                var y: CGFloat = 0
                while y < size.height { path.move(to: .init(x: 0, y: y)); path.addLine(to: .init(x: size.width, y: y)); y += step }
                ctx.stroke(path, with: .color(.white.opacity(0.035)), lineWidth: 0.5)
            }
            VStack(spacing: 10) {
                Image(systemName: "display")
                    .font(.system(size: 26, weight: .light))
                    .foregroundStyle(Palette.text(0.35))
                Text("Live view arrives in the next phase")
                    .type(.subtitle)
                    .foregroundStyle(Palette.text(0.45))
            }
        }
        .accessibilityElement(children: .combine)
    }
}

/// The terminal area until the real terminal arrives.
struct MachineTerminalPlaceholder: View {
    var body: some View {
        ZStack(alignment: .bottomLeading) {
            Palette.well
            VStack(alignment: .leading, spacing: 4) {
                Text("$ nanode terminal")
                    .foregroundStyle(Palette.text(0.75))
                Text("The terminal arrives in the next phase.")
                    .foregroundStyle(Palette.text(0.4))
                BlinkingCaret()
                    .padding(.top, 2)
            }
            .type(.monoTiny)
            .padding(14)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Terminal arrives in the next phase")
    }
}
