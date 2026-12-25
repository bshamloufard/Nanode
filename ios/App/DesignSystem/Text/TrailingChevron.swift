import SwiftUI

/// At the end of a row: a tap goes somewhere, or opens what is under it.
struct TrailingChevron: View {
    var body: some View {
        Image(systemName: "chevron.right")
            .icon(.micro)
            .foregroundStyle(Palette.textFaint)
    }
}
