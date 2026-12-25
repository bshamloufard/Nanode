import SwiftUI

/// Words that give way to others in the same place: `told` says when they
/// are others. What animates the change is the caller's, since what stands
/// around the words often moves with them.
struct ChangingWords<Words: View>: View {
    let told: String
    var alignment: Alignment = .center
    var transition: AnyTransition = .words
    @ViewBuilder let words: Words

    var body: some View {
        ZStack(alignment: alignment) {
            words.id(told).transition(transition)
        }
    }
}
