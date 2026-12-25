import Foundation
import NanodeProto

/// What Settings says about each provider, in one place.
nonisolated enum ProviderCopy {
    /// The provider as the app names it: by its models' name for Claude.
    static func name(_ provider: ModelProvider) -> String {
        switch provider {
        case .anthropic: "Claude"
        case .openai: "OpenAI"
        default: provider.rawValue
        }
    }

    /// The company that checks a key and ends a sign-in.
    static func company(_ provider: ModelProvider) -> String {
        switch provider {
        case .anthropic: "Anthropic"
        case .openai: "OpenAI"
        default: provider.rawValue
        }
    }

    static func planName(_ provider: ProviderState) -> String {
        provider.planKind == .chatgpt ? "ChatGPT plan" : "Claude plan"
    }

    /// The provider's row on Settings' first page: what runs it, in a word or two.
    static func summary(_ provider: ProviderState) -> String {
        let key = provider.hasKey
        guard let plan = provider.plan else {
            if provider.key?.needsSignIn == true { return "Key not accepted" }
            return key ? "API key" : "Not connected"
        }
        switch plan.status {
        case .limited: return key ? "Plan used up, key runs" : "Plan used up"
        case .needsSignIn: return plan.kind == .chatgpt ? "Sign in again" : "New token needed"
        default: return key ? "Plan and key" : "Plan"
        }
    }

    /// Whether the provider's row needs the user: nothing runs its models,
    /// or its plan has to be connected again.
    static func attention(_ provider: ProviderState) -> Tone? {
        if provider.plan?.status == .needsSignIn { return .user }
        if provider.plan?.status == .limited, !provider.hasKey { return .user }
        if provider.plan == nil, provider.key?.needsSignIn == true { return .user }
        return nil
    }

    /// The page's first card: what runs the provider's models now.
    static func status(_ provider: ProviderState) -> (title: String, detail: String, flag: Tone?) {
        let plan = planName(provider)
        let hasPlanSlot = provider.planKind != nil
        if let p = provider.plan {
            switch p.status {
            case .limited:
                let resets = p.resets.map { " \($0)." } ?? ""
                return provider.hasKey
                    ? ("Running on your API key", "Your plan is used up.\(resets)", nil)
                    : ("Threads are waiting", "Your plan is used up.\(resets) Add an API key to keep going.", .user)
            case .needsSignIn:
                let again = p.kind == .chatgpt ? "Sign in again" : "Paste a new token"
                return provider.hasKey
                    ? ("Running on your API key", "Your \(plan) needs you: \(again.lowercased()) below.", .user)
                    : ("Not running", "Your \(plan) needs you: \(again.lowercased()) below.", .user)
            default:
                return provider.hasKey
                    ? ("Running on your \(plan)", "Your API key takes over if the plan is used up.", nil)
                    : ("Running on your \(plan)", "Add an API key to keep going when the plan is used up.", nil)
            }
        }
        if let key = provider.key {
            if key.needsSignIn {
                return ("Not running", "\(company(provider.id)) stopped accepting your key.", .user)
            }
            return (
                "Running on your API key",
                hasPlanSlot
                    ? "Connect your \(plan) to use it first." : "Billed to your \(company(provider.id)) account.", nil
            )
        }
        let ways = hasPlanSlot ? "Connect your \(plan), an API key, or both." : "Add an API key to run its models."
        return ("Not connected", ways, nil)
    }

    /// The line under the plan section.
    static func planCaption(_ provider: ProviderState) -> String? {
        switch provider.planKind {
        case .chatgpt?:
            "Runs OpenAI's models on your ChatGPT Plus or Pro plan. Its limits are shared with every other app that uses it."
        case .claudePlan?:
            "Runs Claude's models in Claude Code, Anthropic's own agent, on your Pro or Max plan. Its limits are shared with your other Claude use."
        default:
            nil
        }
    }

    /// The line under the key section: when the key runs, and who pays.
    static func keyCaption(_ provider: ProviderState) -> String {
        let billed = provider.id == .anthropic ? "your Claude Console account" : "your OpenAI account"
        if provider.planKind == nil {
            return "Your key runs \(name(provider.id))'s models, billed to \(billed)."
        }
        return "Runs threads while your plan is used up, or when there is no plan. Billed to \(billed)."
    }

    /// The page's last line: where the plan and the key are kept.
    static func storage(_ provider: ProviderState) -> String {
        let plan =
            provider.planKind == .claudePlan
            ? "The plan's token goes only to Claude Code in your own machines."
            : "Neither enters a machine: the server adds them to each model call."
        return "Nanode has no model keys of its own. Your plan and key are stored encrypted on your server. " + plan
    }

    static func removeKeyMessage(_ provider: ProviderState) -> String {
        let after =
            provider.plan != nil
            ? "While your plan is used up, threads on \(name(provider.id))'s models wait."
            : "Threads on \(name(provider.id))'s models stop at their next step until you connect again."
        return "Nanode forgets your key. " + after
    }

    static func removePlanMessage(_ provider: ProviderState) -> String {
        let after =
            provider.hasKey
            ? "Your API key runs threads instead."
            : "Threads on \(name(provider.id))'s models stop at their next step until you connect again."
        if provider.planKind == .chatgpt {
            return "Nanode forgets your ChatGPT sign-in and asks OpenAI to end it. " + after
        }
        return "Nanode forgets the token; to end the token itself, sign out of it at claude.ai. " + after
    }

    /// Where a key is made, and what one looks like.
    static func keySource(_ provider: ModelProvider) -> (page: String, url: URL?, placeholder: String) {
        switch provider {
        case .anthropic:
            ("Create a key in the Claude Console", URL(string: "https://platform.claude.com/settings/keys"), "sk-ant-…")
        case .openai:
            ("Create a key on the OpenAI platform", URL(string: "https://platform.openai.com/api-keys"), "sk-…")
        default:
            ("", nil, "API key")
        }
    }
}
