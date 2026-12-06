import SwiftUI

/// This month's usage: the total, then each thread that still exists.
struct UsagePage: View {
    let state: UsageState
    let refresh: () -> Void

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Spacing.xxl) {
                if let total = state.total {
                    totalCard(total)
                    if !state.threads.isEmpty {
                        SettingsSection(title: "By thread") {
                            ForEach(state.threads) { row in threadRow(row) }
                        }
                    }
                } else if state.isLoading {
                    EmptyState(mark: .progress, title: "").frame(minHeight: 240)
                } else if state.failed {
                    EmptyState(mark: .symbol("exclamationmark.triangle"), title: "Usage could not be read",
                               detail: "Pull to try again.")
                        .frame(minHeight: 240)
                } else {
                    EmptyState(mark: .symbol("chart.bar"), title: "No usage this month")
                        .frame(minHeight: 240)
                }
            }
            .pageContent()
        }
        .background(Palette.background)
        .refreshable { refresh() }
        .navigationTitle(state.period.isEmpty ? "Usage" : state.period)
        .navigationBarTitleDisplayMode(.inline)
        .onAppear(perform: refresh)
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
            .padding(.horizontal, Layout.cardPadding)
            .padding(.bottom, Spacing.s)
            SettingsSection {
                SettingsValueRow(label: "Model", value: total.modelCost, mono: true)
                SettingsValueRow(label: "Machine", value: total.machineCost, mono: true)
                SettingsValueRow(label: "Tokens", value: total.tokens, mono: true)
                SettingsValueRow(label: "Machine time", value: total.machineTime, mono: true)
                SettingsValueRow(label: "Stored now", value: total.stored, mono: true)
            }
            Text(state.failed
                 ? "Showing the last figures read; the latest could not be read."
                 : "The total includes deleted threads, so it can be more than the threads below add up to.")
                .cardCaption(state.failed ? Palette.amber : Palette.textTertiary)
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
