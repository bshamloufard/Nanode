import SwiftUI

/// Something of the thread that may still be growing, with the words that
/// came since the thread was drawn. As they come only this is drawn again.
struct WithLiveWords<Content: View>: View {
    /// What is over reads none, and is left alone.
    var isGrowing = true
    @ViewBuilder let content: (_ words: [String: String]) -> Content
    /// Nil where nothing streams apart from the thread (the demo).
    @Environment(LiveWords.self) private var live: LiveWords?

    var body: some View {
        content(isGrowing ? live?.texts ?? [:] : [:])
    }
}
