import SwiftUI

/// GitHub as a connector, opened from the thread list (and the new-thread
/// screen's "Link GitHub"): its page in a sheet of its own.
struct GitHubSheet: View {
    let state: GitHubState
    let actions: GitHubActions
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            GitHubPage(state: state, actions: actions)
                .toolbar {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button(role: .close) { dismiss() }
                    }
                }
        }
        .appSheet()
    }
}

/// GitHub: the linked account and its repositories, linking and unlinking.
///
/// Linking happens in the system's sign-in sheet; the code the GitHub page
/// shows comes back by itself. Only while this page's linking is in
/// progress (and the sheet closed without handing it back) is there a
/// field to paste it.
struct GitHubPage: View {
    let state: GitHubState
    let actions: GitHubActions
    @State private var confirmUnlink = false
    @State private var pasted = ""
    @FocusState private var pasteFocused: Bool

    private var linking: GitHubLinkingState { state.linking }
    private var busy: Bool { linking.phase != .idle && linking.phase != .waitingForCode }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Spacing.xxl) {
                statusCard
                if linking.phase == .waitingForCode { pasteCard }
                if !linking.unavailable { buttons }
                if let message = linking.message {
                    Text(message)
                        .cardCaption(Palette.textSecondary, flag: linking.messageIsError ? .failed : nil)
                        .accessibilityLabel(linking.messageIsError ? "Error: \(message)" : message)
                }
                repositories
            }
            .pageContent()
            .animation(Motion.disclose, value: linking)
        }
        .scrollDismissesKeyboard(.interactively)
        .background(Palette.background)
        .refreshable { actions.refresh() }
        .navigationTitle("GitHub")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear(perform: actions.refresh)
        .onChange(of: linking.phase) { _, phase in
            if phase != .waitingForCode { pasted = "" }
        }
        .confirmationDialog("Unlink GitHub?", isPresented: $confirmUnlink, titleVisibility: .visible) {
            Button("Unlink", role: .destructive, action: actions.unlink)
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Nanode forgets your GitHub account and its repositories. Threads keep their history, but their next git or GitHub step is refused until you link again. Nanode's app stays installed on GitHub until you remove it there.")
        }
    }

    // MARK: Status

    private var statusCard: some View {
        HStack(spacing: Spacing.m) {
            Glyph(state.login == nil ? "link" : "checkmark",
                  color: state.login == nil ? Palette.textSecondary : Tone.done.color)
                .frame(width: Layout.fieldHeight, height: Layout.fieldHeight)
                .background(Palette.raised, in: .circle)
            VStack(alignment: .leading, spacing: Spacing.xs) {
                if let login = state.login {
                    Text("@\(login)")
                        .type(.headline, weight: .semibold)
                        .foregroundStyle(Palette.text)
                    Text("\(state.repoCount) \(state.repoCount == 1 ? "repository" : "repositories") the agent can push to")
                        .type(.subtitle)
                        .foregroundStyle(Palette.textSecondary)
                } else {
                    Text(state.known ? "Not linked" : "GitHub")
                        .type(.headline, weight: .semibold)
                        .foregroundStyle(Palette.text)
                    Text(linking.unavailable
                         ? "GitHub linking is not available on this server."
                         : "Link GitHub to let the agent work on your repositories.")
                        .type(.subtitle)
                        .foregroundStyle(Palette.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 0)
            if state.isRefreshing || busy { Spinner() }
        }
        .card(padding: Layout.cardPadding)
        .accessibilityElement(children: .combine)
    }

    // MARK: Linking

    @ViewBuilder
    private var buttons: some View {
        let waiting = linking.waitUntil.map { $0 > Date() } ?? false
        VStack(spacing: Spacing.s) {
            switch linking.phase {
            case .starting:
                progressLine("Opening GitHub…")
            case .browser:
                progressLine("Finish on GitHub. The code comes back by itself.")
                Button("Cancel linking", action: actions.cancelLink)
                    .buttonStyle(.action(.secondary, fullWidth: true))
            case .sending:
                progressLine("Linking…")
            case .idle, .waitingForCode:
                if state.login == nil {
                    Button(linking.phase == .waitingForCode ? "Start again" : "Link GitHub") { actions.link(.install) }
                        .buttonStyle(.action(.primary, size: .large))
                        .disabled(waiting)
                    Button("My repositories already have Nanode's app") { actions.link(.authorize) }
                        .buttonStyle(.action(.secondary, fullWidth: true))
                        .disabled(waiting)
                } else {
                    Button("Add repositories") { actions.link(.install) }
                        .buttonStyle(.action(.secondary, fullWidth: true))
                        .disabled(waiting)
                    Button("Refresh access") { actions.link(.authorize) }
                        .buttonStyle(.action(.secondary, fullWidth: true))
                        .disabled(waiting)
                }
                if linking.phase == .waitingForCode {
                    Button("Cancel linking", action: actions.cancelLink)
                        .buttonStyle(.action(.secondary, fullWidth: true))
                }
            }
            if linking.phase == .idle {
                Text(state.login == nil
                     ? "GitHub asks which repositories Nanode may use. Then a Nanode page shows a link code, which comes back to this app. Never give a link code to anyone."
                     : "Add repositories installs Nanode's app on more of them. Refresh access reads again which repositories you can push to.")
                    .cardCaption()
                    .padding(.top, Spacing.xxs)
            }
        }
    }

    private func progressLine(_ text: String) -> some View {
        HStack(spacing: Spacing.s) {
            Spinner()
            Text(text)
                .type(.subtitle)
                .foregroundStyle(Palette.textStrong)
            Spacer(minLength: 0)
        }
        .panel(padding: Spacing.m)
    }

    /// Only while this page's linking is in progress.
    private var pasteCard: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            Text("Paste the link code the GitHub page just showed you")
                .type(.callout)
                .foregroundStyle(Palette.text)
            TextField("", text: $pasted, prompt: Text("Link code").foregroundStyle(Palette.textFaint))
                .type(.mono)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .textContentType(.oneTimeCode)
                .focused($pasteFocused)
                .inputField()
                .submitLabel(.go)
                .onSubmit(submit)
            HStack {
                Text("Only a code from your own linking works. Never use a code someone sent you.")
                    .type(.caption)
                    .foregroundStyle(Palette.textTertiary)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: Spacing.s)
                Button("Link", action: submit)
                    .buttonStyle(.action(.secondary, size: .small))
                    .disabled(pasted.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
        .card(padding: Layout.cardPadding)
        .transition(.opacity.combined(with: .move(edge: .top)))
    }

    private func submit() {
        let code = pasted
        pasted = ""
        pasteFocused = false
        actions.submitCode(code)
    }

    // MARK: Repositories

    @ViewBuilder
    private var repositories: some View {
        if state.showingCached {
            Text("GitHub did not answer; this is the last list read.")
                .cardCaption(flag: .user)
        }
        ForEach(state.installations) { installation in
            SettingsSection(title: installation.account) {
                if installation.repos.isEmpty {
                    Text("No repositories")
                        .type(.subtitle)
                        .foregroundStyle(Palette.textTertiary)
                        .listRow(alignment: .leading)
                }
                ForEach(installation.repos) { repo in
                    HStack {
                        Text(repo.name)
                            .type(.mono)
                            .foregroundStyle(Palette.text)
                            .lineLimit(1)
                        Spacer(minLength: Spacing.s)
                        Text(repo.defaultBranch)
                            .type(.monoTiny)
                            .foregroundStyle(Palette.textTertiary)
                    }
                    .listRow()
                    .accessibilityElement(children: .combine)
                }
            }
        }
        if state.login != nil {
            Button("Unlink GitHub", role: .destructive) { confirmUnlink = true }
                .buttonStyle(.action(.destructive, size: .large))
                .disabled(busy)
        }
    }
}
