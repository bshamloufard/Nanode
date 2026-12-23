import NanodeProto
import SwiftUI

/// Settings, on glass. The first page is an index: who is signed in; the
/// model providers, each with its own mark and what runs it; then the agent
/// and the account. Each row says where it stands and opens a page of its
/// own, which takes the index's place: a push would draw the two through
/// each other. Every change on those pages is sent alone and
/// shows at once; a refusal puts the old value back and says why.
struct SettingsSheet: View {
    let state: SettingsState
    let actions: SettingsActions
    let signOut: () -> Void
    /// The pages opened, the last one on show.
    @State private var path: [SettingsPage]
    /// Where the index was left for a page.
    @State private var place = ScrollPosition()
    @State private var confirmSignOut = false
    @Environment(\.scenePhase) private var scenePhase

    /// `startPage` is the page to open on (a model the user cannot run yet).
    init(state: SettingsState, actions: SettingsActions, signOut: @escaping () -> Void, startPage: SettingsPage? = nil) {
        self.state = state
        self.actions = actions
        self.signOut = signOut
        _path = State(initialValue: startPage.map(Self.path) ?? [])
    }

    var body: some View {
        NavigationStack {
            ZStack {
                if let page = path.last {
                    self.page(page)
                        .toolbar {
                            ToolbarItem(placement: .topBarLeading) {
                                Button("Back", systemImage: "chevron.left", action: goBack)
                            }
                        }
                        .accessibilityAction(.escape, goBack)
                        .simultaneousGesture(swipeBack)
                        .id(page)
                        .transition(.words)
                } else {
                    index.transition(.words)
                }
            }
            .animation(Motion.swapIn, value: path)
            .leaves()
        }
        .environment(\.settingsPath, $path)
        .onChange(of: path) { AccessibilityNotification.ScreenChanged().post() }
        .onAppear(perform: actions.modelAccounts.load)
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

    private func goBack() { path.removeLast() }

    /// From the screen's left edge, as everywhere on the phone.
    private var swipeBack: some Gesture {
        DragGesture(minimumDistance: Spacing.m, coordinateSpace: .global).onEnded { drag in
            let (across, down) = (drag.translation.width, abs(drag.translation.height))
            if drag.startLocation.x < Layout.edge, across > 60, across > down { goBack() }
        }
    }

    private var index: some View {
        SettingsPageScroll(title: "Settings") { _ in
            let host = URL(string: state.server)?.host() ?? state.server
            SettingsHeading(title: state.email, detail: host)
                .accessibilityLabel("Signed in as \(state.email), on \(host)")
            Group {
                SettingsSection(title: "Models", footer: "Your plan runs first. Your API key takes over while the plan is used up.") {
                    ForEach(providers, id: \.self) { id in
                        let provider = state.modelAccounts.providers.first { $0.id == id }
                        SettingsLinkRow(label: ProviderCopy.name(id), detail: provider.map(ProviderCopy.summary),
                                        flag: provider.flatMap(ProviderCopy.attention), provider: id, page: .provider(id))
                    }
                }
                SettingsSection(title: "Agent") {
                    DefaultModelRow(state: state, actions: actions)
                    SettingsLinkRow(label: "Machines", detail: machinesDetail, page: .machines)
                    SettingsLinkRow(label: "Secrets", detail: secretsDetail, page: .secrets)
                    SettingsLinkRow(label: "GitHub", detail: state.github.login.map { "@\($0)" }, page: .github)
                        .accessibilityIdentifier("settings.github")
                }
                SettingsSection(title: "Account") {
                    SettingsLinkRow(label: "Usage", detail: state.usage.total?.cost, page: .usage)
                    SettingsLinkRow(label: "Notifications", detail: notificationsDetail, page: .notifications)
                    SettingsLinkRow(label: "Password and security", page: .security)
                }
            }
            .animation(Motion.disclose, value: state.modelAccounts)
            Button("Sign out") { confirmSignOut = true }
                .buttonStyle(.action(.secondary, size: .large))
            BrandFooter(version: state.version)
        }
        .scrollPosition($place)
    }

    @ViewBuilder
    private func page(_ page: SettingsPage) -> some View {
        switch page {
        case .provider(let id): ProviderPage(id: id, state: state, actions: actions)
        case .machines: MachinesPage(state: state, actions: actions)
        case .secrets: SecretsPage(state: state.secrets, actions: actions.secrets)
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

    private var notificationsDetail: String? {
        switch state.notifications {
        case .allowed: "On"
        case .denied: "Off on this phone"
        case .notAsked: "Not asked yet"
        case .unknown: nil
        }
    }
}

extension EnvironmentValues {
    /// The pages of settings that are open: a row adds its own.
    @Entry var settingsPath: Binding<[SettingsPage]> = .constant([])
}
