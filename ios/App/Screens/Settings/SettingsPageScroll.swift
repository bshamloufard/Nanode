import SwiftUI

// The pages of Settings that hold the account's settings: machines,
// notifications, password and security. A model provider
// (ProviderPage) and usage (UsagePage) have files of their own.

/// A page of settings rows. Rows with an inline editor share `editing`, so
/// one is open at a time, and its Save is scrolled above the keyboard.
struct SettingsPageScroll<Content: View>: View {
    /// How long the keyboard takes to come up, and a little more.
    private static var keyboardRise: Duration { .milliseconds(450) }

    let title: String
    @ViewBuilder var content: (_ editing: Binding<SettingField?>) -> Content
    @State private var editing: SettingField?

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: Spacing.xxl) {
                    content($editing)
                }
                .padding(.horizontal, Layout.edge)
                .padding(.top, Spacing.s)
                .padding(.bottom, Spacing.xxl + Spacing.m)
            }
            .scrollDismissesKeyboard(.interactively)
            .onChange(of: editing) { _, field in
                guard field != nil else { return }
                Task {
                    // After the keyboard is up: the editor's Save above it.
                    try? await Task.sleep(for: Self.keyboardRise)
                    withAnimation(Motion.disclose) { proxy.scrollTo(SettingsEditorAnchor.id, anchor: .bottom) }
                }
            }
        }
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
    }
}

/// Something typed for one of the settings, on a glass sheet over them.
struct SettingsEntry<Content: View>: View {
    let title: String
    let isSending: Bool
    @ViewBuilder var content: Content

    var body: some View {
        NavigationStack {
            SettingsPageScroll(title: title) { _ in content }.leaves()
        }
        .staysUp(isSending)
    }
}

/// "Reading your settings…", while `GET /v1/me` has not answered.
struct SettingsLoading: View {
    var body: some View {
        HStack(spacing: Spacing.s) {
            Spinner()
            Text("Reading your settings…")
                .type(.subtitle)
                .foregroundStyle(Palette.textSecondary)
        }
        .frame(maxWidth: .infinity, minHeight: SettingsLayout.waitingRow)
    }
}
