import SwiftUI

/// A message under a resting finger: where it stands on the screen, and
/// what it takes to draw it there once more.
struct HeldMessage: Equatable {
    let bubble: MessageBubble.Words
    let frame: CGRect
}

/// The held message in focus where it stands, the page behind it soft, and
/// under it what can be done with it.
struct HeldMessageView: View {
    let held: HeldMessage
    /// It is back where it was.
    let gone: () -> Void

    @State private var isUp = false
    @State private var copies = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    /// The room Copy takes under it.
    private static let deeds: CGFloat = 76
    /// Where Copy stands under the message, and how wide it is at least.
    private static let deedX: CGFloat = 108
    private static let deedWidth: CGFloat = 140
    /// How much the message grows as it is held.
    private static let growth: CGFloat = 1.035

    var body: some View {
        GeometryReader { space in
            // One that ends too low makes the room.
            let lift = max(0, held.frame.maxY + Self.deeds - space.size.height + space.safeAreaInsets.bottom)
            ZStack(alignment: .topLeading) {
                Mist(open: isUp ? 1 : 0)
                    .contentShape(.rect)
                    .onTapGesture(perform: close)
                    .animation(GlassMotion.haze, value: isUp)
                    .accessibilityElement()
                    .accessibilityLabel("Close")
                    .accessibilityAddTraits(.isButton)
                VStack(alignment: .leading, spacing: Spacing.m) {
                    MessageBubble(words: held.bubble)
                        .frame(width: held.frame.width, height: held.frame.height)
                        .scaleEffect(isUp && !reduceMotion ? Self.growth : 1, anchor: .topTrailing)
                        .padding(.leading, held.frame.minX)
                    Button(action: copy) {
                        Label("Copy", systemImage: "doc.on.doc")
                            .type(.headline)
                            .foregroundStyle(Palette.text)
                            .frame(minWidth: Self.deedWidth, minHeight: Layout.choiceRow, alignment: .leading)
                            .contentShape(.rect)
                    }
                    .buttonStyle(.press())
                    .padding(.leading, Self.deedX)
                    .opacity(isUp ? 1 : 0)
                    .animation(isUp ? GlassMotion.words : GlassMotion.wordsOut, value: isUp)
                }
                .offset(y: held.frame.minY - (isUp ? lift : 0))
                .animation(Motion.navigation(reduced: reduceMotion), value: isUp)
            }
        }
        .ignoresSafeArea()
        .onAppear { isUp = true }
        .sensoryFeedback(.impact(weight: .light), trigger: isUp) { _, up in up }
        .sensoryFeedback(.success, trigger: copies)
        .accessibilityAddTraits(.isModal)
        .accessibilityAction(.escape, close)
    }

    private func copy() {
        UIPasteboard.general.string = held.bubble.text
        copies += 1
        close()
    }

    private func close() {
        withAnimation(GlassMotion.haze) {
            isUp = false
        } completion: {
            gone()
        }
    }
}

/// A finger that rests, and where the view under it stands on the screen.
struct RestingFinger: UIGestureRecognizerRepresentable {
    let rests: (_ origin: CGPoint) -> Void

    func makeUIGestureRecognizer(context: Context) -> UILongPressGestureRecognizer {
        let press = UILongPressGestureRecognizer()
        press.minimumPressDuration = 0.35
        return press
    }

    func handleUIGestureRecognizerAction(_ press: UILongPressGestureRecognizer, context: Context) {
        guard press.state == .began else { return }
        let global = context.converter.location(in: .global), local = context.converter.localLocation
        rests(CGPoint(x: global.x - local.x, y: global.y - local.y))
    }
}
