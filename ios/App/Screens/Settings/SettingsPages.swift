import SwiftUI
import UIKit

// The pages of Settings that hold the account's settings: machines,
// notifications, connections, password and security. A model provider
// (ProviderPage) and usage (UsagePage) have files of their own.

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
struct MoneyRow: View {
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

// MARK: - Connections

/// The services the agent can work with on the user's behalf. GitHub is
/// the first; Notion, Linear and others join this list as Nanode learns them.
struct ConnectionsPage: View {
    let github: GitHubState
    let refresh: () -> Void

    var body: some View {
        SettingsPageScroll(title: "Connections") { _ in
            SettingsSection(footer: "The agent works with these accounts for you. You link each one, and can unlink it at any time.") {
                SettingsLinkRow(label: "GitHub", detail: detail, value: SettingsPage.github)
            }
        }
        .onAppear(perform: refresh)
    }

    private var detail: String? {
        if let login = github.login { return "@\(login)" }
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
            SettingsSection(
                title: "Sign-in",
                footer: "Model keys, plan sign-ins and secrets are stored encrypted on your server. Keys and ChatGPT sign-ins never enter a machine; secrets are given to the agent, which can read them."
            ) {
                SettingsValueRow(label: "Email", value: email)
                SettingsValueRow(label: "Server", value: server, mono: true)
                SettingsButtonRow(label: "Change password") { changing = true }
            }
            SettingsSection {
                SettingsLinkRow(label: "Delete account", destructive: true, value: SettingsPage.deleteAccount)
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
