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
