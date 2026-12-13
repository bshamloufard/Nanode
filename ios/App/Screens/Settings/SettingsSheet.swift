import NanodeProto
import SwiftUI
import UIKit

/// Settings, as a full-height sheet. Its first page is an index: who is
/// signed in; the model providers, each with its own mark and what runs
/// it; then the agent and the account. Each row says where it stands and
/// opens a page of its own. Every change on those pages is sent alone and
/// shows at once; a refusal puts the old value back and says why.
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
                    SettingsSection(title: "Models", footer: "Your plan runs first. Your API key takes over while the plan is used up.") {
                        ForEach(providers, id: \.self) { id in
                            let provider = state.modelAccounts.providers.first { $0.id == id }
                            SettingsLinkRow(label: ProviderCopy.name(id),
                                            detail: provider.map(ProviderCopy.summary),
                                            flag: provider.flatMap(ProviderCopy.attention),
                                            provider: id, value: SettingsPage.provider(id))
                        }
                    }
                    SettingsSection(title: "Agent") {
                        DefaultModelRow(state: state, actions: actions)
                        SettingsLinkRow(label: "Machines", detail: machinesDetail, value: SettingsPage.machines)
                        SettingsLinkRow(label: "Secrets", detail: secretsDetail, value: SettingsPage.secrets)
                        SettingsLinkRow(label: "Connections", detail: connectionsDetail,
                                        value: SettingsPage.connections)
                    }
                    SettingsSection(title: "Account") {
                        SettingsLinkRow(label: "Usage", detail: state.usage.total?.cost, value: SettingsPage.usage)
                        SettingsLinkRow(label: "Notifications", detail: notificationsDetail,
                                        value: SettingsPage.notifications)
                        SettingsLinkRow(label: "Password and security", value: SettingsPage.security)
                    }
                    Button("Sign out") { confirmSignOut = true }
                        .buttonStyle(.action(.secondary, size: .large))
                    BrandFooter(version: state.version)
                }
                .pageContent()
                .animation(Motion.disclose, value: state.modelAccounts)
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
        .onAppear(perform: actions.modelAccounts.load)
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
        case .provider(let id): ProviderPage(id: id, state: state, actions: actions)
        case .machines: MachinesPage(state: state, actions: actions)
        case .secrets: SecretsPage(state: state.secrets, actions: actions.secrets)
        case .connections: ConnectionsPage(github: state.github, refresh: actions.github.refresh)
        case .github: GitHubPage(state: state.github, actions: actions.github)
        case .usage: UsagePage(state: state, actions: actions)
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
        case .github: [.connections, .github]
        case .deleteAccount: [.security, .deleteAccount]
        default: [page]
        }
    }

    // MARK: Where each area stands

    /// The providers in the server's order; both known ones until it answers.
    private var providers: [ModelProvider] {
        let listed = state.modelAccounts.providers.map(\.id)
        return listed.isEmpty ? ModelProvider.known : listed
    }

    private var machinesDetail: String? {
        state.values.map { "\($0.maxActiveThreads) at once" }
    }

    private var secretsDetail: String? {
        state.secrets.loaded ? "\(state.secrets.secrets.count)" : nil
    }

    private var connectionsDetail: String? {
        if state.github.login != nil { return "GitHub" }
        return state.github.known ? "None" : nil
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
