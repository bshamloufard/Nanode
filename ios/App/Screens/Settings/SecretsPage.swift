import SwiftUI
import UIKit

/// Secrets: names and dates only. A value is typed into a secure field,
/// sent once and forgotten; it is never shown again.
struct SecretsPage: View {
    let state: SecretsState
    let actions: SecretsActions
    @State private var editor: SecretEditor?
    @State private var deleting: String?

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 24) {
                if state.unavailable {
                    note("Secrets are not available on this server.")
                } else {
                    if state.secrets.isEmpty && state.loaded {
                        SecretsNotice()
                    }
                    Button("Add a secret") { editor = SecretEditor(name: nil) }
                        .buttonStyle(PrimaryButtonStyle(height: 52))
                        .disabled(!state.loaded || state.secrets.count >= SecretsState.maxCount)
                    list
                }
            }
            .padding(.horizontal, 16)
            .padding(.top, 8)
            .padding(.bottom, 40)
        }
        .background(Palette.background)
        .refreshable { actions.load() }
        .navigationTitle("Secrets")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear(perform: actions.load)
        .sheet(item: $editor) { editor in
            AddSecretSheet(fixedName: editor.name, existing: Set(state.secrets.map(\.name)), save: actions.save)
        }
        .confirmationDialog(
            "Delete \(deleting ?? "")?",
            isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }),
            titleVisibility: .visible,
            presenting: deleting
        ) { name in
            Button("Delete", role: .destructive) { actions.delete(name) }
            Button("Cancel", role: .cancel) {}
        } message: { _ in
            Text("Machines that start from now on will not have it. Terminals already open keep it until they close.")
        }
    }

    @ViewBuilder
    private var list: some View {
        if !state.loaded {
            if state.isLoading {
                ProgressView().tint(Palette.text(0.5)).frame(maxWidth: .infinity, minHeight: 80)
            } else if let error = state.error {
                note(error)
            }
        } else {
            SettingsSection(
                title: "\(state.secrets.count) of \(SecretsState.maxCount)",
                footer: "Values hold up to 64 KB each and 256 KB together. A change reaches terminals opened from now on, and the agent when its machine next starts."
            ) {
                if state.secrets.isEmpty {
                    Text("No secrets yet")
                        .type(.subtitle)
                        .foregroundStyle(Palette.text(0.45))
                        .padding(.horizontal, 16)
                        .frame(maxWidth: .infinity, minHeight: 50, alignment: .leading)
                }
                ForEach(state.secrets) { secret in row(secret) }
            }
            if let error = state.error { note(error) }
        }
    }

    private func row(_ secret: SecretRowState) -> some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                Text(secret.name)
                    .type(.mono)
                    .foregroundStyle(Palette.text)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Text(secret.updated)
                    .type(.caption)
                    .foregroundStyle(Palette.text(0.45))
            }
            Spacer(minLength: 8)
            Menu {
                Button("Replace value", systemImage: "pencil") { editor = SecretEditor(name: secret.name) }
                Button("Delete", systemImage: "trash", role: .destructive) { deleting = secret.name }
            } label: {
                Image(systemName: "ellipsis")
                    .font(.system(size: 15, weight: .semibold))
                    .foregroundStyle(Palette.text(0.6))
                    .frame(width: 44, height: 44)
                    .contentShape(.rect)
            }
            .accessibilityLabel("Actions for \(secret.name)")
        }
        .padding(.leading, 16)
        .padding(.trailing, 6)
        .frame(minHeight: 56)
    }

    private func note(_ text: String) -> some View {
        Text(text)
            .type(.subtitle)
            .foregroundStyle(Palette.text(0.6))
            .fixedSize(horizontal: false, vertical: true)
            .padding(16)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Palette.card, in: .rect(cornerRadius: 20, style: .continuous))
    }
}

private struct SecretEditor: Identifiable {
    var name: String?
    let id = UUID()
}

/// Where a secret's value goes (handoff section 6, Secrets), said before
/// one is saved.
struct SecretsNotice: View {
    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            Image(systemName: "eye")
                .font(.system(size: 15, weight: .medium))
                .foregroundStyle(Palette.amber)
                .padding(.top, 2)
                .accessibilityHidden(true)
            Text("Secrets are given to the agent in every one of your threads, as environment variables. The agent, and any program it runs, can read them. If the agent prints a secret, it is sent to the model provider with the rest of the conversation. Nanode hides secret values in the thread's history, but not in terminals.")
                .type(.subtitle)
                .foregroundStyle(Palette.text(0.75))
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(16)
        .background(Palette.amber.opacity(0.08), in: .rect(cornerRadius: 20, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 20, style: .continuous)
                .strokeBorder(Palette.amber.opacity(0.25), lineWidth: 1)
        }
    }
}

/// A name and a value. The value lives only in the secure field until
/// Save takes it out, hands it to the model once and clears the field.
private struct AddSecretSheet: View {
    let fixedName: String?
    let existing: Set<String>
    let save: (_ name: String, _ value: String) async -> String?

    @State private var name = ""
    @State private var hasValue = false
    @State private var saving = false
    @State private var error: String?
    @State private var field = SecretFieldHandle()
    @Environment(\.dismiss) private var dismiss

    /// The name as it will be saved: capitals, spaces as underscores.
    /// (Not rewritten in the field while typing, which drops keystrokes.)
    private var trimmed: String {
        name.trimmingCharacters(in: .whitespaces).uppercased().replacingOccurrences(of: " ", with: "_")
    }
    private var nameProblem: String? {
        trimmed.isEmpty ? nil : AccountController.nameProblem(trimmed)
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    SecretsNotice()
                    VStack(alignment: .leading, spacing: 8) {
                        Text("Name")
                            .type(.label)
                            .foregroundStyle(Palette.text(0.45))
                            .padding(.horizontal, 16)
                        TextField("", text: $name, prompt: Text("OPENAI_API_KEY").foregroundStyle(Palette.text(0.25)))
                            .type(.mono)
                            .textInputAutocapitalization(.characters)
                            .autocorrectionDisabled()
                            .disabled(fixedName != nil)
                            .padding(.horizontal, 16)
                            .frame(height: 48)
                            .background(Palette.field, in: .capsule)
                        if let nameProblem {
                            SettingsMessage(text: nameProblem)
                        } else if !trimmed.isEmpty && trimmed != name {
                            SettingsMessage(text: "Saved as \(trimmed)", isError: false)
                        } else if existing.contains(trimmed) && fixedName == nil {
                            SettingsMessage(text: "Saving replaces the value of \(trimmed).", isError: false)
                        }
                    }
                    VStack(alignment: .leading, spacing: 8) {
                        Text("Value")
                            .type(.label)
                            .foregroundStyle(Palette.text(0.45))
                            .padding(.horizontal, 16)
                        SecretValueField(handle: field, hasText: $hasValue)
                            .padding(.horizontal, 16)
                            .frame(height: 48)
                            .background(Palette.field, in: .capsule)
                        Text("Shown as dots, sent once, never shown again.")
                            .type(.caption)
                            .foregroundStyle(Palette.text(0.45))
                            .padding(.horizontal, 16)
                    }
                    if let error {
                        SettingsMessage(text: error)
                    }
                    Button {
                        submit()
                    } label: {
                        if saving { ProgressView().tint(Palette.onPrimary) } else { Text("Save") }
                    }
                    .buttonStyle(PrimaryButtonStyle(height: 52))
                    .disabled(saving || trimmed.isEmpty || nameProblem != nil || !hasValue)
                }
                .padding(.horizontal, 16)
                .padding(.top, 8)
                .padding(.bottom, 30)
            }
            .scrollDismissesKeyboard(.interactively)
            .background(Palette.background)
            .navigationTitle(fixedName == nil ? "New secret" : "Replace value")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button(role: .close) {
                        field.clear()
                        dismiss()
                    }
                }
            }
        }
        .presentationDetents([.large])
        .presentationBackground(Palette.background)
        .interactiveDismissDisabled(saving)
        .onAppear { if let fixedName { name = fixedName } }
        .onDisappear { field.clear() }
    }

    private func submit() {
        guard !saving, let value = field.take() else { return }
        saving = true
        error = nil
        let secretName = trimmed
        Task {
            let problem = await save(secretName, value)
            saving = false
            if let problem {
                // The value is gone from the field: it is typed again.
                error = problem
            } else {
                dismiss()
            }
        }
    }
}

/// Owns the secure field so its text can be taken out once and cleared,
/// without a copy in the view's state.
@MainActor
final class SecretFieldHandle {
    fileprivate weak var field: UITextField?

    /// The value, and the field emptied.
    func take() -> String? {
        guard let field, let text = field.text, !text.isEmpty else { return nil }
        field.text = ""
        field.sendActions(for: .editingChanged)
        return text
    }

    func clear() {
        field?.text = ""
        field?.sendActions(for: .editingChanged)
    }
}

/// A secure text field kept out of autocorrect, keyboard learning,
/// suggestions and the password manager's prompts.
private struct SecretValueField: UIViewRepresentable {
    let handle: SecretFieldHandle
    @Binding var hasText: Bool

    func makeUIView(context: Context) -> UITextField {
        let field = UITextField()
        field.isSecureTextEntry = true
        field.autocorrectionType = .no
        field.spellCheckingType = .no
        field.autocapitalizationType = .none
        field.smartQuotesType = .no
        field.smartDashesType = .no
        field.smartInsertDeleteType = .no
        field.inlinePredictionType = .no
        // No content type: neither a password (the password manager would
        // offer to save it) nor anything the keyboard suggests for.
        field.textContentType = UITextContentType(rawValue: "")
        field.passwordRules = nil
        field.textColor = UIColor(Palette.text)
        field.tintColor = UIColor(Palette.text)
        field.font = .monospacedSystemFont(ofSize: 15, weight: .regular)
        field.attributedPlaceholder = NSAttributedString(
            string: "Value", attributes: [.foregroundColor: UIColor(Palette.text(0.25))])
        field.accessibilityLabel = "Secret value"
        field.addTarget(context.coordinator, action: #selector(Coordinator.changed(_:)), for: .editingChanged)
        field.setContentHuggingPriority(.defaultLow, for: .horizontal)
        field.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        handle.field = field
        return field
    }

    func updateUIView(_ field: UITextField, context: Context) {
        handle.field = field
    }

    func makeCoordinator() -> Coordinator { Coordinator(hasText: $hasText) }

    final class Coordinator: NSObject {
        let hasText: Binding<Bool>
        init(hasText: Binding<Bool>) { self.hasText = hasText }

        @objc func changed(_ field: UITextField) {
            hasText.wrappedValue = !(field.text ?? "").isEmpty
        }
    }
}
