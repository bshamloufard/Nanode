import SwiftUI

/// "What should the agent work on?": pick a repository, a base branch and a
/// model, describe the task, send. Recent threads sit underneath to reopen.
struct NewThreadView: View {
    let state: NewThreadState
    let openSidebar: () -> Void
    let selectThread: (String) -> Void
    let create: (RepoChoice?, String?, String?, String) -> Void
    /// Opens Settings on the GitHub page.
    let linkGitHub: () -> Void

    @State private var draft = ""
    @State private var repoID: String?
    @State private var repoChosen = false
    @State private var branch: String?
    @State private var modelID: String?
    @State private var editingBranch = false
    @State private var branchDraft = ""
    @State private var pickingRepo = false
    @FocusState private var composerFocused: Bool
    @Environment(\.mainPanelDisplaced) private var displaced

    private var repo: RepoChoice? {
        guard let repoID else { return nil }
        return state.repos.first { $0.id == repoID }
    }

    private var effectiveBranch: String? { branch ?? repo?.defaultBranch }

    private var model: ModelChoice? {
        let id = modelID ?? state.defaultModelID
        return state.models.first { $0.id == id } ?? state.models.first
    }

    private var canSend: Bool { !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                // The mark, the question, and under it the repository it
                // is asked of: a heading and its caption.
                VStack(alignment: .leading, spacing: 0) {
                    BrandMark(.medium)
                        .padding(.bottom, Spacing.xl)
                    Text("What should the agent work on?")
                        .type(.display)
                        .foregroundStyle(Palette.text)
                        .fixedSize(horizontal: false, vertical: true)
                        .accessibilityAddTraits(.isHeader)
                    repoPicker
                }
                .padding(.horizontal, Layout.edge)
                .padding(.top, Spacing.xxl)

                if !state.recent.isEmpty {
                    recentSection
                        .padding(.horizontal, Layout.rowInset)
                        .padding(.top, Spacing.xxl)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .scrollDismissesKeyboard(.interactively)
        .scrollIndicators(.hidden)
        .safeAreaInset(edge: .top, spacing: 0) { header }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            composer.floatingBarInset()
        }
        .onAppear(perform: chooseDefaultRepo)
        .onChange(of: displaced) { _, away in
            if away { composerFocused = false }
        }
        .onChange(of: state.repos) { _, _ in chooseDefaultRepo() }
        .sheet(isPresented: $pickingRepo) {
            RepoPickerSheet(repos: state.repos, selectedID: repoID) { id in
                repoID = id
                repoChosen = true
                branch = nil
                pickingRepo = false
            }
        }
        .alert("Base branch", isPresented: $editingBranch) {
            TextField("main", text: $branchDraft)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .fontDesign(.monospaced)
            Button("Use branch") {
                let b = branchDraft.trimmingCharacters(in: .whitespaces)
                branch = b.isEmpty ? nil : b
            }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("The agent branches from here.")
        }
    }

    private func chooseDefaultRepo() {
        guard !repoChosen, repo == nil else { return }
        repoID = state.repos.first?.id
    }

    // MARK: Header

    private var header: some View {
        ScreenHeader(fades: true) {
            IconButton(label: "Threads", action: openSidebar) { MenuGlyph() }
        } trailing: {
            ConnectionPill(connection: state.connection)
        }
    }

    // MARK: Repository

    @ViewBuilder
    private var repoPicker: some View {
        if state.isLoadingRepos && state.repos.isEmpty {
            HStack(spacing: Spacing.s) {
                Spinner(.mini)
                Text("Loading repositories…")
            }
            .type(.mono)
            .foregroundStyle(Palette.textTertiary)
            .frame(minHeight: Layout.tapTarget)
        } else if !state.githubLinked || state.repos.isEmpty {
            Button(action: linkGitHub) {
                HStack(spacing: Spacing.xs) {
                    Image(systemName: "link")
                        .icon(.micro)
                    Text(state.githubLinked ? "No repositories · Add some" : "Link GitHub to pick a repository")
                }
                .type(.mono)
                .foregroundStyle(Palette.textSecondary)
                .frame(minHeight: Layout.tapTarget)
            }
            .buttonStyle(.press())
        } else if state.repos.count > RepoPickerSheet.menuLimit {
            Button { pickingRepo = true } label: { repoLabel }
                .buttonStyle(.press())
                .accessibilityLabel("Repository: \(repo?.fullName ?? "none")")
        } else {
            Menu {
                Picker("Repository", selection: Binding(
                    get: { repoID },
                    set: { repoID = $0; repoChosen = true; branch = nil }
                )) {
                    Text("No repository").tag(String?.none)
                    ForEach(state.repos) { r in
                        Text(r.fullName).tag(Optional(r.id))
                    }
                }
            } label: {
                repoLabel
            }
            .accessibilityLabel("Repository: \(repo?.fullName ?? "none")")
        }
    }

    private var repoLabel: some View {
        HStack(spacing: Spacing.xs) {
            Text(repo?.fullName ?? "No repository")
                .lineLimit(1)
                .truncationMode(.middle)
            Image(systemName: "chevron.down")
                .icon(.micro)
        }
        .type(.mono)
        .foregroundStyle(Palette.textTertiary)
        .frame(minHeight: Layout.tapTarget)
        .contentShape(.rect)
    }

    // MARK: Recent

    private var recentSection: some View {
        VStack(alignment: .leading, spacing: Spacing.xxs) {
            SectionLabel("Recent threads")
                .padding(.horizontal, Layout.rowPadding)
                .padding(.bottom, Spacing.s)
            ForEach(Array(state.recent.prefix(3).enumerated()), id: \.element.id) { index, row in
                Button {
                    selectThread(row.id)
                } label: {
                    VStack(alignment: .leading, spacing: Spacing.xxs) {
                        Text(row.title)
                            .type(.rowTitle)
                            .foregroundStyle(Palette.text)
                            .lineLimit(2)
                        Text(row.subtitle)
                            .type(.subtitle)
                            .foregroundStyle(Palette.textSecondary)
                            .lineLimit(1)
                    }
                    .padding(.horizontal, Layout.rowPadding)
                    .padding(.vertical, Spacing.m)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .buttonStyle(.row())
                .riseOnAppear(delay: 0.05 + Double(index) * 0.07)
            }
        }
    }

    // MARK: Composer

    private var composer: some View {
        VStack(alignment: .leading, spacing: 0) {
            TextField(
                "",
                text: $draft,
                prompt: Text("Describe a task").foregroundStyle(Palette.textTertiary),
                axis: .vertical
            )
            .type(.headline)
            .foregroundStyle(Palette.text)
            .lineLimit(1...6)
            .focused($composerFocused)
            // On the chips' labels below it.
            .padding(.horizontal, Layout.barText)
            .padding(.top, Spacing.xs)
            .frame(minHeight: Layout.tapTarget, alignment: .leading)
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
            .onTapGesture { composerFocused = true }
            .accessibilityLabel("Task")

            HStack(spacing: 0) {
                if repo != nil {
                    Button {
                        branchDraft = effectiveBranch ?? ""
                        editingBranch = true
                    } label: {
                        ChipLabel(text: effectiveBranch ?? "main", mono: true, chevron: .down)
                    }
                    .buttonStyle(.press())
                    .inBar()
                    .accessibilityLabel("Base branch: \(effectiveBranch ?? "default")")
                }
                if !state.models.isEmpty {
                    Menu {
                        Picker("Model", selection: Binding(
                            get: { model?.id },
                            set: { modelID = $0 }
                        )) {
                            ForEach(state.models) { m in
                                Text(m.name).tag(Optional(m.id))
                            }
                        }
                    } label: {
                        ChipLabel(text: model?.name ?? "Model", chevron: .down)
                    }
                    .inBar()
                    .accessibilityLabel("Model: \(model?.name ?? "default")")
                }
                Spacer(minLength: 0)
                SendButton(enabled: canSend, action: send)
            }
        }
        .padding(Layout.barInset)
        .floatingBar()
    }

    private func send() {
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        create(repo, repo == nil ? nil : effectiveBranch, model?.id, text)
        draft = ""
        composerFocused = false
    }
}

/// The connection state where the prototype had "VM ready": there is no
/// machine before a thread exists.
struct ConnectionPill: View {
    let connection: ConnectionState

    var body: some View {
        HStack(spacing: Spacing.s) {
            switch connection {
            case .live:
                StatusDot(color: Palette.green, pulsing: true, period: 2.4)
                Text("Connected")
            case .connecting:
                StatusDot(color: Palette.textSecondary, pulsing: true)
                Text("Connecting…")
            case .offline:
                StatusDot(color: Palette.red)
                Text("Offline")
            }
        }
        .type(.rowTitle)
        .foregroundStyle(Palette.text)
        .headerPill(interactive: false)
        .accessibilityElement(children: .combine)
        .animation(Motion.tone, value: connection)
    }
}
