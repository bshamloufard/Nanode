import SwiftUI

/// The one confirmation before a link opens outside the app (the thread's
/// artifact links, the PDF viewer, the terminal): the site on a line of its
/// own, then the whole address as it is sent, with characters that could
/// disguise it shown escaped (`DisplayText.link`). Only http and https
/// open; anything else is only shown.
struct LinkConfirmation: ViewModifier {
    /// The link as it was tapped; nil when nothing is asked.
    @Binding var link: String?
    let open: (URL) -> Void

    func body(content: Content) -> some View {
        content.confirmationDialog(
            "Open this link outside Nanode?",
            isPresented: Binding(get: { link != nil }, set: { if !$0 { link = nil } }),
            titleVisibility: .visible,
            presenting: link.map(DisplayText.link)
        ) { shown in
            if let url = shown.url {
                Button("Open in Safari") { open(url) }
            }
            Button("Cancel", role: .cancel) {}
        } message: { shown in
            Text(verbatim: DisplayText.message(shown))
        }
    }
}

extension View {
    func linkConfirmation(_ link: Binding<String?>, open: @escaping (URL) -> Void) -> some View {
        modifier(LinkConfirmation(link: link, open: open))
    }
}
