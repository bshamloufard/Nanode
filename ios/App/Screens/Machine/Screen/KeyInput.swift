import SwiftUI
import UIKit

/// The system keyboard with no field to show for it: what is typed goes straight to the machine.
///
/// A text field that stays empty stands behind it. Every insertion is
/// reported and refused, and a backspace is reported each time, even with
/// nothing typed this visit, because UIKit still calls `deleteBackward` on
/// an empty field. The caller gives it a frame of a point or less; it
/// shows nothing, takes no touches and is hidden from VoiceOver.
struct KeyInput: UIViewRepresentable {
    /// True shows the keyboard. Set back to false when the keyboard goes away by itself (the app dismissed it, another field took it).
    @Binding var isActive: Bool
    /// Text the keyboard inserted (a character, an autofilled code, a paste).
    let insert: (String) -> Void
    /// Backspace, including when nothing was typed this visit.
    let backspace: () -> Void
    /// Return.
    let enter: () -> Void

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeUIView(context: Context) -> Field {
        let field = Field()
        field.delegate = context.coordinator
        field.autocorrectionType = .no
        field.autocapitalizationType = .none
        field.spellCheckingType = .no
        field.smartQuotesType = .no
        field.smartDashesType = .no
        field.smartInsertDeleteType = .no
        field.inlinePredictionType = .no
        // A code that arrives by Messages is offered above the keyboard.
        field.textContentType = .oneTimeCode
        field.keyboardAppearance = .dark
        // Nothing to see: the field is always empty, and the caret is clear.
        field.textColor = .clear
        field.tintColor = .clear
        field.isAccessibilityElement = false
        field.accessibilityElementsHidden = true
        return field
    }

    func updateUIView(_ field: Field, context: Context) {
        context.coordinator.parent = self
        if isActive != field.isFirstResponder {
            context.coordinator.settle(field)
        }
    }

    static func dismantleUIView(_ field: Field, coordinator: Coordinator) {
        // Detached first, so resigning here does not write to the binding
        // in the middle of SwiftUI's update.
        field.delegate = nil
        field.resignFirstResponder()
    }

    /// The empty field. It reports a backspace on every press and is left
    /// out of hit testing, so a touch never lands on it.
    final class Field: UITextField {
        override func deleteBackward() {
            // Not passed on: there is nothing in the field to delete.
            (delegate as? Coordinator)?.parent.backspace()
        }

        // Out of hit testing rather than `isUserInteractionEnabled = false`,
        // which can stop a text field from becoming first responder.
        override func point(inside point: CGPoint, with event: UIEvent?) -> Bool { false }

        override func didMoveToWindow() {
            super.didMoveToWindow()
            // UIKit refuses the keyboard to a field outside a window, so a
            // field asked for it before it had one takes it now.
            if window != nil { (delegate as? Coordinator)?.settle(self) }
        }
    }

    final class Coordinator: NSObject, UITextFieldDelegate {
        var parent: KeyInput

        init(_ parent: KeyInput) {
            self.parent = parent
        }

        /// Brings the field's first responder in line with `isActive`,
        /// after the current update: starting or ending editing inside a
        /// SwiftUI update would change state while it is being drawn.
        func settle(_ field: Field) {
            Task { [weak field] in
                guard let field, field.window != nil else { return }
                if parent.isActive, !field.isFirstResponder {
                    // Refused (the app is not active): the keyboard key
                    // says so rather than staying lit with no keyboard.
                    if !field.becomeFirstResponder() { parent.isActive = false }
                } else if !parent.isActive, field.isFirstResponder {
                    field.resignFirstResponder()
                }
            }
        }

        func textField(
            _ textField: UITextField, shouldChangeCharactersIn range: NSRange, replacementString string: String
        ) -> Bool {
            if !string.isEmpty { parent.insert(string) }
            return false
        }

        func textFieldShouldReturn(_ textField: UITextField) -> Bool {
            parent.enter()
            return false
        }

        func textFieldDidEndEditing(_ textField: UITextField) {
            // The keyboard went away by itself (dismissed, or another field
            // took it). Deferred, as this can come during a SwiftUI update.
            Task { [weak textField] in
                guard let textField, !textField.isFirstResponder, parent.isActive else { return }
                parent.isActive = false
            }
        }
    }
}
