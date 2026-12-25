import Foundation
import NanodeProto
import Testing

@Suite("What Settings says of a provider")
struct ProviderCopyTests {
    private func provider(
        _ id: ModelProvider, plan: PlanStatus? = nil, resets: String? = nil, key: Bool? = nil, takesPlan: Bool = true
    ) -> ProviderState {
        let kind: ModelAccountKind = id == .openai ? .chatgpt : .claudePlan
        return ProviderState(
            id: id, name: ProviderCopy.company(id), methods: takesPlan ? [kind, .apiKey] : [.apiKey],
            plan: plan.map { PlanState(kind: kind, status: $0, connected: "", resets: resets) },
            key: key.map { KeyState(label: "sk-…", connected: "", needsSignIn: !$0) })
    }

    /// Each way a provider can stand: its row, whether the row needs the
    /// user, and its page's first card.
    @Test func everyStandingHasItsWords() {
        func check(
            _ p: ProviderState, _ summary: String, _ attention: Tone?, _ title: String, _ detail: String, _ flag: Tone?,
            sourceLocation: SourceLocation = #_sourceLocation
        ) {
            #expect(ProviderCopy.summary(p) == summary, sourceLocation: sourceLocation)
            #expect(ProviderCopy.attention(p) == attention, sourceLocation: sourceLocation)
            let status = ProviderCopy.status(p)
            #expect(status.title == title, sourceLocation: sourceLocation)
            #expect(status.detail == detail, sourceLocation: sourceLocation)
            #expect(status.flag == flag, sourceLocation: sourceLocation)
        }
        check(
            provider(.anthropic), "Not connected", nil,
            "Not connected", "Connect your Claude plan, an API key, or both.", nil)
        check(
            provider(.openai, takesPlan: false), "Not connected", nil,
            "Not connected", "Add an API key to run its models.", nil)
        check(
            provider(.anthropic, plan: .ok), "Plan", nil,
            "Running on your Claude plan", "Add an API key to keep going when the plan is used up.", nil)
        check(
            provider(.openai, plan: .ok, key: true), "Plan and key", nil,
            "Running on your ChatGPT plan", "Your API key takes over if the plan is used up.", nil)
        check(
            provider(.openai, plan: .limited, resets: "Resets at 3:00 PM", key: true), "Plan used up, key runs", nil,
            "Running on your API key", "Your plan is used up. Resets at 3:00 PM.", nil)
        check(
            provider(.openai, plan: .limited), "Plan used up", .user,
            "Threads are waiting", "Your plan is used up. Add an API key to keep going.", .user)
        // A key the provider refuses does not take over.
        check(
            provider(.openai, plan: .limited, key: false), "Plan used up", .user,
            "Threads are waiting", "Your plan is used up. Add an API key to keep going.", .user)
        check(
            provider(.openai, plan: .needsSignIn), "Sign in again", .user,
            "Not running", "Your ChatGPT plan needs you: sign in again below.", .user)
        check(
            provider(.anthropic, plan: .needsSignIn, key: true), "New token needed", .user,
            "Running on your API key", "Your Claude plan needs you: paste a new token below.", .user)
        check(
            provider(.anthropic, key: false), "Key not accepted", .user,
            "Not running", "Anthropic stopped accepting your key.", .user)
        check(
            provider(.anthropic, key: true), "API key", nil,
            "Running on your API key", "Connect your Claude plan to use it first.", nil)
        check(
            provider(.openai, key: true, takesPlan: false), "API key", nil,
            "Running on your API key", "Billed to your OpenAI account.", nil)
    }

    @Test func whatRemovingComesTo() {
        #expect(
            ProviderCopy.removeKeyMessage(provider(.anthropic, plan: .ok, key: true))
                == "Nanode forgets your key. While your plan is used up, threads on Claude's models wait.")
        #expect(
            ProviderCopy.removeKeyMessage(provider(.openai, key: true))
                == "Nanode forgets your key. Threads on OpenAI's models stop at their next step until you connect again."
        )
        #expect(
            ProviderCopy.removePlanMessage(provider(.openai, plan: .ok, key: true))
                == "Nanode forgets your ChatGPT sign-in and asks OpenAI to end it. Your API key runs threads instead.")
        #expect(
            ProviderCopy.removePlanMessage(provider(.anthropic, plan: .ok))
                == "Nanode forgets the token; to end the token itself, sign out of it at claude.ai. Threads on Claude's models stop at their next step until you connect again."
        )
    }

    @Test func whereThePlanAndTheKeyAreKept() {
        #expect(
            ProviderCopy.storage(provider(.anthropic)).hasSuffix(
                "The plan's token goes only to Claude Code in your own machines."))
        #expect(
            ProviderCopy.storage(provider(.openai)).hasSuffix(
                "Neither enters a machine: the server adds them to each model call."))
        #expect(ProviderCopy.keySource(.anthropic).url?.host() == "platform.claude.com")
        #expect(ProviderCopy.keySource(.openai).url?.host() == "platform.openai.com")
    }
}
