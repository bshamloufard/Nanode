import SwiftUI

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
