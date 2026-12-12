import SwiftUI
import UIKit

/// Settings, as a full-height sheet. Its first page is an index: who is
/// signed in, then one row per area, each saying where it stands, each
/// opening a page of its own. Every change on those pages is sent alone
/// and shows at once; a refusal puts the old value back and says why.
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
    @State private var confirmSignOut = false
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        NavigationStack(path: $path) {
            ScrollView {
                VStack(alignment: .leading, spacing: Spacing.xxl) {
                    ProfileCard(email: state.email, server: state.server)
                    SettingsSection(title: "Agent") {
                        SettingsLinkRow(label: "Models", detail: modelsDetail, systemImage: "cpu",
                                        value: SettingsPage.models)
                        SettingsLinkRow(label: "Machines", detail: machinesDetail, systemImage: "desktopcomputer",
                                        value: SettingsPage.machines)
                        SettingsLinkRow(label: "Secrets", detail: secretsDetail, systemImage: "key",
                                        value: SettingsPage.secrets)
                        SettingsLinkRow(label: "Plugins", detail: pluginsDetail, systemImage: "puzzlepiece.extension",
                                        value: SettingsPage.plugins)
                    }
                    SettingsSection(title: "Account") {
                        SettingsLinkRow(label: "Spending", detail: state.usage.total?.cost, systemImage: "chart.bar",
                                        value: SettingsPage.spending)
                        SettingsLinkRow(label: "Notifications", detail: notificationsDetail, systemImage: "bell",
                                        value: SettingsPage.notifications)
                        SettingsLinkRow(label: "Password and security", systemImage: "lock",
                                        value: SettingsPage.security)
                    }
                    Button("Sign out") { confirmSignOut = true }
                        .buttonStyle(.action(.secondary, size: .large))
                    BrandFooter(version: state.version)
                }
                .pageContent()
            }
            .background(Palette.background)
            .navigationTitle("Settings")
            .navigationBarTitleDisplayMode(.large)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button(role: .close) { dismiss() }
                }
            }
            .navigationDestination(for: SettingsPage.self, destination: page)
        }
        .appSheet()
        .task {
            // Opened for one page (the new-thread screen's "Link GitHub"):
            // pushed once the sheet is up, so Back leads to Settings.
            guard let startPage, !startedOn else { return }
            startedOn = true
            try? await Task.sleep(for: .milliseconds(300))
            path = Self.path(to: startPage)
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

    @ViewBuilder
    private func page(_ page: SettingsPage) -> some View {
        switch page {
        case .models: ModelsPage(state: state, actions: actions)
        case .machines: MachinesPage(state: state, actions: actions)
        case .secrets: SecretsPage(state: state.secrets, actions: actions.secrets)
        case .plugins: PluginsPage(github: state.github, refresh: actions.github.refresh)
        case .github: GitHubPage(state: state.github, actions: actions.github)
        case .spending: SpendingPage(state: state, actions: actions)
        case .usage: UsagePage(state: state.usage, refresh: actions.refreshUsage)
        case .notifications: NotificationsPage(state: state, actions: actions)
        case .security: SecurityPage(email: state.email, server: state.server, actions: actions)
        case .deleteAccount:
            DeleteAccountPage(email: state.email, deletesSignIn: state.values?.deletesSignIn,
                              delete: actions.deleteAccount)
        }
    }

    /// The pages pushed to reach `page`, so Back walks out the way a tap in.
    static func path(to page: SettingsPage) -> [SettingsPage] {
        switch page {
        case .github: [.plugins, .github]
        case .usage: [.spending, .usage]
        case .deleteAccount: [.security, .deleteAccount]
        default: [page]
        }
    }

    // MARK: Where each area stands

    private var modelsDetail: String? {
        if state.values == nil { return nil }
        return state.defaultModelName ?? "Not set up"
    }

    private var machinesDetail: String? {
        state.values.map { "\($0.maxActiveThreads) at once" }
    }

    private var secretsDetail: String? {
        state.secrets.loaded ? "\(state.secrets.secrets.count)" : nil
    }

    private var pluginsDetail: String? {
        if let login = state.github.login { return "@\(login)" }
        return state.github.known ? "None linked" : nil
    }

    private var notificationsDetail: String? {
        switch state.notifications {
        case .allowed: "On"
        case .denied: "Off on this phone"
        case .notAsked: "Not asked yet"
        case .unknown: nil
        }
    }
}

/// Who is signed in, and to which server, at the top of Settings.
private struct ProfileCard: View {
    let email: String
    let server: String

    var body: some View {
        HStack(spacing: Spacing.m) {
            Text(initial)
                .type(.headline, weight: .semibold)
                .foregroundStyle(Palette.textStrong)
                .frame(width: Layout.fieldHeight, height: Layout.fieldHeight)
                .background(Palette.raised, in: .circle)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                Text(email)
                    .type(.headline, weight: .semibold)
                    .foregroundStyle(Palette.text)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Text(host)
                    .type(.subtitle)
                    .foregroundStyle(Palette.textTertiary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            Spacer(minLength: 0)
        }
        .card(padding: Layout.cardPadding)
        .accessibilityElement(children: .combine)
        .accessibilityLabel("Signed in as \(email), on \(host)")
    }

    private var initial: String {
        email.first.map { String($0).uppercased() } ?? "?"
    }

    /// The server's host: the whole address is on Password and security.
    private var host: String {
        URL(string: server)?.host() ?? server
    }
}
