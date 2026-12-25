import NanodeProto
import SwiftUI

/// A page outside the app.
private struct OutsideLink: View {
    let title: String
    let url: URL
    @Environment(\.openURL) private var openURL

    var body: some View {
        Button {
            openURL(url)
        } label: {
            HStack(spacing: Spacing.xs) {
                Text(title)
                Glyph("arrow.up.right", size: .micro, color: Palette.textSecondary)
            }
            .type(.subtitle)
            .foregroundStyle(Palette.textSecondary)
            .frame(minHeight: Layout.tapTarget)
        }
    }
}

// MARK: - API key

/// A key, pasted into a secure field, sent once for the server to check
/// with the provider and keep. It lives only in the field until Connect
/// takes it out.
struct APIKeySheet: View {
    let provider: ModelProvider
    let save: (_ provider: ModelProvider, _ key: String) async -> String?
    @State private var hasKey = false
    @State private var sending = Sending()
    @State private var field = SecretFieldHandle()
    @Environment(\.leave) private var leave

    private var source: (page: String, url: URL?, placeholder: String) { ProviderCopy.keySource(provider) }

    var body: some View {
        SettingsEntry(title: "\(ProviderCopy.name(provider)) API key", isSending: sending.isSending) {
            EntryNote(
                "Nanode checks the key with \(ProviderCopy.company(provider)), then keeps it encrypted on your server. It is never shown again, and never enters a machine."
            )
            LabeledField("API key") {
                SecretValueField(
                    handle: field, hasText: $hasKey, placeholder: source.placeholder,
                    label: "\(ProviderCopy.name(provider)) API key"
                )
                .inputField()
                if let url = source.url { OutsideLink(title: source.page, url: url) }
            }
            if let error = sending.problem { SettingsMessage(text: error) }
            Button(action: submit) {
                BusyLabel(
                    sending.isSending ? "Checking with \(ProviderCopy.company(provider))…" : "Connect",
                    busy: sending.isSending)
            }
            .buttonStyle(.action(.primary, size: .large))
            .disabled(sending.isSending || !hasKey)
        }
        .onDisappear { field.clear() }
    }

    private func submit() {
        // Refused, the key is gone from the field: it is pasted again.
        guard !sending.isSending, let key = field.take() else { return }
        sending.send {
            await save(provider, key)
        } taken: {
            leave()
        }
    }
}

// MARK: - Claude plan

/// The token `claude setup-token` prints, pasted into a secure field and
/// sent once to keep. Signing in happens on Anthropic's own page, from
/// the user's computer: Nanode never shows a Claude sign-in (decision 0032).
struct ClaudePlanSheet: View {
    let save: (_ token: String) async -> String?
    @State private var hasToken = false
    @State private var sending = Sending()
    @State private var field = SecretFieldHandle()
    @Environment(\.leave) private var leave

    static let command = "claude setup-token"

    var body: some View {
        SettingsEntry(title: "Claude plan", isSending: sending.isSending) {
            EntryNote(
                "On a computer with Claude Code, run this command. It opens Anthropic's sign-in page, then prints a token that lasts a year."
            )
            LabeledField("Command") {
                CopyButton(text: Self.command) { copies in
                    HStack(spacing: Spacing.m) {
                        Text(Self.command)
                            .type(.mono)
                            .foregroundStyle(Palette.text)
                        Spacer(minLength: Spacing.m)
                        Text(copies > 0 ? "Copied" : "Copy")
                            .type(.subtitle)
                            .foregroundStyle(Palette.textSecondary)
                    }
                    .listRow()
                }
                .buttonStyle(.press(.row))
                .accessibilityLabel("Copy the command \(Self.command)")
                if let url = URL(string: "https://code.claude.com/docs/en/setup") {
                    OutsideLink(title: "Install Claude Code", url: url)
                }
            }
            LabeledField("Token") {
                SecretValueField(
                    handle: field, hasText: $hasToken, placeholder: "sk-ant-oat01-…",
                    label: "Claude Code token"
                )
                .inputField()
            }
            if let error = sending.problem { SettingsMessage(text: error) }
            Button(action: submit) { BusyLabel(sending.isSending ? "Connecting…" : "Connect", busy: sending.isSending) }
                .buttonStyle(.action(.primary, size: .large))
                .disabled(sending.isSending || !hasToken)
            Text(
                "Nanode keeps the token encrypted and gives it only to Claude Code in your own machines. Your plan's limits apply, shared with your other Claude use."
            )
            .smallPrint()
        }
        .onDisappear { field.clear() }
    }

    private func submit() {
        guard !sending.isSending, let token = field.take() else { return }
        sending.send {
            await save(token)
        } taken: {
            leave()
        }
    }
}
