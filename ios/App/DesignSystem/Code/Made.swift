import SwiftUI

/// A document that is made off the main thread, and the last one until it is.
struct Made<ID: Equatable>: ViewModifier {
    let id: ID
    @Binding var document: CodeDocument?
    let make: @MainActor () async -> CodeDocument?

    func body(content: Content) -> some View {
        content.task(id: id) {
            let made = await make()
            guard !Task.isCancelled else { return }
            withAnimation(Motion.swapIn) { document = made }
        }
    }
}

/// The same for what is still being printed, which may change faster than a
/// document of it is made. One is finished before the next is begun, and
/// the next is of the newest there is by then.
struct MadeInTurn<ID: Equatable>: ViewModifier {
    let id: ID
    @Binding var document: CodeDocument?
    let make: @MainActor () async -> CodeDocument?
    @State private var turns = Turns()

    func body(content: Content) -> some View {
        content.onChange(of: id, initial: true) {
            turns.take {
                let made = await make()
                withAnimation(Motion.swapIn) { document = made }
            }
        }
    }
}

/// Does one thing at a time. Of what comes meanwhile only the last waits.
@MainActor
private final class Turns {
    private var next: (@MainActor () async -> Void)?
    private var isBusy = false

    func take(_ work: @escaping @MainActor () async -> Void) {
        next = work
        guard !isBusy else { return }
        isBusy = true
        Task {
            while let work = next {
                next = nil
                await work()
            }
            isBusy = false
        }
    }
}
