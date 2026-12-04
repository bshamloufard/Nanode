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
        ScrollView {
            VStack(alignment: .leading, spacing: 24) {
                Text("Deleting your account cannot be undone.")
                    .type(.sheetTitle)
                    .foregroundStyle(Palette.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityAddTraits(.isHeader)

                list("Deleted", symbol: "xmark.circle.fill", color: Palette.red, items: [
                    "Every thread, its machine and its saved work",
                    "Your secrets",
                    "The link to your GitHub account",
                    "Your devices and their notifications",
                    "Your settings",
                ])
                list("Not deleted", symbol: "minus.circle.fill", color: Palette.text(0.45), items: notDeleted)

                VStack(alignment: .leading, spacing: 8) {
                    Text("Type your email to confirm")
                        .type(.label)
                        .foregroundStyle(Palette.text(0.45))
                        .padding(.horizontal, 16)
                    TextField("", text: $typed, prompt: Text(email).foregroundStyle(Palette.text(0.25)))
                        .type(.rowTitle, weight: .regular)
                        .keyboardType(.emailAddress)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .padding(.horizontal, 16)
                        .frame(height: 48)
                        .background(Palette.field, in: .capsule)
                        .disabled(working)
                        .accessibilityLabel("Type your email, \(email), to confirm")
                }

                if let error {
                    SettingsMessage(text: error)
                }

                Button {
                    confirming = true
                } label: {
                    if working { ProgressView().tint(Palette.red) } else { Text("Delete account") }
                }
                .buttonStyle(DestructiveButtonStyle(height: 52))
                .disabled(!matches || working || deletesSignIn == nil)
            }
            .padding(.horizontal, 16)
            .padding(.top, 8)
            .padding(.bottom, 40)
        }
        .scrollDismissesKeyboard(.interactively)
        .background(Palette.background)
        .navigationTitle("Delete account")
        .navigationBarTitleDisplayMode(.inline)
        .interactiveDismissDisabled(working)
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

    private func list(_ title: String, symbol: String, color: Color, items: [String]) -> some View {
        SettingsSection(title: title) {
            ForEach(items, id: \.self) { item in
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Image(systemName: symbol)
                        .font(.system(size: 13))
                        .foregroundStyle(color)
                        .accessibilityHidden(true)
                    Text(item)
                        .type(.rowTitle, weight: .regular)
                        .foregroundStyle(Palette.text(0.85))
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 0)
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 13)
            }
        }
    }
}
