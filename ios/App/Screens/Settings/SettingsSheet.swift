import SwiftUI

/// A minimal settings sheet: the account, the server, Sign out, the version.
/// Presented as a system sheet, which iOS 26 draws in Liquid Glass.
struct SettingsSheet: View {
    let state: SettingsState
    let signOut: () -> Void
    @State private var confirmSignOut = false
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 20) {
            HStack {
                Text("Settings")
                    .type(.sheetTitle)
                    .foregroundStyle(Palette.text)
                    .accessibilityAddTraits(.isHeader)
                Spacer()
                Button {
                    dismiss()
                } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 14, weight: .semibold))
                        .foregroundStyle(Palette.text)
                        .frame(width: 44, height: 44)
                }
                .buttonStyle(.glass)
                .buttonBorderShape(.circle)
                .accessibilityLabel("Close")
            }

            VStack(spacing: 0) {
                row("Account", state.email, mono: false)
                Rectangle().fill(Palette.hairline).frame(height: 0.5).padding(.leading, 16)
                row("Server", state.server, mono: true)
                Rectangle().fill(Palette.hairline).frame(height: 0.5).padding(.leading, 16)
                row("Version", state.version, mono: true)
            }
            .background(Color.white.opacity(0.05), in: .rect(cornerRadius: 20, style: .continuous))

            Spacer(minLength: 0)

            Button("Sign out") { confirmSignOut = true }
                .buttonStyle(DestructiveButtonStyle(height: 52))
        }
        .padding(.horizontal, 20)
        .padding(.top, 20)
        .padding(.bottom, 12)
        .presentationDetents([.medium])
        .presentationDragIndicator(.visible)
        .confirmationDialog("Sign out of Nanode?", isPresented: $confirmSignOut, titleVisibility: .visible) {
            Button("Sign out", role: .destructive, action: signOut)
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Threads keep running on the server.")
        }
    }

    private func row(_ label: String, _ value: String, mono: Bool) -> some View {
        HStack(alignment: .firstTextBaseline) {
            Text(label)
                .type(.rowTitle, weight: .regular)
                .foregroundStyle(Palette.text(0.6))
            Spacer(minLength: 16)
            Text(value)
                .type(mono ? .mono : .rowTitle, weight: .regular)
                .foregroundStyle(Palette.text)
                .lineLimit(1)
                .truncationMode(.middle)
                .textSelection(.enabled)
        }
        .padding(.horizontal, 16)
        .frame(minHeight: 50)
        .accessibilityElement(children: .combine)
    }
}
