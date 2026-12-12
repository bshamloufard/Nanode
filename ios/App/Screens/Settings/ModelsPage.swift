import NanodeProto
import SwiftUI

/// Models: the model new threads start on, and the user's own account
/// with each provider that runs them (decision 0031). A provider is
/// connected with an API key, for OpenAI with a ChatGPT plan, and for
/// Anthropic with a Claude plan that Claude Code runs (decision 0032).
struct ModelsPage: View {
    let state: SettingsState
    let actions: SettingsActions
    @State private var keyFor: ProviderState?
    @State private var disconnecting: ProviderState?
    @State private var addingPlan = false
    @State private var removingPlan = false

    private var accounts: ModelAccountsState { state.modelAccounts }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Spacing.xxl) {
                if let values = state.values {
                    defaultModel(values)
                }
                if accounts.unavailable {
                    note("This server cannot keep model keys: it has no encryption key. Models run only on the server's own key.")
                } else if !accounts.known {
                    if let error = accounts.error {
                        note(error)
                    } else {
                        EmptyState(mark: .progress, title: "").frame(minHeight: 120)
                    }
                } else {
                    ForEach(accounts.providers) { provider in
                        ProviderCard(
                            provider: provider, chatgpt: accounts.chatgpt, actions: actions.modelAccounts,
                            addKey: { keyFor = provider }, disconnect: { disconnecting = provider },
                            addPlan: { addingPlan = true }, removePlan: { removingPlan = true })
                    }
                    if let error = accounts.error {
                        Text(error).cardCaption(flag: .failed)
                    }
                    Text("Keys and sign-ins are stored encrypted on your server. They never enter a machine: the server adds them to each model call.")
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
        .sheet(isPresented: $addingPlan) {
            ClaudePlanSheet(save: actions.modelAccounts.saveClaudePlan)
        }
        .confirmationDialog("Disconnect your Claude plan?", isPresented: $removingPlan, titleVisibility: .visible) {
            Button("Disconnect", role: .destructive) { actions.modelAccounts.removeClaudePlan() }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Nanode forgets the token. Threads already running Claude Code go on with your API key; without one, they wait. To end the token itself, sign out of it at claude.ai.")
        }
        .confirmationDialog(
            disconnecting.map { $0.hasPlanCard ? "Remove your API key?" : "Disconnect \($0.name)?" } ?? "",
            isPresented: Binding(get: { disconnecting != nil }, set: { if !$0 { disconnecting = nil } }),
            titleVisibility: .visible,
            presenting: disconnecting
        ) { provider in
            Button("Disconnect", role: .destructive) { actions.modelAccounts.disconnect(provider.id) }
            Button("Cancel", role: .cancel) {}
        } message: { provider in
            Text(disconnectMessage(provider))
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
                    SettingsMessage(text: "No account runs it yet. Connect its provider below, or pick another.")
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

    private func disconnectMessage(_ provider: ProviderState) -> String {
        if provider.hasPlanCard {
            let others = provider.serverKey ? "other threads go back to this server's key." : "other threads stop until you connect again."
            return "Nanode forgets your key. Threads running Claude Code then wait while your plan is used up; " + others
        }
        let after = provider.serverKey
            ? "Your threads go back to running on this server's key."
            : "Threads on \(provider.name)'s models stop at their next step until you connect again."
        if provider.account?.kind == .chatgpt {
            return "Nanode forgets your ChatGPT sign-in and asks OpenAI to end it. " + after
        }
        return "Nanode forgets your key. " + after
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

/// One provider: where the user stands with it, the ways to connect, and
/// a line on what each way means.
private struct ProviderCard: View {
    let provider: ProviderState
    let chatgpt: ChatGPTSignInState
    let actions: ModelAccountActions
    let addKey: () -> Void
    let disconnect: () -> Void
    let addPlan: () -> Void
    let removePlan: () -> Void
    @Environment(\.openURL) private var openURL

    private var account: ProviderAccountState? { provider.account }
    private var onChatGPT: Bool { account?.kind == .chatgpt && account?.needsSignIn == false }

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            SectionLabel(provider.name).padding(.horizontal, Layout.cardPadding)
            if provider.hasPlanCard {
                ClaudePlanCard(provider: provider, add: addPlan, remove: removePlan)
                Text(ProviderCopy.planCaption).cardCaption()
                    .padding(.bottom, Spacing.s)
            }
            VStack(spacing: 0) {
                Group(subviews: rows) { rows in
                    ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                        if index > 0 { RowDivider() }
                        row
                    }
                }
            }
            .card()
            if provider.offersChatGPT, let message = chatgpt.message {
                Text(message)
                    .cardCaption(Palette.textSecondary, flag: chatgpt.messageIsError ? .failed : nil)
                    .accessibilityLabel(chatgpt.messageIsError ? "Error: \(message)" : message)
            }
            Text(ProviderCopy.caption(provider)).cardCaption()
        }
    }

    @ViewBuilder
    private var rows: some View {
        status
        if provider.offersChatGPT && !onChatGPT { chatgptRow }
        if onChatGPT {
            SettingsButtonRow(label: "Plan usage", systemImage: "arrow.up.right") {
                if let url = URL(string: "https://chatgpt.com/settings/usage") { openURL(url) }
            }
        }
        if provider.offersAPIKey {
            SettingsButtonRow(label: keyLabel, systemImage: "key.horizontal", busy: provider.busy, action: addKey)
        }
        if account != nil {
            SettingsButtonRow(label: provider.hasPlanCard ? "Remove API key" : "Disconnect", systemImage: "xmark.circle",
                              destructive: true,
                              busy: provider.busy, action: disconnect)
        }
    }

    private var keyLabel: String {
        switch account?.kind {
        case .apiKey?: "Replace API key"
        case .chatgpt?: "Use an API key instead"
        default: provider.serverKey ? "Use your own API key" : "Add an API key"
        }
    }

    // MARK: Status

    private var status: some View {
        HStack(spacing: Spacing.m) {
            Glyph(statusGlyph.name, color: statusGlyph.color)
                .frame(width: Layout.fieldHeight, height: Layout.fieldHeight)
                .background(Palette.raised, in: .circle)
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                Text(title)
                    .type(.rowTitle)
                    .foregroundStyle(Palette.text)
                ForEach(subtitle, id: \.self) { line in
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

    private var statusGlyph: (name: String, color: Color) {
        guard let account else {
            return provider.serverKey ? ("server.rack", Palette.textSecondary) : ("link", Palette.textSecondary)
        }
        return account.needsSignIn ? ("exclamationmark", Tone.user.color) : ("checkmark", Tone.done.color)
    }

    private var title: String {
        guard let account else { return provider.serverKey ? "Provided by this server" : "Not connected" }
        if account.needsSignIn {
            return account.kind == .chatgpt ? "Sign in again" : "Key no longer accepted"
        }
        return account.kind == .chatgpt ? (account.plan ?? "ChatGPT plan") : "Your API key"
    }

    /// The lines under the title, each kept to one line.
    private var subtitle: [String] {
        guard let account else {
            return provider.serverKey
                ? ["Threads run on the server's key.", "Add yours to run on your own account."]
                : ["Connect to run \(provider.name)'s models."]
        }
        if account.needsSignIn { return [account.label, "\(provider.name) stopped accepting it."] }
        return [account.label, account.connected]
    }

    // MARK: ChatGPT

    @ViewBuilder
    private var chatgptRow: some View {
        switch chatgpt.phase {
        case .idle:
            let waiting = chatgpt.waitUntil.map { $0 > Date() } ?? false
            SettingsButtonRow(label: account?.kind == .chatgpt ? "Sign in with ChatGPT again" : "Sign in with ChatGPT",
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

/// What the page says about each provider, in one place.
enum ProviderCopy {
    static func name(_ provider: ModelProvider) -> String {
        switch provider {
        case .anthropic: "Anthropic"
        case .openai: "OpenAI"
        default: provider.rawValue
        }
    }

    /// The line under a provider's card: what connecting means there.
    static func caption(_ provider: ProviderState) -> String {
        switch provider.id {
        case .anthropic where provider.hasPlanCard:
            "An API key from the Claude Console is billed to your Console account. With your plan connected, it takes over while the plan is used up."
        case .anthropic:
            "Claude Pro and Max plans run only in Claude Code, which this server doesn't offer. An API key from the Claude Console works, billed to your Console account."
        case .openai where provider.offersChatGPT:
            "Signing in runs OpenAI's models on your ChatGPT Plus or Pro plan. On Plus, the five-hour limit is shared with every app that uses your plan. An API key is billed to your OpenAI account instead."
        case .openai:
            "This server takes OpenAI API keys. ChatGPT sign-in is turned on by whoever runs the server."
        default:
            "An API key is billed to your account with \(provider.name)."
        }
    }

    /// The line under the Claude plan card.
    static let planCaption =
        "Threads on Claude's models run Claude Code, Anthropic's own agent, signed in with your plan. When the plan's limit is reached, they go on with your API key until it resets."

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

/// The user's Claude plan: where it stands, and the ways to change it.
private struct ClaudePlanCard: View {
    let provider: ProviderState
    let add: () -> Void
    let remove: () -> Void

    var body: some View {
        VStack(spacing: 0) {
            if let plan = provider.claudePlan {
                status(plan)
                RowDivider()
                SettingsButtonRow(label: plan.status == .needsSignIn ? "Paste a new token" : "Replace token",
                                  systemImage: "terminal", busy: provider.busy, action: add)
                RowDivider()
                SettingsButtonRow(label: "Disconnect plan", systemImage: "xmark.circle", destructive: true,
                                  busy: provider.busy, action: remove)
            } else {
                SettingsButtonRow(label: "Use your Claude plan", systemImage: "terminal", busy: provider.busy,
                                  action: add)
            }
        }
        .card()
    }

    private func status(_ plan: ClaudePlanState) -> some View {
        let look = Self.look(plan, hasKey: provider.account.map { !$0.needsSignIn } ?? false)
        return HStack(spacing: Spacing.m) {
            Glyph(look.glyph, color: look.color)
                .frame(width: Layout.fieldHeight, height: Layout.fieldHeight)
                .background(Palette.raised, in: .circle)
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                Text(look.title)
                    .type(.rowTitle)
                    .foregroundStyle(Palette.text)
                ForEach(look.lines, id: \.self) { line in
                    Text(line)
                        .type(.subtitle)
                        .foregroundStyle(Palette.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 0)
        }
        .padding(.vertical, Spacing.m)
        .listRow()
        .accessibilityElement(children: .combine)
    }

    /// The status row's glyph, title and lines for a plan in each state.
    static func look(_ plan: ClaudePlanState, hasKey: Bool)
        -> (glyph: String, color: Color, title: String, lines: [String])
    {
        switch plan.status {
        case .limited:
            let resets = plan.resets.map { "Used up. \($0)." } ?? "Used up for now."
            let meanwhile = hasKey ? "Your API key runs threads meanwhile." : "Threads wait. Add an API key to go on."
            return ("hourglass", Tone.user.color, "Claude plan", [resets, meanwhile])
        case .needsSignIn:
            return ("exclamationmark", Tone.user.color, "Make a new token",
                    ["Anthropic stopped accepting this one.", "Run claude setup-token again."])
        default:
            return ("checkmark", Tone.done.color, "Claude plan", ["Runs through Claude Code.", plan.connected])
        }
    }
}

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
