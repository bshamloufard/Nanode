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
                    VStack(alignment: .leading, spacing: 10) {
                        Text("NANODE")
                            .type(.monoSmall, weight: .medium)
                            .tracking(1.2)
                            .foregroundStyle(Palette.text(0.45))
                        Text("Sign in")
                            .type(.display)
                            .foregroundStyle(Palette.text)
                            .accessibilityAddTraits(.isHeader)
                        Text("Your agent and its computer, from your phone.")
                            .type(.callout, weight: .regular)
                            .foregroundStyle(Palette.text(0.6))
                    }
                    .padding(.top, 72)
                    .padding(.horizontal, 8)

                    VStack(spacing: 10) {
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
                    .padding(.top, 36)

                    if let error {
                        Label(error, systemImage: "exclamationmark.circle.fill")
                            .labelStyle(.titleAndIcon)
                            .type(.subtitle, size: 13.5)
                            .foregroundStyle(Palette.red)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.horizontal, 8)
                            .padding(.top, 12)
                            .transition(.rise)
                    }

                    Button(action: submit) {
                        ZStack {
                            Text("Sign in").opacity(busy ? 0 : 1)
                            if busy { ProgressView().tint(Palette.onPrimary) }
                        }
                    }
                    .buttonStyle(PrimaryButtonStyle(height: 52))
                    .disabled(!canSubmit)
                    .padding(.top, 20)

                    serverDisclosure
                        .padding(.top, 28)
                }
                .padding(.horizontal, 20)
                .padding(.bottom, 40)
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
        VStack(alignment: .leading, spacing: 12) {
            Button {
                withAnimation(Motion.rise(reduced: reduceMotion)) { showServer.toggle() }
            } label: {
                HStack(spacing: 6) {
                    Text("Server")
                    Image(systemName: "chevron.right")
                        .font(.system(size: 10, weight: .semibold))
                        .rotationEffect(.degrees(showServer ? 90 : 0))
                    Spacer()
                    if !showServer, let host = URL(string: server.controlPlaneURL)?.host() {
                        Text(host).type(.monoSmall)
                    }
                }
                .type(.label)
                .foregroundStyle(Palette.text(0.45))
                .frame(minHeight: 44)
                .contentShape(.rect)
            }
            .buttonStyle(.press(0.97))
            .padding(.horizontal, 8)
            .accessibilityHint(showServer ? "Hides the server settings" : "Shows the server settings")

            if showServer {
                VStack(spacing: 10) {
                    LabeledField(label: "Control plane URL", text: $server.controlPlaneURL, placeholder: "https://nanode.example.com")
                        .focused($field, equals: .controlPlane)
                    LabeledField(label: "Supabase URL", text: $server.supabaseURL, placeholder: "https://project.supabase.co")
                        .focused($field, equals: .supabase)
                    LabeledField(label: "Publishable key", text: $server.publishableKey, placeholder: "sb_publishable_…")
                        .focused($field, equals: .key)
                    HStack {
                        Button {
                            server = .localStack
                            if email.isEmpty { email = "dev@example.test" }
                            field = .supabase
                        } label: {
                            Label("Local stack", systemImage: "laptopcomputer")
                                .labelStyle(.titleAndIcon)
                        }
                        .buttonStyle(SecondaryButtonStyle(height: 40))
                        Spacer()
                    }
                    Text("The local stack (scripts/dev-up.sh) prints the Supabase URL and key when it starts.")
                        .type(.caption)
                        .foregroundStyle(Palette.text(0.4))
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, 8)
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

/// A rounded input on the dark surface (not glass: it is content).
private struct InputField: View {
    let placeholder: String
    @Binding var text: String
    var secure = false

    var body: some View {
        Group {
            if secure {
                SecureField("", text: $text, prompt: Text(placeholder).foregroundStyle(Palette.text(0.4)))
            } else {
                TextField("", text: $text, prompt: Text(placeholder).foregroundStyle(Palette.text(0.4)))
            }
        }
        .type(.headline)
        .foregroundStyle(Palette.text)
        .padding(.horizontal, 18)
        .frame(height: 52)
        .background(Palette.field, in: .capsule)
        .accessibilityLabel(placeholder)
    }
}

private struct LabeledField: View {
    let label: String
    @Binding var text: String
    let placeholder: String

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(label)
                .type(.caption, weight: .medium)
                .foregroundStyle(Palette.text(0.5))
                .padding(.horizontal, 8)
            TextField("", text: $text, prompt: Text(placeholder).foregroundStyle(Palette.text(0.3)))
                .type(.mono)
                .foregroundStyle(Palette.text)
                .keyboardType(.URL)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .padding(.horizontal, 16)
                .frame(height: 46)
                .background(Palette.field, in: .rect(cornerRadius: 16, style: .continuous))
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
                VStack(alignment: .leading, spacing: 12) {
                    HStack(spacing: 8) {
                        StatusDot(color: Palette.red, size: 8)
                        Text("Not allowed")
                            .type(.label, weight: .semibold)
                            .foregroundStyle(Palette.red)
                    }
                    Text("This account can't use this server")
                        .type(.display)
                        .foregroundStyle(Palette.text)
                        .fixedSize(horizontal: false, vertical: true)
                        .accessibilityAddTraits(.isHeader)
                    Text("The server's operator hasn't added \(email). Ask them to, or sign in with another account.")
                        .type(.callout, weight: .regular)
                        .foregroundStyle(Palette.text(0.6))
                        .fixedSize(horizontal: false, vertical: true)
                    Text(server)
                        .type(.mono)
                        .foregroundStyle(Palette.text(0.4))
                        .padding(.top, 4)
                }
                .padding(.horizontal, 8)
                Spacer()
                Button("Sign out", action: signOut)
                    .buttonStyle(DestructiveButtonStyle(height: 52))
                    .padding(.bottom, 12)
            }
            .padding(.horizontal, 20)
        }
    }
}
