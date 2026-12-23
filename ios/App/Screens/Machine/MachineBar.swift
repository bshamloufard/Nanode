import SwiftUI

/// History's bar, in history's place: a moon that lets the machine rest,
/// the one thing to do next, and a white button that makes the open row
/// larger. While the user drives, the keyboard and the way to hand back;
/// in the terminal, its keys.
struct MachineFoot: View {
    let story: MachineStory
    let motion: MachineMotion
    let asking: Bool
    let isDriving: Bool
    let isTurned: Bool
    let isLit: Bool
    let isBusy: Bool
    @Binding var keyboardUp: Bool
    /// The terminal, while it is the one open.
    let shell: TerminalAccess?
    let act: () -> Void
    let dismiss: () -> Void
    let confirm: () -> Void
    let enlarge: () -> Void
    let rest: () -> Void

    private static let height: CGFloat = 48

    var body: some View {
        ZStack {
            if let shell {
                TerminalFoot(terminal: shell).transition(.focus)
            } else {
                HStack(spacing: 10) {
                    leading
                    middle.frame(maxWidth: .infinity)
                    trailing
                }
                .transition(.focus)
            }
        }
        .frame(height: Self.height)
        .padding(.horizontal, Layout.edge)
        .animation(Motion.swapIn, value: asking)
        .animation(Motion.swapIn, value: isDriving)
        .animation(Motion.swapIn, value: isTurned)
        .animation(Motion.swapIn, value: shell == nil)
        .modifier(FootPlace(motion: motion))
    }

    @ViewBuilder private var leading: some View {
        if asking {
            pill("Not now", action: dismiss)
        } else if isDriving {
            round(keyboardUp ? "keyboard.chevron.compact.down" : "keyboard",
                  label: keyboardUp ? "Hide the keyboard" : "Type into the machine") { keyboardUp.toggle() }
        } else if !isTurned {
            round("moon", label: "Let the machine rest", action: rest)
        }
    }

    @ViewBuilder private var middle: some View {
        if asking {
            Button(action: confirm) { label("Take control").foregroundStyle(Palette.onPrimary).background(Palette.text, in: .capsule) }
                .buttonStyle(.press())
        } else if isTurned {
            Color.clear
        } else {
            pill(story.next.title, busy: isBusy, enabled: story.next != .wait, action: act)
        }
    }

    @ViewBuilder private var trailing: some View {
        if !asking, !isDriving, motion.open != .screen || isLit {
            let isLarge = isTurned || motion.isWhole
            Button(action: enlarge) {
                Glyph(isLarge ? "arrow.up.right.and.arrow.down.left" : "arrow.down.left.and.arrow.up.right", color: Palette.onPrimary)
                    .frame(width: Self.height, height: Self.height)
                    .background(Palette.text, in: .circle)
            }
            .buttonStyle(.press(.icon))
            .accessibilityLabel(isLarge ? "Back to all of the machine" : motion.open == .screen ? "Fill the phone, sideways" : "Make it larger")
            .transition(.swap)
        }
    }

    private func pill(_ title: String, busy: Bool = false, enabled: Bool = true, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            label(title, busy: busy)
                .foregroundStyle(enabled ? Palette.text : Palette.textFaint)
                .background(Palette.fillQuiet, in: .capsule)
                .navGlass(in: .capsule, interactive: enabled)
        }
        .buttonStyle(.press(dimsWhenDisabled: false))
        .disabled(!enabled || busy)
    }

    private func label(_ title: String, busy: Bool = false) -> some View {
        ZStack {
            BusyLabel(title, busy: busy)
                .type(.body, weight: .semibold)
                .lineLimit(1)
                .minimumScaleFactor(0.8)
                .id(title)
                .transition(.words)
        }
        .animation(Motion.swapIn, value: title)
        .frame(maxWidth: .infinity)
        .frame(height: Self.height)
        .contentShape(.capsule)
    }

    private func round(_ symbol: String, label: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Glyph(symbol)
                .frame(width: Self.height, height: Self.height)
                .background(Palette.fillQuiet, in: .circle)
                .navGlass(in: .circle, interactive: true)
        }
        .buttonStyle(.press(.icon))
        .accessibilityLabel(label)
        .transition(.swap)
    }
}

/// The bar stands still as the side comes in, and on the keyboard while
/// there is one.
private struct FootPlace: ViewModifier {
    let motion: MachineMotion

    func body(content: Content) -> some View {
        content
            .offset(y: motion.rows.barTop - motion.rows.lift.value)
            .opacity(motion.arrival.tools)
    }
}

extension MachineStory.Next {
    var title: String {
        switch self {
        case .takeControl, .wait: "Take control"
        case .continueHere: "Continue here"
        case .handBack: "Hand back"
        case .start: "Start the machine"
        case .retry: "Try again"
        }
    }
}
