import Foundation
import NanodeClient
import NanodeProto
import UIKit
import UserNotifications

/// The account outside the threads: `GET /v1/me` and its settings, the
/// models, this month's usage, GitHub's repositories and linking, and the
/// secrets. Publishes the settings sheet's state; the sidebar's spend and
/// the new-thread screen read `me`, `models` and `repos` from here.
@MainActor
final class AccountController {
    /// The sheet's state changed.
    var onChange: (SettingsState) -> Void = { _ in }
    /// `me`, the models, the repositories or the spend changed.
    var onListsChanged: () -> Void = {}
    var onMessage: (String) -> Void = { _ in }
    /// 409 `account_deleting` on a route: the session is over.
    var onAccountGone: () -> Void = {}

    private(set) var state: SettingsState {
        didSet { if state != oldValue { onChange(state) } }
    }

    /// The server's answer, without changes still on their way.
    private var confirmed: Me?
    /// Changes sent and not yet answered, by setting; shown over `confirmed`.
    private var pending: [SettingField: (token: UUID, change: SettingChange)] = [:]
    private(set) var models: [ModelInfo] = []
    private(set) var repos: GitHubRepos?
    private(set) var loadingRepos = false
    private var usage: UsageReport?
    private var secrets: [SecretInfo]?
    private var providers: [ProviderAccount]?
    /// Providers with a key check or a disconnect on its way.
    private var busyProviders: Set<ModelProvider> = []
    private var api: APIClient?
    let linker = GitHubLinker()
    let chatgpt = ChatGPTSignIn()

    init(email: String, server: String, version: String) {
        state = SettingsState(email: email, server: server, version: version)
        linker.onChange = { [weak self] linking in self?.state.github.linking = linking }
        linker.onLinked = { [weak self] in
            self?.onMessage("GitHub is linked")
            self?.refreshRepos()
        }
        linker.onRefused = { [weak self] error in self?.refused(error) }
        chatgpt.onChange = { [weak self] signIn in self?.state.modelAccounts.chatgpt = signIn }
        chatgpt.onConnected = { [weak self] account in
            self?.onMessage("ChatGPT is connected")
            self?.connected(account)
        }
        chatgpt.onRefused = { [weak self] error in self?.refused(error) }
    }

    // MARK: Session

    func attach(api: APIClient?, email: String, server: String, version: String) {
        self.api = api
        linker.attach(api: api)
        chatgpt.attach(api: api)
        confirmed = nil
        pending = [:]
        models = []
        repos = nil
        usage = nil
        secrets = nil
        providers = nil
        busyProviders = []
        loadingRepos = false
        state = SettingsState(email: email, server: server, version: version)
        guard let api else { return }
        confirmed = api.cachedMe()
        models = api.cachedModels() ?? []
        repos = api.cachedGitHubRepos()
        usage = api.cachedUsage()
        providers = api.cachedModelAccounts()
        publish()
    }

    /// The settings as shown: the server's with pending changes laid over.
    var me: Me? {
        guard var me = confirmed else { return nil }
        for (_, entry) in pending { Self.patch(for: entry.change).apply(to: &me.settings) }
        return me
    }

    /// This month's model and machine spend.
    var monthSpendMicros: Int64? {
        usage.map { $0.total.modelCostUSDMicros + $0.total.sandboxCostUSDMicros }
    }

    // MARK: Reading

    /// Everything the sidebar and the new-thread screen need.
    func refresh() async {
        guard let api else { return }
        loadingRepos = repos == nil
        onListsChanged()
        do { confirmed = try await api.me() } catch { if refused(error) { return } }
        if let value = try? await api.models() { models = value }
        publish()
        await readRepos()
        await readUsage()
    }

    /// The sheet opened.
    func sheetOpened() {
        refreshNotifications()
        Task {
            guard let api else { return }
            do { confirmed = try await api.me() } catch { if refused(error) { return } }
            if let value = try? await api.models() { models = value }
            publish()
            await readModelAccounts()
            await readUsage()
        }
    }

    func refreshUsage() {
        Task { await readUsage() }
    }

    private func readUsage() async {
        guard let api else { return }
        state.usage.isLoading = true
        let month = Calendar.current.dateInterval(of: .month, for: Date())?.start
        do {
            usage = try await api.usage(from: month, to: nil)
            state.usage.failed = false
        } catch {
            if refused(error) { return }
            state.usage.failed = true
        }
        state.usage.isLoading = false
        publish()
    }

    func refreshRepos() {
        Task { await readRepos() }
    }

    private func readRepos() async {
        guard let api else { return }
        state.github.isRefreshing = true
        do {
            repos = try await api.githubRepos()
            state.github.showingCached = false
        } catch {
            if refused(error) { return }
            // 502 `github_error` and the like: keep showing the last answer.
            state.github.showingCached = repos != nil
        }
        state.github.isRefreshing = false
        loadingRepos = false
        publish()
    }

    // MARK: Settings

    func change(_ change: SettingChange) {
        guard let api, let confirmed else { return }
        let field = change.field
        if Self.checksRanges, let problem = Self.rangeProblem(change, limits: confirmed.limits) {
            state.errors[field] = problem
            return
        }
        state.errors[field] = nil
        let token = UUID()
        pending[field] = (token, change)
        publish()
        Task {
            do {
                let settings = try await api.patchSettings(Self.patch(for: change))
                self.confirmed?.settings = settings
                if self.pending[field]?.token == token { self.pending[field] = nil }
            } catch {
                // Put it back: the value the server has shows again.
                if self.pending[field]?.token == token { self.pending[field] = nil }
                if self.refused(error) { return }
                self.state.errors[field] = self.message(for: error, field: field)
                if let api = error as? APIError, api.code == .unknownModel {
                    if let value = try? await api_models(self.api) { self.models = value }
                }
            }
            self.publish()
        }
    }

    private func message(for error: any Error, field: SettingField) -> String {
        guard let api = error as? APIError else { return "Not saved. Try again." }
        if api.isNetwork { return "Not saved: can't reach the server." }
        switch api.code {
        case .settingOutOfRange:
            return SettingRanges.text(field, limit: confirmed?.limits.maxActiveThreads ?? 1)
        case .unknownModel:
            return "That model is no longer offered. Pick another."
        default:
            return api.message.isEmpty ? "Not saved (\(api.code.rawValue))." : api.message
        }
    }

    /// The app checks ranges before sending. `-devSkipRangeCheck` (debug
    /// builds) sends anyway, to see the server's `setting_out_of_range`.
    private static var checksRanges: Bool {
        #if DEBUG
        !ProcessInfo.processInfo.arguments.contains("-devSkipRangeCheck")
        #else
        true
        #endif
    }

    /// The range, when the value is outside it (the server has the last word).
    static func rangeProblem(_ change: SettingChange, limits: Limits) -> String? {
        let check = patch(for: change).checkRanges(limits: limits)
        guard check != nil else { return nil }
        return SettingRanges.text(change.field, limit: limits.maxActiveThreads)
    }

    static func patch(for change: SettingChange) -> SettingsPatch {
        switch change {
        case .idleToWarm(let v): SettingsPatch(idleToWarmSecs: v)
        case .warmToCold(let v): SettingsPatch(warmToColdSecs: v)
        case .maxActiveThreads(let v): SettingsPatch(maxActiveThreads: v)
        case .maxTurn(let v): SettingsPatch(maxTurnSecs: v)
        case .threadBudget(let v): SettingsPatch(threadBudgetUSDMicros: v)
        case .monthlyBudget(let v): SettingsPatch(monthlyBudgetUSDMicros: v)
        case .defaultModel(let id): SettingsPatch(defaultModel: id)
        case .notifyTurnDone(let v): SettingsPatch(notify: NotifyPatch(turnDone: v))
        case .notifyNeedsInput(let v): SettingsPatch(notify: NotifyPatch(needsInput: v))
        case .notifyArtifact(let v): SettingsPatch(notify: NotifyPatch(artifact: v))
        }
    }

    // MARK: Notifications

    func refreshNotifications() {
        Task {
            let settings = await UNUserNotificationCenter.current().notificationSettings()
            switch settings.authorizationStatus {
            case .notDetermined: self.state.notifications = .notAsked
            case .denied: self.state.notifications = .denied
            case .authorized, .provisional, .ephemeral: self.state.notifications = .allowed
            @unknown default: self.state.notifications = .unknown
            }
        }
    }

    func requestNotifications() {
        Task {
            let center = UNUserNotificationCenter.current()
            let granted = (try? await center.requestAuthorization(options: [.alert, .sound])) ?? false
            if granted { UIApplication.shared.registerForRemoteNotifications() }
            self.refreshNotifications()
        }
    }

    // MARK: GitHub

    func unlink() {
        guard let api else { return }
        linker.cancel()
        state.github.isRefreshing = true
        Task {
            do {
                try await api.githubUnlink()
                self.onMessage("GitHub is unlinked")
                await self.readRepos()
            } catch {
                self.state.github.isRefreshing = false
                if self.refused(error) { return }
                self.onMessage("Not unlinked. Try again.")
            }
        }
    }

    // MARK: Model accounts

    func loadModelAccounts() {
        Task { await readModelAccounts() }
    }

    private func readModelAccounts() async {
        guard let api, !state.modelAccounts.isLoading else { return }
        state.modelAccounts.isLoading = true
        do {
            providers = try await api.modelAccounts()
            state.modelAccounts.unavailable = false
            state.modelAccounts.error = nil
        } catch {
            state.modelAccounts.isLoading = false
            if refused(error) { return }
            if let api = error as? APIError, api.code == .unavailable {
                state.modelAccounts.unavailable = true
            } else {
                state.modelAccounts.error = (error as? APIError)?.isNetwork == true
                    ? "Can't reach the server." : "The model accounts could not be read."
            }
        }
        state.modelAccounts.isLoading = false
        publish()
    }

    /// Sends the key once for the server to check with the provider and
    /// keep. Nil when connected.
    func saveKey(provider: ModelProvider, key raw: String) async -> String? {
        guard let api else { return "Not signed in." }
        let key = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if key.isEmpty { return "Paste a key." }
        if key.contains(where: \.isWhitespace) || key.utf8.count > 512 { return "That is not an API key." }
        busyProviders.insert(provider)
        publish()
        defer {
            busyProviders.remove(provider)
            publish()
        }
        do {
            let account = try await api.putAPIKey(provider: provider, key: Secret(key))
            onMessage("\(account.name) is connected")
            connected(account)
            return nil
        } catch {
            if refused(error) { return "This account is being deleted." }
            guard let api = error as? APIError else { return "Not saved. Try again." }
            if api.isNetwork { return "Not saved: can't reach the server." }
            switch api.code {
            case .invalidAPIKey: return "\(providerName(provider)) did not accept that key."
            case .modelError: return "\(providerName(provider)) could not be reached to check the key. Try again."
            case .rateLimited: return "Too many tries. Wait a minute and try again."
            case .unavailable:
                state.modelAccounts.unavailable = true
                return "This server cannot keep keys: it has no encryption key."
            default: return api.message.isEmpty ? "The server refused it." : api.message
            }
        }
    }

    func disconnect(_ provider: ModelProvider) {
        guard let api else { return }
        busyProviders.insert(provider)
        publish()
        Task {
            do {
                try await api.deleteModelAccount(provider: provider)
                self.onMessage("\(self.providerName(provider)) is disconnected")
                self.providers = self.providers?.map { p in
                    var p = p
                    if p.provider == provider { p.account = nil }
                    return p
                }
                await self.readModels()
            } catch {
                if self.refused(error) { return }
                self.onMessage("Not disconnected. Try again.")
            }
            self.busyProviders.remove(provider)
            self.publish()
            await self.readModelAccounts()
        }
    }

    /// Sends the token once for the server to keep. Nil when connected.
    func saveClaudePlan(token raw: String) async -> String? {
        guard let api else { return "Not signed in." }
        let token = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if token.isEmpty { return "Paste the token." }
        if !token.hasPrefix("sk-ant-oat") || token.contains(where: \.isWhitespace) || token.utf8.count > 512 {
            return "That is not what claude setup-token prints. It starts with sk-ant-oat."
        }
        busyProviders.insert(.anthropic)
        publish()
        defer {
            busyProviders.remove(.anthropic)
            publish()
        }
        do {
            let account = try await api.putClaudePlan(token: Secret(token))
            onMessage("Your Claude plan is connected")
            connected(account)
            return nil
        } catch {
            if refused(error) { return "This account is being deleted." }
            guard let api = error as? APIError else { return "Not saved. Try again." }
            if api.isNetwork { return "Not saved: can't reach the server." }
            switch api.code {
            case .invalidRequest: return "That is not what claude setup-token prints. It starts with sk-ant-oat."
            case .rateLimited: return "Too many tries. Wait a minute and try again."
            case .unavailable: return "This server does not run Claude Code."
            default: return api.message.isEmpty ? "The server refused it." : api.message
            }
        }
    }

    func removeClaudePlan() {
        guard let api else { return }
        busyProviders.insert(.anthropic)
        publish()
        Task {
            do {
                try await api.deleteClaudePlan()
                self.onMessage("Your Claude plan is disconnected")
                self.providers = self.providers?.map { p in
                    var p = p
                    if p.provider == .anthropic { p.claudePlan = nil }
                    return p
                }
            } catch {
                if self.refused(error) { return }
                self.onMessage("Not disconnected. Try again.")
            }
            self.busyProviders.remove(.anthropic)
            self.publish()
            await self.readModelAccounts()
        }
    }

    /// The server's answer for one provider after a connect: kept, and the
    /// models read again, since what the user can run has changed.
    private func connected(_ account: ProviderAccount) {
        var list = providers ?? []
        if let i = list.firstIndex(where: { $0.provider == account.provider }) {
            list[i] = account
        } else {
            list.append(account)
        }
        providers = list
        publish()
        Task { await readModels() }
    }

    private func readModels() async {
        guard let api, let value = try? await api.models() else { return }
        models = value
        publish()
    }

    /// The server's name for the provider, or its own until the list is read.
    private func providerName(_ provider: ModelProvider) -> String {
        if let name = providers?.first(where: { $0.provider == provider })?.name { return name }
        switch provider {
        case .anthropic: return "Anthropic"
        case .openai: return "OpenAI"
        default: return provider.rawValue
        }
    }

    // MARK: Secrets

    func loadSecrets() {
        guard let api, !state.secrets.isLoading else { return }
        state.secrets.isLoading = true
        Task {
            do {
                self.secrets = try await api.secrets()
                self.state.secrets.unavailable = false
                self.state.secrets.error = nil
            } catch {
                if self.refused(error) { return }
                if let api = error as? APIError, api.code == .unavailable {
                    self.state.secrets.unavailable = true
                } else {
                    self.state.secrets.error = (error as? APIError)?.isNetwork == true
                        ? "Can't reach the server." : "The secrets could not be read."
                }
            }
            self.state.secrets.isLoading = false
            self.state.secrets.loaded = self.secrets != nil
            self.publish()
        }
    }

    /// Checks, sends once and forgets the value. Nil when saved.
    func saveSecret(name rawName: String, value: String) async -> String? {
        guard let api else { return "Not signed in." }
        let name = rawName.trimmingCharacters(in: .whitespaces)
        if let problem = Self.nameProblem(name) { return problem }
        let size = value.utf8.count
        if size == 0 { return "Enter a value." }
        if value.utf8.contains(0) { return "A value cannot hold a NUL character." }
        if size > 65_536 { return "That value is too large: at most 64 KB." }
        let existing = secrets ?? []
        if !existing.contains(where: { $0.name == name }) && existing.count >= SecretsState.maxCount {
            return "You have \(SecretsState.maxCount) secrets, the most allowed. Delete one first."
        }
        do {
            try await api.putSecret(name: name, value: Secret(value))
        } catch {
            if refused(error) { return "This account is being deleted." }
            guard let api = error as? APIError else { return "Not saved. Try again." }
            if api.isNetwork { return "Not saved: can't reach the server." }
            switch api.code {
            case .payloadTooLarge: return "That value is too large: at most 64 KB."
            case .unavailable:
                state.secrets.unavailable = true
                return "Secrets are not available on this server."
            default:
                return api.message.isEmpty ? "The server refused it." : api.message
            }
        }
        // Saved: the list shows the name and the time, never the value.
        var list = existing.filter { $0.name != name }
        list.append(SecretInfo(name: name, updatedAt: .now()))
        secrets = list
        publish()
        loadSecrets()
        return nil
    }

    /// A friendly check; the server's 400 is the last word.
    static func nameProblem(_ name: String) -> String? {
        if name.isEmpty { return "Enter a name." }
        if !SecretName.isValid(name) {
            return "Use capital letters, digits and _, starting with a letter or _ (at most 64)."
        }
        if SecretName.isReserved(name) { return "\(name) is reserved by Nanode. Choose another name." }
        return nil
    }

    func deleteSecret(_ name: String) {
        guard let api else { return }
        let before = secrets
        secrets?.removeAll { $0.name == name }
        publish()
        Task {
            do {
                try await api.deleteSecret(name: name)
            } catch {
                if self.refused(error) { return }
                self.secrets = before
                self.publish()
                self.onMessage("\(name) was not deleted. Try again.")
            }
        }
    }

    // MARK: State

    private func publish() {
        let now = Date()
        var next = state
        if let me {
            next.values = SettingsValues(
                idleToWarmSecs: me.settings.idleToWarmSecs, warmToColdSecs: me.settings.warmToColdSecs,
                maxActiveThreads: me.settings.maxActiveThreads, maxActiveThreadsLimit: me.limits.maxActiveThreads,
                maxTurnSecs: me.settings.maxTurnSecs, threadBudgetMicros: me.settings.threadBudgetUSDMicros,
                monthlyBudgetMicros: me.settings.monthlyBudgetUSDMicros, defaultModelID: me.settings.defaultModel,
                notifyTurnDone: me.settings.notify.turnDone, notifyNeedsInput: me.settings.notify.needsInput,
                notifyArtifact: me.settings.notify.artifact, deletesSignIn: me.limits.deletesSignIn)
        } else {
            next.values = nil
        }
        next.models = models.map(ModelChoice.init)
        next.modelAccounts.known = providers != nil
        next.modelAccounts.providers = (providers ?? []).map { p in
            ProviderState(
                id: p.provider, name: p.name, methods: p.methods, serverKey: p.serverKey,
                account: p.account.map { Self.accountState($0, now: now) },
                claudePlan: p.claudePlan.map { Self.planState($0, now: now) },
                busy: busyProviders.contains(p.provider))
        }
        next.saving = Set(pending.keys)
        next.usage = Self.usageState(usage, loading: state.usage.isLoading, failed: state.usage.failed)
        next.github.login = repos?.githubLogin
        next.github.known = repos != nil
        next.github.installations = (repos?.installations ?? []).map { installation in
            GitHubInstallationState(
                id: String(installation.installationID), account: installation.account,
                repos: installation.repos.map { RepoChoice(owner: $0.owner, name: $0.name, defaultBranch: $0.defaultBranch) })
        }
        next.secrets.secrets = (secrets ?? [])
            .sorted { $0.name < $1.name }
            .map { SecretRowState(name: $0.name, updated: Formats.updated($0.updatedAt.date, now: now)) }
        state = next
        onListsChanged()
    }

    private static func accountState(_ account: ModelAccount, now: Date) -> ProviderAccountState {
        ProviderAccountState(
            kind: account.kind, label: account.label,
            plan: account.plan.map { "ChatGPT " + $0.prefix(1).uppercased() + $0.dropFirst() },
            connected: "Connected " + Formats.ago(account.connectedAt.date, now: now),
            needsSignIn: account.status == .needsSignIn)
    }

    private static func planState(_ plan: ClaudePlan, now: Date) -> ClaudePlanState {
        let resets = plan.status == .limited ? plan.resetsAt.map { "Resets " + Formats.resets($0.date, now: now) } : nil
        return ClaudePlanState(
            status: plan.status, connected: "Connected " + Formats.ago(plan.connectedAt.date, now: now), resets: resets)
    }

    private static func usageState(_ report: UsageReport?, loading: Bool, failed: Bool) -> UsageState {
        let formatter = DateFormatter()
        formatter.setLocalizedDateFormatFromTemplate("LLLL yyyy")
        var state = UsageState(period: formatter.string(from: Date()), isLoading: loading, failed: failed)
        guard let report else { return state }
        state.total = figures(report.total)
        state.threads = report.threads
            .sorted {
                $0.usage.modelCostUSDMicros + $0.usage.sandboxCostUSDMicros
                    > $1.usage.modelCostUSDMicros + $1.usage.sandboxCostUSDMicros
            }
            .map { ThreadUsageRow(id: $0.threadID.rawValue, title: $0.title.isEmpty ? "Untitled thread" : $0.title,
                                  figures: figures($0.usage)) }
        return state
    }

    private static func figures(_ usage: Usage) -> UsageFigures {
        let tokens = usage.inputTokens + usage.outputTokens + usage.cacheReadTokens + usage.cacheWriteTokens
        return UsageFigures(
            cost: Formats.money(usage.modelCostUSDMicros + usage.sandboxCostUSDMicros),
            modelCost: Formats.money(usage.modelCostUSDMicros),
            machineCost: Formats.money(usage.sandboxCostUSDMicros),
            tokens: Formats.tokens(tokens),
            machineTime: Formats.machineTime(usage.sandboxSecs),
            stored: Formats.bytes(usage.storedBytes))
    }

    /// 409 `account_deleting`: the session is over. True when handled.
    @discardableResult
    private func refused(_ error: any Error) -> Bool {
        guard let api = error as? APIError, api.code == .accountDeleting else { return false }
        onAccountGone()
        return true
    }
}

/// `api.models()` when there is a client.
private func api_models(_ api: APIClient?) async throws -> [ModelInfo]? {
    guard let api else { return nil }
    return try await api.models()
}
