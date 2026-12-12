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
            VStack(alignment: .leading, spacing: Spacing.xxl) {
                if state.unavailable {
                    note("Secrets are not available on this server.")
                } else {
                    if state.secrets.isEmpty && state.loaded {
                        SecretsNotice()
                    }
                    Button("Add a secret") { editor = SecretEditor(name: nil) }
                        .buttonStyle(.action(.primary, size: .large))
                        .disabled(!state.loaded || state.secrets.count >= SecretsState.maxCount)
                    list
                }
            }
            .pageContent()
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
                EmptyState(mark: .progress, title: "").frame(minHeight: 120)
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
                        .foregroundStyle(Palette.textTertiary)
                        .listRow(alignment: .leading)
                }
                ForEach(state.secrets) { secret in row(secret) }
            }
            if let error = state.error { note(error) }
        }
    }

    private func row(_ secret: SecretRowState) -> some View {
        HStack(spacing: Spacing.m) {
            VStack(alignment: .leading, spacing: Spacing.xs) {
                Text(secret.name)
                    .type(.mono)
                    .foregroundStyle(Palette.text)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Text(secret.updated)
                    .type(.caption)
                    .foregroundStyle(Palette.textTertiary)
            }
            Spacer(minLength: Spacing.s)
            Menu {
                Button("Replace value", systemImage: "pencil") { editor = SecretEditor(name: secret.name) }
                Button("Delete", systemImage: "trash", role: .destructive) { deleting = secret.name }
            } label: {
                Glyph("ellipsis", color: Palette.textSecondary).iconControl(.plain)
            }
            .accessibilityLabel("Actions for \(secret.name)")
            // The control's target reaches the card's edge; its glyph sits
            // on the card's inset.
            .padding(.trailing, -Spacing.m)
        }
        .padding(.vertical, Spacing.xs)
        .listRow()
    }

    private func note(_ text: String) -> some View {
        Text(text)
            .type(.subtitle)
            .foregroundStyle(Palette.textSecondary)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .card(padding: Layout.cardPadding)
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
        HStack(alignment: .top, spacing: Spacing.m) {
            Glyph("eye", color: Tone.user.color)
                .padding(.top, Spacing.xxs)
            Text("Secrets are given to the agent in every one of your threads, as environment variables. The agent, and any program it runs, can read them. If the agent prints a secret, it is sent to the model provider with the rest of the conversation. Nanode hides secret values in the thread's history, but not in terminals.")
                .type(.subtitle)
                .foregroundStyle(Palette.textStrong)
                .fixedSize(horizontal: false, vertical: true)
        }
        .panel()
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
                VStack(alignment: .leading, spacing: Spacing.xl) {
                    SecretsNotice()
                    VStack(alignment: .leading, spacing: Spacing.s) {
                        SectionLabel("Name").padding(.horizontal, Layout.cardPadding)
                        TextField("", text: $name, prompt: Text("OPENAI_API_KEY").foregroundStyle(Palette.textFaint))
                            .type(.mono)
                            .textInputAutocapitalization(.characters)
                            .autocorrectionDisabled()
                            .disabled(fixedName != nil)
                            .inputField()
                        if let nameProblem {
                            SettingsMessage(text: nameProblem)
                        } else if !trimmed.isEmpty && trimmed != name {
                            SettingsMessage(text: "Saved as \(trimmed)", isError: false)
                        } else if existing.contains(trimmed) && fixedName == nil {
                            SettingsMessage(text: "Saving replaces the value of \(trimmed).", isError: false)
                        }
                    }
                    VStack(alignment: .leading, spacing: Spacing.s) {
                        SectionLabel("Value").padding(.horizontal, Layout.cardPadding)
                        SecretValueField(handle: field, hasText: $hasValue)
                            .inputField()
                        Text("Shown as dots, sent once, never shown again.")
                            .cardCaption()
                    }
                    if let error {
                        SettingsMessage(text: error)
                    }
                    Button {
                        submit()
                    } label: {
                        BusyLabel("Save", busy: saving)
                    }
                    .buttonStyle(.action(.primary, size: .large))
                    .disabled(saving || trimmed.isEmpty || nameProblem != nil || !hasValue)
                }
                .pageContent()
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
        .appSheet()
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
/// suggestions and the password manager's prompts: a secret's value, a
/// model provider's key.
struct SecretValueField: UIViewRepresentable {
    let handle: SecretFieldHandle
    @Binding var hasText: Bool
    var placeholder = "Value"
    var label = "Secret value"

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
        field.font = .monospacedSystemFont(ofSize: TypeStyle.mono.size, weight: .regular)
        field.attributedPlaceholder = NSAttributedString(
            string: placeholder, attributes: [.foregroundColor: UIColor(Palette.textFaint)])
        field.accessibilityLabel = label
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
