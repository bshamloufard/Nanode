import SwiftUI

/// What happens to what is typed here, said before it is.
struct EntryNote: View {
    let text: String

    init(_ text: String) { self.text = text }

    var body: some View {
        Text(text)
            .type(.callout, weight: .regular)
            .foregroundStyle(Palette.textStrong)
            .fixedSize(horizontal: false, vertical: true)
    }
}
