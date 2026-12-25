import SwiftUI
import Testing

/// A page's document while what it is made from keeps changing.
@MainActor
@Suite struct MadeTests {
    /// What a command printed so far, and what the page shows of it.
    @Observable final class Page {
        var printed = 0
        var document: CodeDocument?
        /// How many documents were begun, and how many may end.
        @ObservationIgnored var begun = 0
        @ObservationIgnored var ended = 0
    }

    private struct Host: View {
        @Bindable var page: Page

        var body: some View {
            Color.clear.modifier(
                MadeInTurn(id: page.printed, document: $page.document) { [printed = page.printed] in
                    page.begun += 1
                    let turn = page.begun
                    while page.ended < turn { try? await Task.sleep(for: .milliseconds(1)) }
                    return CodeDocument([("\(printed)", .plain)])
                })
        }
    }

    /// Each chunk comes before the document of the one before it is made.
    @Test func aCommandThatPrintsFastIsStillShown() async throws {
        let page = Page(), window = UIWindow(frame: CGRect(x: 0, y: 0, width: 100, height: 100))
        window.rootViewController = UIHostingController(rootView: Host(page: page))
        window.isHidden = false
        defer { window.isHidden = true }
        try await eventually("the first document is begun") { page.begun == 1 }
        for chunk in 1...3 {
            page.printed = chunk
            // The page has heard of it.
            window.layoutIfNeeded()
            try await Task.sleep(for: .milliseconds(20))
        }
        page.ended = 1
        try await eventually("the first is shown") { page.document?.text == "0" }
        page.ended = .max
        try await eventually("then the newest") { page.document?.text == "3" }
        // Those between were never made.
        #expect(page.begun == 2)
    }
}
