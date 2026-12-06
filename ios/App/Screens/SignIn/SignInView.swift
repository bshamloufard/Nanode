import SwiftUI

/// Email and password, one primary button, the error inline, and a discreet
/// "Server" disclosure for which Nanode to talk to.
struct SignInView: View {
    let state: SignInState
    let signIn: @MainActor (String, String, ServerConfig) async throws -> Void

    @State private var email = ""
    @State private var password = ""
    @State private var server: ServerConfig = .empty
    @State private var showServer = false
    @State private var busy = false
    @State private var error: String?
    @FocusState private var field: Field?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private enum Field { case email, password, controlPlane, supabase, key }

    private var canSubmit: Bool {
        !busy && email.contains("@") && !password.isEmpty && server.isComplete
    }

    var body: some View {
        ZStack {
            AmbientGlow(tone: .idle)
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    VStack(alignment: .leading, spacing: Spacing.s) {
                        Text("NANODE")
                            .type(.monoSmall, weight: .medium)
                            .tracking(1.2)
                            .foregroundStyle(Palette.textTertiary)
                        Text("Sign in")
                            .type(.display)
                            .foregroundStyle(Palette.text)
                            .accessibilityAddTraits(.isHeader)
                        Text("Your agent and its computer, from your phone.")
                            .type(.callout, weight: .regular)
                            .foregroundStyle(Palette.textSecondary)
                    }
                    .padding(.top, 72)
                    .padding(.horizontal, Layout.rowInset)

                    VStack(spacing: Spacing.s) {
                        InputField(placeholder: "Email", text: $email)
                            .textContentType(.username)
                            .keyboardType(.emailAddress)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .submitLabel(.next)
                            .focused($field, equals: .email)
                            .onSubmit { field = .password }
                        InputField(placeholder: "Password", text: $password, secure: true)
                            .textContentType(.password)
                            .submitLabel(.go)
                            .focused($field, equals: .password)
                            .onSubmit(submit)
                    }
                    .padding(.top, Spacing.xxl)

                    if let error {
                        Label(error, systemImage: "exclamationmark.circle.fill")
                            .labelStyle(.titleAndIcon)
                            .type(.subtitle)
                            .foregroundStyle(Palette.red)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.horizontal, Layout.rowInset)
                            .padding(.top, Spacing.m)
                            .transition(.rise)
                    }

                    Button(action: submit) {
                        BusyLabel("Sign in", busy: busy)
                    }
                    .buttonStyle(.action(.primary, size: .large))
                    .disabled(!canSubmit)
                    .padding(.top, Spacing.xl)

                    serverDisclosure
                        .padding(.top, Spacing.xxl)
                }
                .padding(.horizontal, Layout.margin)
                .padding(.bottom, Spacing.xxl)
            }
            .scrollDismissesKeyboard(.interactively)
            .scrollIndicators(.hidden)
        }
        .onAppear {
            if server == .empty { server = state.server }
            if email.isEmpty, let last = state.lastEmail { email = last }
            if !state.server.isComplete { showServer = true }
        }
        .animation(Motion.rise(reduced: reduceMotion), value: error)
    }

    private var serverDisclosure: some View {
        VStack(alignment: .leading, spacing: Spacing.m) {
            HStack {
                DisclosureButton("Server", expanded: showServer) {
                    withAnimation(Motion.rise(reduced: reduceMotion)) { showServer.toggle() }
                }
                .accessibilityHint(showServer ? "Hides the server settings" : "Shows the server settings")
                Spacer()
                if !showServer, let host = URL(string: server.controlPlaneURL)?.host() {
                    Text(host)
                        .type(.monoSmall)
                        .foregroundStyle(Palette.textTertiary)
                }
            }
            .padding(.horizontal, Layout.rowInset)

            if showServer {
                VStack(alignment: .leading, spacing: Spacing.m) {
                    LabeledField(label: "Control plane URL", text: $server.controlPlaneURL, placeholder: "https://nanode.example.com")
                        .focused($field, equals: .controlPlane)
                    LabeledField(label: "Supabase URL", text: $server.supabaseURL, placeholder: "https://project.supabase.co")
                        .focused($field, equals: .supabase)
                    LabeledField(label: "Publishable key", text: $server.publishableKey, placeholder: "sb_publishable_…")
                        .focused($field, equals: .key)
                    Button {
                        server = .localStack
                        if email.isEmpty { email = "dev@example.test" }
                        field = .supabase
                    } label: {
                        Label("Local stack", systemImage: "laptopcomputer")
                            .labelStyle(.titleAndIcon)
                    }
                    .buttonStyle(.action(.secondary))
                    Text("The local stack (scripts/dev-up.sh) prints the Supabase URL and key when it starts.")
                        .type(.caption)
                        .foregroundStyle(Palette.textTertiary)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.horizontal, Layout.rowInset)
                }
                .transition(.rise)
            }
        }
    }

    private func submit() {
        guard canSubmit else { return }
        field = nil
        busy = true
        error = nil
        let (e, p, s) = (email.trimmingCharacters(in: .whitespaces), password, server)
        Task {
            do {
                try await signIn(e, p, s)
            } catch {
                self.error = error.localizedDescription
            }
            busy = false
        }
    }
}

/// A sign-in field: the shared input, with its placeholder as its name.
private struct InputField: View {
    let placeholder: String
    @Binding var text: String
    var secure = false

    var body: some View {
        Group {
            if secure {
                SecureField("", text: $text, prompt: Text(placeholder).foregroundStyle(Palette.textTertiary))
            } else {
                TextField("", text: $text, prompt: Text(placeholder).foregroundStyle(Palette.textTertiary))
            }
        }
        .type(.headline)
        .inputField()
        .accessibilityLabel(placeholder)
    }
}

private struct LabeledField: View {
    let label: String
    @Binding var text: String
    let placeholder: String

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            SectionLabel(label).padding(.horizontal, Layout.rowInset)
            TextField("", text: $text, prompt: Text(placeholder).foregroundStyle(Palette.textFaint))
                .type(.mono)
                .keyboardType(.URL)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .inputField()
                .accessibilityLabel(label)
        }
    }
}

/// Signed in, but this server does not let this account in.
struct NotAllowedView: View {
    let email: String
    let server: String
    let signOut: () -> Void

    var body: some View {
        ZStack {
            AmbientGlow(tone: .failed, intensity: 0.6)
            VStack(alignment: .leading, spacing: 0) {
                Spacer()
                VStack(alignment: .leading, spacing: Spacing.m) {
                    StatusLabel("Not allowed", color: Palette.red)
                    Text("This account can't use this server")
                        .type(.display)
                        .foregroundStyle(Palette.text)
                        .fixedSize(horizontal: false, vertical: true)
                        .accessibilityAddTraits(.isHeader)
                    Text("The server's operator hasn't added \(email). Ask them to, or sign in with another account.")
                        .type(.callout, weight: .regular)
                        .foregroundStyle(Palette.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                    Text(server)
                        .type(.mono)
                        .foregroundStyle(Palette.textTertiary)
                        .padding(.top, Spacing.xs)
                }
                .padding(.horizontal, Layout.rowInset)
                Spacer()
                Button("Sign out", action: signOut)
                    .buttonStyle(.action(.secondary, size: .large))
                    .padding(.bottom, Spacing.m)
            }
            .padding(.horizontal, Layout.margin)
        }
    }
}
