import AuthenticationServices
import Foundation
import NanodeClient
import NanodeProto
import UIKit

/// Linking GitHub (handoff section 6, GitHub; section 8, item 4).
///
/// A linking starts only from a tap: `GET /v1/github/install-url`, then
/// the chosen address in an `ASWebAuthenticationSession` whose callback
/// scheme is the app's own (`nanode://github-link`). A link code is taken
/// only from that session's callback, from an incoming
/// `nanode://github-link?code=…` while this linking is in progress (within
/// ten minutes of its install URL), or pasted on the GitHub page while it
/// is in progress. It is sent once and dropped. Neither the addresses nor
/// the code are logged or kept.
@MainActor
final class GitHubLinker: NSObject {
    static let callbackScheme = "nanode"
    static let callbackHost = "github-link"

    private(set) var state = GitHubLinkingState() {
        didSet { if state != oldValue { onChange(state) } }
    }
    var onChange: (GitHubLinkingState) -> Void = { _ in }
    /// The link was written: read the repositories again.
    var onLinked: () -> Void = {}
    /// 409 `account_deleting` or a session that ended.
    var onRefused: (APIError) -> Void = { _ in }

    private var api: APIClient?
    private var session: ASWebAuthenticationSession?
    /// Where the session's sheet is shown (the session holds it weakly).
    private var sheetAnchor: SheetAnchor?
    /// When the linking in progress stops being good (ten minutes after
    /// its install URL, or the URL's own expiry if sooner).
    private var deadline: Date?
    private var expiry: Task<Void, Never>?
    /// Bumped by every start and end, so a late answer of an old linking
    /// changes nothing.
    private var generation = 0

    func attach(api: APIClient?) {
        cancel()
        self.api = api
        state = GitHubLinkingState()
    }

    /// Whether a linking this app started is still good.
    var inProgress: Bool {
        guard let deadline, Date() < deadline else { return false }
        return state.phase == .browser || state.phase == .waitingForCode
    }

    // MARK: Starting

    func start(_ target: GitHubLinkTarget) {
        guard let api, !state.unavailable else { return }
        switch state.phase {
        case .idle, .waitingForCode: break
        case .starting, .browser, .sending: return
        }
        if let wait = state.waitUntil, wait > Date() { return }
        end()
        generation += 1
        let mine = generation
        state = GitHubLinkingState(phase: .starting)
        Task {
            do {
                let answer = try await api.githubInstallURL()
                guard mine == self.generation else { return }
                // Ten minutes from now, or the server's own expiry if sooner.
                let limit = Date().addingTimeInterval(600)
                self.deadline = min(limit, answer.expiresAt.date)
                let address = target == .install ? answer.url.value : answer.authorizeURL.value
                guard let url = URL(string: address), url.scheme == "https" || url.scheme == "http" else {
                    self.finish(message: "The server answered an address that cannot be opened.", error: true)
                    return
                }
                self.open(url, generation: mine)
            } catch let error as APIError {
                guard mine == self.generation else { return }
                self.startFailed(error)
            } catch {
                guard mine == self.generation else { return }
                self.finish(message: "Linking did not start. Try again.", error: true)
            }
        }
    }

    private func startFailed(_ error: APIError) {
        switch error.code {
        case .rateLimited:
            let wait = error.retryAfter.map { Int($0.components.seconds) } ?? 60
            let until = Date().addingTimeInterval(TimeInterval(max(1, wait)))
            state = GitHubLinkingState(
                message: "Too many tries. Try again in \(Formats.plural(Int64(max(1, wait)), "second")).",
                messageIsError: true, waitUntil: until)
            Task {
                try? await Task.sleep(until: .now + .seconds(max(1, wait)))
                if self.state.waitUntil == until {
                    self.state.waitUntil = nil
                    self.state.message = nil
                }
            }
        case .unavailable:
            state = GitHubLinkingState(
                message: "GitHub linking is not available on this server.", messageIsError: false, unavailable: true)
        case .accountDeleting:
            onRefused(error)
        default:
            finish(message: error.isNetwork ? "Can't reach the server. Try again." : "Linking did not start. Try again.",
                   error: true)
        }
    }

    private func open(_ url: URL, generation mine: Int) {
        guard let scene = Self.windowScene() else {
            finish(message: "The sign-in sheet did not open. Try again.", error: true)
            return
        }
        let anchor = SheetAnchor(
            fallback: scene.keyWindow ?? scene.windows.first ?? ASPresentationAnchor(windowScene: scene))
        let session = ASWebAuthenticationSession(
            url: url, callback: .customScheme(Self.callbackScheme)
        ) { [weak self] callbackURL, error in
            // Called on the main thread.
            MainActor.assumeIsolated {
                self?.sessionEnded(callbackURL: callbackURL, error: error, generation: mine)
            }
        }
        sheetAnchor = anchor
        session.presentationContextProvider = anchor
        // Safari's cookies: a user signed in to GitHub there is not asked again.
        session.prefersEphemeralWebBrowserSession = false
        self.session = session
        state = GitHubLinkingState(phase: .browser)
        armExpiry(generation: mine)
        if !session.start() {
            self.session = nil
            finish(message: "The sign-in sheet did not open. Try again.", error: true)
        }
    }

    private func sessionEnded(callbackURL: URL?, error: (any Error)?, generation mine: Int) {
        guard mine == generation else { return }
        session = nil
        if let callbackURL {
            if let code = Self.code(in: callbackURL) {
                send(code)
            } else {
                finish(message: "The page did not hand back a code. Start linking again.", error: true)
            }
            return
        }
        // Closed without a callback (the server may have no app address,
        // or the user closed it after the page showed the code). The
        // linking is still good until its deadline: offer the paste field.
        guard state.phase == .browser, inProgressByTime else { return }
        state = GitHubLinkingState(
            phase: .waitingForCode,
            message: "If the GitHub page showed you a link code, paste it here. Otherwise start again.")
    }

    private var inProgressByTime: Bool { deadline.map { Date() < $0 } ?? false }

    private func armExpiry(generation mine: Int) {
        expiry?.cancel()
        guard let deadline else { return }
        expiry = Task {
            try? await Task.sleep(for: .seconds(max(0, deadline.timeIntervalSinceNow)))
            guard !Task.isCancelled, mine == self.generation else { return }
            switch self.state.phase {
            case .browser, .waitingForCode:
                self.finish(message: "Linking took longer than ten minutes. Start again.", error: true)
            default:
                break
            }
        }
    }

    // MARK: Codes

    /// An incoming `nanode://github-link?code=…`. Taken only while this
    /// app's own linking is in progress; otherwise nothing is shown and
    /// nothing is sent.
    func incoming(_ url: URL) {
        guard url.scheme?.lowercased() == Self.callbackScheme,
              url.host?.lowercased() == Self.callbackHost,
              inProgress, let code = Self.code(in: url) else { return }
        send(code)
    }

    /// The code pasted on the GitHub page, while its linking is in progress.
    func submit(pasted text: String) {
        guard inProgress else {
            finish(message: "This linking is over. Start again.", error: true)
            return
        }
        let code = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard Self.isCodeShaped(code) else {
            state.message = "That is not a link code. Copy the code the GitHub page shows."
            state.messageIsError = true
            return
        }
        send(code)
    }

    /// Sends the code once. The linking ends whatever the answer.
    private func send(_ code: String) {
        guard let api else { return }
        session?.cancel()
        session = nil
        expiry?.cancel()
        deadline = nil
        generation += 1
        let mine = generation
        state = GitHubLinkingState(phase: .sending)
        Task {
            do {
                try await api.githubLink(code: Secret(code))
                guard mine == self.generation else { return }
                self.finish(message: nil, error: false)
                self.onLinked()
            } catch let error as APIError {
                guard mine == self.generation else { return }
                if error.code == .accountDeleting {
                    self.onRefused(error)
                } else if error.isNetwork {
                    self.finish(message: "Can't reach the server. Start linking again.", error: true)
                } else if error.code == .unavailable {
                    self.state = GitHubLinkingState(
                        message: "GitHub linking is not available on this server.", unavailable: true)
                } else {
                    // 400 says the same whatever the reason.
                    self.finish(message: "The code did not work; start linking again.", error: true)
                }
            } catch {
                guard mine == self.generation else { return }
                self.finish(message: "The code did not work; start linking again.", error: true)
            }
        }
    }

    /// The `code` query item, when it has a link code's shape.
    static func code(in url: URL) -> String? {
        guard let items = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems else { return nil }
        let codes = items.filter { $0.name == "code" }
        guard codes.count == 1, let code = codes[0].value, isCodeShaped(code) else { return nil }
        return code
    }

    /// Letters, digits, `-` and `_`, as the command-line client checks it
    /// (no reliance on the length beyond a sanity bound).
    static func isCodeShaped(_ code: String) -> Bool {
        guard !code.isEmpty, code.utf8.count <= 256 else { return false }
        return code.unicodeScalars.allSatisfy { s in
            (s >= "a" && s <= "z") || (s >= "A" && s <= "Z") || (s >= "0" && s <= "9") || s == "-" || s == "_"
        }
    }

    // MARK: Ending

    /// Give up the linking in progress.
    func cancel() {
        end()
        generation += 1
        if !state.unavailable { state = GitHubLinkingState(waitUntil: state.waitUntil) }
    }

    private func finish(message: String?, error: Bool) {
        end()
        state = GitHubLinkingState(message: message, messageIsError: error, waitUntil: state.waitUntil)
    }

    private func end() {
        session?.cancel()
        session = nil
        sheetAnchor = nil
        expiry?.cancel()
        expiry = nil
        deadline = nil
    }
}

extension GitHubLinker {
    /// The app's window scene, the one in front first. The sheet opens only
    /// when there is one (`open`).
    static func windowScene() -> UIWindowScene? {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        return scenes.first { $0.activationState == .foregroundActive } ?? scenes.first
    }
}

/// Where the sign-in sheet is shown: the window of the app's scene when the
/// session asks, otherwise the window taken when the sheet was opened. The
/// scene can disconnect between `open` and the session's question; a window
/// made without a scene is deprecated on iOS 26, so the fallback is a window
/// taken while there was one. No crash on any path: at worst the session
/// fails to present and ends with an error (`sessionEnded`).
private final class SheetAnchor: NSObject, ASWebAuthenticationPresentationContextProviding {
    let fallback: ASPresentationAnchor

    init(fallback: ASPresentationAnchor) {
        self.fallback = fallback
    }

    nonisolated func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        MainActor.assumeIsolated {
            guard let scene = GitHubLinker.windowScene() else { return fallback }
            return scene.keyWindow ?? scene.windows.first ?? fallback
        }
    }
}
