import SwiftUI

/// A row of keys of equal width across the width it is given, 6 pt apart.
/// It never scrolls: a row holds only as many keys as fit.
struct KeyRow<Keys: View>: View {
    @ViewBuilder var keys: Keys

    var body: some View {
        HStack(spacing: Spacing.snug) { keys }
            .frame(height: Layout.tapTarget)
    }
}
