import SwiftUI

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
    func keyFace(latched: Bool = false, isOn: Bool) -> some View {
        foregroundStyle(latched ? Palette.onPrimary : Palette.text)
            .padding(.horizontal, Spacing.xxs)
            .frame(maxWidth: .infinity)
            .frame(height: Layout.control)
            .background(latched ? Palette.text : isOn ? Palette.fillStrong : Palette.fill, in: .rounded(Radius.inset))
            .frame(minHeight: Layout.tapTarget)
    }
}
