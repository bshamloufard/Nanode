import SwiftUI

/// Usage: this month's spend, the budgets that stop a turn, and each
/// thread's share.
struct UsagePage: View {
    let state: SettingsState
    let actions: SettingsActions

    private var usage: UsageState { state.usage }

    var body: some View {
        SettingsPageScroll(title: usage.period.isEmpty ? "Usage" : usage.period) { editing in
            if let total = usage.total {
                totalCard(total)
            } else if usage.isLoading {
                EmptyState(mark: .progress, title: "").frame(minHeight: SettingsLayout.waitingUsage)
            } else if usage.failed {
                EmptyState(
                    mark: .symbol("exclamationmark.triangle"), title: "Usage could not be read",
                    detail: "Pull to try again."
                )
                .frame(minHeight: SettingsLayout.waitingUsage)
            } else {
                EmptyState(mark: .symbol("chart.bar"), title: "No usage this month")
                    .frame(minHeight: SettingsLayout.waitingUsage)
            }
            if let values = state.values {
                SettingsSection(
                    title: "Budgets",
                    footer:
                        "Checked before each model call: past a budget, the turn stops. Calls on your API keys and machine time count; calls on a plan cost nothing here. Storage counts toward the monthly budget only."
                ) {
                    MoneyRow(
                        label: "Per thread", field: .threadBudget, micros: values.threadBudgetMicros,
                        state: state, isEditing: editing.editing(.threadBudget)
                    ) {
                        actions.change(.threadBudget(micros: $0))
                    }
                    MoneyRow(
                        label: "Per month", field: .monthlyBudget, micros: values.monthlyBudgetMicros,
                        state: state, isEditing: editing.editing(.monthlyBudget)
                    ) {
                        actions.change(.monthlyBudget(micros: $0))
                    }
                }
            }
            if usage.total != nil, !usage.threads.isEmpty {
                SettingsSection(
                    title: "By thread",
                    footer: "The total includes deleted threads, so it can be more than these add up to."
                ) {
                    ForEach(usage.threads) { row in threadRow(row) }
                }
            }
        }
        .pulledForNews(isLoading: usage.isLoading, load: actions.refreshUsage)
        .onAppear(perform: actions.refreshUsage)
    }

    private func totalCard(_ total: UsageFigures) -> some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            VStack(alignment: .leading, spacing: Spacing.xs) {
                Text(total.cost)
                    .type(.display)
                    .foregroundStyle(Palette.text)
                    .contentTransition(.numericText())
                Text("Spent this month")
                    .type(.subtitle)
                    .foregroundStyle(Palette.textSecondary)
            }
            .padding(.bottom, Spacing.s)
            SettingsSection {
                SettingsValueRow(label: "Models", value: total.modelCost, mono: true)
                SettingsValueRow(label: "Machines", value: total.machineCost, mono: true)
                SettingsValueRow(label: "Tokens", value: total.tokens, mono: true)
                SettingsValueRow(label: "Machine time", value: total.machineTime, mono: true)
                SettingsValueRow(label: "Stored now", value: total.stored, mono: true)
            }
            if usage.failed {
                Text("Showing the last figures read; the latest could not be read.")
                    .smallPrint(flag: .user)
            }
        }
    }

    private func threadRow(_ row: ThreadUsageRow) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: Spacing.m) {
            VStack(alignment: .leading, spacing: Spacing.xs) {
                RowLabel(row.title)
                    .lineLimit(1)
                Text("\(row.figures.tokens) · \(row.figures.machineTime) machine · \(row.figures.stored)")
                    .type(.monoTiny)
                    .foregroundStyle(Palette.textTertiary)
                    .lineLimit(1)
            }
            Spacer(minLength: Spacing.s)
            Text(row.figures.cost)
                .type(.mono)
                .foregroundStyle(Palette.textStrong)
        }
        .padding(.vertical, Spacing.m)
        .listRow()
        .accessibilityElement(children: .combine)
    }
}
