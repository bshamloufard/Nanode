import SwiftUI

// The brand: the Nanode mark, and the silver it is drawn in.
//
// The brand is monochrome: silver on graphite, as on the app icon. Colour
// in the app is kept for state (`Palette.blue`, `amber`, `green`, `red`),
// so the mark and the neutral surfaces never compete with it.

/// The Nanode mark (`Resources/Assets.xcassets/NanodeMark`, a vector).
struct BrandMark: View {
    enum Size: CGFloat {
        /// Beside a line of text: a footer, a caption.
        case small = 18
        /// Over a screen's title.
        case medium = 40
        /// Alone, as the screen's subject.
        case large = 64
    }

    enum Finish {
        /// The icon's lit metal, where the mark stands for the brand.
        case silver
        /// One colour, where the mark is a quiet signature.
        case flat(Color)
    }

    var size: Size = .medium
    var finish: Finish = .silver

    init(_ size: Size = .medium, finish: Finish = .silver) {
        self.size = size
        self.finish = finish
    }

    var body: some View {
        Image(.nanodeMark)
            .resizable()
            .renderingMode(.template)
            .scaledToFit()
            .frame(width: size.rawValue, height: size.rawValue)
            .foregroundStyle(style)
            .accessibilityHidden(true)
    }

    private var style: AnyShapeStyle {
        switch finish {
        case .silver:
            // The app icon's dark-mode fill: lit from the top left.
            AnyShapeStyle(LinearGradient(
                colors: [Palette.silverLight, Palette.silverDark],
                startPoint: .topLeading, endPoint: .bottomTrailing))
        case .flat(let color):
            AnyShapeStyle(color)
        }
    }
}

/// The app's signature at the foot of a page: the mark, the name and the
/// version.
struct BrandFooter: View {
    let version: String

    var body: some View {
        VStack(spacing: Spacing.s) {
            BrandMark(.small, finish: .flat(Palette.textTertiary))
            Text("Nanode \(version)")
                .type(.caption)
                .foregroundStyle(Palette.textTertiary)
        }
        .frame(maxWidth: .infinity)
        .padding(.top, Spacing.s)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Nanode, version \(version)")
    }
}
