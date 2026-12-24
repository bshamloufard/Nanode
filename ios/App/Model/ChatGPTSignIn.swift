import Foundation
import NanodeClient
import NanodeProto

/// Signing in with ChatGPT (client-protocol.md, Signing in with ChatGPT;
/// decision 0031).
///
/// Only ever from a tap: listen on `127.0.0.1`, ask the server where to
/// sign in, open that address in the system's sign-in sheet, and wait for
/// OpenAI to send the sheet to the listener. The `code`, `state` and
/// `client_id` it carries go to the server once, which exchanges them and
/// keeps the tokens: no token is ever on this phone. The callback is taken
/// only when its `state` is the one in the address this sign-in opened, so
/// a stray request to the port finishes nothing. Neither the address nor
/// the code is logged or kept.
@MainActor
final class ChatGPTSignIn {
    private(set) var state = ChatGPTSignInState() {
        didSet { if state != oldValue { onChange(state) } }
    }
    var onChange: (ChatGPTSignInState) -> Void = { _ in }
    /// The account is connected: the server's answer for OpenAI.
    var onConnected: (ProviderAccount) -> Void = { _ in }
    /// 409 `account_deleting` or a session that ended.
    var onRefused: (APIError) -> Void = { _ in }

    private var api: APIClient?
    private let makeReceiver: () -> any ReceivesSignIn
    private var receiver: (any ReceivesSignIn)?
    private let openSheet: OpensSignInSheet
    /// Closes the sheet, while one is open.
    private var closeSheet: (@MainActor () -> Void)?
    private var expiry: Task<Void, Never>?
    /// Bumped by every start and end, so a late answer of an old sign-in
    /// changes nothing.
    private var generation = 0

    init(
        openSheet: @escaping OpensSignInSheet = SystemSignInSheet.open,
        receiver: @escaping () -> any ReceivesSignIn = { LoopbackReceiver() }
    ) {
        makeReceiver = receiver
        self.openSheet = openSheet
    }

    func attach(api: APIClient?) {
        cancel()
        self.api = api
        state = ChatGPTSignInState()
    }

    // MARK: Starting

    func start() {
        guard let api, state.phase == .idle else { return }
        if let wait = state.waitUntil, wait > Date() { return }
        end()
        generation += 1
        let mine = generation
        state = ChatGPTSignInState(phase: .starting)
        let receiver = makeReceiver()
        self.receiver = receiver
        Task {
            do {
                let redirect = try await receiver.start()
                guard mine == self.generation else { return }
                let answer = try await api.startChatGPTSignIn(redirectURI: redirect)
                guard mine == self.generation else { return }
                guard let url = URL(string: answer.authorizeURL.value), url.scheme == "https",
                      let expected = Self.query(url, "state") else {
                    self.finish(message: "The server answered an address that cannot be opened.", error: true)
                    return
                }
                // Ten minutes, or the server's own expiry if sooner.
                let deadline = min(Date().addingTimeInterval(600), answer.expiresAt.date)
                self.open(url, generation: mine, deadline: deadline)
                self.waitForCallback(receiver, expected: expected, generation: mine)
            } catch let error as APIError {
                guard mine == self.generation else { return }
                self.startFailed(error)
            } catch {
                guard mine == self.generation else { return }
                self.finish(message: "Sign-in did not start. Try again.", error: true)
            }
        }
    }

    private func startFailed(_ error: APIError) {
        switch error.code {
        case .rateLimited:
            let wait = max(1, error.retryAfter.map { Int($0.components.seconds) } ?? 60)
            let until = Date().addingTimeInterval(TimeInterval(wait))
            finish(message: "Too many tries. Try again in \(Formats.plural(Int64(wait), "second")).", error: true)
            state.waitUntil = until
            Task {
                try? await Task.sleep(until: .now + .seconds(wait))
                if self.state.waitUntil == until {
                    self.state.waitUntil = nil
                    self.state.message = nil
                }
            }
        case .unavailable:
            finish(message: "This server does not offer ChatGPT sign-in. Use an OpenAI API key.", error: false)
        case .accountDeleting:
            end()
            state = ChatGPTSignInState()
            onRefused(error)
        default:
            finish(message: error.isNetwork ? "Can't reach the server. Try again." : "Sign-in did not start. Try again.",
                   error: true)
        }
    }

    private func open(_ url: URL, generation mine: Int, deadline: Date) {
        state = ChatGPTSignInState(phase: .browser)
        armExpiry(generation: mine, deadline: deadline)
        // The callback's address is never used: OpenAI returns to the loopback
        // listener, and the sheet is closed from here when it does.
        closeSheet = openSheet(url) { [weak self] _ in self?.sheetClosed(generation: mine) }
        if closeSheet == nil {
            finish(message: "The sign-in sheet did not open. Try again.", error: true)
        }
    }

    /// The user closed the sheet before OpenAI sent it back.
    private func sheetClosed(generation mine: Int) {
        guard mine == generation, state.phase == .browser else { return }
        finish(message: nil, error: false)
    }

    private func armExpiry(generation mine: Int, deadline: Date) {
        expiry?.cancel()
        expiry = Task {
            try? await Task.sleep(for: .seconds(max(0, deadline.timeIntervalSinceNow)))
            guard !Task.isCancelled, mine == self.generation, self.state.phase == .browser else { return }
            self.finish(message: "Sign-in took longer than ten minutes. Start again.", error: true)
        }
    }

    // MARK: Finishing

    private func waitForCallback(_ receiver: any ReceivesSignIn, expected: String, generation mine: Int) {
        Task {
            guard let callback = await receiver.callback(), mine == self.generation else { return }
            // Out of `.browser` first: closing the sheet below must not
            // read as the user closing it.
            self.state = ChatGPTSignInState(phase: .finishing)
            receiver.stop()
            self.closeSheet?()
            self.closeSheet = nil
            self.expiry?.cancel()
            if let error = callback.value("error") {
                self.finish(message: Self.refusal(error), error: true)
                return
            }
            // `client_id` comes on a first sign-in; a later one may leave
            // it out, and the server knows which it needs.
            let clientID = callback.value("client_id").flatMap { $0.isEmpty ? nil : $0 }
            guard callback.value("state") == expected,
                  let code = callback.value("code"), !code.isEmpty else {
                self.finish(message: "ChatGPT did not hand back a sign-in. Start again.", error: true)
                return
            }
            self.send(ChatGPTSignInFinish(state: Secret(expected), code: Secret(code), clientID: clientID),
                      generation: mine)
        }
    }

    private func send(_ finish: ChatGPTSignInFinish, generation mine: Int) {
        guard let api else { return }
        Task {
            do {
                let account = try await api.finishChatGPTSignIn(finish)
                guard mine == self.generation else { return }
                self.finish(message: nil, error: false)
                self.onConnected(account)
            } catch let error as APIError {
                guard mine == self.generation else { return }
                switch error.code {
                case .accountDeleting:
                    self.end()
                    self.state = ChatGPTSignInState()
                    self.onRefused(error)
                case .planNotEligible:
                    self.finish(
                        message: "This ChatGPT account's plan can't be used here: it takes ChatGPT Plus or Pro.",
                        error: true)
                default:
                    self.finish(message: error.isNetwork
                                ? "Can't reach the server. Start again."
                                : "ChatGPT sign-in did not finish. Start again.", error: true)
                }
            } catch {
                guard mine == self.generation else { return }
                self.finish(message: "ChatGPT sign-in did not finish. Start again.", error: true)
            }
        }
    }

    /// What an OAuth `error` on the callback means to the user.
    static func refusal(_ error: String) -> String {
        switch error {
        case "access_denied": "You did not allow Nanode to use your ChatGPT plan."
        default: "ChatGPT did not sign you in. Start again."
        }
    }

    private static func query(_ url: URL, _ name: String) -> String? {
        let items = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems ?? []
        let found = items.filter { $0.name == name }
        return found.count == 1 ? found[0].value : nil
    }

    // MARK: Ending

    /// Give up the sign-in in progress.
    func cancel() {
        end()
        generation += 1
        state = ChatGPTSignInState(waitUntil: state.waitUntil)
    }

    private func finish(message: String?, error: Bool) {
        end()
        generation += 1
        state = ChatGPTSignInState(message: message, messageIsError: error, waitUntil: state.waitUntil)
    }

    private func end() {
        closeSheet?()
        closeSheet = nil
        receiver?.stop()
        receiver = nil
        expiry?.cancel()
        expiry = nil
    }
}
