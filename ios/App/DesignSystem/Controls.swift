import SwiftUI

// The small controls: icon buttons, the header's glass pill, chips, key
// caps and the send button. Each is drawn in one place, here.

// MARK: - Icon buttons

/// What a round control sits on, which decides how it is drawn.
enum ControlSurface {
    /// On the navigation layer, over content: a 44 pt glass circle.
    case glass
    /// The same over a page that does not dim under it, as a thread's
    /// pictures (`navGlass`).
    case smokedGlass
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
    func iconControl(_ surface: ControlSurface = .glass, diameter: CGFloat = Layout.tapTarget) -> some View {
        switch surface {
        case .glass, .smokedGlass:
            frame(width: diameter, height: diameter)
                .navGlass(in: .circle, interactive: true, overPictures: surface == .smokedGlass)
        case .primary:
            frame(width: diameter, height: diameter)
                .background(Palette.text, in: .circle)
        case .fill:
            frame(width: Layout.control, height: Layout.control)
                .background(Palette.fill, in: .circle)
                .frame(width: Layout.tapTarget, height: Layout.tapTarget)
                .contentShape(.rect)
        case .plain:
            frame(width: Layout.tapTarget, height: Layout.tapTarget)
                .contentShape(.rect)
        }
    }

    /// A glass capsule the height of a header button, for what a header
    /// says in words (a thread's title, a lost connection).
    func headerPill(interactive: Bool = true) -> some View {
        padding(.horizontal, Spacing.l)
            .padding(.vertical, Spacing.xs)
            .frame(minHeight: Layout.tapTarget)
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
    var diameter: CGFloat = Layout.tapTarget
    let action: () -> Void
    @ViewBuilder var glyph: () -> Label

    var body: some View {
        Button(action: action) {
            glyph().iconControl(surface, diameter: diameter)
        }
        .buttonStyle(.press(.icon))
        .accessibilityLabel(label)
    }
}

extension IconButton where Label == Glyph {
    /// - Parameters:
    ///   - label: what VoiceOver says.
    init(
        _ systemName: String, label: String, surface: ControlSurface = .glass,
        diameter: CGFloat = Layout.tapTarget, action: @escaping () -> Void
    ) {
        self.init(label: label, surface: surface, diameter: diameter, action: action) {
            Glyph(systemName, size: Self.glyphSize(surface, diameter: diameter), color: Self.glyphColor(surface))
        }
    }

    private static func glyphSize(_ surface: ControlSurface, diameter: CGFloat) -> IconSize {
        switch surface {
        case .glass, .smokedGlass, .primary: diameter > Layout.tapTarget ? .large : .medium
        case .fill, .plain: .small
        }
    }

    private static func glyphColor(_ surface: ControlSurface) -> Color {
        switch surface {
        case .plain: Palette.textSecondary
        case .primary: Palette.onPrimary
        case .glass, .smokedGlass, .fill: Palette.text
        }
    }
}

/// The three-bar menu glyph (16, 16 and 10 pt bars).
struct MenuGlyph: View {
    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.snug) {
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

// MARK: - Chips

extension View {
    /// A chip: a 36 pt capsule with a 44 pt target. It opens a menu or
    /// makes a small choice. On, it says the choice is not the default:
    /// the stronger fill and full-strength text, never a hue.
    func chip(isOn: Bool = false) -> some View {
        foregroundStyle(isOn ? Palette.text : Palette.textStrong)
            .padding(.horizontal, Spacing.m)
            .frame(height: Layout.control)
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
        HStack(spacing: Spacing.snug) {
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

// MARK: - Floating pills

/// A small glass capsule that floats over what is being read and takes the
/// reader somewhere in it: to its latest line, to what came before.
struct FloatingPill: View {
    let text: String
    let systemImage: String
    var busy = false
    let action: () -> Void

    init(_ text: String, systemImage: String, busy: Bool = false, action: @escaping () -> Void) {
        self.text = text
        self.systemImage = systemImage
        self.busy = busy
        self.action = action
    }

    var body: some View {
        Button(action: action) {
            HStack(spacing: Spacing.xs) {
                if busy { Spinner(.mini) }
                ChipLabel(text: text, systemImage: busy ? nil : systemImage).chipContent()
            }
            .foregroundStyle(Palette.text)
            .padding(.horizontal, Spacing.m)
            .frame(height: Layout.control)
            .navGlass(in: .capsule, interactive: true)
            .frame(minHeight: Layout.tapTarget)
        }
        .buttonStyle(.press())
    }
}

// MARK: - Keys

/// A key on a key row (the machine's and the terminal's). It takes the
/// width its row gives it. A latched modifier takes the light fill, as a
/// latched shift does on the system keyboard; a key that is switched on
/// without being a modifier (the keyboard key while the keyboard is up)
/// takes the stronger fill.
struct KeyCap: View {
    private enum Face {
        case text(String)
        case symbol(String)
    }

    private let face: Face
    private let spoken: String
    private let latched: Bool
    private let isOn: Bool
    private let action: () -> Void

    init(_ label: String, spoken: String, latched: Bool = false, action: @escaping () -> Void) {
        face = .text(label)
        self.spoken = spoken
        self.latched = latched
        isOn = false
        self.action = action
    }

    init(systemImage: String, spoken: String, isOn: Bool = false, action: @escaping () -> Void) {
        face = .symbol(systemImage)
        self.spoken = spoken
        latched = false
        self.isOn = isOn
        self.action = action
    }

    var body: some View {
        Button(action: action) {
            Group {
                switch face {
                case .text(let label):
                    // Nine keys share a phone's width, so a word shrinks
                    // rather than wrapping or clipping.
                    Text(label)
                        .type(.mono, weight: .medium)
                        .lineLimit(1)
                        .minimumScaleFactor(0.5)
                case .symbol(let name):
                    Image(systemName: name).icon(.small)
                }
            }
            .keyFace(latched: latched, isOn: isOn)
        }
        .buttonStyle(.press(.icon))
        .accessibilityLabel(spoken)
        .accessibilityAddTraits(latched || isOn ? .isSelected : [])
    }
}

extension View {
    /// A key cap's face around its label: 36 pt drawn in a 44 pt target,
    /// as wide as its row gives it. Shared by `KeyCap` and `ArrowKey`.
    fileprivate func keyFace(latched: Bool = false, isOn: Bool) -> some View {
        foregroundStyle(latched ? Palette.onPrimary : Palette.text)
            .padding(.horizontal, Spacing.xxs)
            .frame(maxWidth: .infinity)
            .frame(height: Layout.control)
            .background(latched ? Palette.text : isOn ? Palette.fillStrong : Palette.fill, in: .rounded(Radius.inset))
            .frame(minHeight: Layout.tapTarget)
    }
}

/// The arrow keys in one key. A touch opens a pad of four arrows above it;
/// sliding towards one presses it, holding repeats it, lifting ends it.
///
/// The pad is drawn outside the key's own bounds, over whatever is above
/// the row, and takes no room in it: the row must sit above that content
/// in z-order for the pad to show.
struct ArrowKey: View {
    enum Direction: CaseIterable, Sendable { case up, down, left, right }

    /// One arrow. Called when a slide first picks a direction, and again
    /// ten times a second once it has been held 0.4 s.
    let press: (Direction) -> Void
    /// The finger lifted: the hold is over.
    var lifted: () -> Void = {}

    @GestureState private var touching = false
    @State private var aimed: Direction?
    @State private var repeating: Task<Void, Never>?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    /// The pad's side: three discs across.
    nonisolated private static let padSide: CGFloat = 108
    /// The disc under the pressed arrow: a third of the pad.
    nonisolated private static let discSide: CGFloat = padSide / 3
    /// How far the finger moves before an arrow is pressed, so a touch
    /// that only opens the pad sends nothing.
    nonisolated private static let deadZone: CGFloat = 12
    /// A held arrow waits this long before it repeats, as a keyboard does.
    nonisolated private static let repeatDelay: Duration = .milliseconds(400)
    /// Then it repeats ten times a second.
    nonisolated private static let repeatInterval: Duration = .milliseconds(100)
    /// From the pad's bottom to the key's top: 8 pt to the drawn cap, plus
    /// the 4 pt of target around it.
    nonisolated private static let padLift: CGFloat = Spacing.s + (Layout.tapTarget - Layout.control) / 2

    var body: some View {
        Image(systemName: "arrow.up.and.down.and.arrow.left.and.right")
            .icon(.small)
            .keyFace(isOn: touching)
            .modifier(PressEffect(isPressed: touching, depth: .icon))
            .contentShape(.rect)
            .overlay(alignment: .top) {
                if touching {
                    pad
                        .offset(y: -(Self.padSide + Self.padLift))
                        .transition(reduceMotion ? .opacity : .pop)
                }
            }
            .animation(Motion.pressDown, value: touching)
            // The pad overhangs the keys beside it; it draws over them.
            .zIndex(1)
            .gesture(
                DragGesture(minimumDistance: 0)
                    .updating($touching) { _, touching, _ in touching = true }
                    .onChanged { aim(Self.direction(of: $0.translation)) }
            )
            // Ended or cancelled: the gesture state resets either way.
            .onChange(of: touching) { _, now in
                if !now { lift() }
            }
            .onDisappear { repeating?.cancel() }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("Arrow keys")
            .accessibilityActions {
                ForEach(Direction.allCases, id: \.self) { direction in
                    Button(direction.spoken) {
                        press(direction)
                        lifted()
                    }
                }
            }
    }

    private var pad: some View {
        ZStack {
            ForEach(Direction.allCases, id: \.self) { direction in
                let pressed = direction == aimed
                Image(systemName: direction.chevron)
                    .icon(.small)
                    .foregroundStyle(pressed ? Palette.onPrimary : Palette.textSecondary)
                    .frame(width: Self.discSide, height: Self.discSide)
                    .background {
                        if pressed { Circle().fill(Palette.text) }
                    }
                    .offset(x: direction.unit.width * Self.discSide, y: direction.unit.height * Self.discSide)
            }
        }
        .frame(width: Self.padSide, height: Self.padSide)
        .background(Palette.raised, in: .rounded(Radius.bar))
        .outlined(in: .rounded(Radius.bar))
        .elevation(.bar)
        .animation(Motion.pressDown, value: aimed)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }

    /// The direction a slide points, by its longer axis, once it is past
    /// the dead zone.
    private static func direction(of slide: CGSize) -> Direction? {
        guard hypot(slide.width, slide.height) > deadZone else { return nil }
        if abs(slide.width) > abs(slide.height) {
            return slide.width > 0 ? .right : .left
        }
        return slide.height > 0 ? .down : .up
    }

    /// Presses a new direction at once and starts its repeat, or stops
    /// pressing when the finger is back in the dead zone.
    private func aim(_ direction: Direction?) {
        guard direction != aimed else { return }
        aimed = direction
        repeating?.cancel()
        repeating = nil
        guard let direction else { return }
        press(direction)
        repeating = Task {
            try? await Task.sleep(for: Self.repeatDelay)
            while !Task.isCancelled {
                press(direction)
                try? await Task.sleep(for: Self.repeatInterval)
            }
        }
    }

    private func lift() {
        repeating?.cancel()
        repeating = nil
        aimed = nil
        lifted()
    }
}

extension ArrowKey.Direction {
    fileprivate var chevron: String {
        switch self {
        case .up: "chevron.up"
        case .down: "chevron.down"
        case .left: "chevron.left"
        case .right: "chevron.right"
        }
    }

    fileprivate var spoken: String {
        switch self {
        case .up: "Up"
        case .down: "Down"
        case .left: "Left"
        case .right: "Right"
        }
    }

    /// Where its chevron sits on the pad, in discs from the centre.
    fileprivate var unit: CGSize {
        switch self {
        case .up: CGSize(width: 0, height: -1)
        case .down: CGSize(width: 0, height: 1)
        case .left: CGSize(width: -1, height: 0)
        case .right: CGSize(width: 1, height: 0)
        }
    }
}

/// A row of keys of equal width across the width it is given, 6 pt apart.
/// It never scrolls: a row holds only as many keys as fit.
struct KeyRow<Keys: View>: View {
    @ViewBuilder var keys: Keys

    var body: some View {
        HStack(spacing: Spacing.snug) { keys }
            .frame(height: Layout.tapTarget)
    }
}

// MARK: - Disclosure

extension View {
    /// Text that shows its first lines until it is open, and opens and
    /// closes like a blind. `hidesMore` hears whether there is more to it.
    @ViewBuilder
    func folded(to lines: Int?, isOpen: Bool, hidesMore: @escaping (Bool) -> Void = { _ in }) -> some View {
        if let lines {
            modifier(Fold(lines: lines, isOpen: isOpen, hidesMore: hidesMore))
        } else {
            self
        }
    }
}

/// The text twice in one place, cut and whole, one of them to be seen: a
/// text that is cut somewhere else sends the letters of its last line over
/// to where they stand next.
private struct Fold: ViewModifier {
    let lines: Int
    let isOpen: Bool
    let hidesMore: (Bool) -> Void
    @State private var cut: CGFloat = 0
    @State private var whole: CGFloat = 0

    func body(content: Content) -> some View {
        FoldLayout(isOpen: isOpen) {
            content
                .lineLimit(lines)
                .onGeometryChange(for: CGFloat.self, of: \.size.height) { cut = $0 }
                .modifier(FoldSide(openness: isOpen ? 1 : 0, isCut: true))
            content
                .fixedSize(horizontal: false, vertical: true)
                .onGeometryChange(for: CGFloat.self, of: \.size.height) { whole = $0 }
                .modifier(FoldSide(openness: isOpen ? 1 : 0, isCut: false))
        }
        .clipped()
        .onChange(of: whole > cut + 1) { _, more in hidesMore(more) }
    }
}

/// The cut text shows only once the blind is all the way down: until then
/// it is the whole one that is being covered.
private struct FoldSide: ViewModifier, Animatable {
    /// 0 folded, 1 open.
    var openness: CGFloat
    let isCut: Bool

    var animatableData: CGFloat {
        get { openness }
        set { openness = newValue }
    }

    func body(content: Content) -> some View {
        let shows = (openness <= 0) == isCut
        content
            .opacity(shows ? 1 : 0)
            .animation(nil, value: shows)
            .accessibilityHidden(!shows)
    }
}

/// As tall as the text that shows, and as wide as the wider of the two:
/// nothing reflows as it opens.
private struct FoldLayout: SwiftUI.Layout {
    let isOpen: Bool

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let cut = subviews[0].sizeThatFits(proposal), whole = subviews[1].sizeThatFits(proposal)
        return CGSize(width: max(cut.width, whole.width), height: isOpen ? whole.height : cut.height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        for text in subviews { text.place(at: bounds.origin, proposal: ProposedViewSize(width: bounds.width, height: nil)) }
    }
}

/// Room that opens and closes like a blind: what comes into it is uncovered
/// from the top as what is below makes way, and what leaves is covered.
struct Blind<Content: View>: View {
    @ViewBuilder var content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 0) { content }
            .frame(maxWidth: .infinity, alignment: .leading)
            .clipped()
    }
}

/// A quiet line that opens what is under it: a prompt, a helper's task. Its
/// chevron says which way it goes; its words stay.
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
