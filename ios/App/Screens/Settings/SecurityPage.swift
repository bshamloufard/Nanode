import SwiftUI
import UIKit

/// The sign-in (the email, the server, the password), where credentials
/// are kept, and deleting the account.
struct SecurityPage: View {
    let email: String
    let server: String
    let actions: SettingsActions
    @State private var changing = false

    var body: some View {
        SettingsPageScroll(title: "Password and security") { _ in
            SettingsSection(
                title: "Sign-in",
                footer: "Model keys, plan sign-ins and secrets are stored encrypted on your server. Keys and ChatGPT sign-ins never enter a machine; secrets are given to the agent, which can read them."
            ) {
                SettingsValueRow(label: "Email", value: email)
                SettingsValueRow(label: "Server", value: server, mono: true)
                SettingsButtonRow(label: "Change password") { changing = true }
            }
            SettingsSection {
                SettingsLinkRow(label: "Delete account", destructive: true, page: .deleteAccount)
            }
        }
        .glassSheet(isPresented: $changing) {
            ChangePasswordSheet(change: actions.changePassword)
        }
    }
}

/// The current password, then the new one twice.
private struct ChangePasswordSheet: View {
    let change: (_ old: String, _ new: String) async -> String?
    @State private var old = ""
    @State private var new = ""
    @State private var again = ""
    @State private var saving = false
    @State private var error: String?
    @FocusState private var focused: Field?
    @Environment(\.leave) private var leave

    private enum Field { case old, new, again }

    private var mismatch: Bool { !again.isEmpty && again != new }

    var body: some View {
        SettingsEntry(title: "Change password", isSending: saving) {
            field("Current password", text: $old, field: .old, content: .password)
            VStack(alignment: .leading, spacing: Spacing.s) {
                field("New password", text: $new, field: .new, content: .newPassword)
                field("New password again", text: $again, field: .again, content: .newPassword)
                if mismatch {
                    SettingsMessage(text: "The two new passwords differ.")
                } else {
                    Text("At least 8 characters. Other devices stay signed in.").smallPrint()
                }
            }
            if let error { SettingsMessage(text: error) }
            Button(action: submit) { BusyLabel("Change password", busy: saving) }
                .buttonStyle(.action(.primary, size: .large))
                .disabled(saving || old.isEmpty || new.count < 8 || again != new)
        }
        .onAppear { focused = .old }
    }

    private func field(_ label: String, text: Binding<String>, field: Field, content: UITextContentType) -> some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            SectionLabel(label)
            SecureField("", text: text)
                .textContentType(content)
                .type(.rowTitle, weight: .regular)
                .focused($focused, equals: field)
                .inputField()
                .disabled(saving)
                .accessibilityLabel(label)
        }
    }

    private func submit() {
        guard !saving else { return }
        saving = true
        error = nil
        Task {
            let problem = await change(old, new)
            saving = false
            if let problem {
                error = problem
            } else {
                leave()
            }
        }
    }
}
