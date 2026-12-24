import NanodeProto
import SwiftUI

// The settings pages' parts: groups of rows, which are words on glass, and
// the inline editors for durations and money.

/// The settings pages' own measures.
enum SettingsLayout {
    /// A provider's mark over its page, and the column it has in a row.
    static let mark: CGFloat = 26
    static let markColumn: CGFloat = 22
    /// How tall a place stands while it has nothing to show: a line, a
    /// page of rows, the month's spend.
    static let waitingRow: CGFloat = 80
    static let waitingPage: CGFloat = 120
    static let waitingUsage: CGFloat = 160
}

/// What a page of settings is about, over its rows.
struct SettingsHeading: View {
    let title: String
    let detail: String
    /// The detail needs the user: it takes the tone's mark.
    var flag: Tone?
    /// A model provider's own mark.
    var provider: ModelProvider?
    var busy = false

    var body: some View {
        HStack(spacing: Spacing.m) {
            if let provider { ProviderMark(provider: provider, size: SettingsLayout.mark) }
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                Text(title)
                    .type(.headline, weight: .semibold)
                    .foregroundStyle(Palette.text)
                Text(detail)
                    .type(.subtitle)
                    .foregroundStyle(Palette.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .flagged(flag)
            }
            Spacer(minLength: 0)
            if busy { Spinner() }
        }
        .accessibilityElement(children: .combine)
    }
}

/// Rows that belong together, under a name of their own, and what there is
/// to say of them.
struct SettingsSection<Content: View>: View {
    var title: String?
    var footer: String?
    @ViewBuilder var content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.xs) {
            if let title { SectionLabel(title) }
            VStack(spacing: 0) { content }
            if let footer { Text(footer).smallPrint() }
        }
    }
}

/// A row's name, on the left.
struct RowLabel: View {
    let text: String
    var color: Color = Palette.text

    init(_ text: String, color: Color = Palette.text) {
        self.text = text
        self.color = color
    }

    var body: some View {
        Text(text)
            .type(.headline)
            .foregroundStyle(color)
    }
}

/// A label and a value on one line.
struct SettingsValueRow: View {
    let label: String
    let value: String
    var mono = false

    var body: some View {
        HStack(alignment: .firstTextBaseline) {
            RowLabel(label, color: Palette.textSecondary)
            Spacer(minLength: Spacing.l)
            Text(value)
                .type(mono ? .mono : .headline, weight: .regular)
                .foregroundStyle(Palette.text)
                .lineLimit(1)
                .truncationMode(.middle)
        }
        .listRow()
        .accessibilityElement(children: .combine)
    }
}

/// A row that opens a page.
struct SettingsLinkRow: View {
    let label: String
    var detail: String?
    /// The detail needs the user: it takes the tone's mark.
    var flag: Tone?
    /// A model provider's row leads with the provider's own mark.
    var provider: ModelProvider?
    /// It leads to something that cannot be undone: its name is in the
    /// failed colour, as the platform writes a destructive action.
    var destructive = false
    let page: SettingsPage
    @Environment(\.settingsPath) private var path

    var body: some View {
        Button { path.wrappedValue.append(page) } label: {
            HStack(spacing: Spacing.m) {
                if let provider {
                    ProviderMark(provider: provider).frame(width: SettingsLayout.markColumn)
                }
                RowLabel(label, color: destructive ? Tone.failed.color : Palette.text)
                Spacer(minLength: Spacing.m)
                if let detail {
                    Text(detail)
                        .type(.rowTitle, weight: .regular)
                        .foregroundStyle(flag == nil ? Palette.textTertiary : Palette.textSecondary)
                        .lineLimit(1)
                        .flagged(flag)
                }
                Glyph("chevron.right", size: .micro, color: Palette.textFaint)
            }
            .listRow()
        }
        .buttonStyle(.press(.row))
    }
}

/// A row that acts on a tap: its name, and a spinner while it works.
struct SettingsButtonRow: View {
    let label: String
    /// It removes or ends something: its name is in the failed colour.
    var destructive = false
    /// It opens a page outside the app: an arrow at the end says so.
    var external = false
    var busy = false
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: Spacing.m) {
                RowLabel(label, color: destructive ? Tone.failed.color : Palette.text)
                Spacer(minLength: Spacing.m)
                if busy {
                    Spinner(.mini)
                } else if external {
                    Glyph("arrow.up.right", size: .micro, color: Palette.textFaint)
                }
            }
            .listRow()
            .contentShape(.rect)
        }
        .buttonStyle(.press(.row))
        .disabled(busy)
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
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                RowLabel(label)
                if let detail {
                    Text(detail)
                        .type(.caption)
                        .foregroundStyle(Palette.textTertiary)
                }
            }
        }
        // On is the done colour, as the platform's switch is green.
        .tint(Tone.done.color)
        .disabled(!enabled)
        .listRow()
    }
}

/// The message under a setting: its range, or why it was not saved.
struct SettingsMessage: View {
    let text: String
    var isError = true

    var body: some View {
        Text(text)
            .smallPrint(flag: isError ? .failed : nil)
            .padding(.bottom, Spacing.m)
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
