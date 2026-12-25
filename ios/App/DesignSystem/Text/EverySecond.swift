import SwiftUI

/// Words with a time in them, said again each second. Counted from the
/// moment they are about, so that they change as its seconds do.
struct EverySecond<Words: View>: View {
    var from: Date = .now
    @ViewBuilder let words: (_ now: Date) -> Words

    var body: some View {
        TimelineView(.periodic(from: from, by: 1)) { context in words(context.date) }
    }
}
