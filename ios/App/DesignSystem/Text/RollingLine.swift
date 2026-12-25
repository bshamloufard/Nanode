import SwiftUI

/// One line of text that is replaced as news arrives (a process's last
/// line, a helper's latest call): the old line leaves upward as the new
/// one comes in from below. Under Reduce Motion it fades out, and the new
/// one in.
struct RollingLine<Content: View>: View {
    /// What the line says: a change of it is what rolls.
    let key: String
    @ViewBuilder var content: Content
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        // The box stays; the line inside it is what comes and goes, so
        // the one leaving is clipped by the box and never drawn over a
        // neighbour.
        ZStack(alignment: .leading) {
            content
                .id(key)
                .transition(reduceMotion ? .words : .push(from: .bottom))
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .clipped()
        .animation(Motion.disclose, value: key)
    }
}
