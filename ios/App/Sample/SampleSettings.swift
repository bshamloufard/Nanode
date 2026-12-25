import Foundation
import NanodeProto

/// The demo's settings, GitHub, secrets and workspace: sample values
/// changed in memory, no network.
enum SampleSettings {
    static func state(email: String, server: String, version: String) -> SettingsState {
        var state = SettingsState(email: email, server: server, version: version)
        state.values = SettingsValues(
            idleToWarmSecs: 300, warmToColdSecs: 259_200, maxActiveThreads: 3, maxActiveThreadsLimit: 5,
            maxTurnSecs: 7_200, threadBudgetMicros: 5_000_000, monthlyBudgetMicros: 40_000_000,
            defaultModelID: "claude-opus-5-5",
            notifyTurnDone: true, notifyNeedsInput: true, notifyArtifact: false, deletesSignIn: false)
        state.models = SampleData.models + openAIModels
        state.modelAccounts = ModelAccountsState(providers: providers, known: true)
        if DemoLaunch.scene == "models-plan" {
            // Both plans used up: Claude's with the user's key running
            // meanwhile, ChatGPT's with no key, so its threads wait.
            state.modelAccounts.providers[0].plan?.status = .limited
            state.modelAccounts.providers[0].plan?.resets = "Resets at 3:45 PM"
            state.modelAccounts.providers[1].plan = PlanState(
                kind: .chatgpt, status: .limited, label: "you@northwind.dev", name: "ChatGPT Plus",
                connected: "Connected 5 days ago", resets: "Resets tomorrow at 9:10 AM")
        }
        state.notifications = .allowed
        state.usage = UsageState(
            period: "December 2026",
            total: UsageFigures(
                cost: "$18.40", modelCost: "$15.92", machineCost: "$2.48", tokens: "4.1M tokens",
                machineTime: "6h 12m", stored: "2.3 GB"),
            threads: [
                ThreadUsageRow(
                    id: "stripe", title: "Stripe webhook retries",
                    figures: UsageFigures(
                        cost: "$7.10", modelCost: "$6.20", machineCost: "$0.90", tokens: "1.6M tokens",
                        machineTime: "2h 4m", stored: "640 MB")),
                ThreadUsageRow(
                    id: "node22", title: "Upgrade to Node 22",
                    figures: UsageFigures(
                        cost: "$5.32", modelCost: "$4.70", machineCost: "$0.62", tokens: "1.2M tokens",
                        machineTime: "1h 40m", stored: "820 MB")),
                ThreadUsageRow(
                    id: "ratelimit", title: "Rate-limit the login route",
                    figures: UsageFigures(
                        cost: "$2.86", modelCost: "$2.40", machineCost: "$0.46", tokens: "610K tokens",
                        machineTime: "58m", stored: "410 MB")),
            ])
        state.github = GitHubState(login: "maya-chen", installations: installations, known: true)
        state.secrets = SecretsState(
            secrets: [
                SecretRowState(name: "OPENAI_API_KEY", updated: "Updated 3 days ago"),
                SecretRowState(name: "SENTRY_DSN", updated: "Updated 2 weeks ago"),
                SecretRowState(name: "STRIPE_TEST_KEY", updated: "Updated just now"),
            ], loaded: true)
        return state
    }

    /// OpenAI's models in the demo: not runnable until OpenAI is connected.
    static let openAIModels: [ModelChoice] = [
        ModelChoice(
            id: "gpt-6.2-sol", name: "GPT-6.2 Sol", description: "OpenAI's model for coding",
            efforts: ["low", "medium", "high"], defaultEffort: "medium", featured: false,
            provider: .openai, available: false)
    ]

    /// Anthropic on the user's Claude plan, with their key behind it;
    /// OpenAI not connected, with ChatGPT sign-in turned on.
    static let providers: [ProviderState] = [
        ProviderState(
            id: .anthropic, name: "Anthropic", methods: [.claudePlan, .apiKey],
            plan: PlanState(kind: .claudePlan, status: .ok, connected: "Connected 2 days ago"),
            key: KeyState(label: "sk-ant-api03…x7Qa", connected: "Connected 3 days ago", needsSignIn: false)),
        ProviderState(id: .openai, name: "OpenAI", methods: [.chatgpt, .apiKey]),
    ]

    static let installations: [GitHubInstallationState] = [
        GitHubInstallationState(
            id: "1", account: "northwind", repos: SampleData.repos.filter { $0.owner == "northwind" }),
        GitHubInstallationState(
            id: "2", account: "maya-chen",
            repos: [
                RepoChoice(owner: "maya-chen", name: "dotfiles", defaultBranch: "main")
            ]),
    ]

    // MARK: Workspace

    static func listing(_ path: String) -> WorkspaceListing? {
        switch path {
        case "":
            return .directory(
                entries: [
                    WorkspaceEntry(name: "checkout-web", kind: .directory)
                ], truncated: false)
        case "checkout-web":
            return .directory(
                entries: [
                    WorkspaceEntry(name: ".github", kind: .directory),
                    WorkspaceEntry(name: "e2e", kind: .directory),
                    WorkspaceEntry(name: "node_modules", kind: .symlink),
                    WorkspaceEntry(name: "index.html", kind: .file, size: "3 KB"),
                    WorkspaceEntry(name: "load_test.py", kind: .file, size: "5 KB"),
                    WorkspaceEntry(name: "package.json", kind: .file, size: "2 KB"),
                    WorkspaceEntry(name: "README.md", kind: .file, size: "4 KB"),
                    WorkspaceEntry(name: "src", kind: .directory),
                    WorkspaceEntry(name: "logo.png", kind: .file, size: "18 KB"),
                ], truncated: false)
        case "checkout-web/src", "checkout-web/e2e", "checkout-web/.github":
            return .directory(
                entries: [
                    WorkspaceEntry(name: "cart", kind: .directory),
                    WorkspaceEntry(name: "index.ts", kind: .file, size: "1 KB"),
                ], truncated: false)
        case "checkout-web/logo.png":
            return .file(path: path, size: "18 KB", text: nil, truncated: false)
        case "checkout-web/index.html":
            return .file(path: path, size: "3 KB", text: SampleCode.html, truncated: false)
        case "checkout-web/load_test.py":
            return .file(path: path, size: "5 KB", text: SampleCode.python, truncated: false)
        case let p where p.hasSuffix(".md") || p.hasSuffix(".ts") || p.hasSuffix(".json"):
            return .file(path: path, size: "4 KB", text: SampleArtifacts.loadTest, truncated: false)
        default:
            return nil
        }
    }
}

extension DemoAppModel {
    var settingsActions: SettingsActions {
        SettingsActions(
            change: { [weak self] change in self?.demoChange(change) },
            refreshUsage: {},
            requestNotifications: { [weak self] in self?.settings.notifications = .allowed },
            refreshNotifications: {},
            github: GitHubActions(
                refresh: {},
                link: { [weak self] _ in self?.demoLink() },
                submitCode: { _ in },
                cancelLink: { [weak self] in self?.settings.github.linking = GitHubLinkingState() },
                unlink: { [weak self] in
                    self?.settings.github = GitHubState(known: true)
                    self?.newThread.githubLinked = false
                    self?.newThread.repos = []
                    self?.toast = ToastState(text: "GitHub is unlinked")
                }
            ),
            secrets: SecretsActions(
                load: {},
                save: { [weak self] name, _ in
                    try? await Task.sleep(for: .milliseconds(500))
                    if let problem = AccountController.nameProblem(name) { return problem }
                    guard let self else { return nil }
                    self.settings.secrets.secrets.removeAll { $0.name == name }
                    self.settings.secrets.secrets.append(SecretRowState(name: name, updated: "Updated just now"))
                    self.settings.secrets.secrets.sort { $0.name < $1.name }
                    return nil
                },
                delete: { [weak self] name in self?.settings.secrets.secrets.removeAll { $0.name == name } }
            ),
            modelAccounts: ModelAccountActions(
                load: {},
                saveKey: { [weak self] provider, key in
                    // Long enough to try to leave meanwhile.
                    try? await Task.sleep(for: .seconds(3))
                    guard let self else { return nil }
                    if key.count < 20 {
                        return "\(ProviderCopy.name(provider)) didn't accept that key. Check it and paste it again."
                    }
                    self.demoKey(
                        provider,
                        KeyState(
                            label: String(key.prefix(10)) + "…" + String(key.suffix(4)),
                            connected: "Connected just now",
                            needsSignIn: false))
                    return nil
                },
                signInWithChatGPT: { [weak self] in self?.demoChatGPT() },
                cancelChatGPT: { [weak self] in self?.settings.modelAccounts.chatgpt = ChatGPTSignInState() },
                removeKey: { [weak self] provider in
                    self?.demoKey(provider, nil)
                    self?.toast = ToastState(text: "Your \(ProviderCopy.name(provider)) key is removed")
                },
                removePlan: { [weak self] provider in
                    self?.demoPlan(provider, nil)
                    self?.toast = ToastState(
                        text: provider == .openai
                            ? "Your ChatGPT plan is disconnected" : "Your Claude plan is disconnected")
                },
                saveClaudePlan: { [weak self] token in
                    try? await Task.sleep(for: .seconds(1))
                    guard let self else { return nil }
                    if !token.hasPrefix("sk-ant-oat") {
                        return "That is not what claude setup-token prints. It starts with sk-ant-oat."
                    }
                    self.demoPlan(
                        .anthropic, PlanState(kind: .claudePlan, status: .ok, connected: "Connected just now"))
                    return nil
                }
            ),
            changePassword: { old, new in
                try? await Task.sleep(for: .seconds(1))
                return old == new ? "Pick a password you haven't used here." : nil
            },
            deleteAccount: { [weak self] in
                try? await Task.sleep(for: .seconds(1))
                guard let self else { return nil }
                self.session = .signedOut(SignInState(server: .empty, lastEmail: self.settings.email))
                self.toast = ToastState(text: "Your account is being deleted")
                return nil
            }
        )
    }

    var workspaceActions: WorkspaceActions {
        WorkspaceActions(
            list: { _, path in
                try? await Task.sleep(for: .milliseconds(350))
                if let listing = SampleSettings.listing(path) { return .success(listing) }
                return .failure(.notFound)
            },
            diff: { [weak self] id in
                try? await Task.sleep(for: .seconds(1.2))
                return .success(self?.diff(of: id) ?? [])
            }
        )
    }

    private func demoChange(_ change: SettingChange) {
        guard var values = settings.values else { return }
        let limits = (values.maxActiveThreadsLimit)
        let field = change.field
        func out(_ inRange: Bool) -> Bool {
            if inRange { settings.errors[field] = nil; return false }
            settings.errors[field] = SettingRanges.text(field, limit: limits)
            return true
        }
        switch change {
        case .idleToWarm(let v): if out(SettingRanges.idleToWarm.contains(v)) { return }; values.idleToWarmSecs = v
        case .warmToCold(let v): if out(SettingRanges.warmToCold.contains(v)) { return }; values.warmToColdSecs = v
        case .maxTurn(let v): if out(SettingRanges.maxTurn.contains(v)) { return }; values.maxTurnSecs = v
        case .maxActiveThreads(let v): if out((1...limits).contains(v)) { return }; values.maxActiveThreads = v
        case .threadBudget(let v): values.threadBudgetMicros = v
        case .monthlyBudget(let v):
            values.monthlyBudgetMicros = v
            sidebar.budgetFraction = v > 0 ? min(1, 18.40 / (Double(v) / 1_000_000)) : nil
        case .defaultModel(let id):
            values.defaultModelID = id
            newThread.defaultModelID = id
        case .notifyTurnDone(let v): values.notifyTurnDone = v
        case .notifyNeedsInput(let v): values.notifyNeedsInput = v
        case .notifyArtifact(let v): values.notifyArtifact = v
        }
        settings.values = values
    }

    private func demoKey(_ provider: ModelProvider, _ key: KeyState?) {
        guard let i = settings.modelAccounts.providers.firstIndex(where: { $0.id == provider }) else { return }
        settings.modelAccounts.providers[i].key = key
        demoModels(provider)
    }

    private func demoPlan(_ provider: ModelProvider, _ plan: PlanState?) {
        guard let i = settings.modelAccounts.providers.firstIndex(where: { $0.id == provider }) else { return }
        settings.modelAccounts.providers[i].plan = plan
        demoModels(provider)
    }

    /// A provider's models run when it has a plan or a key.
    private func demoModels(_ provider: ModelProvider) {
        guard let p = settings.modelAccounts.providers.first(where: { $0.id == provider }) else { return }
        for j in settings.models.indices where settings.models[j].provider == provider {
            settings.models[j].available = p.plan != nil || p.key != nil
        }
    }

    private func demoChatGPT() {
        settings.modelAccounts.chatgpt = ChatGPTSignInState(phase: .starting)
        Task {
            try? await Task.sleep(for: .milliseconds(600))
            settings.modelAccounts.chatgpt = ChatGPTSignInState(phase: .browser)
            try? await Task.sleep(for: .seconds(2))
            guard settings.modelAccounts.chatgpt.phase == .browser else { return }
            settings.modelAccounts.chatgpt = ChatGPTSignInState(phase: .finishing)
            try? await Task.sleep(for: .milliseconds(800))
            settings.modelAccounts.chatgpt = ChatGPTSignInState()
            demoPlan(
                .openai,
                PlanState(
                    kind: .chatgpt, status: .ok, label: settings.email, name: "ChatGPT Plus",
                    connected: "Connected just now"))
            toast = ToastState(text: "ChatGPT is connected")
        }
    }

    private func demoLink() {
        settings.github.linking = GitHubLinkingState(phase: .starting)
        Task {
            try? await Task.sleep(for: .milliseconds(700))
            settings.github.linking = GitHubLinkingState(phase: .sending)
            try? await Task.sleep(for: .milliseconds(700))
            settings.github = GitHubState(login: "maya-chen", installations: SampleSettings.installations, known: true)
            newThread.githubLinked = true
            newThread.repos = SampleData.repos
            toast = ToastState(text: "GitHub is linked")
        }
    }
}
