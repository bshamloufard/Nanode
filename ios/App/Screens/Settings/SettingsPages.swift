import SwiftUI
import UIKit

// The pages of Settings that hold the account's settings: machines,
// spending, notifications, plugins, password and security. Models has a
// file of its own (ModelsPage).

// MARK: - A page of settings

/// A page of settings rows. Rows with an inline editor share `editing`, so
/// one is open at a time, and its Save is scrolled above the keyboard.
struct SettingsPageScroll<Content: View>: View {
    let title: String
    @ViewBuilder var content: (_ editing: Binding<SettingField?>) -> Content
    @State private var editing: SettingField?

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: Spacing.xxl) {
                    content($editing)
                }
                .pageContent()
            }
            .scrollDismissesKeyboard(.interactively)
            .onChange(of: editing) { _, field in
                guard field != nil else { return }
                Task {
                    // After the keyboard is up: the editor's Save above it.
                    try? await Task.sleep(for: .milliseconds(450))
                    withAnimation(Motion.disclose) { proxy.scrollTo(SettingsEditorAnchor.id, anchor: .bottom) }
                }
            }
        }
        .background(Palette.background)
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
    }
}

/// "Reading your settings…", while `GET /v1/me` has not answered.
struct SettingsLoading: View {
    var body: some View {
        HStack(spacing: Spacing.s) {
            Spinner()
            Text("Reading your settings…")
                .type(.subtitle)
                .foregroundStyle(Palette.textSecondary)
        }
        .frame(maxWidth: .infinity, minHeight: 80)
    }
}

extension Binding where Value == SettingField? {
    /// Whether `field`'s editor is the one open.
    func editing(_ field: SettingField) -> Binding<Bool> {
        Binding<Bool>(
            get: { wrappedValue == field },
            set: { open in
                withAnimation(Motion.disclose) {
                    if open { wrappedValue = field } else if wrappedValue == field { wrappedValue = nil }
                }
            })
    }
}

/// A duration, edited inline in units.
private struct DurationRow: View {
    let label: String
    let field: SettingField
    let secs: Int64
    let units: [DurationUnit]
    let limit: Int
    let state: SettingsState
    @Binding var isEditing: Bool
    let commit: (Int64) -> Void

    var body: some View {
        SettingsEditableRow(
            label: label, value: Formats.duration(secs), saving: state.saving.contains(field),
            error: state.errors[field], isEditing: $isEditing
        ) {
            DurationEditor(
                secs: secs, units: units, range: SettingRanges.text(field, limit: limit),
                commit: { value in
                    commit(value)
                    isEditing = false
                },
                close: { isEditing = false })
        }
    }
}

/// An amount of money, edited inline in dollars.
private struct MoneyRow: View {
    let label: String
    let field: SettingField
    let micros: Int64
    let state: SettingsState
    @Binding var isEditing: Bool
    let commit: (Int64) -> Void

    var body: some View {
        SettingsEditableRow(
            label: label, value: Formats.budget(micros), saving: state.saving.contains(field),
            error: state.errors[field], isEditing: $isEditing
        ) {
            MoneyEditor(
                micros: micros,
                commit: { value in
                    commit(value)
                    isEditing = false
                },
                close: { isEditing = false })
        }
    }
}

// MARK: - Machines

/// How many machines run at once, how long a turn may take, and when an
/// idle machine pauses and shuts down.
struct MachinesPage: View {
    let state: SettingsState
    let actions: SettingsActions

    var body: some View {
        SettingsPageScroll(title: "Machines") { editing in
            if let values = state.values {
                SettingsSection(footer: "Each thread runs on a machine of its own. More threads than this wait for a free machine.") {
                    threadsRow(values)
                }
                SettingsSection(
                    title: "When idle",
                    footer: "A machine idle for the first time pauses; paused for the second, it is shut down and kept in storage. Both wake when you send a message."
                ) {
                    DurationRow(label: "Pause after", field: .idleToWarm, secs: values.idleToWarmSecs,
                                units: [.minutes, .hours], limit: values.maxActiveThreadsLimit, state: state,
                                isEditing: editing.editing(.idleToWarm)) { actions.change(.idleToWarm(secs: $0)) }
                    DurationRow(label: "Shut down after", field: .warmToCold, secs: values.warmToColdSecs,
                                units: [.hours, .days], limit: values.maxActiveThreadsLimit, state: state,
                                isEditing: editing.editing(.warmToCold)) { actions.change(.warmToCold(secs: $0)) }
                }
                SettingsSection(footer: "A turn that runs longer than this is stopped.") {
                    DurationRow(label: "Longest turn", field: .maxTurn, secs: values.maxTurnSecs,
                                units: [.minutes, .hours], limit: values.maxActiveThreadsLimit, state: state,
                                isEditing: editing.editing(.maxTurn)) { actions.change(.maxTurn(secs: $0)) }
                }
            } else {
                SettingsLoading()
            }
        }
    }

    private func threadsRow(_ values: SettingsValues) -> some View {
        VStack(spacing: 0) {
            Stepper(value: Binding(
                get: { values.maxActiveThreads },
                set: { actions.change(.maxActiveThreads($0)) }
            ), in: 1...max(1, values.maxActiveThreadsLimit)) {
                HStack(spacing: Spacing.s) {
                    RowLabel("Running at once")
                    Spacer(minLength: Spacing.xs)
                    if state.saving.contains(.maxActiveThreads) { Spinner(.mini) }
                    Text("\(values.maxActiveThreads)")
                        .type(.mono)
                        .foregroundStyle(Palette.textSecondary)
                        .contentTransition(.numericText())
                }
            }
            .listRow()
            SettingsMessage(
                text: state.errors[.maxActiveThreads]
                    ?? SettingRanges.text(.maxActiveThreads, limit: values.maxActiveThreadsLimit),
                isError: state.errors[.maxActiveThreads] != nil)
        }
    }
}

// MARK: - Spending

/// This month's spend, and the budgets that stop a turn.
struct SpendingPage: View {
    let state: SettingsState
    let actions: SettingsActions

    var body: some View {
        SettingsPageScroll(title: "Spending") { editing in
            SettingsSection(title: "This month") {
                SettingsLinkRow(
                    label: state.usage.period.isEmpty ? "Usage" : state.usage.period,
                    detail: state.usage.total?.cost, systemImage: "chart.bar", value: SettingsPage.usage)
            }
            if let values = state.values {
                SettingsSection(
                    title: "Budgets",
                    footer: "Checked before each model call: past a budget, the turn stops. Calls already running can take spend a little past it. Model calls on your own API keys count; calls on a ChatGPT plan cost nothing here. Storage counts toward the monthly budget only."
                ) {
                    MoneyRow(label: "Per thread", field: .threadBudget, micros: values.threadBudgetMicros,
                             state: state, isEditing: editing.editing(.threadBudget)) {
                        actions.change(.threadBudget(micros: $0))
                    }
                    MoneyRow(label: "Per month", field: .monthlyBudget, micros: values.monthlyBudgetMicros,
                             state: state, isEditing: editing.editing(.monthlyBudget)) {
                        actions.change(.monthlyBudget(micros: $0))
                    }
                }
            } else {
                SettingsLoading()
            }
        }
        .onAppear(perform: actions.refreshUsage)
    }
}

// MARK: - Notifications

struct NotificationsPage: View {
    let state: SettingsState
    let actions: SettingsActions

    var body: some View {
        SettingsPageScroll(title: "Notifications") { _ in
            SettingsSection(footer: permissionFooter) {
                permissionRow
            }
            if let values = state.values {
                SettingsSection(title: "Tell me when", footer: "These apply to every device you sign in on.") {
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
            } else {
                SettingsLoading()
            }
        }
        .onAppear(perform: actions.refreshNotifications)
    }

    private var permissionFooter: String? {
        switch state.notifications {
        case .denied: "Notifications are off for Nanode in the system's settings, so none arrive on this phone."
        case .notAsked: "Nanode asks to notify you when you first send a message."
        default: nil
        }
    }

    @ViewBuilder
    private var permissionRow: some View {
        HStack {
            RowLabel("On this phone")
            Spacer()
            switch state.notifications {
            case .allowed:
                RowLabel("Allowed", color: Palette.textSecondary)
            case .denied:
                Button("Open Settings") {
                    if let url = URL(string: UIApplication.openNotificationSettingsURLString) {
                        UIApplication.shared.open(url)
                    }
                }
                .buttonStyle(.action(.secondary, size: .small))
            case .notAsked:
                Button("Allow", action: actions.requestNotifications)
                    .buttonStyle(.action(.secondary, size: .small))
            case .unknown:
                Spinner(.mini)
            }
        }
        .listRow()
    }
}

// MARK: - Plugins

/// The services the agent can work with on the user's behalf. GitHub is
/// the first; others join this list as Nanode learns them.
struct PluginsPage: View {
    let github: GitHubState
    let refresh: () -> Void

    var body: some View {
        SettingsPageScroll(title: "Plugins") { _ in
            SettingsSection(footer: "Plugins let the agent work with your accounts on other services. Each is linked by you and can be unlinked at any time.") {
                SettingsLinkRow(label: "GitHub", detail: detail, systemImage: "arrow.triangle.branch",
                                value: SettingsPage.github)
            }
        }
        .onAppear(perform: refresh)
    }

    private var detail: String? {
        if let login = github.login {
            return "@\(login) · \(github.repoCount) \(github.repoCount == 1 ? "repository" : "repositories")"
        }
        return github.known ? "Not linked" : nil
    }
}

// MARK: - Password and security

/// The sign-in (the email, the server, the password), where credentials
/// are kept, and deleting the account.
struct SecurityPage: View {
    let email: String
    let server: String
    let actions: SettingsActions
    @State private var changing = false

    var body: some View {
        SettingsPageScroll(title: "Password and security") { _ in
            SettingsSection(title: "Sign-in") {
                SettingsValueRow(label: "Email", value: email)
                SettingsValueRow(label: "Server", value: server, mono: true)
                SettingsButtonRow(label: "Change password", systemImage: "key.horizontal") { changing = true }
            }
            SettingsSection(
                title: "Where your keys are",
                footer: "Model keys, ChatGPT sign-ins and secrets are stored encrypted on your server. Model keys and sign-ins never enter a machine: the server adds them to each model call. Secrets are given to the agent, which can read them."
            ) {
                SettingsLinkRow(label: "Models", systemImage: "cpu", value: SettingsPage.models)
                SettingsLinkRow(label: "Secrets", systemImage: "key", value: SettingsPage.secrets)
            }
            SettingsSection(title: "Danger zone") {
                SettingsLinkRow(label: "Delete account", systemImage: "trash", destructive: true,
                                value: SettingsPage.deleteAccount)
            }
        }
        .sheet(isPresented: $changing) {
            ChangePasswordSheet(change: actions.changePassword)
        }
    }
}

/// The current password, then the new one twice.
private struct ChangePasswordSheet: View {
    let change: (_ old: String, _ new: String) async -> String?
    @State private var old = ""
    @State private var new = ""
    @State private var again = ""
    @State private var saving = false
    @State private var error: String?
    @FocusState private var focused: Field?
    @Environment(\.dismiss) private var dismiss

    private enum Field { case old, new, again }

    private var mismatch: Bool { !again.isEmpty && again != new }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: Spacing.xl) {
                    field("Current password", text: $old, field: .old, content: .password)
                    VStack(alignment: .leading, spacing: Spacing.s) {
                        field("New password", text: $new, field: .new, content: .newPassword)
                        field("New password again", text: $again, field: .again, content: .newPassword)
                        if mismatch {
                            SettingsMessage(text: "The two new passwords differ.")
                        } else {
                            Text("At least 8 characters. Other devices stay signed in.").cardCaption()
                        }
                    }
                    if let error { SettingsMessage(text: error) }
                    Button {
                        submit()
                    } label: {
                        BusyLabel("Change password", busy: saving)
                    }
                    .buttonStyle(.action(.primary, size: .large))
                    .disabled(saving || old.isEmpty || new.count < 8 || again != new)
                }
                .pageContent()
            }
            .scrollDismissesKeyboard(.interactively)
            .background(Palette.background)
            .navigationTitle("Change password")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button(role: .close) { dismiss() }
                }
            }
        }
        .appSheet()
        .interactiveDismissDisabled(saving)
        .onAppear { focused = .old }
    }

    private func field(_ label: String, text: Binding<String>, field: Field, content: UITextContentType) -> some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            SectionLabel(label).padding(.horizontal, Layout.cardPadding)
            SecureField("", text: text)
                .textContentType(content)
                .type(.rowTitle, weight: .regular)
                .focused($focused, equals: field)
                .inputField()
                .disabled(saving)
                .accessibilityLabel(label)
        }
    }

    private func submit() {
        guard !saving else { return }
        saving = true
        error = nil
        Task {
            let problem = await change(old, new)
            saving = false
            if let problem {
                error = problem
            } else {
                dismiss()
            }
        }
    }
}
