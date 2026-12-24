import SwiftUI

/// A field under its name, and under the field what there is to say of it.
struct LabeledField<Field: View>: View {
    let label: String
    let field: Field

    init(_ label: String, @ViewBuilder field: () -> Field) {
        self.label = label
        self.field = field()
    }

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            SectionLabel(label)
            field
        }
    }
}

extension Text {
    /// What a field says while it is empty. A step stronger where it is also
    /// the field's only name.
    static func fieldPrompt(_ words: String, color: Color = Palette.textFaint) -> Text {
        Text(words).foregroundStyle(color)
    }
}
