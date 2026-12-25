import SwiftUI

/// The bar a message is written in: the new-thread page's task and a
/// thread's composer. There is one, so both read and move alike.
///
/// At rest it is one thin line, the prompt and send, and the page above it
/// keeps the room. While the user writes (the field has the keyboard) it
/// opens into two rows: the words, and under them what goes with them
/// (`accessories`: the branch, the model, how to deliver) beside send.
/// With nothing to choose the bar stays one line while open too.
///
/// Where the bar sits is its page's: while the user writes the keyboard
/// holds the bottom, and the page places it with
/// `floatingBarInset(onKeyboard: writing)`.
///
/// `writing` is the page's state, and it is the field's editing, both
/// ways: the field sets it when it takes or gives up the keyboard, and the
/// page sets it to open or close the bar. The field is UIKit's, not a
/// `TextField` with a `FocusState`: the bar is placed with `safeAreaBar`
/// (for the scroll edge effect), and in a `safeAreaBar` `FocusState` never
/// changes, read or written (Apple's known issue 158720838).
struct ComposerBar<Accessories: View>: View {
    let prompt: String
    @Binding var writing: Bool
    /// The words, trimmed and never empty. The bar empties itself after.
    let send: (String) -> Void
    /// Set while the agent works: with nothing written, send is Stop.
    var stop: (() -> Void)? = nil
    @ViewBuilder var accessories: Accessories

    /// What is being written belongs to the bar, beside its field.
    @State private var draft = ""
    @Namespace private var bar
    @Environment(\.composerCover) private var cover
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var open: Bool { writing }
    private var text: String { draft.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        Group(subviews: accessories) { choices in
            // With nothing to choose it stays one line while open too.
            let rows = open && !choices.isEmpty
            VStack(alignment: .leading, spacing: 0) {
                HStack(alignment: .bottom, spacing: 0) {
                    field
                    if cover != .none {
                        // Something else stands there, and the button must
                        // not be found under it. In a `safeAreaBar` VoiceOver
                        // finds what is `accessibilityHidden` all the same.
                        Color.clear.frame(width: Layout.tapTarget, height: Layout.tapTarget)
                    } else if !rows {
                        sendButton.transition(.identity)
                    }
                }
                if rows {
                    HStack(spacing: 0) {
                        ForEach(choices) { $0 }
                        Spacer(minLength: 0)
                        sendButton
                    }
                    .transition(.opacity)
                }
            }
        }
        .soft(cover == .whole ? 1 : 0)
        .animation(cover == .whole ? Motion.cover : Motion.swapIn, value: cover == .whole)
        .allowsHitTesting(cover == .none)
        .padding(Layout.barInset)
        .floatingBar()
        .animation(Motion.pop(reduced: reduceMotion), value: open)
    }

    private var field: some View {
        ComposerField(prompt: prompt, text: $draft, editing: $writing)
            // On a chip's label, so the words and the choices under them
            // start on one line.
            .padding(.horizontal, Layout.barText)
            .padding(.vertical, Spacing.s)
            .frame(maxWidth: .infinity, minHeight: Layout.tapTarget, alignment: .leading)
            .contentShape(.rect)
            .onTapGesture { writing = true }
    }

    /// Send moves from the end of the line to the end of the choices: one
    /// button, so it travels there rather than fading out and in.
    private var sendButton: some View {
        let stopping = text.isEmpty ? stop : nil
        return SendButton(enabled: stopping != nil || !text.isEmpty, stops: stopping != nil, action: stopping ?? submit)
            // SwiftUI eases a button's release for half a second, and where
            // it stands with it. The bar has closed on what was sent by
            // then, so the button would come up from under it.
            .geometryGroup()
            .matchedGeometryEffect(id: "send", in: bar)
    }

    private func submit() {
        guard !text.isEmpty else { return }
        send(text)
        draft = ""
    }
}

/// Whether something stands where the composer does.
enum ComposerCover {
    case none
    /// Its words are back, and it takes no taps yet.
    case going
    case whole
}

extension EnvironmentValues {
    @Entry var composerCover = ComposerCover.none
}

/// The bar's field: a text view in the body style that grows to six lines
/// and then scrolls. It reports when it takes and gives up the keyboard
/// (`editing`), and takes or gives it up when told to.
private struct ComposerField: UIViewRepresentable {
    let prompt: String
    @Binding var text: String
    @Binding var editing: Bool

    private static let lines: CGFloat = 6

    func makeUIView(context: Context) -> UITextView {
        let view = UITextView()
        let font = TypeStyle.body.uiFont()
        view.font = font
        view.adjustsFontForContentSizeCategory = true
        view.textColor = UIColor(Palette.text)
        view.tintColor = UIColor(Palette.text)
        view.backgroundColor = .clear
        view.textContainerInset = .zero
        view.textContainer.lineFragmentPadding = 0
        view.isScrollEnabled = false
        view.accessibilityLabel = prompt
        view.delegate = context.coordinator
        view.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)

        let placeholder = UILabel()
        placeholder.text = prompt
        placeholder.font = font
        placeholder.adjustsFontForContentSizeCategory = true
        placeholder.textColor = UIColor(Palette.textTertiary)
        placeholder.isAccessibilityElement = false
        placeholder.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(placeholder)
        NSLayoutConstraint.activate([
            placeholder.leadingAnchor.constraint(equalTo: view.frameLayoutGuide.leadingAnchor),
            placeholder.trailingAnchor.constraint(lessThanOrEqualTo: view.frameLayoutGuide.trailingAnchor),
            placeholder.topAnchor.constraint(equalTo: view.frameLayoutGuide.topAnchor),
        ])
        context.coordinator.placeholder = placeholder
        return view
    }

    func updateUIView(_ view: UITextView, context: Context) {
        context.coordinator.field = self
        context.coordinator.placeholder?.text = prompt
        view.accessibilityLabel = prompt
        if view.text != text {
            view.text = text
            context.coordinator.textChanged(view)
        }
        // Asked, not done in the update: the responder chain may not be
        // changed while SwiftUI is updating views. By then the field may
        // have been told otherwise (a swipe away gives up the keyboard),
        // so it acts on what `editing` is then, not on what it was here.
        if editing != view.isFirstResponder {
            let coordinator = context.coordinator
            Task { @MainActor in
                let editing = coordinator.field.editing
                if editing, !view.isFirstResponder { view.becomeFirstResponder() }
                if !editing, view.isFirstResponder { view.resignFirstResponder() }
            }
        }
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView view: UITextView, context: Context) -> CGSize? {
        guard let width = proposal.width, let font = view.font else { return nil }
        let content = context.coordinator.contentHeight(of: view, width: width)
        return CGSize(width: width, height: min(content, ceil(font.lineHeight * Self.lines)))
    }

    func makeCoordinator() -> Coordinator { Coordinator(field: self) }

    final class Coordinator: NSObject, UITextViewDelegate {
        var field: ComposerField
        weak var placeholder: UILabel?
        /// How tall `text` in `font` is at the widths asked for so far.
        private var measured: (text: String, font: UIFont, heights: [CGFloat: CGFloat])?

        init(field: ComposerField) { self.field = field }

        func textViewDidBeginEditing(_ view: UITextView) {
            if !field.editing { field.editing = true }
        }

        func textViewDidEndEditing(_ view: UITextView) {
            if field.editing { field.editing = false }
        }

        func textViewDidChange(_ view: UITextView) {
            field.text = view.text
            textChanged(view)
        }

        /// How tall the words are at a width. Kept until the words change:
        /// SwiftUI asks, at several widths, whenever the page around the bar
        /// is laid out, so for every word that streams in above it, and a
        /// text view lays its text out anew each time.
        func contentHeight(of view: UITextView, width: CGFloat) -> CGFloat {
            let text = view.text ?? "", font = view.font ?? .preferredFont(forTextStyle: .body)
            if measured?.text != text || measured?.font != font { measured = (text, font, [:]) }
            if let height = measured?.heights[width] { return height }
            let height = view.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height
            measured?.heights[width] = height
            return height
        }

        /// Past six lines the words scroll inside the field.
        func textChanged(_ view: UITextView) {
            placeholder?.isHidden = !view.text.isEmpty
            if let font = view.font {
                view.isScrollEnabled =
                    contentHeight(of: view, width: view.bounds.width) > ceil(font.lineHeight * ComposerField.lines)
            }
            view.invalidateIntrinsicContentSize()
        }
    }
}
