import SwiftUI

// The brand inside the app is the name alone. The mark lives on the app
// icon and nowhere else: a screen never signs itself.

/// The app's signature at the foot of a page: the name and the version.
struct BrandFooter: View {
    let version: String

    var body: some View {
        Text("Nanode \(version)")
            .type(.caption)
            .foregroundStyle(Palette.textTertiary)
            .frame(maxWidth: .infinity)
            .padding(.top, Spacing.s)
            .accessibilityLabel("Nanode, version \(version)")
    }
}
