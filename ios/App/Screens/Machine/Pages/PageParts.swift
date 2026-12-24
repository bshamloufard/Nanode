import SwiftUI

// What is behind the machine's rows. Almost all of it is in the thread's
// log, so it is there at once, with the machine asleep or away.

/// One sentence, where a row has nothing behind it or could not read it.
struct Said: View {
    let text: String
    var isBusy = false
    var retry: (() -> Void)?

    init(_ text: String, isBusy: Bool = false, retry: (() -> Void)? = nil) {
        (self.text, self.isBusy, self.retry) = (text, isBusy, retry)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.m) {
            HStack(spacing: Spacing.s) {
                if isBusy { Spinner() }
                Text(text)
                    .type(.rowTitle, weight: .regular, leading: .prose)
                    .foregroundStyle(Palette.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if let retry { Button("Try again", action: retry).buttonStyle(.action(.secondary, size: .small)) }
        }
        .padding(.leading, CodeBehind.textX)
        .padding(.trailing, Layout.machineTrailing)
        .padding(.top, Spacing.m)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }
}

/// A page of rows behind a row. What the gap hides can be scrolled to.
struct RowScroll<Content: View>: View {
    let row: MachineRow
    let motion: MachineMotion
    @ViewBuilder let content: Content

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) { content }
                .padding(.leading, CodeBehind.textX)
                .padding(.trailing, Layout.machineTrailing)
        }
        .scrollIndicators(.hidden)
        .contentMargins(.bottom, motion.rows.hidden(row) + Spacing.xl, for: .scrollContent)
    }
}

/// A name, and something of it at the other end.
struct PlainRow: View {
    let name: String
    var value = ""
    var isQuiet = false

    private static let height: CGFloat = 42

    var body: some View {
        HStack(spacing: Spacing.m) {
            Text(name).foregroundStyle(isQuiet ? Palette.textTertiary : Palette.text).truncationMode(.middle)
            Spacer(minLength: 0)
            Text(value).foregroundStyle(Palette.textTertiary).monospacedDigit()
        }
        .type(.rowTitle, weight: .regular)
        .lineLimit(1)
        .frame(minHeight: Self.height)
        .contentShape(.rect)
    }
}

/// A document that is made off the main thread, and the last one until it is.
struct Made<ID: Equatable>: ViewModifier {
    let id: ID
    @Binding var document: CodeDocument?
    let make: () async -> CodeDocument?

    func body(content: Content) -> some View {
        content.task(id: id) {
            let made = await make()
            guard !Task.isCancelled else { return }
            withAnimation(Motion.swapIn) { document = made }
        }
    }
}
