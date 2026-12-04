import SwiftUI
import UIKit

/// The pages Settings opens.
enum SettingsPage: Hashable {
    case usage
    case github
    case secrets
    case deleteAccount
}

/// Settings, as a full-height sheet: the account, the agent's settings,
/// budgets, notifications, usage, GitHub, secrets, sign out and deleting
/// the account. Every change is sent alone and shows at once; a refusal
/// puts the old value back and says why.
struct SettingsSheet: View {
    let state: SettingsState
    let actions: SettingsActions
    let signOut: () -> Void
    /// The page to open on (the new-thread screen's "Link GitHub").
    var startPage: SettingsPage?

    init(state: SettingsState, actions: SettingsActions, signOut: @escaping () -> Void, startPage: SettingsPage? = nil) {
        self.state = state
        self.actions = actions
        self.signOut = signOut
        self.startPage = startPage
    }

    @State private var path: [SettingsPage] = []
    @State private var startedOn = false
    @State private var editing: SettingField?
    @State private var confirmSignOut = false
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        NavigationStack(path: $path) {
            ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 28) {
                    accountSection
                    if let values = state.values {
                        agentSection(values)
                        budgetSection(values)
                        notificationSection(values)
                    } else {
                        HStack(spacing: 8) {
                            ProgressView().controlSize(.small).tint(Palette.text(0.5))
                            Text("Reading your settings…")
                                .type(.subtitle)
                                .foregroundStyle(Palette.text(0.5))
                        }
                        .frame(maxWidth: .infinity, minHeight: 80)
                    }
                    accountsSection
                    SettingsSection(title: "About") {
                        SettingsValueRow(label: "Version", value: state.version, mono: true)
                    }
                    Button("Sign out") { confirmSignOut = true }
                        .buttonStyle(SecondaryButtonStyle(height: 50, fullWidth: true))
                    SettingsSection(title: "Danger zone") {
                        SettingsLinkRow(label: "Delete account", systemImage: "trash", tint: Palette.red,
                                        value: SettingsPage.deleteAccount)
                    }
                }
                .padding(.horizontal, 16)
                .padding(.top, 8)
                .padding(.bottom, 40)
            }
            .scrollDismissesKeyboard(.interactively)
            .onChange(of: editing) { _, field in
                guard field != nil else { return }
                Task {
                    // After the keyboard is up: the editor's Save above it.
                    try? await Task.sleep(for: .milliseconds(450))
                    withAnimation(.snappy) { proxy.scrollTo(SettingsEditorAnchor.id, anchor: .bottom) }
                }
            }
            }
            .background(Palette.background)
            .navigationTitle("Settings")
            .navigationBarTitleDisplayMode(.large)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button(role: .close) { dismiss() }
                }
            }
            .navigationDestination(for: SettingsPage.self) { page in
                switch page {
                case .usage: UsagePage(state: state.usage, refresh: actions.refreshUsage)
                case .github: GitHubPage(state: state.github, actions: actions.github)
                case .secrets: SecretsPage(state: state.secrets, actions: actions.secrets)
                case .deleteAccount:
                    DeleteAccountPage(email: state.email, deletesSignIn: state.values?.deletesSignIn,
                                      delete: actions.deleteAccount)
                }
            }
        }
        .presentationDetents([.large])
        .presentationDragIndicator(.visible)
        .presentationBackground(Palette.background)
        .task {
            // Opened for one page (the new-thread screen's "Link GitHub"):
            // pushed once the sheet is up, so Back leads to Settings.
            guard let startPage, !startedOn else { return }
            startedOn = true
            try? await Task.sleep(for: .milliseconds(300))
            path = [startPage]
        }
        .onChange(of: scenePhase) { _, phase in
            // Back from the system's settings: the permission may have changed.
            if phase == .active { actions.refreshNotifications() }
        }
        .confirmationDialog("Sign out of Nanode?", isPresented: $confirmSignOut, titleVisibility: .visible) {
            Button("Sign out", role: .destructive, action: signOut)
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Threads keep running on the server.")
        }
    }

    // MARK: Account

    private var accountSection: some View {
        SettingsSection(title: "Account") {
            SettingsValueRow(label: "Email", value: state.email)
            SettingsValueRow(label: "Server", value: state.server, mono: true)
        }
    }

    // MARK: Agent

    private func agentSection(_ values: SettingsValues) -> some View {
        SettingsSection(
            title: "Agent",
            footer: "A machine idle for the first time pauses; paused for the second, it is shut down and kept in storage. Both wake when you send a message."
        ) {
            modelRow(values)
            threadsRow(values)
            durationRow("Longest turn", field: .maxTurn, secs: values.maxTurnSecs, units: [.minutes, .hours],
                        limit: values.maxActiveThreadsLimit) { .maxTurn(secs: $0) }
            durationRow("Pause when idle for", field: .idleToWarm, secs: values.idleToWarmSecs,
                        units: [.minutes, .hours], limit: values.maxActiveThreadsLimit) { .idleToWarm(secs: $0) }
            durationRow("Shut down when paused for", field: .warmToCold, secs: values.warmToColdSecs,
                        units: [.hours, .days], limit: values.maxActiveThreadsLimit) { .warmToCold(secs: $0) }
        }
    }

    private func modelRow(_ values: SettingsValues) -> some View {
        VStack(spacing: 0) {
            HStack {
                Text("Default model")
                    .type(.rowTitle, weight: .regular)
                    .foregroundStyle(Palette.text)
                Spacer(minLength: 12)
                if state.saving.contains(.defaultModel) {
                    ProgressView().controlSize(.mini).tint(Palette.text(0.5))
                }
                Menu {
                    Picker("Default model", selection: Binding(
                        get: { values.defaultModelID },
                        set: { actions.change(.defaultModel(id: $0)) }
                    )) {
                        ForEach(state.models) { model in Text(model.name).tag(model.id) }
                    }
                } label: {
                    HStack(spacing: 5) {
                        Text(state.models.first { $0.id == values.defaultModelID }?.name ?? values.defaultModelID)
                            .lineLimit(1)
                        Image(systemName: "chevron.up.chevron.down")
                            .font(.system(size: 10, weight: .semibold))
                    }
                    .type(.rowTitle, weight: .regular)
                    .foregroundStyle(Palette.text(0.6))
                    .frame(minHeight: 44)
                    .contentShape(.rect)
                }
                .disabled(state.models.isEmpty)
            }
            .padding(.horizontal, 16)
            .frame(minHeight: 50)
            if let error = state.errors[.defaultModel] { SettingsMessage(text: error) }
        }
    }

    private func threadsRow(_ values: SettingsValues) -> some View {
        VStack(spacing: 0) {
            Stepper(value: Binding(
                get: { values.maxActiveThreads },
                set: { actions.change(.maxActiveThreads($0)) }
            ), in: 1...max(1, values.maxActiveThreadsLimit)) {
                HStack(spacing: 8) {
                    Text("Threads running at once")
                        .type(.rowTitle, weight: .regular)
                        .foregroundStyle(Palette.text)
                    Spacer(minLength: 4)
                    if state.saving.contains(.maxActiveThreads) {
                        ProgressView().controlSize(.mini).tint(Palette.text(0.5))
                    }
                    Text("\(values.maxActiveThreads)")
                        .type(.mono)
                        .foregroundStyle(Palette.text(0.6))
                        .contentTransition(.numericText())
                }
            }
            .padding(.horizontal, 16)
            .frame(minHeight: 50)
            SettingsMessage(
                text: state.errors[.maxActiveThreads]
                    ?? SettingRanges.text(.maxActiveThreads, limit: values.maxActiveThreadsLimit) + ". More wait for a free machine.",
                isError: state.errors[.maxActiveThreads] != nil)
        }
    }

    private func durationRow(
        _ label: String, field: SettingField, secs: Int64, units: [DurationUnit], limit: Int,
        change: @escaping (Int64) -> SettingChange
    ) -> some View {
        SettingsEditableRow(
            label: label, value: Formats.duration(secs), saving: state.saving.contains(field),
            error: state.errors[field], isEditing: editingBinding(field)
        ) {
            DurationEditor(
                secs: secs, units: units, range: SettingRanges.text(field, limit: limit),
                commit: { value in
                    actions.change(change(value))
                    close(field)
                },
                close: { close(field) })
        }
    }

    // MARK: Budgets

    private func budgetSection(_ values: SettingsValues) -> some View {
        SettingsSection(
            title: "Budgets",
            footer: "Checked before each model call: past a budget, the turn stops. Calls already running can take spend a little past it. Storage counts toward the monthly budget only."
        ) {
            moneyRow("Per thread", field: .threadBudget, micros: values.threadBudgetMicros) { .threadBudget(micros: $0) }
            moneyRow("Per month", field: .monthlyBudget, micros: values.monthlyBudgetMicros) { .monthlyBudget(micros: $0) }
        }
    }

    private func moneyRow(
        _ label: String, field: SettingField, micros: Int64, change: @escaping (Int64) -> SettingChange
    ) -> some View {
        SettingsEditableRow(
            label: label, value: Formats.budget(micros), saving: state.saving.contains(field),
            error: state.errors[field], isEditing: editingBinding(field)
        ) {
            MoneyEditor(
                micros: micros,
                commit: { value in
                    actions.change(change(value))
                    close(field)
                },
                close: { close(field) })
        }
    }

    // MARK: Notifications

    private func notificationSection(_ values: SettingsValues) -> some View {
        SettingsSection(title: "Notifications", footer: notificationFooter) {
            permissionRow
            SettingsToggleRow(label: "A turn ends", isOn: values.notifyTurnDone) {
                actions.change(.notifyTurnDone($0))
            }
            SettingsToggleRow(label: "The agent needs a decision", isOn: values.notifyNeedsInput) {
                actions.change(.notifyNeedsInput($0))
            }
            SettingsToggleRow(label: "A video or pull request is ready", isOn: values.notifyArtifact) {
                actions.change(.notifyArtifact($0))
            }
        }
    }

    private var notificationFooter: String {
        switch state.notifications {
        case .denied: "Notifications are off for Nanode in the system's settings, so none of these arrive on this phone."
        case .notAsked: "Nanode asks to notify you when you first send a message."
        default: "These apply to every device you sign in on."
        }
    }

    @ViewBuilder
    private var permissionRow: some View {
        HStack {
            Text("On this phone")
                .type(.rowTitle, weight: .regular)
                .foregroundStyle(Palette.text)
            Spacer()
            switch state.notifications {
            case .allowed:
                Text("Allowed").type(.rowTitle, weight: .regular).foregroundStyle(Palette.text(0.6))
            case .denied:
                Button("Open Settings") {
                    if let url = URL(string: UIApplication.openNotificationSettingsURLString) {
                        UIApplication.shared.open(url)
                    }
                }
                .buttonStyle(SecondaryButtonStyle(height: 34))
            case .notAsked:
                Button("Allow", action: actions.requestNotifications)
                    .buttonStyle(SecondaryButtonStyle(height: 34))
            case .unknown:
                ProgressView().controlSize(.mini).tint(Palette.text(0.5))
            }
        }
        .padding(.horizontal, 16)
        .frame(minHeight: 50)
    }

    // MARK: Usage, GitHub, secrets

    private var accountsSection: some View {
        VStack(alignment: .leading, spacing: 28) {
            SettingsSection(title: "Usage") {
                SettingsLinkRow(
                    label: state.usage.period.isEmpty ? "This month" : state.usage.period,
                    detail: state.usage.total?.cost, systemImage: "chart.bar", value: SettingsPage.usage)
            }
            SettingsSection(title: "Connected accounts") {
                SettingsLinkRow(label: "GitHub", detail: githubDetail, systemImage: "arrow.triangle.branch",
                                value: SettingsPage.github)
            }
            SettingsSection(title: "Secrets") {
                SettingsLinkRow(
                    label: "Secrets",
                    detail: state.secrets.loaded ? "\(state.secrets.secrets.count)" : nil,
                    systemImage: "key", value: SettingsPage.secrets)
            }
        }
    }

    private var githubDetail: String? {
        if let login = state.github.login { return "@\(login)" }
        return state.github.known ? "Not linked" : nil
    }

    // MARK: Editing

    private func editingBinding(_ field: SettingField) -> Binding<Bool> {
        Binding(get: { editing == field }, set: { editing = $0 ? field : nil })
    }

    private func close(_ field: SettingField) {
        withAnimation(.snappy(duration: 0.3)) { if editing == field { editing = nil } }
    }
}
