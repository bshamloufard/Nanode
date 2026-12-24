import SwiftUI

extension Binding where Value == SettingField? {
    /// Whether `field`'s editor is the one open.
    func editing(_ field: SettingField) -> Binding<Bool> {
        Binding<Bool>(
            get: { wrappedValue == field },
            set: { open in
                withAnimation(Motion.disclose) {
                    if open { wrappedValue = field } else if wrappedValue == field { wrappedValue = nil }
                }
            })
    }
}

/// A duration, edited inline in units.
struct DurationRow: View {
    let label: String
    let field: SettingField
    let secs: Int64
    let units: [DurationUnit]
    let limit: Int
    let state: SettingsState
    @Binding var isEditing: Bool
    let commit: (Int64) -> Void

    var body: some View {
        SettingsEditableRow(
            label: label, value: Formats.duration(secs), saving: state.saving.contains(field),
            error: state.errors[field], isEditing: $isEditing
        ) {
            DurationEditor(
                secs: secs, units: units, range: SettingRanges.text(field, limit: limit),
                commit: { value in
                    commit(value)
                    isEditing = false
                },
                close: { isEditing = false })
        }
    }
}

/// An amount of money, edited inline in dollars.
struct MoneyRow: View {
    let label: String
    let field: SettingField
    let micros: Int64
    let state: SettingsState
    @Binding var isEditing: Bool
    let commit: (Int64) -> Void

    var body: some View {
        SettingsEditableRow(
            label: label, value: Formats.budget(micros), saving: state.saving.contains(field),
            error: state.errors[field], isEditing: $isEditing
        ) {
            MoneyEditor(
                micros: micros,
                commit: { value in
                    commit(value)
                    isEditing = false
                },
                close: { isEditing = false })
        }
    }
}
