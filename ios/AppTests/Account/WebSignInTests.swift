import Foundation
import NanodeClient
import NanodeProto
import Testing

/// The system's sign-in sheet, held by the test.
@MainActor
private final class HeldSheet {
    /// The addresses it was opened at.
    private(set) var opened: [URL] = []
    private(set) var closed = 0
    var opens = true
    private var ended: (URL?) -> Void = { _ in }

    func open(_ url: URL, ended: @escaping @MainActor (URL?) -> Void) -> (@MainActor () -> Void)? {
        guard opens else { return nil }
        opened.append(url)
        self.ended = ended
        return { self.closed += 1 }
    }

    /// The page sent the sheet to `address`; nil when the user closed it.
    func end(at address: String? = nil) { ended(address.flatMap(URL.init(string:))) }
}

@Suite("Linking GitHub")
@MainActor
struct GitHubLinkerTests {
    private let server = AccountServer()
    private let sheet = HeldSheet()

    private static let start = "GET /v1/github/install-url"
    private static let link = "POST /v1/github/link"

    private func linker(goodFor seconds: TimeInterval = 600, scheme: String = "https") async throws -> GitHubLinker {
        let end = Timestamp(Date().addingTimeInterval(seconds)).rfc3339
        server.answer(
            Self.start,
            .ok(
                """
                {"url":"\(scheme)://github.test/install","authorize_url":"\(scheme)://github.test/authorize","expires_at":"\(end)"}
                """))
        server.answer(Self.link, .ok())
        let linker = GitHubLinker(openSheet: sheet.open)
        linker.attach(api: try await server.client())
        return linker
    }

    private func opened(goodFor seconds: TimeInterval = 600) async throws -> GitHubLinker {
        let linker = try await linker(goodFor: seconds)
        linker.start(.install)
        #expect(linker.state == GitHubLinkingState(phase: .starting))
        try await waitFor("the sheet") { !sheet.opened.isEmpty }
        #expect(linker.state == GitHubLinkingState(phase: .browser))
        return linker
    }

    @Test func eachTargetHasItsAddress() async throws {
        let linker = try await linker()
        linker.start(.authorize)
        try await waitFor("the sheet") { !sheet.opened.isEmpty }
        #expect(sheet.opened.map(\.absoluteString) == ["https://github.test/authorize"])
    }

    @Test func anAddressThatIsNotAPageIsNotOpened() async throws {
        let linker = try await linker(scheme: "file")
        linker.start(.install)
        try await waitFor("the refusal") { linker.state.phase == .idle }
        #expect(linker.state.message == "The server answered an address that cannot be opened.")
        #expect(sheet.opened.isEmpty)
    }

    @Test func tooManyTriesAreWaitedOut() async throws {
        let linker = try await linker()
        server.answer(Self.start, .refusal(429, "rate_limited", retryAfter: 1))
        linker.start(.install)
        try await waitFor("the wait") { linker.state.waitUntil != nil }
        #expect(linker.state.message == "Too many tries. Try again in 1 second.")
        #expect(linker.state.messageIsError)
        #expect(linker.state.phase == .idle)
        // Meanwhile a tap asks nothing.
        let asked = server.sent(Self.start).count
        linker.start(.install)
        #expect(linker.state.phase == .idle)
        try await waitFor("the wait's end") { linker.state.waitUntil == nil }
        #expect(linker.state.message == nil)
        #expect(server.sent(Self.start).count == asked)
    }

    @Test func aWaitWithoutALengthIsAMinute() async throws {
        let linker = try await linker()
        server.answer(Self.start, .refusal(429, "rate_limited"))
        linker.start(.install)
        try await waitFor("the wait") { linker.state.waitUntil != nil }
        #expect(linker.state.message == "Too many tries. Try again in 60 seconds.")
        // Giving up does not shorten it.
        linker.cancel()
        #expect((linker.state.waitUntil?.timeIntervalSinceNow ?? 0) > 50)
    }

    @Test func aServerWithoutLinkingSaysSo() async throws {
        let linker = try await linker()
        server.answer(Self.start, .refusal(503, "unavailable"))
        linker.start(.install)
        try await waitFor("the answer") { linker.state.unavailable }
        #expect(linker.state.message == "GitHub linking is not available on this server.")
        #expect(!linker.state.messageIsError)
    }

    @Test func anAccountBeingDeletedIsHandedOn() async throws {
        let linker = try await linker()
        var refused: [ErrorCode] = []
        linker.onRefused = { refused.append($0.code) }
        server.answer(Self.start, .refusal(409, "account_deleting"))
        linker.start(.install)
        try await waitFor("the refusal") { !refused.isEmpty }
        #expect(refused == [.accountDeleting])
        #expect(sheet.opened.isEmpty)
    }

    @Test func noAnswerCanBeTriedAgain() async throws {
        let linker = try await linker()
        server.answer(Self.start, .lost)
        linker.start(.install)
        try await waitFor("the failure") { linker.state.phase == .idle }
        #expect(linker.state.message == "Can't reach the server. Try again.")
    }

    @Test func aSheetThatDoesNotOpenIsSaid() async throws {
        let linker = try await linker()
        sheet.opens = false
        linker.start(.install)
        try await waitFor("the failure") { linker.state.phase == .idle }
        #expect(linker.state.message == "The sign-in sheet did not open. Try again.")
        #expect(!linker.inProgress)
    }

    @Test func itEndsWhenItsAddressDoes() async throws {
        let linker = try await opened(goodFor: 1)
        #expect(linker.inProgress)
        try await waitFor("the end") { linker.state.phase == .idle }
        #expect(linker.state.message == "Linking took longer than ten minutes. Start again.")
        #expect(linker.state.messageIsError)
        #expect(sheet.closed == 1)
        #expect(!linker.inProgress)
    }

    @Test func thePasteFieldEndsWithItToo() async throws {
        let linker = try await opened(goodFor: 1)
        sheet.end()
        #expect(linker.state.phase == .waitingForCode)
        try await waitFor("the end") { linker.state.phase == .idle }
        #expect(linker.state.message == "Linking took longer than ten minutes. Start again.")
    }

    @Test func theCodeTheSheetComesBackWithIsSentOnce() async throws {
        let linker = try await opened()
        var linked = 0
        linker.onLinked = { linked += 1 }
        sheet.end(at: "nanode://github-link?code=abc-123_X")
        #expect(linker.state == GitHubLinkingState(phase: .sending))
        // The same code by the other way in, while the first is on its way.
        linker.incoming(try #require(URL(string: "nanode://github-link?code=abc-123_X")))
        try await waitFor("the link") { linked == 1 }
        #expect(server.sent(Self.link) == [#"{"code":"abc-123_X"}"#])
        #expect(linker.state == GitHubLinkingState())
    }

    @Test(arguments: [
        "nanode://github-link", "nanode://github-link?code=", "nanode://github-link?code=a&code=b",
        "nanode://github-link?code=a%20b", "nanode://github-link?state=abc",
    ])
    func aSheetThatComesBackWithoutACodeSendsNothing(address: String) async throws {
        let linker = try await opened()
        sheet.end(at: address)
        #expect(linker.state.phase == .idle)
        #expect(linker.state.message == "The page did not hand back a code. Start linking again.")
        #expect(server.sent(Self.link).isEmpty)
    }

    @Test func anIncomingCodeCountsOnlyWhileLinking() async throws {
        let address = try #require(URL(string: "nanode://github-link?code=abc"))
        let linker = try await linker()
        linker.incoming(address)
        #expect(linker.state == GitHubLinkingState())
        linker.start(.install)
        try await waitFor("the sheet") { linker.state.phase == .browser }
        linker.incoming(try #require(URL(string: "nanode://elsewhere?code=abc")))
        #expect(linker.state.phase == .browser)
        linker.incoming(address)
        #expect(linker.state.phase == .sending)
        #expect(sheet.closed == 1)
        try await waitFor("the link") { linker.state.phase == .idle }
        linker.incoming(address)
        #expect(server.sent(Self.link).count == 1)
    }

    @Test func aPastedCodeIsCheckedAndTakenWhileItIsGood() async throws {
        let linker = try await opened()
        sheet.end()
        #expect(
            linker.state.message == "If the GitHub page showed you a link code, paste it here. Otherwise start again.")
        linker.submit(pasted: "not a code")
        #expect(linker.state.phase == .waitingForCode)
        #expect(linker.state.message == "That is not a link code. Copy the code the GitHub page shows.")
        linker.submit(pasted: "  abc \n")
        try await waitFor("the link") { linker.state.phase == .idle }
        #expect(server.sent(Self.link) == [#"{"code":"abc"}"#])
        linker.submit(pasted: "abc")
        #expect(linker.state.message == "This linking is over. Start again.")
        #expect(server.sent(Self.link).count == 1)
    }

    @Test(arguments: [
        (AccountServer.Answer.refusal(400, "invalid_request"), "The code did not work; start linking again."),
        (.lost, "Can't reach the server. Start linking again."),
        (.refusal(503, "unavailable"), "GitHub linking is not available on this server."),
    ])
    func aRefusedCodeIsSaid(answer: AccountServer.Answer, words: String) async throws {
        let linker = try await opened()
        server.answer(Self.link, answer)
        sheet.end(at: "nanode://github-link?code=abc")
        try await waitFor("the refusal") { linker.state.phase == .idle }
        #expect(linker.state.message == words)
    }

    @Test func givingUpClosesTheSheetAndHearsNothingMore() async throws {
        let linker = try await opened()
        linker.cancel()
        #expect(sheet.closed == 1)
        #expect(linker.state == GitHubLinkingState())
        sheet.end(at: "nanode://github-link?code=abc")
        #expect(linker.state == GitHubLinkingState())
        #expect(server.sent(Self.link).isEmpty)
    }
}

/// The listener OpenAI's page comes back to, held by the test. The real one
/// answers nobody in the simulator, which lets nothing through its
/// `acceptLocalOnly`.
@MainActor
private final class HeldReceiver: ReceivesSignIn {
    static let address = "http://127.0.0.1:1455/auth/callback"
    private var waiter: CheckedContinuation<LoopbackReceiver.Callback?, Never>?
    private(set) var isStopped = false
    var isAwaited: Bool { waiter != nil }

    func start() async throws -> String { Self.address }

    func callback() async -> LoopbackReceiver.Callback? {
        if isStopped { return nil }
        return await withCheckedContinuation { waiter = $0 }
    }

    func stop() {
        isStopped = true
        waiter?.resume(returning: nil)
        waiter = nil
    }

    func receive(_ items: [URLQueryItem]) {
        waiter?.resume(returning: LoopbackReceiver.Callback(items: items))
        waiter = nil
    }
}

@MainActor
private final class Receivers {
    private(set) var all: [HeldReceiver] = []

    func make() -> any ReceivesSignIn {
        all.append(HeldReceiver())
        return all[all.count - 1]
    }
}

@Suite("Signing in with ChatGPT")
@MainActor
struct ChatGPTSignInTests {
    private let server = AccountServer()
    private let sheet = HeldSheet()
    private let receivers = Receivers()

    private static let start = "POST /v1/model-accounts/openai/chatgpt"
    private static let finish = "POST /v1/model-accounts/openai/chatgpt/finish"
    private static let account = #"{"provider":"openai","name":"OpenAI","methods":["chatgpt","api_key"]}"#

    private func signIn(
        goodFor seconds: TimeInterval = 600, address: String = "https://auth.test/authorize?state=expected"
    )
        async throws -> ChatGPTSignIn
    {
        let end = Timestamp(Date().addingTimeInterval(seconds)).rfc3339
        server.answer(Self.start, .ok(#"{"authorize_url":"\#(address)","expires_at":"\#(end)"}"#))
        server.answer(Self.finish, .ok(Self.account))
        let signIn = ChatGPTSignIn(openSheet: sheet.open, receiver: receivers.make)
        signIn.attach(api: try await server.client())
        return signIn
    }

    private func opened(goodFor seconds: TimeInterval = 600) async throws -> ChatGPTSignIn {
        let signIn = try await signIn(goodFor: seconds)
        signIn.start()
        #expect(signIn.state == ChatGPTSignInState(phase: .starting))
        try await waitFor("the sheet") { !sheet.opened.isEmpty }
        #expect(signIn.state == ChatGPTSignInState(phase: .browser))
        return signIn
    }

    /// OpenAI's page sends the sheet to the listener with `query`.
    private func comeBack(_ query: String) async throws {
        let body = try #require(server.sent(Self.start).last)
        let asked = try JSONValue(data: Data(body.utf8))
        #expect(asked.objectValue?["redirect_uri"]?.stringValue == HeldReceiver.address)
        let items = try #require(URLComponents(string: "?" + query)?.queryItems)
        let receiver = try #require(receivers.all.last)
        try await waitFor("the wait") { receiver.isAwaited }
        receiver.receive(items)
    }

    @Test(arguments: [
        "http://auth.test/authorize?state=expected", "https://auth.test/authorize",
        "https://auth.test/authorize?state=a&state=b",
    ])
    func anAddressThatCannotBeCheckedIsNotOpened(address: String) async throws {
        let signIn = try await signIn(address: address)
        signIn.start()
        try await waitFor("the refusal") { signIn.state.phase == .idle }
        #expect(signIn.state.message == "The server answered an address that cannot be opened.")
        #expect(sheet.opened.isEmpty)
    }

    @Test func tooManyTriesAreWaitedOut() async throws {
        let signIn = try await signIn()
        server.answer(Self.start, .refusal(429, "rate_limited", retryAfter: 1))
        signIn.start()
        try await waitFor("the wait") { signIn.state.waitUntil != nil }
        #expect(signIn.state.message == "Too many tries. Try again in 1 second.")
        #expect(signIn.state.messageIsError)
        #expect(signIn.state.phase == .idle)
        let asked = server.sent(Self.start).count
        signIn.start()
        #expect(signIn.state.phase == .idle)
        try await waitFor("the wait's end") { signIn.state.waitUntil == nil }
        #expect(signIn.state.message == nil)
        #expect(server.sent(Self.start).count == asked)
    }

    @Test(arguments: [
        (
            AccountServer.Answer.refusal(503, "unavailable"),
            "This server does not offer ChatGPT sign-in. Use an OpenAI API key.", false
        ),
        (.refusal(500, "internal"), "Sign-in did not start. Try again.", true),
        (.lost, "Can't reach the server. Try again.", true),
    ])
    func aSignInThatDoesNotStartIsSaid(answer: AccountServer.Answer, words: String, isError: Bool) async throws {
        let signIn = try await signIn()
        server.answer(Self.start, answer)
        signIn.start()
        try await waitFor("the failure") { signIn.state.phase == .idle }
        #expect(signIn.state.message == words)
        #expect(signIn.state.messageIsError == isError)
    }

    @Test func anAccountBeingDeletedIsHandedOnFromBothCalls() async throws {
        let signIn = try await signIn()
        var refused: [ErrorCode] = []
        signIn.onRefused = { refused.append($0.code) }
        server.answer(Self.start, .refusal(409, "account_deleting"))
        signIn.start()
        try await waitFor("the first refusal") { refused.count == 1 }
        #expect(signIn.state == ChatGPTSignInState())

        let second = try await opened()
        second.onRefused = { refused.append($0.code) }
        server.answer(Self.finish, .refusal(409, "account_deleting"))
        try await comeBack("state=expected&code=abc")
        try await waitFor("the second refusal") { refused.count == 2 }
        #expect(second.state == ChatGPTSignInState())
    }

    @Test func itEndsWhenItsAddressDoes() async throws {
        let signIn = try await opened(goodFor: 1)
        try await waitFor("the end") { signIn.state.phase == .idle }
        #expect(signIn.state.message == "Sign-in took longer than ten minutes. Start again.")
        #expect(signIn.state.messageIsError)
        #expect(sheet.closed == 1)
    }

    @Test func aSheetTheUserClosesEndsItWithoutAWord() async throws {
        let signIn = try await opened()
        sheet.end()
        #expect(signIn.state == ChatGPTSignInState())
    }

    @Test func aSheetThatDoesNotOpenIsSaid() async throws {
        let signIn = try await signIn()
        sheet.opens = false
        signIn.start()
        try await waitFor("the failure") { signIn.state.phase == .idle }
        #expect(signIn.state.message == "The sign-in sheet did not open. Try again.")
    }

    @Test func whatComesBackIsSentOnce() async throws {
        let signIn = try await opened()
        var connected: [String] = []
        signIn.onConnected = { connected.append($0.name) }
        try await comeBack("state=expected&code=abc&client_id=app")
        try await waitFor("the account") { !connected.isEmpty }
        #expect(connected == ["OpenAI"])
        #expect(signIn.state == ChatGPTSignInState())
        #expect(sheet.closed == 1)
        let sent = server.sent(Self.finish)
        #expect(sent.count == 1)
        #expect(try JSONValue(data: Data(sent[0].utf8)) == ["state": "expected", "code": "abc", "client_id": "app"])
    }

    @Test(arguments: [
        "state=other&code=abc", "code=abc", "state=expected", "state=expected&code=",
        "state=expected&state=expected&code=abc",
    ])
    func aCallbackThatIsNotThisSignInsSendsNothing(query: String) async throws {
        let signIn = try await opened()
        try await comeBack(query)
        try await waitFor("the refusal") { signIn.state.phase == .idle }
        #expect(signIn.state.message == "ChatGPT did not hand back a sign-in. Start again.")
        #expect(server.sent(Self.finish).isEmpty)
    }

    @Test func aRefusalOnThePageIsSaid() async throws {
        let signIn = try await opened()
        try await comeBack("state=expected&error=access_denied")
        try await waitFor("the refusal") { signIn.state.phase == .idle }
        #expect(signIn.state.message == "You did not allow Nanode to use your ChatGPT plan.")
        #expect(server.sent(Self.finish).isEmpty)
    }

    @Test(arguments: [
        (
            AccountServer.Answer.refusal(400, "plan_not_eligible"),
            "This ChatGPT account's plan can't be used here: it takes ChatGPT Plus or Pro."
        ),
        (.lost, "Can't reach the server. Start again."),
        (.refusal(502, "model_error"), "ChatGPT sign-in did not finish. Start again."),
    ])
    func aRefusedSignInIsSaid(answer: AccountServer.Answer, words: String) async throws {
        let signIn = try await opened()
        server.answer(Self.finish, answer)
        try await comeBack("state=expected&code=abc")
        try await waitFor("the refusal") { signIn.state.phase == .idle }
        #expect(signIn.state.message == words)
        #expect(signIn.state.messageIsError)
    }

    @Test func givingUpClosesTheSheet() async throws {
        let signIn = try await opened()
        signIn.cancel()
        #expect(sheet.closed == 1)
        #expect(receivers.all.count == 1)
        #expect(receivers.all.last?.isStopped == true)
        #expect(signIn.state == ChatGPTSignInState())
    }
}
