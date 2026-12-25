import Foundation
import NanodeClient
import NanodeProto
import Testing

/// Connecting a key, a plan and a secret: sent once, answered in words.
@Suite("The account's credentials")
@MainActor
struct AccountControllerTests {
    private let server = AccountServer()

    /// Something that can be connected, and what it says of each refusal.
    enum Credential: CaseIterable, CustomTestStringConvertible {
        case key, plan, secret

        var testDescription: String { "\(self)" }

        var route: String {
            switch self {
            case .key: "PUT /v1/model-accounts/openai/api-key"
            case .plan: "PUT /v1/model-accounts/anthropic/claude-plan"
            case .secret: "PUT /v1/secrets/TOKEN"
            }
        }

        @MainActor func save(_ value: String, in account: AccountController) async -> String? {
            switch self {
            case .key: await account.saveKey(provider: .openai, key: value)
            case .plan: await account.saveClaudePlan(token: value)
            case .secret: await account.saveSecret(name: "TOKEN", value: value)
            }
        }

        /// A made-up value that passes the app's own check.
        var good: String { self == .plan ? "sk-ant-oat01-nanode-dummy" : "sk-nanode-dummy" }
    }

    private func account() async throws -> AccountController {
        server.answer(
            Credential.key.route, .ok(#"{"provider":"openai","name":"OpenAI","methods":["chatgpt","api_key"]}"#))
        server.answer(
            Credential.plan.route,
            .ok(#"{"provider":"anthropic","name":"Anthropic","methods":["claude_plan","api_key"]}"#))
        server.answer(Credential.secret.route, .ok())
        server.answer("GET /v1/models", .ok(#"{"models":[]}"#))
        server.answer("GET /v1/secrets", .ok(#"{"secrets":[]}"#))
        let account = AccountController(email: "dev@example.test", server: "https://nanode.test", version: "1")
        account.attach(
            api: try await server.client(), email: "dev@example.test", server: "https://nanode.test", version: "1")
        return account
    }

    @Test func aKeyIsSentOnceWithoutTheSpaceRoundIt() async throws {
        let account = try await account()
        var said: [String] = []
        account.onMessage = { said.append($0) }
        #expect(await account.saveKey(provider: .openai, key: " sk-nanode-dummy\n") == nil)
        #expect(server.sent(Credential.key.route) == [#"{"key":"sk-nanode-dummy"}"#])
        #expect(said == ["OpenAI is connected"])
        #expect(account.state.modelAccounts.providers.map(\.id) == [.openai])
        #expect(!account.state.modelAccounts.providers[0].busy)
        // What the user can run has changed.
        try await waitFor("the models") { !server.sent("GET /v1/models").isEmpty }
    }

    @Test func aPlanIsSentOnceWithoutTheSpaceRoundIt() async throws {
        let account = try await account()
        var said: [String] = []
        account.onMessage = { said.append($0) }
        #expect(await account.saveClaudePlan(token: " sk-ant-oat01-nanode-dummy\n") == nil)
        #expect(server.sent(Credential.plan.route) == [#"{"token":"sk-ant-oat01-nanode-dummy"}"#])
        #expect(said == ["Your Claude plan is connected"])
        #expect(account.state.modelAccounts.providers.map(\.id) == [.anthropic])
        try await waitFor("the models") { !server.sent("GET /v1/models").isEmpty }
    }

    @Test(arguments: [Credential.key, .plan])
    func theProviderIsBusyMeanwhile(credential: Credential) async throws {
        let account = try await account()
        // Known first: a provider that is not listed has no page to be busy on.
        #expect(await credential.save(credential.good, in: account) == nil)
        #expect(account.state.modelAccounts.providers.map(\.busy) == [false])
        server.answer(credential.route, .refusal(500, "internal", "It broke."))
        server.hold(credential.route)
        async let refusal = credential.save(credential.good, in: account)
        try await waitFor("the second call") { server.sent(credential.route).count == 2 }
        #expect(account.state.modelAccounts.providers.map(\.busy) == [true])
        server.letGo(credential.route)
        #expect(await refusal == "It broke.")
        #expect(account.state.modelAccounts.providers.map(\.busy) == [false])
    }

    @Test(arguments: [
        (Credential.key, "", "Paste a key."), (.key, "sk nanode", "That is not an API key."),
        (.key, String(repeating: "k", count: 513), "That is not an API key."),
        (.plan, " ", "Paste the token."),
        (.plan, "sk-nanode", "That is not what claude setup-token prints. It starts with sk-ant-oat."),
        (.plan, "sk-ant-oat nanode", "That is not what claude setup-token prints. It starts with sk-ant-oat."),
        (.secret, "", "Enter a value."), (.secret, "a\u{0}b", "A value cannot hold a NUL character."),
        (.secret, String(repeating: "s", count: 65_537), "That value is too large: at most 64 KB."),
    ])
    func whatCannotBeOneIsNotSent(credential: Credential, value: String, words: String) async throws {
        let account = try await account()
        #expect(await credential.save(value, in: account) == words)
        #expect(server.sent(credential.route).isEmpty)
    }

    @Test(arguments: [
        (Credential.key, AccountServer.Answer.refusal(400, "invalid_api_key"), "OpenAI did not accept that key."),
        (.key, .refusal(502, "model_error"), "OpenAI could not be reached to check the key. Try again."),
        (.key, .refusal(429, "rate_limited"), "Too many tries. Wait a minute and try again."),
        (
            .plan, .refusal(400, "invalid_request"),
            "That is not what claude setup-token prints. It starts with sk-ant-oat."
        ),
        (.plan, .refusal(429, "rate_limited"), "Too many tries. Wait a minute and try again."),
        (.secret, .refusal(413, "payload_too_large"), "That value is too large: at most 64 KB."),
        (.secret, .refusal(503, "unavailable"), "Secrets are not available on this server."),
        // A code one of them has words for means nothing to another.
        (.key, .refusal(400, "invalid_request", "No."), "No."),
        (.plan, .refusal(502, "model_error", "No."), "No."),
        (.secret, .refusal(429, "rate_limited", "No."), "No."),
    ])
    func eachRefusalHasItsWords(credential: Credential, answer: AccountServer.Answer, words: String) async throws {
        let account = try await account()
        server.answer(credential.route, answer)
        #expect(await credential.save(credential.good, in: account) == words)
    }

    @Test(arguments: Credential.allCases)
    func whatEveryRefusalHasInCommon(credential: Credential) async throws {
        let account = try await account()
        server.answer(credential.route, .refusal(500, "internal", "It broke."))
        #expect(await credential.save(credential.good, in: account) == "It broke.")
        server.answer(credential.route, .refusal(500, "internal"))
        #expect(await credential.save(credential.good, in: account) == "The server refused it.")
        server.answer(credential.route, .lost)
        #expect(await credential.save(credential.good, in: account) == "Not saved: can't reach the server.")
        var gone = 0
        account.onAccountGone = { gone += 1 }
        server.answer(credential.route, .refusal(409, "account_deleting"))
        #expect(await credential.save(credential.good, in: account) == "This account is being deleted.")
        #expect(gone == 1)
    }

    @Test(arguments: Credential.allCases)
    func signedOutNothingIsSent(credential: Credential) async {
        let account = AccountController(email: "", server: "", version: "")
        #expect(await credential.save(credential.good, in: account) == "Not signed in.")
    }

    @Test func aServerWithoutSecretsIsRemembered() async throws {
        let account = try await account()
        server.answer(Credential.secret.route, .refusal(503, "unavailable"))
        _ = await Credential.secret.save("nanode-dummy", in: account)
        #expect(account.state.secrets.unavailable)
    }

    @Test func aSavedSecretShowsItsNameAndNeverItsValue() async throws {
        let account = try await account()
        server.hold("GET /v1/secrets")
        #expect(await Credential.secret.save("nanode-dummy-value", in: account) == nil)
        #expect(server.sent(Credential.secret.route) == [#"{"value":"nanode-dummy-value"}"#])
        #expect(account.state.secrets.secrets.map(\.name) == ["TOKEN"])
        #expect(!String(reflecting: account.state).contains("nanode-dummy-value"))
        server.letGo("GET /v1/secrets")
    }
}
