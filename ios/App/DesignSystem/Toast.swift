import SwiftUI

/// A short message that arrives at the top and leaves by itself. It is on
/// the navigation layer, so it is glass, and it overshoots as it arrives.
struct ToastView: View {
    let text: String

    var body: some View {
        Text(text)
            .type(.callout)
            .foregroundStyle(Palette.text)
            .lineLimit(1)
            .padding(.horizontal, Spacing.l)
            .frame(height: Layout.tapTarget)
            .navGlass(in: .capsule)
            .elevation(.bar)
            .accessibilityAddTraits(.isStaticText)
    }
}

/// Shows `toast` when its id changes and hides it after `duration`.
struct ToastHost: ViewModifier {
    let toast: ToastState?
    var duration: Duration = .seconds(2.2)
    @State private var visible: ToastState?

    /// Under the header's controls, so that both can be read.
    private static let top: CGFloat = 52
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    /// In and out by the same way.
    private var arrival: AnyTransition {
        let away = Motion.toastAway(reduced: reduceMotion)
        return .opacity.combined(with: .scale(scale: away.scale)).combined(with: .offset(y: -away.rise))
    }

    func body(content: Content) -> some View {
        content
            .overlay(alignment: .top) {
                ZStack {
                    if let visible {
                        ToastView(text: visible.text)
                            .transition(arrival)
                            .id(visible.id)
                    }
                }
                .padding(.top, Self.top)
                .allowsHitTesting(false)
            }
            .task(id: toast?.id) {
                guard let toast else { return }
                withAnimation(Motion.pop(reduced: reduceMotion)) { visible = toast }
                AccessibilityNotification.Announcement(toast.text).post()
                try? await Task.sleep(for: duration)
                guard !Task.isCancelled else { return }
                withAnimation(Motion.leave) { visible = nil }
            }
    }
}

extension View {
    func toastHost(_ toast: ToastState?) -> some View { modifier(ToastHost(toast: toast)) }
}
