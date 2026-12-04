import SwiftUI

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
            VStack(alignment: .leading, spacing: 28) {
                statusCard
                if linking.phase == .waitingForCode { pasteCard }
                if !linking.unavailable { buttons }
                if let message = linking.message {
                    Text(message)
                        .type(.subtitle)
                        .foregroundStyle(linking.messageIsError ? Palette.red : Palette.text(0.6))
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.horizontal, 16)
                        .accessibilityLabel(linking.messageIsError ? "Error: \(message)" : message)
                }
                repositories
            }
            .padding(.horizontal, 16)
            .padding(.top, 8)
            .padding(.bottom, 40)
            .animation(.snappy(duration: 0.3), value: linking)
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
        HStack(spacing: 14) {
            ZStack {
                Circle().fill(Palette.avatar)
                Image(systemName: state.login == nil ? "link" : "checkmark")
                    .font(.system(size: 17, weight: .semibold))
                    .foregroundStyle(state.login == nil ? Palette.text(0.6) : Palette.green)
            }
            .frame(width: 48, height: 48)
            .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 4) {
                if let login = state.login {
                    Text("@\(login)")
                        .type(.headline, weight: .semibold)
                        .foregroundStyle(Palette.text)
                    Text("\(state.repoCount) \(state.repoCount == 1 ? "repository" : "repositories") the agent can push to")
                        .type(.subtitle)
                        .foregroundStyle(Palette.text(0.5))
                } else {
                    Text(state.known ? "Not linked" : "GitHub")
                        .type(.headline, weight: .semibold)
                        .foregroundStyle(Palette.text)
                    Text(linking.unavailable
                         ? "GitHub linking is not available on this server."
                         : "Link GitHub to let the agent work on your repositories.")
                        .type(.subtitle)
                        .foregroundStyle(Palette.text(0.5))
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 0)
            if state.isRefreshing || busy {
                ProgressView().controlSize(.small).tint(Palette.text(0.5))
            }
        }
        .padding(16)
        .background(Palette.card, in: .rect(cornerRadius: 22, style: .continuous))
        .accessibilityElement(children: .combine)
    }

    // MARK: Linking

    @ViewBuilder
    private var buttons: some View {
        let waiting = linking.waitUntil.map { $0 > Date() } ?? false
        VStack(spacing: 10) {
            switch linking.phase {
            case .starting:
                progressLine("Opening GitHub…")
            case .browser:
                progressLine("Finish on GitHub. The code comes back by itself.")
                Button("Cancel linking", action: actions.cancelLink)
                    .buttonStyle(SecondaryButtonStyle(height: 46, fullWidth: true))
            case .sending:
                progressLine("Linking…")
            case .idle, .waitingForCode:
                if state.login == nil {
                    Button(linking.phase == .waitingForCode ? "Start again" : "Link GitHub") { actions.link(.install) }
                        .buttonStyle(PrimaryButtonStyle(height: 52))
                        .disabled(waiting)
                    Button("My repositories already have Nanode's app") { actions.link(.authorize) }
                        .buttonStyle(SecondaryButtonStyle(height: 46, fullWidth: true))
                        .disabled(waiting)
                } else {
                    Button("Add repositories") { actions.link(.install) }
                        .buttonStyle(SecondaryButtonStyle(height: 46, fullWidth: true))
                        .disabled(waiting)
                    Button("Refresh access") { actions.link(.authorize) }
                        .buttonStyle(SecondaryButtonStyle(height: 46, fullWidth: true))
                        .disabled(waiting)
                }
                if linking.phase == .waitingForCode {
                    Button("Cancel linking", action: actions.cancelLink)
                        .buttonStyle(SecondaryButtonStyle(height: 46, fullWidth: true))
                }
            }
            if linking.phase == .idle {
                Text(state.login == nil
                     ? "GitHub asks which repositories Nanode may use. Then a Nanode page shows a link code, which comes back to this app. Never give a link code to anyone."
                     : "Add repositories installs Nanode's app on more of them. Refresh access reads again which repositories you can push to.")
                    .type(.caption)
                    .foregroundStyle(Palette.text(0.45))
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 16)
                    .padding(.top, 2)
            }
        }
    }

    private func progressLine(_ text: String) -> some View {
        HStack(spacing: 10) {
            ProgressView().controlSize(.small).tint(Palette.text(0.6))
            Text(text)
                .type(.subtitle)
                .foregroundStyle(Palette.text(0.7))
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 16)
        .frame(minHeight: 46)
        .background(Palette.card, in: .capsule)
    }

    /// Only while this page's linking is in progress.
    private var pasteCard: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("Paste the link code the GitHub page just showed you")
                .type(.callout)
                .foregroundStyle(Palette.text)
            TextField("", text: $pasted, prompt: Text("Link code").foregroundStyle(Palette.text(0.3)))
                .type(.mono)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .textContentType(.oneTimeCode)
                .focused($pasteFocused)
                .padding(.horizontal, 14)
                .frame(height: 44)
                .background(Palette.field, in: .capsule)
                .submitLabel(.go)
                .onSubmit(submit)
            HStack {
                Text("Only a code from your own linking works. Never use a code someone sent you.")
                    .type(.caption)
                    .foregroundStyle(Palette.text(0.45))
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 8)
                Button("Link", action: submit)
                    .buttonStyle(SecondaryButtonStyle(height: 36))
                    .disabled(pasted.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
        .padding(16)
        .background(Palette.card, in: .rect(cornerRadius: 22, style: .continuous))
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
                .type(.caption)
                .foregroundStyle(Palette.amber)
                .padding(.horizontal, 16)
        }
        ForEach(state.installations) { installation in
            SettingsSection(title: installation.account) {
                if installation.repos.isEmpty {
                    Text("No repositories")
                        .type(.subtitle)
                        .foregroundStyle(Palette.text(0.45))
                        .padding(.horizontal, 16)
                        .frame(maxWidth: .infinity, minHeight: 50, alignment: .leading)
                }
                ForEach(installation.repos) { repo in
                    HStack {
                        Text(repo.name)
                            .type(.mono)
                            .foregroundStyle(Palette.text)
                            .lineLimit(1)
                        Spacer(minLength: 8)
                        Text(repo.defaultBranch)
                            .type(.monoTiny)
                            .foregroundStyle(Palette.text(0.4))
                    }
                    .padding(.horizontal, 16)
                    .frame(minHeight: 46)
                    .accessibilityElement(children: .combine)
                }
            }
        }
        if state.login != nil {
            Button("Unlink GitHub", role: .destructive) { confirmUnlink = true }
                .buttonStyle(DestructiveButtonStyle(height: 50))
                .disabled(busy)
        }
    }
}
