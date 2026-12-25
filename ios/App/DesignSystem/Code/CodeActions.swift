import SwiftUI

/// What can be done with code that is shown, in a menu: wrap its lines, and
/// copy all of it.
struct CodeActions: View {
    var wraps: Binding<Bool>?
    var copy: (() -> Void)?

    var body: some View {
        if let wraps { Toggle("Wrap lines", systemImage: "arrow.turn.down.left", isOn: wraps) }
        if let copy { Button("Copy all", systemImage: "doc.on.doc", action: copy) }
    }
}

/// The reader's menu: wrap lines, and copy what it shows.
struct CodeOptions: View {
    @Binding var wraps: Bool
    let copy: () -> Void

    var body: some View {
        Menu {
            CodeActions(wraps: $wraps, copy: copy)
        } label: {
            Image(systemName: "ellipsis")
                .accessibilityLabel("Options")
        }
    }
}

extension CodeReader {
    /// Whether the reader wraps lines: kept for every file and diff.
    static let wrapsKey = "codeReaderWraps"
}
