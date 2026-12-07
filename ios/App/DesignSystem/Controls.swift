import SwiftUI

// The small controls: icon buttons, the header's glass pill, chips, key
// caps and the send button. Each is drawn in one place, here.

// MARK: - Icon buttons

/// What a round control sits on, which decides how it is drawn.
enum ControlSurface {
    /// On the navigation layer, over content: a 44 pt glass circle.
    case glass
    /// Inside a card, a bar or a sheet (glass never sits on glass): a
    /// 36 pt filled circle with a 44 pt target.
    case fill
    /// Inside a row: the symbol alone, with a 44 pt target.
    case plain
    /// The one primary action of a place, on the navigation layer: a
    /// white circle (the primary action button's fill).
    case primary
}

extension View {
    /// Draws a glyph as a round control on `surface`. For a `Menu`'s label;
    /// buttons use `IconButton`.
    /// `diameter` sizes the glass and primary circles: a header's 44 pt, or
    /// `Layout.largeControl` on a bottom row.
    @ViewBuilder
    func iconControl(_ surface: ControlSurface = .glass, isOn: Bool = false, diameter: CGFloat = Layout.tapTarget) -> some View {
        switch surface {
        case .glass:
            frame(width: diameter, height: diameter)
                .glassEffect(.regular.interactive(), in: .circle)
        case .primary:
            frame(width: diameter, height: diameter)
                .background(Palette.text, in: .circle)
        case .fill:
            frame(width: 36, height: 36)
                .background(isOn ? Palette.fillStrong : Palette.fill, in: .circle)
                .frame(width: Layout.tapTarget, height: Layout.tapTarget)
                .contentShape(.rect)
        case .plain:
            frame(width: Layout.tapTarget, height: Layout.tapTarget)
                .contentShape(.rect)
        }
    }

    /// A glass capsule the height of a header button, for header controls
    /// that carry more than a symbol (the machine's state, the connection).
    func headerPill(interactive: Bool = true) -> some View {
        padding(.horizontal, Spacing.l)
            .frame(height: Layout.tapTarget)
            .navGlass(in: .capsule, interactive: interactive)
    }
}

/// A symbol at a control's size and colour.
struct Glyph: View {
    let systemName: String
    var size: IconSize = .medium
    var color: Color = Palette.text

    init(_ systemName: String, size: IconSize = .medium, color: Color = Palette.text) {
        self.systemName = systemName
        self.size = size
        self.color = color
    }

    var body: some View {
        Image(systemName: systemName)
            .icon(size)
            .foregroundStyle(color)
            .accessibilityHidden(true)
    }
}

/// A round button that is only a symbol (or a drawn glyph).
struct IconButton<Label: View>: View {
    let label: String
    var surface: ControlSurface = .glass
    var isOn = false
    var diameter: CGFloat = Layout.tapTarget
    let action: () -> Void
    @ViewBuilder var glyph: () -> Label

    var body: some View {
        Button(action: action) {
            glyph().iconControl(surface, isOn: isOn, diameter: diameter)
        }
        .buttonStyle(.press(.icon))
        .accessibilityLabel(label)
    }
}

extension IconButton where Label == Glyph {
    /// - Parameters:
    ///   - label: what VoiceOver says.
    init(
        _ systemName: String, label: String, surface: ControlSurface = .glass, isOn: Bool = false,
        diameter: CGFloat = Layout.tapTarget, action: @escaping () -> Void
    ) {
        self.init(label: label, surface: surface, isOn: isOn, diameter: diameter, action: action) {
            Glyph(systemName, size: Self.glyphSize(surface, diameter: diameter), color: Self.glyphColor(surface))
        }
    }

    private static func glyphSize(_ surface: ControlSurface, diameter: CGFloat) -> IconSize {
        switch surface {
        case .glass, .primary: diameter > Layout.tapTarget ? .large : .medium
        case .fill, .plain: .small
        }
    }

    private static func glyphColor(_ surface: ControlSurface) -> Color {
        switch surface {
        case .plain: Palette.textSecondary
        case .primary: Palette.onPrimary
        case .glass, .fill: Palette.text
        }
    }
}

/// The three-bar menu glyph (16, 16 and 10 pt bars).
struct MenuGlyph: View {
    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.xs) {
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

/// The round send button, the composer's primary action: a quiet fill and
/// a faint arrow until there is something to send, then the light fill,
/// slightly larger.
struct SendButton: View {
    let enabled: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Glyph("arrow.up", color: enabled ? Palette.onPrimary : Palette.textFaint)
                .fontWeight(.bold)
                .frame(width: 36, height: 36)
                .background(enabled ? Palette.text : Palette.fill, in: .circle)
                .scaleEffect(enabled ? 1.08 : 1)
                .animation(Motion.pressRelease, value: enabled)
                .frame(width: Layout.tapTarget, height: Layout.tapTarget)
        }
        .buttonStyle(.press(.icon, dimsWhenDisabled: false))
        .disabled(!enabled)
        .accessibilityLabel("Send")
    }
}

// MARK: - Chips

extension View {
    /// A chip: a 36 pt capsule with a 44 pt target. It opens a menu or
    /// makes a small choice. On, it says the choice is not the default:
    /// the stronger fill and full-strength text, never a hue.
    func chip(isOn: Bool = false) -> some View {
        foregroundStyle(isOn ? Palette.text : Palette.textStrong)
            .padding(.horizontal, Spacing.m)
            .frame(height: 36)
            .background(isOn ? Palette.fillStrong : Palette.fill, in: .capsule)
            .frame(minHeight: Layout.tapTarget)
            .contentShape(.rect)
    }
}

extension View {
    /// A chip inside a floating bar: 4 pt of target on each side, as a
    /// 36 pt round control has inside its 44 pt target, so every fill in
    /// the bar lands 10 pt in (`Layout.barInset`) and chips side by side
    /// sit 8 pt apart.
    func inBar() -> some View {
        padding(.horizontal, Spacing.xs)
    }
}

/// A chip's usual label: an optional symbol, a value, and a chevron when it
/// opens a menu.
struct ChipLabel: View {
    enum Chevron: String {
        /// It opens something below.
        case down = "chevron.down"
        /// It switches between a few.
        case upDown = "chevron.up.chevron.down"
    }

    let text: String
    var systemImage: String?
    var mono = false
    var chevron: Chevron?
    /// The choice is not the default.
    var isOn = false
    /// False inside a chip composed from more than this label.
    fileprivate var drawsChip = true

    /// The label alone, for a chip that carries more (a state dot): the
    /// caller applies `chip()` to the whole.
    func chipContent() -> ChipLabel {
        var copy = self
        copy.drawsChip = false
        return copy
    }

    var body: some View {
        if drawsChip { content.chip(isOn: isOn) } else { content }
    }

    private var content: some View {
        HStack(spacing: Spacing.s - Spacing.xxs) {
            if let systemImage {
                Image(systemName: systemImage).icon(.small)
            }
            Text(text)
                .type(mono ? .mono : .label)
                .lineLimit(1)
            if let chevron {
                Image(systemName: chevron.rawValue)
                    .icon(.micro)
                    .foregroundStyle(Palette.textTertiary)
            }
        }
    }
}

// MARK: - Keys

/// A key on a key row (the machine's and the terminal's). A latched
/// modifier takes the light fill, as a latched shift does on the system
/// keyboard.
struct KeyCap: View {
    private enum Face {
        case text(String)
        case symbol(String)
    }

    private let face: Face
    private let spoken: String
    private let latched: Bool
    private let action: () -> Void

    init(_ label: String, spoken: String, latched: Bool = false, action: @escaping () -> Void) {
        face = .text(label)
        self.spoken = spoken
        self.latched = latched
        self.action = action
    }

    init(systemImage: String, spoken: String, action: @escaping () -> Void) {
        face = .symbol(systemImage)
        self.spoken = spoken
        latched = false
        self.action = action
    }

    var body: some View {
        Button(action: action) {
            Group {
                switch face {
                case .text(let label): Text(label).type(.mono, weight: .medium)
                case .symbol(let name): Image(systemName: name).icon(.small)
                }
            }
            .foregroundStyle(latched ? Palette.onPrimary : Palette.text)
            .frame(minWidth: 34)
            .padding(.horizontal, Spacing.s)
            .frame(height: 36)
            .background(latched ? Palette.text : Palette.fill, in: .rounded(Radius.inset))
            .frame(minHeight: Layout.tapTarget)
        }
        .buttonStyle(.press(.icon))
        .accessibilityLabel(spoken)
        .accessibilityAddTraits(latched ? .isSelected : [])
    }
}

/// A row of keys that scrolls sideways when there are more than fit.
struct KeyRow<Keys: View>: View {
    @ViewBuilder var keys: Keys

    var body: some View {
        ScrollView(.horizontal) {
            HStack(spacing: Spacing.s - Spacing.xxs) { keys }
        }
        .scrollIndicators(.hidden)
        // Its own height: a horizontal scroll view would otherwise give it
        // up when the keyboard squeezes the bar.
        .frame(height: Layout.tapTarget)
    }
}

// MARK: - Disclosure

/// A quiet line that opens what is under it: a prompt, the reasoning.
struct DisclosureButton: View {
    let title: String
    let expanded: Bool
    let action: () -> Void
    @Environment(\.isEnabled) private var isEnabled

    init(_ title: String, expanded: Bool, action: @escaping () -> Void) {
        self.title = title
        self.expanded = expanded
        self.action = action
    }

    var body: some View {
        Button(action: action) {
            HStack(spacing: Spacing.xs) {
                Text(title)
                // With nothing to disclose it is a label: no chevron, and
                // it stays as readable as it was.
                if isEnabled {
                    Image(systemName: "chevron.right")
                        .icon(.micro)
                        .rotationEffect(.degrees(expanded ? 90 : 0))
                }
            }
            .type(.label)
            .foregroundStyle(Palette.textTertiary)
            .frame(minHeight: Layout.tapTarget)
        }
        .buttonStyle(.press(dimsWhenDisabled: false))
    }
}
