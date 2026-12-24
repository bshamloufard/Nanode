import NanodeProto
import SwiftUI

/// One model provider: what runs its models now, then the user's plan and
/// the user's own key (decisions 0031 to 0033). Nanode holds no model
/// keys: each provider runs on the user's plan first (a ChatGPT sign-in,
/// or a Claude plan that Claude Code runs) and on the user's key while the
/// plan is used up or when there is none.
struct ProviderPage: View {
    let id: ModelProvider
    let state: SettingsState
    let actions: SettingsActions
    @State private var addingKey = false
    @State private var removingKey = false
    @State private var removingPlan = false
    @State private var addingClaudePlan = false

    private var accounts: ModelAccountsState { state.modelAccounts }
    private var provider: ProviderState? { accounts.providers.first { $0.id == id } }

    var body: some View {
        SettingsPageScroll(title: ProviderCopy.name(id)) { _ in
            Group {
                if let provider {
                    let status = ProviderCopy.status(provider)
                    SettingsHeading(title: status.title, detail: status.detail, flag: status.flag, provider: id)
                    if provider.planKind != nil {
                        PlanSection(provider: provider, chatgpt: accounts.chatgpt, actions: actions.modelAccounts,
                                    addClaudePlan: { addingClaudePlan = true }, remove: { removingPlan = true })
                    }
                    if provider.offersAPIKey || provider.key != nil {
                        KeySection(provider: provider, add: { addingKey = true }, remove: { removingKey = true })
                    }
                    if let error = accounts.error { Text(error).smallPrint(flag: .failed) }
                    Text(ProviderCopy.storage(provider)).smallPrint()
                } else if let error = accounts.error {
                    Text(error)
                        .type(.subtitle)
                        .foregroundStyle(Palette.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                } else {
                    EmptyState(mark: .progress, title: "").frame(minHeight: SettingsLayout.waitingPage)
                }
            }
            .animation(Motion.disclose, value: accounts)
        }
        .pulledForNews(isLoading: accounts.isLoading, load: actions.modelAccounts.load)
        .onAppear(perform: actions.modelAccounts.load)
        .glassSheet(isPresented: $addingKey) {
            APIKeySheet(provider: id, save: actions.modelAccounts.saveKey)
        }
        .glassSheet(isPresented: $addingClaudePlan) {
            ClaudePlanSheet(save: actions.modelAccounts.saveClaudePlan)
        }
        .confirmationDialog("Remove your API key?", isPresented: $removingKey, titleVisibility: .visible) {
            Button("Remove", role: .destructive) { actions.modelAccounts.removeKey(id) }
            Button("Cancel", role: .cancel) {}
        } message: {
            if let provider { Text(ProviderCopy.removeKeyMessage(provider)) }
        }
        .confirmationDialog(
            "Disconnect your \(provider.map(ProviderCopy.planName) ?? "plan")?",
            isPresented: $removingPlan, titleVisibility: .visible
        ) {
            Button("Disconnect", role: .destructive) { actions.modelAccounts.removePlan(id) }
            Button("Cancel", role: .cancel) {}
        } message: {
            if let provider { Text(ProviderCopy.removePlanMessage(provider)) }
        }
    }
}

// MARK: - Default model

/// The model new threads start on, chosen from the ones the user can run.
/// One they cannot (no plan or key for its provider) says so.
struct DefaultModelRow: View {
    let state: SettingsState
    let actions: SettingsActions
    @State private var choosing = false

    var body: some View {
        if let values = state.values {
            let runnable = state.models.filter(\.available)
            let current = state.models.first { $0.id == values.defaultModelID }
            let name = current?.name ?? values.defaultModelID
            VStack(spacing: 0) {
                Button { choosing = true } label: {
                    HStack(spacing: Spacing.m) {
                        RowLabel("Default model")
                        Spacer(minLength: Spacing.m)
                        if state.saving.contains(.defaultModel) { Spinner(.mini) }
                        Text(name)
                            .type(.rowTitle, weight: .regular)
                            .foregroundStyle(Palette.textTertiary)
                            .lineLimit(1)
                        Glyph("chevron.right", size: .micro, color: Palette.textFaint)
                    }
                    .listRow()
                }
                .buttonStyle(.press(.row))
                .disabled(runnable.isEmpty)
                .accessibilityLabel("Default model, \(name)")
                if let error = state.errors[.defaultModel] {
                    SettingsMessage(text: error)
                } else if let current, !current.available {
                    SettingsMessage(text: "Nothing runs \(current.name) yet. Connect \(ProviderCopy.name(current.provider)) above, or pick another.")
                }
            }
            .glassSheet(isPresented: $choosing, look: .rising) {
                DefaultModelChoice(groups: Self.byProvider(runnable), chosen: values.defaultModelID) {
                    actions.change(.defaultModel(id: $0))
                }
            }
        }
    }

    /// Models in groups: one per provider, in the order they come.
    static func byProvider(_ models: [ModelChoice]) -> [(name: String, models: [ModelChoice])] {
        var groups: [(name: String, models: [ModelChoice])] = []
        for model in models {
            let name = ProviderCopy.name(model.provider)
            if let i = groups.firstIndex(where: { $0.name == name }) {
                groups[i].models.append(model)
            } else {
                groups.append((name, [model]))
            }
        }
        return groups
    }
}

private struct DefaultModelChoice: View {
    let groups: [(name: String, models: [ModelChoice])]
    let chosen: String
    let choose: (String) -> Void
    @Namespace private var checks

    var body: some View {
        ChoicePage(title: "Default model") {
            ForEach(groups, id: \.name) { group in
                SectionLabel(group.name)
                    .padding(.horizontal, Layout.edge)
                    .padding(.top, Spacing.m)
                ForEach(group.models) { model in
                    ChoiceRow(name: model.name, detail: model.description, value: model.id, chosen: chosen, checks: checks) { id in
                        withAnimation(ChoiceMotion.check) { choose(id) }
                    }
                }
            }
        }
    }
}

// MARK: - The provider's parts

/// A connected plan's or key's first row: its name, then a few facts.
private struct FactsRow: View {
    let title: String
    var mono = false
    let lines: [String]
    var flag: Tone?

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.xxs) {
            Text(title)
                .type(mono ? .mono : .rowTitle)
                .foregroundStyle(Palette.text)
                .lineLimit(1)
                .truncationMode(.middle)
            ForEach(Array(lines.enumerated()), id: \.offset) { index, line in
                Text(line)
                    .type(.subtitle)
                    .foregroundStyle(Palette.textSecondary)
                    .lineLimit(2)
                    .flagged(index == 0 ? flag : nil)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.vertical, Spacing.m)
        .listRow()
        .accessibilityElement(children: .combine)
    }
}

/// The provider's plan: a ChatGPT sign-in or a Claude plan.
private struct PlanSection: View {
    let provider: ProviderState
    let chatgpt: ChatGPTSignInState
    let actions: ModelAccountActions
    let addClaudePlan: () -> Void
    let remove: () -> Void
    @Environment(\.openURL) private var openURL

    private var isChatGPT: Bool { provider.planKind == .chatgpt }

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            SettingsSection(title: "Plan", footer: ProviderCopy.planCaption(provider)) {
                if let plan = provider.plan {
                    let facts = Self.facts(plan)
                    FactsRow(title: facts.title, lines: facts.lines)
                    if isChatGPT {
                        if plan.status == .needsSignIn || chatgpt.phase != .idle {
                            chatgptRow
                        } else {
                            SettingsButtonRow(label: "Plan usage", external: true) {
                                if let url = URL(string: "https://chatgpt.com/settings/usage") { openURL(url) }
                            }
                        }
                    } else {
                        SettingsButtonRow(label: plan.status == .needsSignIn ? "Paste a new token" : "Replace token",
                                          busy: provider.busy, action: addClaudePlan)
                    }
                    SettingsButtonRow(label: "Disconnect plan", destructive: true, busy: provider.busy,
                                      action: remove)
                } else if isChatGPT {
                    chatgptRow
                } else {
                    SettingsButtonRow(label: "Use your Claude plan", busy: provider.busy, action: addClaudePlan)
                }
            }
            if isChatGPT, let message = chatgpt.message {
                Text(message)
                    .smallPrint(Palette.textSecondary, flag: chatgpt.messageIsError ? .failed : nil)
                    .accessibilityLabel(chatgpt.messageIsError ? "Error: \(message)" : message)
            }
        }
    }

    /// A connected plan's facts in each state. The page's first card
    /// carries the mark when the plan needs the user, so these carry none.
    static func facts(_ plan: PlanState) -> (title: String, lines: [String]) {
        let chatgpt = plan.kind == .chatgpt
        let title = plan.name ?? (chatgpt ? "ChatGPT plan" : "Claude plan")
        switch plan.status {
        case .limited:
            let used = plan.resets.map { "Used up. \($0)." } ?? "Used up for now."
            return (title, [used, plan.label, plan.connected].compactMap { $0 })
        case .needsSignIn:
            return chatgpt
                ? (title, ["OpenAI ended this sign-in. Sign in again.", plan.label].compactMap { $0 })
                : (title, ["Anthropic stopped accepting this token. Run claude setup-token again."])
        default:
            let first = chatgpt ? plan.label : "Runs through Claude Code"
            return (title, [first, plan.connected].compactMap { $0 })
        }
    }

    @ViewBuilder
    private var chatgptRow: some View {
        switch chatgpt.phase {
        case .idle:
            let waiting = chatgpt.waitUntil.map { $0 > Date() } ?? false
            SettingsButtonRow(label: provider.plan == nil ? "Sign in with ChatGPT" : "Sign in again",
                              action: actions.signInWithChatGPT)
                .disabled(waiting || provider.busy)
        case .starting:
            progress("Opening ChatGPT…")
        case .browser:
            HStack(spacing: Spacing.m) {
                Spinner(.mini)
                RowLabel("Finish signing in to ChatGPT", color: Palette.textSecondary)
                Spacer(minLength: Spacing.s)
                Button("Cancel", action: actions.cancelChatGPT)
                    .buttonStyle(.action(.secondary, size: .small))
            }
            .listRow()
        case .finishing:
            progress("Connecting your plan…")
        }
    }

    private func progress(_ text: String) -> some View {
        HStack(spacing: Spacing.m) {
            Spinner(.mini)
            RowLabel(text, color: Palette.textSecondary)
            Spacer(minLength: 0)
        }
        .listRow()
    }
}

/// The user's own key: it runs threads while the plan is used up, or when
/// there is no plan.
private struct KeySection: View {
    let provider: ProviderState
    let add: () -> Void
    let remove: () -> Void

    var body: some View {
        SettingsSection(title: "API key", footer: ProviderCopy.keyCaption(provider)) {
            if let key = provider.key {
                if key.needsSignIn {
                    FactsRow(title: key.label, mono: true,
                             lines: ["\(ProviderCopy.company(provider.id)) stopped accepting it."], flag: .user)
                } else {
                    FactsRow(title: key.label, mono: true, lines: [key.connected])
                }
                if provider.offersAPIKey {
                    SettingsButtonRow(label: "Replace key", busy: provider.busy, action: add)
                }
                SettingsButtonRow(label: "Remove key", destructive: true, busy: provider.busy, action: remove)
            } else {
                SettingsButtonRow(label: "Add an API key", busy: provider.busy, action: add)
            }
        }
    }
}

/// What Settings says about each provider, in one place.
enum ProviderCopy {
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
            return ("Running on your API key", hasPlanSlot ? "Connect your \(plan) to use it first." : "Billed to your \(company(provider.id)) account.", nil)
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
        let plan = provider.planKind == .claudePlan
            ? "The plan's token goes only to Claude Code in your own machines."
            : "Neither enters a machine: the server adds them to each model call."
        return "Nanode has no model keys of its own. Your plan and key are stored encrypted on your server. " + plan
    }

    static func removeKeyMessage(_ provider: ProviderState) -> String {
        let after = provider.plan != nil
            ? "While your plan is used up, threads on \(name(provider.id))'s models wait."
            : "Threads on \(name(provider.id))'s models stop at their next step until you connect again."
        return "Nanode forgets your key. " + after
    }

    static func removePlanMessage(_ provider: ProviderState) -> String {
        let after = provider.hasKey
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

// MARK: - What is typed

/// What happens to what is typed here, said before it is.
private struct EntryNote: View {
    let text: String
    init(_ text: String) { self.text = text }

    var body: some View {
        Text(text)
            .type(.callout, weight: .regular)
            .foregroundStyle(Palette.textStrong)
            .fixedSize(horizontal: false, vertical: true)
    }
}

/// A page outside the app.
private struct OutsideLink: View {
    let title: String
    let url: URL
    @Environment(\.openURL) private var openURL

    var body: some View {
        Button { openURL(url) } label: {
            HStack(spacing: Spacing.xs) {
                Text(title)
                Glyph("arrow.up.right", size: .micro, color: Palette.textSecondary)
            }
            .type(.subtitle)
            .foregroundStyle(Palette.textSecondary)
            .frame(minHeight: Layout.tapTarget)
        }
    }
}

// MARK: - API key

/// A key, pasted into a secure field, sent once for the server to check
/// with the provider and keep. It lives only in the field until Connect
/// takes it out.
private struct APIKeySheet: View {
    let provider: ModelProvider
    let save: (_ provider: ModelProvider, _ key: String) async -> String?
    @State private var hasKey = false
    @State private var saving = false
    @State private var error: String?
    @State private var field = SecretFieldHandle()
    @Environment(\.leave) private var leave

    private var source: (page: String, url: URL?, placeholder: String) { ProviderCopy.keySource(provider) }

    var body: some View {
        SettingsEntry(title: "\(ProviderCopy.name(provider)) API key", isSending: saving) {
            EntryNote("Nanode checks the key with \(ProviderCopy.company(provider)), then keeps it encrypted on your server. It is never shown again, and never enters a machine.")
            VStack(alignment: .leading, spacing: Spacing.s) {
                SectionLabel("API key")
                SecretValueField(handle: field, hasText: $hasKey, placeholder: source.placeholder,
                                 label: "\(ProviderCopy.name(provider)) API key")
                    .inputField()
                if let url = source.url { OutsideLink(title: source.page, url: url) }
            }
            if let error { SettingsMessage(text: error) }
            Button(action: submit) {
                BusyLabel(saving ? "Checking with \(ProviderCopy.company(provider))…" : "Connect", busy: saving)
            }
            .buttonStyle(.action(.primary, size: .large))
            .disabled(saving || !hasKey)
        }
        .onDisappear { field.clear() }
    }

    private func submit() {
        guard !saving, let key = field.take() else { return }
        saving = true
        error = nil
        Task {
            let problem = await save(provider, key)
            saving = false
            if let problem {
                // The key is gone from the field: it is pasted again.
                error = problem
            } else {
                leave()
            }
        }
    }
}

// MARK: - Claude plan

/// The token `claude setup-token` prints, pasted into a secure field and
/// sent once to keep. Signing in happens on Anthropic's own page, from
/// the user's computer: Nanode never shows a Claude sign-in (decision 0032).
private struct ClaudePlanSheet: View {
    let save: (_ token: String) async -> String?
    @State private var hasToken = false
    @State private var saving = false
    @State private var error: String?
    @State private var copies = 0
    @State private var field = SecretFieldHandle()
    @Environment(\.leave) private var leave

    static let command = "claude setup-token"

    var body: some View {
        SettingsEntry(title: "Claude plan", isSending: saving) {
            EntryNote("On a computer with Claude Code, run this command. It opens Anthropic's sign-in page, then prints a token that lasts a year.")
            VStack(alignment: .leading, spacing: Spacing.s) {
                SectionLabel("Command")
                Button {
                    UIPasteboard.general.string = Self.command
                    copies += 1
                } label: {
                    HStack(spacing: Spacing.m) {
                        Text(Self.command)
                            .type(.mono)
                            .foregroundStyle(Palette.text)
                        Spacer(minLength: Spacing.m)
                        Text(copies > 0 ? "Copied" : "Copy")
                            .type(.subtitle)
                            .foregroundStyle(Palette.textSecondary)
                    }
                    .listRow()
                }
                .buttonStyle(.press(.row))
                .accessibilityLabel("Copy the command \(Self.command)")
                if let url = URL(string: "https://code.claude.com/docs/en/setup") {
                    OutsideLink(title: "Install Claude Code", url: url)
                }
            }
            VStack(alignment: .leading, spacing: Spacing.s) {
                SectionLabel("Token")
                SecretValueField(handle: field, hasText: $hasToken, placeholder: "sk-ant-oat01-…",
                                 label: "Claude Code token")
                    .inputField()
            }
            if let error { SettingsMessage(text: error) }
            Button(action: submit) { BusyLabel(saving ? "Connecting…" : "Connect", busy: saving) }
                .buttonStyle(.action(.primary, size: .large))
                .disabled(saving || !hasToken)
            Text("Nanode keeps the token encrypted and gives it only to Claude Code in your own machines. Your plan's limits apply, shared with your other Claude use.")
                .smallPrint()
        }
        .sensoryFeedback(.success, trigger: copies)
        .onDisappear { field.clear() }
    }

    private func submit() {
        guard !saving, let token = field.take() else { return }
        saving = true
        error = nil
        Task {
            let problem = await save(token)
            saving = false
            if let problem {
                error = problem
            } else {
                leave()
            }
        }
    }
}
