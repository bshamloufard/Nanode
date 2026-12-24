import SwiftUI

/// The reader's menu: wrap lines, and copy what it shows.
struct CodeOptions: View {
    @Binding var wraps: Bool
    let copy: () -> Void

    var body: some View {
        Menu {
            Toggle(isOn: $wraps) {
                Label("Wrap lines", systemImage: "arrow.turn.down.left")
            }
            Button(action: copy) {
                Label("Copy all", systemImage: "doc.on.doc")
            }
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
