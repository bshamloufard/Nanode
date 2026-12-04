import SwiftUI

/// Every press scales down (.88–.96; smaller targets compress more) and
/// releases with a spring.
struct PressStyle: ButtonStyle {
    var scale: CGFloat = 0.94
    /// Whether a disabled button fades. Off for controls that draw their own
    /// disabled look (the send button).
    var dimsWhenDisabled = true

    func makeBody(configuration: Configuration) -> some View {
        PressBody(configuration: configuration, scale: scale, dims: dimsWhenDisabled)
    }

    private struct PressBody: View {
        let configuration: Configuration
        let scale: CGFloat
        let dims: Bool
        @Environment(\.isEnabled) private var isEnabled

        var body: some View {
            configuration.label
                .contentShape(.rect)
                .scaleEffect(configuration.isPressed ? scale : 1)
                .opacity(isEnabled || !dims ? 1 : 0.4)
                .animation(configuration.isPressed ? Motion.pressDown : Motion.pressRelease,
                           value: configuration.isPressed)
        }
    }
}

extension ButtonStyle where Self == PressStyle {
    static func press(_ scale: CGFloat = 0.94, dimsWhenDisabled: Bool = true) -> PressStyle {
        PressStyle(scale: scale, dimsWhenDisabled: dimsWhenDisabled)
    }
}

/// The one primary action per screen: filled white.
struct PrimaryButtonStyle: ButtonStyle {
    var height: CGFloat = 52
    var fullWidth = true

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .type(.button, size: height >= 50 ? 16 : 15)
            .foregroundStyle(Palette.onPrimary)
            .padding(.horizontal, 20)
            .frame(maxWidth: fullWidth ? .infinity : nil, minHeight: height)
            .background(Palette.text, in: .capsule)
            .modifier(PressEffect(isPressed: configuration.isPressed, scale: 0.96))
    }
}

/// Secondary: tinted glass on the navigation layer, a quiet fill on content.
struct SecondaryButtonStyle: ButtonStyle {
    var height: CGFloat = 46
    var fullWidth = false
    var glass = false

    func makeBody(configuration: Configuration) -> some View {
        let label = configuration.label
            .type(.rowTitle)
            .foregroundStyle(Palette.text)
            .padding(.horizontal, 18)
            .frame(maxWidth: fullWidth ? .infinity : nil, minHeight: height)
        Group {
            if glass {
                label.glassEffect(.regular.tint(.white.opacity(0.06)).interactive(), in: .capsule)
            } else {
                label.background(configuration.isPressed ? Palette.text(0.16) : Palette.secondaryFill, in: .capsule)
            }
        }
        .modifier(PressEffect(isPressed: configuration.isPressed, scale: 0.95))
    }
}

/// "Take control" and other actions that hand the turn to the user: an amber ring.
struct AmberRingButtonStyle: ButtonStyle {
    var height: CGFloat = 46
    var fullWidth = true
    var weight: Font.Weight = .medium

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .type(.rowTitle, weight: weight)
            .foregroundStyle(Palette.amber)
            .padding(.horizontal, 18)
            .frame(maxWidth: fullWidth ? .infinity : nil, minHeight: height)
            .background(configuration.isPressed ? Palette.amber.opacity(0.14) : .clear, in: .capsule)
            .overlay { Capsule().strokeBorder(Palette.amber.opacity(0.55), lineWidth: 1) }
            .contentShape(.capsule)
            .modifier(PressEffect(isPressed: configuration.isPressed, scale: 0.95))
    }
}

/// A destructive action: red text on a quiet fill.
struct DestructiveButtonStyle: ButtonStyle {
    var height: CGFloat = 50

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .type(.button, size: 16)
            .foregroundStyle(Palette.red)
            .frame(maxWidth: .infinity, minHeight: height)
            .background(Palette.red.opacity(configuration.isPressed ? 0.2 : 0.12), in: .capsule)
            .modifier(PressEffect(isPressed: configuration.isPressed, scale: 0.96))
    }
}

/// The shared press response, plus the disabled look.
struct PressEffect: ViewModifier {
    let isPressed: Bool
    var scale: CGFloat
    @Environment(\.isEnabled) private var isEnabled

    func body(content: Content) -> some View {
        content
            .scaleEffect(isPressed ? scale : 1)
            .opacity(isEnabled ? 1 : 0.38)
            .animation(isPressed ? Motion.pressDown : Motion.pressRelease, value: isPressed)
    }
}

/// A 44 pt round glass button for the navigation layer (menu, back).
struct GlassIconButton<Label: View>: View {
    let accessibilityLabel: String
    let action: () -> Void
    @ViewBuilder var label: () -> Label

    var body: some View {
        Button(action: action) {
            label()
                .frame(width: 44, height: 44)
                .glassEffect(.regular.interactive(), in: .circle)
        }
        .buttonStyle(.press(0.88))
        .accessibilityLabel(accessibilityLabel)
    }
}

/// The prototype's three-bar menu glyph (16, 16 and 10 pt bars).
struct MenuGlyph: View {
    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            bar(16)
            bar(16)
            bar(10)
        }
        .frame(width: 16)
        .accessibilityHidden(true)
    }

    private func bar(_ width: CGFloat) -> some View {
        RoundedRectangle(cornerRadius: 1).fill(Palette.text).frame(width: width, height: 1.6)
    }
}

/// The round send button: dim until there is something to send, then white
/// and slightly larger.
struct SendButton: View {
    let enabled: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: "arrow.up")
                .font(.system(size: 16, weight: .bold))
                .foregroundStyle(Palette.onPrimary)
                .frame(width: 36, height: 36)
                .background(enabled ? Palette.text : Palette.text(0.22), in: .circle)
                .scaleEffect(enabled ? 1.08 : 1)
                .animation(.spring(duration: 0.35, bounce: 0.5), value: enabled)
                .frame(width: 44, height: 44)
        }
        .buttonStyle(.press(0.8, dimsWhenDisabled: false))
        .disabled(!enabled)
        .accessibilityLabel("Send")
    }
}
