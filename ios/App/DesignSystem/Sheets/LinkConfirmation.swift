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
            isPresented: Binding(isPresent: $link),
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

/// Text from the agent, tools and CI is data: no link in it opens by
/// itself. A tap asks first, with the whole address. The question is kept
/// here rather than by the screen, so the action in the environment is
/// made once: a new one would visit every row, and a thread is drawn again
/// for each word that streams in.
private struct ConfirmsLinks: ViewModifier {
    @State private var link: String?
    @Environment(\.openURL) private var openURL

    func body(content: Content) -> some View {
        content
            .environment(
                \.openURL,
                OpenURLAction { url in
                    link = url.absoluteString
                    return .handled
                }
            )
            .linkConfirmation($link) { url in openURL(url) }
    }
}

extension View {
    /// Links in this view ask before they open outside the app.
    func confirmsLinks() -> some View { modifier(ConfirmsLinks()) }

    func linkConfirmation(_ link: Binding<String?>, open: @escaping (URL) -> Void) -> some View {
        modifier(LinkConfirmation(link: link, open: open))
    }
}
