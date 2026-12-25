import SwiftUI

/// "What should the agent work on?": pick a repository, a base branch, a
/// model and its effort, describe the task, send. Recent threads sit underneath to reopen.
struct NewThreadView: View {
    let state: NewThreadState
    let openSidebar: () -> Void
    let selectThread: (String) -> Void
    let create: (RepoChoice?, String?, String?, String?, String) -> Void
    /// Opens Settings on the GitHub page.
    let linkGitHub: () -> Void

    @State private var repoID: String?
    @State private var repoChosen = false
    @State private var branch: String?
    @State private var modelID: String?
    /// Picked in the model sheet; nil runs the model's default.
    @State private var effort: String?
    /// What is being chosen, over the page.
    @State private var choosing: Choosing?
    @State private var editingBranch = false
    @State private var branchDraft = ""
    /// The user is writing the task: the composer is open on the keyboard.
    @State private var writing = false
    /// What is wrong with the connection, once it is worth a word.
    @State private var trouble: String?
    @Environment(PanelMotion.self) private var motion
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private enum Choosing: Identifiable {
        case repo, model
        var id: Self { self }
    }

    private var repo: RepoChoice? {
        guard let repoID else { return nil }
        return state.repos.first { $0.id == repoID }
    }

    private var effectiveBranch: String? { branch ?? repo?.defaultBranch }

    private var model: ModelChoice? {
        ModelChoice.forNewThread(picked: modelID, preferred: state.defaultModelID, in: state.models)
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                // The question, and under it the repository it is asked
                // of: a heading and its caption.
                VStack(alignment: .leading, spacing: 0) {
                    Text("What should the agent work on?")
                        .type(.display)
                        .foregroundStyle(Palette.text)
                        .fixedSize(horizontal: false, vertical: true)
                        .accessibilityAddTraits(.isHeader)
                    repoPicker
                }
                .padding(.horizontal, Layout.edge)
                .padding(.top, Spacing.xxl)
                .riseOnAppear()

                if !state.recent.isEmpty {
                    recentSection
                        .padding(.horizontal, Layout.rowInset)
                        .padding(.top, Spacing.xxl)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .accessibilityHidden(writing)
        }
        .scrollIndicators(.hidden)
        .safeAreaBar(edge: .top, spacing: 0) { header.accessibilityHidden(writing) }
        // While the task is written it is all there is.
        .overlay {
            Mist(open: writing ? 1 : 0)
                .contentShape(.rect)
                .ignoresSafeArea()
                .onTapGesture { writing = false }
                .gesture(DragGesture().onChanged { if $0.translation.height > 0 { writing = false } })
                .allowsHitTesting(writing)
                .accessibilityElement()
                .accessibilityLabel("Stop writing")
                .accessibilityAddTraits(.isButton)
                .accessibilityHidden(!writing)
                .animation(GlassMotion.haze, value: writing)
        }
        .safeAreaBar(edge: .bottom, spacing: 0) {
            composer
                .floatingBarInset(onKeyboard: writing)
                .animation(Motion.pop(reduced: reduceMotion), value: writing)
        }
        .onAppear(perform: chooseDefaultRepo)
        .onChange(of: motion.mainPanelDisplaced) { _, away in
            if away { writing = false }
        }
        .onChange(of: state.repos) { _, _ in chooseDefaultRepo() }
        // The branch and model are picked while writing the task: once
        // their alert or sheet closes, the user is writing again.
        .onChange(of: choosing == .model || editingBranch) { _, picking in
            if !picking { writing = true }
        }
        .glassSheet($choosing, look: .rising) { choosing in
            switch choosing {
            case .repo:
                RepoPickerSheet(repos: state.repos, selectedID: repoID) { id in
                    guard id != repoID else { return }
                    repoID = id
                    repoChosen = true
                    branch = nil
                }
            case .model:
                ModelSheet(
                    models: state.models, modelID: Binding(get: { model?.id }, set: { modelID = $0 }), effort: $effort)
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

    /// How long "Connecting…" goes unsaid.
    private static let patience: Duration = .seconds(2)

    private var header: some View {
        ScreenHeader(title: trouble) {
            IconButton(label: "Threads", action: openSidebar) { MenuGlyph() }
        }
        .task(id: state.connection) {
            // Being connected goes without saying, and so does a moment
            // without it: every launch begins with one.
            if state.connection == .connecting {
                do { try await Task.sleep(for: Self.patience) } catch { return }
            }
            trouble =
                switch state.connection {
                case .live: nil
                case .connecting: "Connecting…"
                case .offline: "Offline"
                }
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
        } else {
            Button {
                choosing = .repo
            } label: {
                repoLabel
            }
            .buttonStyle(.press())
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

    /// The recent threads land one after the other.
    private static func landing(_ index: Int) -> Double { 0.05 + Double(index) * 0.07 }

    private var recentSection: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text("Recent threads")
                .type(.headline, weight: .medium)
                .foregroundStyle(Palette.text)
                .accessibilityAddTraits(.isHeader)
                .padding(.horizontal, Layout.rowPadding)
                .frame(minHeight: Layout.choiceRow)
            ForEach(Array(state.recent.enumerated()), id: \.element.id) { index, row in
                Button {
                    selectThread(row.id)
                } label: {
                    RecentRow(row: row)
                }
                .buttonStyle(.row())
                .accessibilityLabel(row.accessibilityText)
                .riseOnAppear(delay: Self.landing(index))
            }
        }
    }

    // MARK: Composer

    /// The task. Its branch and model show while the user writes it.
    private var composer: some View {
        ComposerBar(prompt: "Describe a task", writing: $writing, send: send) {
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
            if let model {
                ModelChip(model: model, effort: effort) {
                    writing = false
                    choosing = .model
                }
            }
        }
    }

    private func send(_ text: String) {
        create(repo, repo == nil ? nil : effectiveBranch, model?.id, model?.requestEffort(effort), text)
        writing = false
    }
}

/// A thread as history writes it: its title, after the line while there is
/// something to say.
private struct RecentRow: View {
    let row: ThreadRowState

    var body: some View {
        HStack(spacing: Spacing.m) {
            if row.mark != .rest { StatusMark(state: row.mark, owner: row.id) }
            Text(row.title)
                .type(.headline)
                .foregroundStyle(Palette.text)
                .lineLimit(1)
        }
        .padding(.horizontal, Layout.rowPadding)
        .frame(maxWidth: .infinity, minHeight: Layout.choiceRow, alignment: .leading)
    }
}
