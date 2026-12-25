import AuthenticationServices
import NanodeClient
import UIKit

/// Opens the system's sign-in sheet at an address. `ended` hears where the
/// page sent the sheet, or nil when it closed without that. The answer
/// closes the sheet; nil when it did not open. A test hands in one of its own.
typealias OpensSignInSheet =
    @MainActor (
        _ url: URL, _ ended: @escaping @MainActor (URL?) -> Void
    ) -> (@MainActor () -> Void)?

/// One sign-in's sheet, and how long the address it opened at is good for.
/// What the sheet comes back with is for the sign-in to check: each has a
/// check of its own.
@MainActor
final class WebSignInSheet {
    private let opens: OpensSignInSheet
    /// Closes the sheet, while one is open.
    private var closeSheet: (@MainActor () -> Void)?
    private var deadline: Date?
    private var expiry: Task<Void, Never>?
    /// Bumped by every opening and closing, so a late word from an old sheet
    /// is not taken for one from this.
    private var opening = 0

    init(opens: @escaping OpensSignInSheet = SystemSignInSheet.open) {
        self.opens = opens
    }

    /// Whether what it was opened for can still be finished. The sheet may
    /// be gone by then.
    var isGood: Bool { deadline.map { Date() < $0 } ?? false }

    /// Opens at `url`, good for ten minutes or until the server's own expiry
    /// if sooner. `ended` hears where the page sent the sheet, or nil when it
    /// closed without that; `expired` that the time is up, sheet or no
    /// sheet. Neither is heard after `close`. False when it did not open.
    func open(
        _ url: URL, until serverExpiry: Date, ended: @escaping (URL?) -> Void, expired: @escaping () -> Void
    ) -> Bool {
        close()
        let mine = opening
        let deadline = min(Date().addingTimeInterval(600), serverExpiry)
        self.deadline = deadline
        expiry = Task { [weak self] in
            try? await Task.sleep(for: .seconds(max(0, deadline.timeIntervalSinceNow)))
            guard !Task.isCancelled, mine == self?.opening else { return }
            expired()
        }
        closeSheet = opens(url) { [weak self] address in
            guard let self, mine == opening else { return }
            closeSheet = nil
            ended(address)
        }
        return closeSheet != nil
    }

    /// Closes the sheet, if it is still open, and ends its time.
    func close() {
        opening += 1
        closeSheet?()
        closeSheet = nil
        expiry?.cancel()
        expiry = nil
        deadline = nil
    }
}

/// How long a 429 asks a sign-in to wait: a minute when it does not say.
struct SignInWait {
    let until: Date
    private let seconds: Int

    init(_ error: APIError) {
        seconds = max(1, error.retryAfter.map { Int($0.components.seconds) } ?? 60)
        until = Date().addingTimeInterval(TimeInterval(seconds))
    }

    var message: String { "Too many tries. Try again in \(Formats.plural(Int64(seconds), "second"))." }

    func isOver() async { try? await Task.sleep(until: .now + .seconds(seconds)) }
}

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
