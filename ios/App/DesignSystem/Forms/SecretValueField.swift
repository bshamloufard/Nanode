import SwiftUI
import UIKit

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
