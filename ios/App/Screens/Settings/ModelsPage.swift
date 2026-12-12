import NanodeProto
import SwiftUI

/// Models: the model new threads start on, and how the user runs each
/// provider (decisions 0031 to 0033). Nanode holds no model keys: each
/// provider runs on the user's plan first (a ChatGPT sign-in, or a Claude
/// plan that Claude Code runs) and on the user's own API key while the
/// plan is used up or when there is none.
struct ModelsPage: View {
    let state: SettingsState
    let actions: SettingsActions
    @State private var keyFor: ProviderState?
    @State private var removingKey: ProviderState?
    @State private var removingPlan: ProviderState?
    @State private var addingClaudePlan = false

    private var accounts: ModelAccountsState { state.modelAccounts }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Spacing.xxl) {
                if let values = state.values {
                    defaultModel(values)
                }
                if accounts.unavailable {
                    note("This server can't keep plans or keys: it has no encryption key. Ask whoever runs it to set one.")
                } else if !accounts.known {
                    if let error = accounts.error {
                        note(error)
                    } else {
                        EmptyState(mark: .progress, title: "").frame(minHeight: 120)
                    }
                } else {
                    ForEach(accounts.providers) { provider in
                        ProviderSection(
                            provider: provider, chatgpt: accounts.chatgpt, actions: actions.modelAccounts,
                            addKey: { keyFor = provider }, removeKey: { removingKey = provider },
                            addClaudePlan: { addingClaudePlan = true }, removePlan: { removingPlan = provider })
                    }
                    if let error = accounts.error {
                        Text(error).cardCaption(flag: .failed)
                    }
                    Text("Nanode has no model keys of its own: your plan runs first, then your key. Both are stored encrypted on your server. Keys and ChatGPT sign-ins never enter a machine; a Claude plan's token goes only to Claude Code in your own machines.")
                        .cardCaption()
                }
            }
            .pageContent()
            .animation(Motion.disclose, value: accounts)
        }
        .background(Palette.background)
        .refreshable { actions.modelAccounts.load() }
        .navigationTitle("Models")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear(perform: actions.modelAccounts.load)
        .sheet(item: $keyFor) { provider in
            APIKeySheet(provider: provider, save: actions.modelAccounts.saveKey)
        }
        .sheet(isPresented: $addingClaudePlan) {
            ClaudePlanSheet(save: actions.modelAccounts.saveClaudePlan)
        }
        .confirmationDialog(
            "Remove your \(removingKey?.name ?? "") key?",
            isPresented: Binding(get: { removingKey != nil }, set: { if !$0 { removingKey = nil } }),
            titleVisibility: .visible,
            presenting: removingKey
        ) { provider in
            Button("Remove", role: .destructive) { actions.modelAccounts.removeKey(provider.id) }
            Button("Cancel", role: .cancel) {}
        } message: { provider in
            Text(ProviderCopy.removeKeyMessage(provider))
        }
        .confirmationDialog(
            removingPlan.map { "Disconnect your \(ProviderCopy.planName($0))?" } ?? "",
            isPresented: Binding(get: { removingPlan != nil }, set: { if !$0 { removingPlan = nil } }),
            titleVisibility: .visible,
            presenting: removingPlan
        ) { provider in
            Button("Disconnect", role: .destructive) { actions.modelAccounts.removePlan(provider.id) }
            Button("Cancel", role: .cancel) {}
        } message: { provider in
            Text(ProviderCopy.removePlanMessage(provider))
        }
    }

    // MARK: Default model

    private func defaultModel(_ values: SettingsValues) -> some View {
        let runnable = state.models.filter(\.available)
        let current = state.models.first { $0.id == values.defaultModelID }
        let blocked = current.map { !$0.available } ?? false
        return SettingsSection(
            footer: "New threads start on it. A thread's model can be changed from its composer."
        ) {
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
                            RowLabel(current?.name ?? values.defaultModelID, color: Palette.textSecondary)
                                .lineLimit(1)
                            Glyph("chevron.up.chevron.down", size: .micro, color: Palette.textTertiary)
                        }
                        .frame(minHeight: Layout.tapTarget)
                        .contentShape(.rect)
                    }
                    .disabled(runnable.isEmpty)
                }
                .listRow()
                if let error = state.errors[.defaultModel] {
                    SettingsMessage(text: error)
                } else if blocked {
                    SettingsMessage(text: "No plan or key runs it yet. Connect its provider below, or pick another.")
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

    private func note(_ text: String) -> some View {
        Text(text)
            .type(.subtitle)
            .foregroundStyle(Palette.textSecondary)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .card(padding: Layout.cardPadding)
    }
}

// MARK: - A provider

/// One provider: its plan, then the user's key, each with a line on what
/// it means.
private struct ProviderSection: View {
    let provider: ProviderState
    let chatgpt: ChatGPTSignInState
    let actions: ModelAccountActions
    let addKey: () -> Void
    let removeKey: () -> Void
    let addClaudePlan: () -> Void
    let removePlan: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            SectionLabel(provider.name).padding(.horizontal, Layout.cardPadding)
            if provider.planKind != nil {
                PlanCard(provider: provider, chatgpt: chatgpt, actions: actions, addClaudePlan: addClaudePlan,
                         remove: removePlan)
                if provider.planKind == .chatgpt, let message = chatgpt.message {
                    Text(message)
                        .cardCaption(Palette.textSecondary, flag: chatgpt.messageIsError ? .failed : nil)
                        .accessibilityLabel(chatgpt.messageIsError ? "Error: \(message)" : message)
                }
                if let caption = ProviderCopy.planCaption(provider) {
                    Text(caption).cardCaption().padding(.bottom, Spacing.s)
                }
            }
            if provider.offersAPIKey || provider.key != nil {
                KeyCard(provider: provider, add: addKey, remove: removeKey)
                Text(ProviderCopy.keyCaption(provider)).cardCaption()
            }
        }
    }
}

/// A card's first row: a mark, a title and a few one-line facts.
private struct StatusRow: View {
    let glyph: String
    let color: Color
    let title: String
    let lines: [String]

    var body: some View {
        HStack(spacing: Spacing.m) {
            Glyph(glyph, color: color)
                .frame(width: Layout.fieldHeight, height: Layout.fieldHeight)
                .background(Palette.raised, in: .circle)
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                Text(title)
                    .type(.rowTitle)
                    .foregroundStyle(Palette.text)
                ForEach(lines, id: \.self) { line in
                    Text(line)
                        .type(.subtitle)
                        .foregroundStyle(Palette.textSecondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
            }
            Spacer(minLength: 0)
        }
        .padding(.vertical, Spacing.m)
        .listRow()
        .accessibilityElement(children: .combine)
    }
}

/// Rows with dividers between them, in one card.
private struct CardRows<Content: View>: View {
    @ViewBuilder let content: Content

    var body: some View {
        VStack(spacing: 0) {
            Group(subviews: content) { rows in
                ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                    if index > 0 { RowDivider() }
                    row
                }
            }
        }
        .card()
    }
}

// MARK: Plan

/// The provider's plan: a ChatGPT sign-in or a Claude plan. Connected, it
/// says whether it runs threads now and, used up, until when and what runs
/// meanwhile.
private struct PlanCard: View {
    let provider: ProviderState
    let chatgpt: ChatGPTSignInState
    let actions: ModelAccountActions
    let addClaudePlan: () -> Void
    let remove: () -> Void
    @Environment(\.openURL) private var openURL

    private var isChatGPT: Bool { provider.planKind == .chatgpt }

    var body: some View {
        CardRows {
            if let plan = provider.plan {
                let look = Self.look(plan, hasKey: provider.hasKey)
                StatusRow(glyph: look.glyph, color: look.color, title: look.title, lines: look.lines)
                if isChatGPT {
                    if plan.status == .needsSignIn || chatgpt.phase != .idle {
                        chatgptRow
                    } else {
                        SettingsButtonRow(label: "Plan usage", systemImage: "arrow.up.right") {
                            if let url = URL(string: "https://chatgpt.com/settings/usage") { openURL(url) }
                        }
                    }
                } else {
                    SettingsButtonRow(label: plan.status == .needsSignIn ? "Paste a new token" : "Replace token",
                                      systemImage: "terminal", busy: provider.busy, action: addClaudePlan)
                }
                SettingsButtonRow(label: "Disconnect plan", systemImage: "xmark.circle", destructive: true,
                                  busy: provider.busy, action: remove)
            } else if isChatGPT {
                chatgptRow
            } else {
                SettingsButtonRow(label: "Use your Claude plan", systemImage: "terminal", busy: provider.busy,
                                  action: addClaudePlan)
            }
        }
    }

    /// The status row for a plan in each state.
    static func look(_ plan: PlanState, hasKey: Bool) -> (glyph: String, color: Color, title: String, lines: [String]) {
        let chatgpt = plan.kind == .chatgpt
        let title = plan.name ?? (chatgpt ? "ChatGPT plan" : "Claude plan")
        switch plan.status {
        case .limited:
            let resets = plan.resets.map { "Used up. \($0)." } ?? "Used up for now."
            let meanwhile = hasKey ? "Your API key runs threads meanwhile." : "Threads wait. Add an API key to go on."
            return ("hourglass", Tone.user.color, title, [resets, meanwhile])
        case .needsSignIn:
            return chatgpt
                ? ("exclamationmark", Tone.user.color, "Sign in again", [plan.label, "OpenAI ended this sign-in."].compactMap { $0 })
                : ("exclamationmark", Tone.user.color, "Make a new token",
                   ["Anthropic stopped accepting this one.", "Run claude setup-token again."])
        default:
            let first = chatgpt ? (plan.label ?? "Signed in") : "Runs through Claude Code."
            return ("checkmark", Tone.done.color, title, [first, plan.connected])
        }
    }

    @ViewBuilder
    private var chatgptRow: some View {
        switch chatgpt.phase {
        case .idle:
            let waiting = chatgpt.waitUntil.map { $0 > Date() } ?? false
            SettingsButtonRow(label: provider.plan == nil ? "Sign in with ChatGPT" : "Sign in with ChatGPT again",
                              systemImage: "person.crop.circle", action: actions.signInWithChatGPT)
                .disabled(waiting || provider.busy)
        case .starting:
            progress("Opening ChatGPT…")
        case .browser:
            HStack(spacing: Spacing.m) {
                Spinner(.mini).frame(width: 22)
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
            Spinner(.mini).frame(width: 22)
            RowLabel(text, color: Palette.textSecondary)
            Spacer(minLength: 0)
        }
        .listRow()
    }
}

// MARK: Key

/// The user's own key: it runs threads while the plan is used up, or when
/// there is no plan.
private struct KeyCard: View {
    let provider: ProviderState
    let add: () -> Void
    let remove: () -> Void

    var body: some View {
        CardRows {
            if let key = provider.key {
                if key.needsSignIn {
                    StatusRow(glyph: "exclamationmark", color: Tone.user.color, title: "Key no longer accepted",
                              lines: [key.label, "\(provider.name) stopped accepting it."])
                } else {
                    StatusRow(glyph: "checkmark", color: Tone.done.color, title: "Your API key",
                              lines: [key.label, key.connected])
                }
                if provider.offersAPIKey {
                    SettingsButtonRow(label: "Replace API key", systemImage: "key.horizontal", busy: provider.busy,
                                      action: add)
                }
                SettingsButtonRow(label: "Remove API key", systemImage: "xmark.circle", destructive: true,
                                  busy: provider.busy, action: remove)
            } else {
                SettingsButtonRow(label: "Add an API key", systemImage: "key.horizontal", busy: provider.busy,
                                  action: add)
            }
        }
    }
}

/// What the page says about each provider, in one place.
enum ProviderCopy {
    static func name(_ provider: ModelProvider) -> String {
        switch provider {
        case .anthropic: "Anthropic"
        case .openai: "OpenAI"
        default: provider.rawValue
        }
    }

    static func planName(_ provider: ProviderState) -> String {
        provider.planKind == .chatgpt ? "ChatGPT plan" : "Claude plan"
    }

    /// The line under the plan card.
    static func planCaption(_ provider: ProviderState) -> String? {
        switch provider.planKind {
        case .chatgpt?:
            "Signing in runs OpenAI's models on your ChatGPT Plus or Pro plan. On Plus, the five-hour limit is shared with every app that uses your plan."
        case .claudePlan?:
            "Threads on Claude's models run Claude Code, Anthropic's own agent, signed in with your plan. Your plan's limits are shared with your other Claude use."
        default:
            nil
        }
    }

    /// The line under the key card: when the key runs, and who pays.
    static func keyCaption(_ provider: ProviderState) -> String {
        let billed = provider.id == .anthropic ? "your Claude Console account" : "your \(provider.name) account"
        switch (provider.id, provider.planKind) {
        case (.anthropic, nil):
            return "Claude plans run only in Claude Code, which this server doesn't offer. Your key runs Claude's models, billed to \(billed)."
        case (.openai, nil):
            return "ChatGPT sign-in is turned on by whoever runs the server. Your key runs OpenAI's models, billed to \(billed)."
        default:
            return "Your key runs threads while your plan is used up, or when you have no plan. It is billed to \(billed)."
        }
    }

    static func removeKeyMessage(_ provider: ProviderState) -> String {
        let after = provider.plan != nil
            ? "While your plan is used up, threads on \(provider.name)'s models wait."
            : "Threads on \(provider.name)'s models stop at their next step until you connect again."
        return "Nanode forgets your key. " + after
    }

    static func removePlanMessage(_ provider: ProviderState) -> String {
        let after = provider.hasKey
            ? "Your API key runs threads instead."
            : "Threads on \(provider.name)'s models stop at their next step until you connect again."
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
    let provider: ProviderState
    let save: (_ provider: ModelProvider, _ key: String) async -> String?
    @State private var hasKey = false
    @State private var saving = false
    @State private var error: String?
    @State private var field = SecretFieldHandle()
    @Environment(\.dismiss) private var dismiss
    @Environment(\.openURL) private var openURL

    private var source: (page: String, url: URL?, placeholder: String) { ProviderCopy.keySource(provider.id) }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: Spacing.xl) {
                    Text("Nanode checks the key with \(provider.name), then keeps it encrypted on your server. It is never shown again, and never enters a machine.")
                        .type(.subtitle)
                        .foregroundStyle(Palette.textStrong)
                        .fixedSize(horizontal: false, vertical: true)
                        .panel()
                    VStack(alignment: .leading, spacing: Spacing.s) {
                        SectionLabel("API key").padding(.horizontal, Layout.cardPadding)
                        SecretValueField(handle: field, hasText: $hasKey, placeholder: source.placeholder,
                                         label: "\(provider.name) API key")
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
                        BusyLabel(saving ? "Checking with \(provider.name)…" : "Connect", busy: saving)
                    }
                    .buttonStyle(.action(.primary, size: .large))
                    .disabled(saving || !hasKey)
                }
                .pageContent()
            }
            .scrollDismissesKeyboard(.interactively)
            .background(Palette.background)
            .navigationTitle("\(provider.name) API key")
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
            let problem = await save(provider.id, key)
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
