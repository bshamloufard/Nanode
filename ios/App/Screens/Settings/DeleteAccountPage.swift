import SwiftUI

/// Deleting the account: what goes and what stays, the email typed to
/// confirm, then one more confirmation. There is no undo.
struct DeleteAccountPage: View {
    let email: String
    /// `limits.deletes_sign_in`; nil until `GET /v1/me` answered.
    let deletesSignIn: Bool?
    let delete: () async -> String?

    @State private var typed = ""
    @State private var confirming = false
    @State private var working = false
    @State private var error: String?

    private var matches: Bool {
        !email.isEmpty && typed.trimmingCharacters(in: .whitespaces).lowercased() == email.lowercased()
    }

    var body: some View {
        SettingsPageScroll(title: "Delete account") { _ in
            Text("Deleting your account cannot be undone.")
                .type(.sheetTitle)
                .foregroundStyle(Palette.text)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityAddTraits(.isHeader)

            list("Deleted", items: [
                "Every thread, its machine and its saved work",
                "Your secrets",
                "The link to your GitHub account",
                "Your devices and their notifications",
                "Your settings",
            ])
            list("Not deleted", items: notDeleted)

            VStack(alignment: .leading, spacing: Spacing.s) {
                SectionLabel("Type your email to confirm")
                TextField("", text: $typed, prompt: Text(email).foregroundStyle(Palette.textFaint))
                    .type(.rowTitle, weight: .regular)
                    .keyboardType(.emailAddress)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .inputField()
                    .disabled(working)
                    .accessibilityLabel("Type your email, \(email), to confirm")
            }

            if let error { SettingsMessage(text: error) }

            Button { confirming = true } label: { BusyLabel("Delete account", busy: working) }
                .buttonStyle(.action(.destructive, size: .large))
                .disabled(!matches || working || deletesSignIn == nil)
        }
        .staysUp(working)
        .confirmationDialog("Delete your account now?", isPresented: $confirming, titleVisibility: .visible) {
            Button("Delete account", role: .destructive, action: run)
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Everything listed as deleted goes, on every device. This cannot be undone.")
        }
    }

    private var notDeleted: [String] {
        var items = [
            "Commits, branches and pull requests on GitHub",
            "Nanode's app on your GitHub account: remove it there",
            "What the model and machine providers keep under their own rules",
        ]
        if deletesSignIn == false {
            items.append("Your sign-in itself: signing in again starts an empty account")
        }
        return items
    }

    private func run() {
        working = true
        error = nil
        Task {
            if let problem = await delete() {
                error = problem
                working = false
            }
            // On success the app signs out and this sheet goes with it.
        }
    }

    private func list(_ title: String, items: [String]) -> some View {
        SettingsSection(title: title) {
            ForEach(items, id: \.self) { item in
                RowLabel(item, color: title == "Deleted" ? Palette.text : Palette.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.vertical, Spacing.s)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }
}
