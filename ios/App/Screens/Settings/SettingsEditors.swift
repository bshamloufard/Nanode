import SwiftUI

/// The open editor's buttons, scrolled above the keyboard.
enum SettingsEditorAnchor {
    static let id = "settings-editor-actions"
}

/// A unit a duration is typed in.
enum DurationUnit: Int64, CaseIterable, Identifiable {
    case minutes = 60
    case hours = 3_600
    case days = 86_400

    var id: Int64 { rawValue }
    var name: String {
        switch self {
        case .minutes: "minutes"
        case .hours: "hours"
        case .days: "days"
        }
    }
}

extension AnyTransition {
    /// What opens under a row comes down from it as it fades in. With
    /// Reduce Motion nothing slides: it only fades.
    static func unfold(reduced: Bool) -> AnyTransition {
        reduced ? .opacity : .opacity.combined(with: .move(edge: .top))
    }
}

/// A row with a value that opens an editor under it on a tap. The editor
/// takes digits (and a unit or a decimal point), checks nothing itself and
/// hands the value to `commit`; the model checks the range and says it.
struct SettingsEditableRow<Editor: View>: View {
    let label: String
    let value: String
    var saving = false
    let error: String?
    @Binding var isEditing: Bool
    @ViewBuilder var editor: Editor
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(spacing: 0) {
            Button {
                withAnimation(Motion.disclose) { isEditing.toggle() }
            } label: {
                HStack(alignment: .firstTextBaseline) {
                    RowLabel(label)
                    Spacer(minLength: Spacing.m)
                    if saving { Spinner(.mini) }
                    RowLabel(value, color: isEditing ? Palette.textFaint : Palette.textSecondary)
                        .lineLimit(1)
                }
                .listRow()
            }
            .buttonStyle(.press(.row))
            .accessibilityHint(isEditing ? "Closes the editor" : "Edits it")
            if isEditing {
                editor
                    .padding(.bottom, Spacing.m)
                    .transition(.unfold(reduced: reduceMotion))
            }
            if let error {
                SettingsMessage(text: error)
            }
        }
        .clipped()
    }
}

/// Digits and a unit, then Save.
struct DurationEditor: View {
    let secs: Int64
    let units: [DurationUnit]
    let range: String
    let commit: (Int64) -> Void
    let close: () -> Void
    @State private var text = ""
    @State private var unit: DurationUnit = .minutes
    @FocusState private var focused: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            HStack(spacing: Spacing.s) {
                TextField("", text: $text)
                    .keyboardType(.numberPad)
                    .type(.mono)
                    .focused($focused)
                    .inputField()
                    .onChange(of: text) { _, new in
                        let digits = String(new.filter(\.isNumber).prefix(7))
                        if digits != new { text = digits }
                    }
                    .accessibilityLabel("Amount")
                Menu {
                    Picker("Unit", selection: $unit) {
                        ForEach(units) { u in Text(u.name).tag(u) }
                    }
                } label: {
                    ChipLabel(text: unit.name, chevron: .upDown)
                }
                .accessibilityLabel("Unit: \(unit.name)")
            }
            EditorActions(hint: range, canSave: Int64(text) != nil, close: close) {
                guard let n = Int64(text) else { return }
                commit(n * unit.rawValue)
            }
        }
        .onAppear {
            unit = units.last { secs % $0.rawValue == 0 && secs / $0.rawValue >= 1 } ?? units[0]
            text = String(secs / unit.rawValue)
            focused = true
        }
    }
}

/// Dollars, then Save. The text is read back as integer micro-dollars,
/// with the user's locale, and the amount it reads is shown before Save.
struct MoneyEditor: View {
    let micros: Int64
    let commit: (Int64) -> Void
    let close: () -> Void
    @State private var text = ""
    @State private var invalid = false
    @FocusState private var focused: Bool

    /// What the field reads now (nil while empty or not an amount).
    private var parsed: Int64? { Formats.micros(fromDollars: text) }

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            HStack(spacing: Spacing.xs) {
                Text("$")
                    .type(.mono)
                    .foregroundStyle(Palette.textSecondary)
                TextField("0", text: $text)
                    .keyboardType(.decimalPad)
                    .type(.mono)
                    .focused($focused)
                    .accessibilityLabel("Dollars")
            }
            .inputField()
            EditorActions(hint: hint, hintIsError: invalid, close: close) {
                guard let value = parsed else {
                    invalid = true
                    return
                }
                commit(value)
            }
        }
        .onChange(of: text) { _, _ in invalid = false }
        .onAppear {
            text = micros > 0 ? Self.editable(micros) : ""
            focused = true
        }
    }

    /// The amount Save would keep, or why it would not.
    private var hint: String {
        if invalid || (parsed == nil && !text.trimmingCharacters(in: .whitespaces).isEmpty) {
            return "Not an amount. Type it like 25 or \(Formats.exampleDollars())"
        }
        guard let parsed, parsed > 0 else { return "0 is no budget" }
        return "Saves \(Formats.dollarsPreview(parsed))"
    }

    /// The stored amount as the user types one: their decimal separator, no grouping.
    private static func editable(_ micros: Int64) -> String {
        let text = Formats.exactDollars(micros)
        let decimal = Locale.current.decimalSeparator ?? "."
        return decimal == "." ? text : text.replacingOccurrences(of: ".", with: decimal)
    }
}

/// An inline editor's last line: what Save would do (or why not), then
/// Cancel and Save.
private struct EditorActions: View {
    let hint: String
    var hintIsError = false
    var canSave = true
    let close: () -> Void
    let save: () -> Void

    var body: some View {
        HStack(spacing: Spacing.s) {
            Text(hint)
                .contentTransition(.numericText())
                .flagged(hintIsError ? .failed : nil)
                .type(.caption)
                .foregroundStyle(hintIsError ? Palette.textSecondary : Palette.textTertiary)
                .accessibilityAddTraits(.updatesFrequently)
            Spacer(minLength: 0)
            Button("Cancel", action: close)
                .buttonStyle(.action(.secondary, size: .small))
            Button("Save", action: save)
                .buttonStyle(.action(.primary, size: .small))
                .disabled(!canSave)
        }
        .id(SettingsEditorAnchor.id)
    }
}
