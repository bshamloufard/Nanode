import SwiftUI

extension View {
    /// Asks before something that cannot be undone, or not easily: what it
    /// is, what comes of it, and the one button that does it.
    func asks(
        _ question: String, isPresented: Binding<Bool>, _ answer: String, message: String?,
        act: @escaping () -> Void
    ) -> some View {
        confirmationDialog(question, isPresented: isPresented, titleVisibility: .visible) {
            Button(answer, role: .destructive, action: act)
            Button("Cancel", role: .cancel) {}
        } message: {
            if let message { Text(message) }
        }
    }

    /// The same about one of several things, while there is one.
    func asks<Item>(
        _ question: String, about item: Binding<Item?>, _ answer: String, message: String,
        act: @escaping (Item) -> Void
    ) -> some View {
        confirmationDialog(
            question, isPresented: Binding(isPresent: item), titleVisibility: .visible, presenting: item.wrappedValue
        ) { item in
            Button(answer, role: .destructive) { act(item) }
            Button("Cancel", role: .cancel) {}
        } message: { _ in
            Text(message)
        }
    }
}

extension Binding where Value == Bool {
    /// Whether there is an item; it is let go when what shows it goes.
    init<Item>(isPresent item: Binding<Item?>) {
        self.init(get: { item.wrappedValue != nil }, set: { if !$0 { item.wrappedValue = nil } })
    }
}
