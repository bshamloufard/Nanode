import AuthenticationServices
import UIKit

/// Opens the system's sign-in sheet at an address. `ended` hears where the
/// page sent the sheet, or nil when it closed without that. The answer
/// closes the sheet; nil when it did not open. A test hands in one of its own.
typealias OpensSignInSheet = @MainActor (
    _ url: URL, _ ended: @escaping @MainActor (URL?) -> Void
) -> (@MainActor () -> Void)?

/// The system's sign-in sheet (`ASWebAuthenticationSession`), over the
/// app's window.
@MainActor
enum SystemSignInSheet {
    static func open(_ url: URL, ended: @escaping @MainActor (URL?) -> Void) -> (@MainActor () -> Void)? {
        guard let scene = windowScene() else { return nil }
        let anchor = SheetAnchor(
            fallback: scene.keyWindow ?? scene.windows.first ?? ASPresentationAnchor(windowScene: scene))
        let session = ASWebAuthenticationSession(url: url, callback: .customScheme("nanode")) { callbackURL, _ in
            // Called on the main thread.
            MainActor.assumeIsolated { ended(callbackURL) }
        }
        session.presentationContextProvider = anchor
        // Safari's cookies: a user signed in there is not asked again.
        session.prefersEphemeralWebBrowserSession = false
        guard session.start() else { return nil }
        // The session holds its anchor weakly: whoever can close it holds both.
        return { withExtendedLifetime(anchor) { session.cancel() } }
    }

    /// The app's window scene, the one in front first. The sheet opens only
    /// when there is one.
    fileprivate static func windowScene() -> UIWindowScene? {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        return scenes.first { $0.activationState == .foregroundActive } ?? scenes.first
    }
}

/// Where the sign-in sheet is shown: the window of the app's scene when the
/// session asks, otherwise the window taken when the sheet was opened. The
/// scene can disconnect between `open` and the session's question; a window
/// made without a scene is deprecated on iOS 26, so the fallback is a window
/// taken while there was one. No crash on any path: at worst the session
/// fails to present and ends with an error.
@MainActor
private final class SheetAnchor: NSObject, ASWebAuthenticationPresentationContextProviding {
    let fallback: ASPresentationAnchor

    init(fallback: ASPresentationAnchor) {
        self.fallback = fallback
    }

    nonisolated func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        MainActor.assumeIsolated {
            guard let scene = SystemSignInSheet.windowScene() else { return fallback }
            return scene.keyWindow ?? scene.windows.first ?? fallback
        }
    }
}
