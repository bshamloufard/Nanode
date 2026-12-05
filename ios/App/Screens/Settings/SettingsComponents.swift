import SwiftUI

// The settings pages' parts: sections on the content layer (cards, no
// glass), rows, and the inline editors for durations and money.

/// A titled card of rows, with an optional footer.
struct SettingsSection<Content: View>: View {
    var title: String?
    var footer: String?
    @ViewBuilder var content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let title {
                Text(title)
                    .type(.label)
                    .foregroundStyle(Palette.text(0.45))
                    .padding(.horizontal, 16)
                    .accessibilityAddTraits(.isHeader)
            }
            VStack(spacing: 0) {
                Group(subviews: content) { rows in
                    ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                        if index > 0 { SettingsDivider() }
                        row
                    }
                }
            }
            .background(Palette.card, in: .rect(cornerRadius: 20, style: .continuous))
            if let footer {
                Text(footer)
                    .type(.caption)
                    .foregroundStyle(Palette.text(0.45))
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.horizontal, 16)
            }
        }
    }
}

struct SettingsDivider: View {
    var body: some View {
        Rectangle().fill(Palette.hairline).frame(height: 0.5).padding(.leading, 16)
    }
}

/// A label and a value on one line.
struct SettingsValueRow: View {
    let label: String
    let value: String
    var mono = false

    var body: some View {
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
        }
        .padding(.horizontal, 16)
        .frame(minHeight: 50)
        .accessibilityElement(children: .combine)
    }
}

/// A row that opens a page.
struct SettingsLinkRow<Value: Hashable>: View {
    let label: String
    var detail: String?
    var systemImage: String?
    var tint: Color = Palette.text
    let value: Value

    var body: some View {
        NavigationLink(value: value) {
            HStack(spacing: 12) {
                if let systemImage {
                    Image(systemName: systemImage)
                        .font(.system(size: 15, weight: .medium))
                        .foregroundStyle(tint.opacity(0.8))
                        .frame(width: 22)
                        .accessibilityHidden(true)
                }
                Text(label)
                    .type(.rowTitle, weight: .regular)
                    .foregroundStyle(tint)
                Spacer(minLength: 12)
                if let detail {
                    Text(detail)
                        .type(.subtitle)
                        .foregroundStyle(Palette.text(0.45))
                        .lineLimit(1)
                }
                Image(systemName: "chevron.right")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(Palette.text(0.3))
                    .accessibilityHidden(true)
            }
            .padding(.horizontal, 16)
            .frame(minHeight: 50)
            .contentShape(.rect)
        }
        .buttonStyle(.press(0.98))
    }
}

/// A switch.
struct SettingsToggleRow: View {
    let label: String
    var detail: String?
    let isOn: Bool
    var enabled = true
    let set: @MainActor (Bool) -> Void

    var body: some View {
        Toggle(isOn: Binding(get: { isOn }, set: set)) {
            VStack(alignment: .leading, spacing: 3) {
                Text(label)
                    .type(.rowTitle, weight: .regular)
                    .foregroundStyle(Palette.text)
                if let detail {
                    Text(detail)
                        .type(.caption)
                        .foregroundStyle(Palette.text(0.45))
                }
            }
        }
        .tint(Palette.green)
        .disabled(!enabled)
        .padding(.horizontal, 16)
        .frame(minHeight: 50)
    }
}

/// The message under a setting: its range, or why it was not saved.
struct SettingsMessage: View {
    let text: String
    var isError = true

    var body: some View {
        Text(text)
            .type(.caption)
            .foregroundStyle(isError ? Palette.red : Palette.text(0.45))
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 16)
            .padding(.bottom, 12)
            .accessibilityLabel(isError ? "Error: \(text)" : text)
    }
}

// MARK: Editors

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

    var body: some View {
        VStack(spacing: 0) {
            Button {
                withAnimation(.snappy(duration: 0.3)) { isEditing.toggle() }
            } label: {
                HStack(alignment: .firstTextBaseline) {
                    Text(label)
                        .type(.rowTitle, weight: .regular)
                        .foregroundStyle(Palette.text)
                    Spacer(minLength: 12)
                    if saving {
                        ProgressView().controlSize(.mini).tint(Palette.text(0.5))
                    }
                    Text(value)
                        .type(.rowTitle, weight: .regular)
                        .foregroundStyle(Palette.text(isEditing ? 0.35 : 0.6))
                        .lineLimit(1)
                }
                .padding(.horizontal, 16)
                .frame(minHeight: 50)
                .contentShape(.rect)
            }
            .buttonStyle(.press(0.98))
            .accessibilityHint(isEditing ? "Closes the editor" : "Edits it")
            if isEditing {
                editor
                    .padding(.horizontal, 16)
                    .padding(.bottom, 12)
                    .transition(.opacity.combined(with: .move(edge: .top)))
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
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                TextField("", text: $text)
                    .keyboardType(.numberPad)
                    .type(.mono)
                    .focused($focused)
                    .padding(.horizontal, 14)
                    .frame(height: 44)
                    .background(Palette.field, in: .capsule)
                    .onChange(of: text) { _, new in
                        let digits = String(new.filter(\.isNumber).prefix(7))
                        if digits != new { text = digits }
                    }
                    .accessibilityLabel("Amount")
                Picker("Unit", selection: $unit) {
                    ForEach(units) { u in Text(u.name).tag(u) }
                }
                .pickerStyle(.menu)
                .tint(Palette.text(0.8))
                .frame(height: 44)
                .padding(.horizontal, 4)
                .background(Palette.quietFill, in: .capsule)
            }
            HStack {
                Text(range)
                    .type(.caption)
                    .foregroundStyle(Palette.text(0.45))
                Spacer()
                Button("Cancel", action: close)
                    .buttonStyle(SecondaryButtonStyle(height: 36))
                Button("Save") {
                    guard let n = Int64(text) else { return }
                    commit(n * unit.rawValue)
                }
                .buttonStyle(PrimaryButtonStyle(height: 36, fullWidth: false))
                .disabled(Int64(text) == nil)
            }
            .id(SettingsEditorAnchor.id)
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
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 6) {
                Text("$")
                    .type(.mono)
                    .foregroundStyle(Palette.text(0.5))
                TextField("0", text: $text)
                    .keyboardType(.decimalPad)
                    .type(.mono)
                    .focused($focused)
                    .accessibilityLabel("Dollars")
            }
            .padding(.horizontal, 14)
            .frame(height: 44)
            .background(Palette.field, in: .capsule)
            HStack {
                Text(hint)
                    .type(.caption)
                    .foregroundStyle(invalid ? Palette.red : Palette.text(0.45))
                    .contentTransition(.numericText())
                    .accessibilityAddTraits(.updatesFrequently)
                Spacer()
                Button("Cancel", action: close)
                    .buttonStyle(SecondaryButtonStyle(height: 36))
                Button("Save") {
                    guard let value = parsed else {
                        invalid = true
                        return
                    }
                    commit(value)
                }
                .buttonStyle(PrimaryButtonStyle(height: 36, fullWidth: false))
            }
            .id(SettingsEditorAnchor.id)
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
