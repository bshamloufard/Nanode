import SwiftUI

extension Text {
    /// "+38": lines put in. A count is a sign, so it takes the hue.
    static func added(_ lines: Int) -> Text { Text("+\(lines)").foregroundStyle(Tone.done.color) }

    /// "−4": lines taken out.
    static func removed(_ lines: Int) -> Text { Text("−\(lines)").foregroundStyle(Tone.failed.color) }
}

/// "+38 −4": lines put in and taken out. A count of nothing is
/// not said.
struct LineCounts: View {
    let added: Int
    let removed: Int

    var body: some View {
        HStack(spacing: Spacing.snug) {
            if added > 0 { Text.added(added) }
            if removed > 0 { Text.removed(removed) }
        }
        .monospacedDigit()
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(added) added, \(removed) removed")
    }
}
