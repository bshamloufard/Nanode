import SwiftUI

// Every button in the app is one of four things:
//
// - an action button (`.buttonStyle(.action(…))`): a capsule with a title;
// - an icon button (`IconButton`, `IconButton.swift`): a circle with a symbol;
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
///
/// The fade is for a control that cannot be used right now (a chip, an icon
/// button). It is the one opacity laid over finished colours, so it is off
/// wherever those colours already say it: a control that draws its own
/// disabled look, and content that is still read though it cannot be
/// pressed (a step, a settled approval, an expired artifact).
struct PressEffect: ViewModifier {
    let isPressed: Bool
    var depth: PressDepth = .control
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
///
/// Every kind is grey. Emphasis is lightness: the primary action is the
/// lightest thing in its place, and there is one of it. No button takes a
/// state's colour as its fill or its outline.
struct ActionButtonStyle: ButtonStyle {
    enum Kind {
        /// The one primary action of a place: the light fill.
        case primary
        /// Everything else that is a real choice: a quiet fill.
        case secondary
        /// Removes something. A secondary button whose label is the
        /// failed red, as the system's own destructive actions are.
        case destructive
        /// A way out that should not compete: text only.
        case plain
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
            case .large: Layout.largeButton
            case .regular: Layout.tapTarget
            case .small: Layout.control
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
        ActionButtonBody(style: self, configuration: configuration)
    }
}

/// Reads whether the button is enabled, which a style cannot.
private struct ActionButtonBody: View {
    let style: ActionButtonStyle
    let configuration: ButtonStyleConfiguration
    @Environment(\.isEnabled) private var isEnabled

    var body: some View {
        let pressed = configuration.isPressed
        configuration.label
            .type(style.size.typeStyle, weight: weight)
            .lineLimit(1)
            .foregroundStyle(foreground)
            // A spinner in the label takes the title's colour.
            .tint(foreground)
            .padding(.horizontal, style.size.padding)
            .frame(maxWidth: style.fullWidth ?? (style.size == .large) ? .infinity : nil, minHeight: style.size.height)
            .background(background(pressed: pressed), in: .capsule)
            .frame(minHeight: Layout.tapTarget)
            .contentShape(.rect)
            // Disabled is drawn here, as a colour.
            .modifier(PressEffect(isPressed: pressed, dimsWhenDisabled: false))
            .animation(Motion.pressDown, value: isEnabled)
    }

    private var weight: Font.Weight {
        switch style.kind {
        case .primary: .semibold
        case .secondary, .destructive, .plain: .medium
        }
    }

    /// Disabled, every kind drops to the faint grey: it recedes, rather
    /// than staying the lightest thing in its place at half strength.
    private var foreground: Color {
        guard isEnabled else { return Palette.textFaint }
        return switch style.kind {
        case .primary: Palette.onPrimary
        case .secondary: Palette.text
        case .destructive: Tone.failed.color
        case .plain: Palette.textSecondary
        }
    }

    private func background(pressed: Bool) -> Color {
        guard isEnabled else { return style.kind == .plain ? .clear : Palette.fillQuiet }
        return switch style.kind {
        case .primary: pressed ? Palette.textStrong : Palette.text
        case .secondary, .destructive: pressed ? Palette.fillStrong : Palette.fill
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
/// pressed, and holds that highlight while selected. The label brings its
/// own padding (`Layout.rowPadding`).
///
/// The fills are overlays, because a row sits on any place: the backdrop,
/// a card, a sheet. A press is one step lighter than the row already is.
/// A row that cannot be pressed is still read, so it never fades.
struct RowButtonStyle: ButtonStyle {
    var selected = false

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .contentShape(.rect)
            .background(fill(pressed: configuration.isPressed), in: .rounded(Radius.row))
            .modifier(PressEffect(isPressed: configuration.isPressed, depth: .row, dimsWhenDisabled: false))
    }

    private func fill(pressed: Bool) -> Color {
        if selected { return pressed ? Palette.fill : Palette.fillQuiet }
        return pressed ? Palette.fillQuiet : .clear
    }
}

extension ButtonStyle where Self == RowButtonStyle {
    static func row(selected: Bool = false) -> RowButtonStyle { RowButtonStyle(selected: selected) }
}
