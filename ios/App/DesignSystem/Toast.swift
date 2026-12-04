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
            .padding(.horizontal, 16)
            .frame(height: 38)
            .navGlass(in: .capsule)
            .shadow(color: .black.opacity(0.4), radius: 10, y: 8)
            .accessibilityAddTraits(.isStaticText)
    }
}

/// Shows `toast` when its id changes and hides it after `duration`.
struct ToastHost: ViewModifier {
    let toast: ToastState?
    var duration: Duration = .seconds(2.2)
    @State private var visible: ToastState?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content
            .overlay(alignment: .top) {
                ZStack {
                    if let visible {
                        ToastView(text: visible.text)
                            .transition(
                                .asymmetric(
                                    insertion: .opacity.combined(with: .scale(scale: 0.9)).combined(with: .offset(y: -16)),
                                    removal: .opacity.combined(with: .scale(scale: 0.9)).combined(with: .offset(y: -16))
                                )
                            )
                            .id(visible.id)
                    }
                }
                .padding(.top, 52)
                .allowsHitTesting(false)
            }
            .task(id: toast?.id) {
                guard let toast else { return }
                withAnimation(Motion.pop(reduced: reduceMotion)) { visible = toast }
                AccessibilityNotification.Announcement(toast.text).post()
                try? await Task.sleep(for: duration)
                guard !Task.isCancelled else { return }
                withAnimation(.easeOut(duration: 0.3)) { visible = nil }
            }
    }
}

extension View {
    func toastHost(_ toast: ToastState?) -> some View { modifier(ToastHost(toast: toast)) }
}
