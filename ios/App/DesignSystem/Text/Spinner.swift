import SwiftUI

/// A spinner in the app's colours, at one of three sizes.
struct Spinner: View {
    enum Size {
        /// Beside a value in a row.
        case mini
        /// Beside a line of text.
        case small
        /// By itself, in an empty state.
        case regular
    }

    var size: Size = .small
    var tint: Color = Palette.textSecondary

    init(_ size: Size = .small, tint: Color = Palette.textSecondary) {
        self.size = size
        self.tint = tint
    }

    var body: some View {
        ProgressView()
            .controlSize(controlSize)
            .tint(tint)
    }

    private var controlSize: ControlSize {
        switch size {
        case .mini: .mini
        case .small: .small
        case .regular: .regular
        }
    }
}
