import SwiftUI

// Every button in the app is one of four things:
//
// - an action button (`.buttonStyle(.action(…))`): a capsule with a title;
// - an icon button (`IconButton`, `Controls.swift`): a circle with a symbol;
// - a row (`.buttonStyle(.row())`): a wide target that highlights;
// - a bare pressable (`.buttonStyle(.press())`): a card, a chip or a custom
//   label, with only the shared press response.
//
// They all press the same way (`PressEffect`).

// MARK: - The press response

/// How far a press compresses. Smaller targets compress more.
enum PressDepth {
    /// Rows and cards that span the width.
    case row
    /// Buttons and chips.
    case control
    /// Round icon buttons and keys.
    case icon

    var scale: CGFloat {
        switch self {
        case .row: 0.98
        case .control: 0.95
        case .icon: 0.88
        }
    }
}

/// The press response every control shares: it compresses, releases with a
/// spring, and fades while disabled.
struct PressEffect: ViewModifier {
    let isPressed: Bool
    var depth: PressDepth = .control
    /// Off for controls that draw their own disabled look (the send button).
    var dimsWhenDisabled = true
    @Environment(\.isEnabled) private var isEnabled

    func body(content: Content) -> some View {
        content
            .scaleEffect(isPressed ? depth.scale : 1)
            .opacity(isEnabled || !dimsWhenDisabled ? 1 : 0.4)
            .animation(isPressed ? Motion.pressDown : Motion.pressRelease, value: isPressed)
    }
}

/// A bare pressable: the label as given, with the shared press response.
struct PressStyle: ButtonStyle {
    var depth: PressDepth = .control
    var dimsWhenDisabled = true

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .contentShape(.rect)
            .modifier(PressEffect(isPressed: configuration.isPressed, depth: depth, dimsWhenDisabled: dimsWhenDisabled))
    }
}

extension ButtonStyle where Self == PressStyle {
    static func press(_ depth: PressDepth = .control, dimsWhenDisabled: Bool = true) -> PressStyle {
        PressStyle(depth: depth, dimsWhenDisabled: dimsWhenDisabled)
    }
}

// MARK: - Action buttons

/// A capsule with a title. What it means picks the kind; how much room
/// there is picks the size.
struct ActionButtonStyle: ButtonStyle {
    enum Kind {
        /// The one primary action on a screen or a sheet: filled white.
        case primary
        /// Everything else that is a real choice: a quiet fill.
        case secondary
        /// An action in a state's colour: a soft fill and an outline.
        case tinted(Color)
        /// A way out that should not compete: text only.
        case plain

        /// Hands the turn to the user (take control, approve, review).
        static var attention: Kind { .tinted(Palette.amber) }
        /// Removes something.
        static var destructive: Kind { .tinted(Palette.red) }
    }

    enum Size {
        /// 52 pt: the bottom of a page or a sheet. Spans the width.
        case large
        /// 44 pt: bars, cards, pairs of choices.
        case regular
        /// 36 pt drawn, 44 pt to touch: inside a row or a pill.
        case small

        var height: CGFloat {
            switch self {
            case .large: 52
            case .regular: 44
            case .small: 36
            }
        }

        fileprivate var padding: CGFloat {
            switch self {
            case .large: Spacing.xl
            case .regular: Spacing.l + Spacing.xxs
            case .small: Spacing.l
            }
        }

        fileprivate var typeStyle: TypeStyle {
            switch self {
            case .large: .body
            case .regular: .button
            case .small: .callout
            }
        }
    }

    var kind: Kind = .secondary
    var size: Size = .regular
    /// Nil: a large button spans the width, the others hug their title.
    var fullWidth: Bool?

    func makeBody(configuration: Configuration) -> some View {
        let pressed = configuration.isPressed
        configuration.label
            .type(size.typeStyle, weight: weight)
            .lineLimit(1)
            .foregroundStyle(foreground)
            // A spinner in the label takes the title's colour.
            .tint(foreground)
            .padding(.horizontal, size.padding)
            .frame(maxWidth: fullWidth ?? (size == .large) ? .infinity : nil, minHeight: size.height)
            .background(background(pressed: pressed), in: .capsule)
            .overlay {
                if case .tinted(let color) = kind {
                    Capsule().strokeBorder(Palette.outline(of: color), lineWidth: 1)
                }
            }
            .frame(minHeight: Layout.tapTarget)
            .contentShape(.rect)
            .modifier(PressEffect(isPressed: pressed))
    }

    private var weight: Font.Weight {
        switch kind {
        case .primary, .tinted: .semibold
        case .secondary, .plain: .medium
        }
    }

    private var foreground: Color {
        switch kind {
        case .primary: Palette.onPrimary
        case .secondary: Palette.text
        case .tinted(let color): color
        case .plain: Palette.textSecondary
        }
    }

    private func background(pressed: Bool) -> Color {
        switch kind {
        case .primary: Palette.text
        case .secondary: pressed ? Palette.fillStrong : Palette.fill
        case .tinted(let color): Palette.wash(of: color, pressed: pressed)
        case .plain: pressed ? Palette.fillQuiet : .clear
        }
    }
}

extension ButtonStyle where Self == ActionButtonStyle {
    static func action(
        _ kind: ActionButtonStyle.Kind = .secondary,
        size: ActionButtonStyle.Size = .regular,
        fullWidth: Bool? = nil
    ) -> ActionButtonStyle {
        ActionButtonStyle(kind: kind, size: size, fullWidth: fullWidth)
    }
}

/// An action button's label that shows a spinner while its action is in
/// flight. The spinner takes the button's own colour.
struct BusyLabel: View {
    let title: String
    let busy: Bool

    init(_ title: String, busy: Bool) {
        self.title = title
        self.busy = busy
    }

    var body: some View {
        HStack(spacing: Spacing.s) {
            if busy { ProgressView().controlSize(.small) }
            Text(title)
        }
    }
}

// MARK: - Rows

/// A wide target (a thread, a step, a suggestion): it highlights while
/// pressed, and holds a fill while selected. The label brings its own
/// padding (`Layout.rowPadding`).
struct RowButtonStyle: ButtonStyle {
    var selected = false

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .contentShape(.rect)
            .background(
                configuration.isPressed ? Palette.fillQuiet : (selected ? Palette.field : .clear),
                in: .rounded(Radius.row)
            )
            .modifier(PressEffect(isPressed: configuration.isPressed, depth: .row))
    }
}

extension ButtonStyle where Self == RowButtonStyle {
    static func row(selected: Bool = false) -> RowButtonStyle { RowButtonStyle(selected: selected) }
}
