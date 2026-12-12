import NanodeProto
import SwiftUI

/// Models: the model new threads start on, and the user's own account
/// with each provider that runs them (decision 0031). A provider is
/// connected with an API key, or for OpenAI with a ChatGPT plan; Claude
/// plans are not offered, and the Anthropic card says why.
struct ModelsPage: View {
    let state: SettingsState
    let actions: SettingsActions
    @State private var keyFor: ProviderState?
    @State private var disconnecting: ProviderState?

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
                            addKey: { keyFor = provider }, disconnect: { disconnecting = provider })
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
        .confirmationDialog(
            "Disconnect \(disconnecting?.name ?? "")?",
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
    @Environment(\.openURL) private var openURL

    private var account: ProviderAccountState? { provider.account }
    private var onChatGPT: Bool { account?.kind == .chatgpt && account?.needsSignIn == false }

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            SectionLabel(provider.name).padding(.horizontal, Layout.cardPadding)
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
            SettingsButtonRow(label: "Disconnect", systemImage: "xmark.circle", destructive: true,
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
        case .anthropic:
            "Claude Pro and Max plans can't be used here: Anthropic allows them only in its own apps. An API key from the Claude Console works, billed to your Console account."
        case .openai where provider.offersChatGPT:
            "Signing in runs OpenAI's models on your ChatGPT Plus or Pro plan. On Plus, the five-hour limit is shared with every app that uses your plan. An API key is billed to your OpenAI account instead."
        case .openai:
            "This server takes OpenAI API keys. ChatGPT sign-in is turned on by whoever runs the server."
        default:
            "An API key is billed to your account with \(provider.name)."
        }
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
