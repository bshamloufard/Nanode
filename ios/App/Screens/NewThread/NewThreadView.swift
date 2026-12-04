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
                VStack(alignment: .leading, spacing: 10) {
                    repoPicker
                    Text("What should the agent work on?")
                        .type(.display)
                        .foregroundStyle(Palette.text)
                        .fixedSize(horizontal: false, vertical: true)
                        .accessibilityAddTraits(.isHeader)
                }
                .padding(.horizontal, 24)
                .padding(.top, 40)

                if !state.recent.isEmpty {
                    recentSection
                        .padding(.horizontal, 16)
                        .padding(.top, 36)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .scrollDismissesKeyboard(.interactively)
        .scrollIndicators(.hidden)
        .safeAreaInset(edge: .top, spacing: 0) { header }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            composer
                .padding(.horizontal, 10)
                .padding(.bottom, 4)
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
        HStack {
            GlassIconButton(accessibilityLabel: "Threads", action: openSidebar) { MenuGlyph() }
            Spacer()
            ConnectionPill(connection: state.connection)
        }
        .padding(.horizontal, 16)
        .padding(.top, 4)
    }

    // MARK: Repository

    @ViewBuilder
    private var repoPicker: some View {
        if state.isLoadingRepos && state.repos.isEmpty {
            HStack(spacing: 8) {
                ProgressView().controlSize(.mini).tint(Palette.text(0.4))
                Text("Loading repositories…")
            }
            .type(.mono)
            .foregroundStyle(Palette.text(0.4))
            .frame(minHeight: 28)
        } else if !state.githubLinked || state.repos.isEmpty {
            Button(action: linkGitHub) {
                HStack(spacing: 6) {
                    Image(systemName: "link")
                        .font(.system(size: 11, weight: .semibold))
                    Text(state.githubLinked ? "No repositories · Add some" : "Link GitHub to pick a repository")
                }
                .type(.mono)
                .foregroundStyle(Palette.text(0.55))
                .frame(minHeight: 28)
                .contentShape(.rect)
            }
            .buttonStyle(.press(0.96))
        } else if state.repos.count > RepoPickerSheet.menuLimit {
            Button { pickingRepo = true } label: { repoLabel }
                .buttonStyle(.press(0.96))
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
        HStack(spacing: 5) {
            Text(repo?.fullName ?? "No repository")
                .lineLimit(1)
                .truncationMode(.middle)
            Image(systemName: "chevron.down")
                .font(.system(size: 10, weight: .semibold))
        }
        .type(.mono)
        .foregroundStyle(Palette.text(0.45))
        .frame(minHeight: 28)
        .contentShape(.rect)
    }

    // MARK: Recent

    private var recentSection: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text("Recent threads")
                .type(.label)
                .foregroundStyle(Palette.text(0.4))
                .padding(.horizontal, 8)
                .padding(.bottom, 10)
                .accessibilityAddTraits(.isHeader)
            ForEach(Array(state.recent.prefix(3).enumerated()), id: \.element.id) { index, row in
                Button {
                    selectThread(row.id)
                } label: {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(row.title)
                            .type(.body, weight: .medium)
                            .foregroundStyle(Palette.text)
                            .lineLimit(2)
                        Text(row.subtitle)
                            .type(.subtitle)
                            .foregroundStyle(Palette.text(0.5))
                            .lineLimit(1)
                    }
                    .padding(.horizontal, 8)
                    .padding(.vertical, 13)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .buttonStyle(SuggestionButtonStyle())
                .riseOnAppear(delay: 0.05 + Double(index) * 0.07)
            }
        }
    }

    // MARK: Composer

    private var composer: some View {
        VStack(alignment: .leading, spacing: 12) {
            TextField(
                "",
                text: $draft,
                prompt: Text("Describe a task").foregroundStyle(Palette.text(0.4)),
                axis: .vertical
            )
            .type(.headline)
            .foregroundStyle(Palette.text)
            .lineLimit(1...6)
            .focused($composerFocused)
            .padding(.horizontal, 6)
            .padding(.vertical, 4)
            .frame(minHeight: 44, alignment: .leading)
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
            .onTapGesture { composerFocused = true }
            .accessibilityLabel("Task")

            HStack(spacing: 8) {
                if repo != nil {
                    Button {
                        branchDraft = effectiveBranch ?? ""
                        editingBranch = true
                    } label: {
                        ChipLabel(text: effectiveBranch ?? "main", mono: true)
                    }
                    .buttonStyle(.press(0.9))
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
                        ChipLabel(text: model?.name ?? "Model", mono: false)
                    }
                    .accessibilityLabel("Model: \(model?.name ?? "default")")
                }
                Spacer(minLength: 0)
                SendButton(enabled: canSend, action: send)
            }
        }
        .padding(.top, 14)
        .padding(.horizontal, 12)
        .padding(.bottom, 8)
        .navGlass(in: .rect(cornerRadius: 28, style: .continuous))
        .shadow(color: .black.opacity(0.4), radius: 15, y: 10)
    }

    private func send() {
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        create(repo, repo == nil ? nil : effectiveBranch, model?.id, text)
        draft = ""
        composerFocused = false
    }
}

/// A chip in the composer: a branch (monospaced) or a model.
struct ChipLabel: View {
    let text: String
    let mono: Bool

    var body: some View {
        HStack(spacing: 6) {
            Text(text)
                .type(mono ? .mono : .label)
                .foregroundStyle(Palette.text(0.8))
                .lineLimit(1)
            Image(systemName: "chevron.down")
                .font(.system(size: 9, weight: .semibold))
                .foregroundStyle(Palette.text(0.4))
        }
        .padding(.horizontal, 12)
        .frame(height: 36)
        .background(Palette.quietFill, in: .capsule)
        .frame(minHeight: 44)
        .contentShape(.rect)
    }
}

/// The connection state where the prototype had "VM ready": there is no
/// machine before a thread exists.
struct ConnectionPill: View {
    let connection: ConnectionState

    var body: some View {
        HStack(spacing: 8) {
            switch connection {
            case .live:
                StatusDot(color: Palette.green, size: 7, pulsing: true, period: 2.4)
                Text("Connected")
            case .connecting:
                StatusDot(color: Palette.text(0.5), size: 7, pulsing: true, period: 1.2)
                Text("Connecting…")
            case .offline:
                StatusDot(color: Palette.red, size: 7)
                Text("Offline")
            }
        }
        .type(.rowTitle)
        .foregroundStyle(Palette.text)
        .padding(.horizontal, 16)
        .frame(height: 44)
        .navGlass(in: .capsule)
        .accessibilityElement(children: .combine)
        .animation(.easeInOut(duration: 0.3), value: connection)
    }
}

private struct SuggestionButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .background(
                configuration.isPressed ? Color.white.opacity(0.07) : .clear,
                in: .rect(cornerRadius: 16, style: .continuous)
            )
            .scaleEffect(configuration.isPressed ? 0.97 : 1)
            .animation(configuration.isPressed ? Motion.pressDown : Motion.pressRelease, value: configuration.isPressed)
    }
}
