import SwiftUI

/// The model new threads start on, chosen from the ones the user can run.
/// One they cannot (no plan or key for its provider) says so.
struct DefaultModelRow: View {
    let state: SettingsState
    let actions: SettingsActions
    @State private var choosing = false

    var body: some View {
        if let values = state.values {
            let runnable = state.models.filter(\.available)
            let current = state.models.first { $0.id == values.defaultModelID }
            let name = current?.name ?? values.defaultModelID
            VStack(spacing: 0) {
                Button { choosing = true } label: {
                    HStack(spacing: Spacing.m) {
                        RowLabel("Default model")
                        Spacer(minLength: Spacing.m)
                        if state.saving.contains(.defaultModel) { Spinner(.mini) }
                        Text(name)
                            .type(.rowTitle, weight: .regular)
                            .foregroundStyle(Palette.textTertiary)
                            .lineLimit(1)
                        Glyph("chevron.right", size: .micro, color: Palette.textFaint)
                    }
                    .listRow()
                }
                .buttonStyle(.press(.row))
                .disabled(runnable.isEmpty)
                .accessibilityLabel("Default model, \(name)")
                if let error = state.errors[.defaultModel] {
                    SettingsMessage(text: error)
                } else if let current, !current.available {
                    SettingsMessage(text: "Nothing runs \(current.name) yet. Connect \(ProviderCopy.name(current.provider)) above, or pick another.")
                }
            }
            .glassSheet(isPresented: $choosing, look: .rising) {
                DefaultModelChoice(groups: Self.byProvider(runnable), chosen: values.defaultModelID) {
                    actions.change(.defaultModel(id: $0))
                }
            }
        }
    }

    /// Models in groups: one per provider, in the order they come.
    static func byProvider(_ models: [ModelChoice]) -> [(name: String, models: [ModelChoice])] {
        var groups: [(name: String, models: [ModelChoice])] = []
        for model in models {
            let name = ProviderCopy.name(model.provider)
            if let i = groups.firstIndex(where: { $0.name == name }) {
                groups[i].models.append(model)
            } else {
                groups.append((name, [model]))
            }
        }
        return groups
    }
}

private struct DefaultModelChoice: View {
    let groups: [(name: String, models: [ModelChoice])]
    let chosen: String
    let choose: (String) -> Void
    @Namespace private var checks

    var body: some View {
        ChoicePage(title: "Default model") {
            ForEach(groups, id: \.name) { group in
                SectionLabel(group.name)
                    .padding(.horizontal, Layout.edge)
                    .padding(.top, Spacing.m)
                ForEach(group.models) { model in
                    ChoiceRow(name: model.name, detail: model.description, value: model.id, chosen: chosen, checks: checks) { id in
                        withAnimation(ChoiceMotion.check) { choose(id) }
                    }
                }
            }
        }
    }
}
