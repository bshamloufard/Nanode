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
        ScrollView {
            VStack(alignment: .leading, spacing: Spacing.xxl) {
                if let provider {
                    ProviderHeader(provider: provider)
                    if provider.planKind != nil {
                        PlanSection(provider: provider, chatgpt: accounts.chatgpt, actions: actions.modelAccounts,
                                    addClaudePlan: { addingClaudePlan = true }, remove: { removingPlan = true })
                    }
                    if provider.offersAPIKey || provider.key != nil {
                        KeySection(provider: provider, add: { addingKey = true }, remove: { removingKey = true })
                    }
                    if let error = accounts.error {
                        Text(error).cardCaption(flag: .failed)
                    }
                    Text(ProviderCopy.storage(provider))
                        .cardCaption()
                } else if let error = accounts.error {
                    Text(error)
                        .type(.subtitle)
                        .foregroundStyle(Palette.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .card(padding: Layout.cardPadding)
                } else {
                    EmptyState(mark: .progress, title: "").frame(minHeight: 120)
                }
            }
            .pageContent()
            .animation(Motion.disclose, value: accounts)
        }
        .background(Palette.background)
        .refreshable { actions.modelAccounts.load() }
        .navigationTitle(ProviderCopy.name(id))
        .navigationBarTitleDisplayMode(.inline)
        .onAppear(perform: actions.modelAccounts.load)
        .sheet(isPresented: $addingKey) {
            APIKeySheet(provider: id, save: actions.modelAccounts.saveKey)
        }
        .sheet(isPresented: $addingClaudePlan) {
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

/// The model new threads start on, picked in place from the runnable ones.
/// One the user cannot run (no plan or key for its provider) says so.
struct DefaultModelRow: View {
    let state: SettingsState
    let actions: SettingsActions

    var body: some View {
        if let values = state.values {
            let runnable = state.models.filter(\.available)
            let current = state.models.first { $0.id == values.defaultModelID }
            VStack(spacing: 0) {
                HStack {
                    RowLabel("Default model")
                    Spacer(minLength: Spacing.m)
                    if state.saving.contains(.defaultModel) { Spinner(.mini) }
                    Menu {
                        Picker("Default model", selection: Binding(
                            get: { values.defaultModelID },
                            set: { actions.change(.defaultModel(id: $0)) }
                        )) {
                            ForEach(Self.byProvider(runnable), id: \.name) { group in
                                Section(group.name) {
                                    ForEach(group.models) { model in Text(model.name).tag(model.id) }
                                }
                            }
                        }
                    } label: {
                        HStack(spacing: Spacing.xs) {
                            Text(current?.name ?? values.defaultModelID)
                                .type(.subtitle)
                                .foregroundStyle(Palette.textTertiary)
                                .lineLimit(1)
                            Glyph("chevron.up.chevron.down", size: .micro, color: Palette.textFaint)
                        }
                        .frame(minHeight: Layout.tapTarget)
                        .contentShape(.rect)
                    }
                    .disabled(runnable.isEmpty)
                    .accessibilityLabel("Default model, \(current?.name ?? values.defaultModelID)")
                }
                .listRow()
                if let error = state.errors[.defaultModel] {
                    SettingsMessage(text: error)
                } else if let current, !current.available {
                    SettingsMessage(text: "Nothing runs \(current.name) yet. Connect \(ProviderCopy.name(current.provider)) above, or pick another.")
                }
            }
        }
    }

    /// Models in the picker's groups: one per provider, in the order they come.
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

// MARK: - The provider's parts

/// The provider's mark, and what runs its models now.
private struct ProviderHeader: View {
    let provider: ProviderState

    var body: some View {
        let status = ProviderCopy.status(provider)
        HStack(spacing: Spacing.m) {
            ProviderMark(provider: provider.id, size: 26)
                .frame(width: Layout.fieldHeight, height: Layout.fieldHeight)
                .background(Palette.raised, in: .circle)
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                Text(status.title)
                    .type(.headline, weight: .semibold)
                    .foregroundStyle(Palette.text)
                Text(status.detail)
                    .type(.subtitle)
                    .foregroundStyle(Palette.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .flagged(status.flag)
            }
            Spacer(minLength: 0)
        }
        .card(padding: Layout.cardPadding)
        .accessibilityElement(children: .combine)
    }
}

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
                    .cardCaption(Palette.textSecondary, flag: chatgpt.messageIsError ? .failed : nil)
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
    @Environment(\.dismiss) private var dismiss
    @Environment(\.openURL) private var openURL

    private var source: (page: String, url: URL?, placeholder: String) { ProviderCopy.keySource(provider) }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: Spacing.xl) {
                    Text("Nanode checks the key with \(ProviderCopy.company(provider)), then keeps it encrypted on your server. It is never shown again, and never enters a machine.")
                        .type(.subtitle)
                        .foregroundStyle(Palette.textStrong)
                        .fixedSize(horizontal: false, vertical: true)
                        .panel()
                    VStack(alignment: .leading, spacing: Spacing.s) {
                        SectionLabel("API key").padding(.horizontal, Layout.cardPadding)
                        SecretValueField(handle: field, hasText: $hasKey, placeholder: source.placeholder,
                                         label: "\(ProviderCopy.name(provider)) API key")
                            .inputField()
                        if let url = source.url {
                            Button {
                                openURL(url)
                            } label: {
                                HStack(spacing: Spacing.xs) {
                                    Text(source.page)
                                    Glyph("arrow.up.right", size: .micro, color: Palette.textSecondary)
                                }
                                .type(.caption)
                                .foregroundStyle(Palette.textSecondary)
                                .frame(minHeight: Layout.tapTarget)
                            }
                            .padding(.horizontal, Layout.cardPadding)
                        }
                    }
                    if let error { SettingsMessage(text: error) }
                    Button {
                        submit()
                    } label: {
                        BusyLabel(saving ? "Checking with \(ProviderCopy.company(provider))…" : "Connect", busy: saving)
                    }
                    .buttonStyle(.action(.primary, size: .large))
                    .disabled(saving || !hasKey)
                }
                .pageContent()
            }
            .scrollDismissesKeyboard(.interactively)
            .background(Palette.background)
            .navigationTitle("\(ProviderCopy.name(provider)) API key")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button(role: .close) {
                        field.clear()
                        dismiss()
                    }
                }
            }
        }
        .appSheet()
        .interactiveDismissDisabled(saving)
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
                dismiss()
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
    @Environment(\.dismiss) private var dismiss
    @Environment(\.openURL) private var openURL

    static let command = "claude setup-token"

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: Spacing.xl) {
                    Text("On a computer with Claude Code, run this command. It opens Anthropic's sign-in page, then prints a token that lasts a year.")
                        .type(.subtitle)
                        .foregroundStyle(Palette.textStrong)
                        .fixedSize(horizontal: false, vertical: true)
                        .panel()
                    VStack(alignment: .leading, spacing: Spacing.s) {
                        SectionLabel("Command").padding(.horizontal, Layout.cardPadding)
                        Button {
                            UIPasteboard.general.string = Self.command
                            copies += 1
                        } label: {
                            HStack(spacing: Spacing.m) {
                                Text(Self.command)
                                    .type(.mono)
                                    .foregroundStyle(Palette.text)
                                Spacer(minLength: Spacing.m)
                                Glyph(copies > 0 ? "checkmark" : "doc.on.doc", size: .micro,
                                      color: Palette.textSecondary)
                            }
                            .listRow()
                            .contentShape(.rect)
                        }
                        .buttonStyle(.press(.row))
                        .card()
                        .accessibilityLabel("Copy the command \(Self.command)")
                        link("Install Claude Code", "https://code.claude.com/docs/en/setup")
                    }
                    VStack(alignment: .leading, spacing: Spacing.s) {
                        SectionLabel("Token").padding(.horizontal, Layout.cardPadding)
                        SecretValueField(handle: field, hasText: $hasToken, placeholder: "sk-ant-oat01-…",
                                         label: "Claude Code token")
                            .inputField()
                    }
                    if let error { SettingsMessage(text: error) }
                    Button {
                        submit()
                    } label: {
                        BusyLabel(saving ? "Connecting…" : "Connect", busy: saving)
                    }
                    .buttonStyle(.action(.primary, size: .large))
                    .disabled(saving || !hasToken)
                    Text("Nanode keeps the token encrypted and gives it only to Claude Code in your own machines. Your plan's limits apply, shared with your other Claude use.")
                        .cardCaption()
                }
                .pageContent()
            }
            .scrollDismissesKeyboard(.interactively)
            .background(Palette.background)
            .navigationTitle("Claude plan")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button(role: .close) {
                        field.clear()
                        dismiss()
                    }
                }
            }
        }
        .appSheet()
        .interactiveDismissDisabled(saving)
        .sensoryFeedback(.success, trigger: copies)
        .onDisappear { field.clear() }
    }

    private func link(_ title: String, _ address: String) -> some View {
        Button {
            if let url = URL(string: address) { openURL(url) }
        } label: {
            HStack(spacing: Spacing.xs) {
                Text(title)
                Glyph("arrow.up.right", size: .micro, color: Palette.textSecondary)
            }
            .type(.caption)
            .foregroundStyle(Palette.textSecondary)
            .frame(minHeight: Layout.tapTarget)
        }
        .padding(.horizontal, Layout.cardPadding)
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
                dismiss()
            }
        }
    }
}
