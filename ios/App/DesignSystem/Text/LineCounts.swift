import SwiftUI

/// "+38 −4": lines put in and taken out. A count is a sign, so it takes
/// the hue; a count of nothing is not said.
struct LineCounts: View {
    let added: Int
    let removed: Int

    var body: some View {
        HStack(spacing: Spacing.snug) {
            if added > 0 { Text("+\(added)").foregroundStyle(Tone.done.color) }
            if removed > 0 { Text("−\(removed)").foregroundStyle(Tone.failed.color) }
        }
        .monospacedDigit()
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(added) added, \(removed) removed")
    }
}
