import SwiftUI

/// This month's usage: the total, then each thread that still exists.
struct UsagePage: View {
    let state: UsageState
    let refresh: () -> Void

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 28) {
                if let total = state.total {
                    totalCard(total)
                    if !state.threads.isEmpty {
                        SettingsSection(title: "By thread") {
                            ForEach(state.threads) { row in threadRow(row) }
                        }
                    }
                } else if state.isLoading {
                    ProgressView().tint(Palette.text(0.5)).frame(maxWidth: .infinity, minHeight: 120)
                } else {
                    Text(state.failed ? "Usage could not be read. Pull to try again." : "No usage this month.")
                        .type(.subtitle)
                        .foregroundStyle(Palette.text(0.5))
                        .frame(maxWidth: .infinity, minHeight: 120)
                }
            }
            .padding(.horizontal, 16)
            .padding(.top, 8)
            .padding(.bottom, 40)
        }
        .background(Palette.background)
        .refreshable { refresh() }
        .navigationTitle(state.period.isEmpty ? "Usage" : state.period)
        .navigationBarTitleDisplayMode(.inline)
        .onAppear(perform: refresh)
    }

    private func totalCard(_ total: UsageFigures) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            VStack(alignment: .leading, spacing: 4) {
                Text(total.cost)
                    .type(.display)
                    .foregroundStyle(Palette.text)
                    .contentTransition(.numericText())
                Text("Spent this month")
                    .type(.subtitle)
                    .foregroundStyle(Palette.text(0.5))
            }
            .padding(.horizontal, 16)
            .padding(.bottom, 8)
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
                .type(.caption)
                .foregroundStyle(state.failed ? Palette.amber : Palette.text(0.45))
                .fixedSize(horizontal: false, vertical: true)
                .padding(.horizontal, 16)
        }
    }

    private func threadRow(_ row: ThreadUsageRow) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                Text(row.title)
                    .type(.rowTitle, weight: .regular)
                    .foregroundStyle(Palette.text)
                    .lineLimit(1)
                Text("\(row.figures.tokens) · \(row.figures.machineTime) machine · \(row.figures.stored)")
                    .type(.monoTiny)
                    .foregroundStyle(Palette.text(0.45))
                    .lineLimit(1)
            }
            Spacer(minLength: 8)
            Text(row.figures.cost)
                .type(.mono)
                .foregroundStyle(Palette.text(0.8))
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
        .accessibilityElement(children: .combine)
    }
}
