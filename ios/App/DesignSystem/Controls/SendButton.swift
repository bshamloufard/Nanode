import SwiftUI

/// The round send button, the composer's primary action: a quiet fill and
/// a faint arrow until there is something to send, then the light fill,
/// slightly larger. With nothing to send while the agent works, it stops
/// the agent: a square in the light fill.
struct SendButton: View {
    let enabled: Bool
    var stops = false
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Glyph(stops ? "stop.fill" : "arrow.up", color: enabled ? Palette.onPrimary : Palette.textFaint)
                .fontWeight(.bold)
                .frame(width: Layout.control, height: Layout.control)
                .background(enabled ? Palette.text : Palette.fill, in: .circle)
                // The spring is for its size alone: a colour that goes past
                // its goal is gone for a moment.
                .animation(Motion.pressDown, value: enabled)
                .scaleEffect(enabled ? 1.08 : 1)
                .animation(Motion.pressRelease, value: enabled)
                .frame(width: Layout.tapTarget, height: Layout.tapTarget)
        }
        .buttonStyle(.press(.icon, dimsWhenDisabled: false))
        .disabled(!enabled)
        .accessibilityLabel(stops ? "Stop" : "Send")
        .accessibilityHint(stops ? "Stops the agent's turn" : "")
    }
}
