import SwiftUI

/// How many machines run at once, how long a turn may take, and when an
/// idle machine pauses and shuts down.
struct MachinesPage: View {
    let state: SettingsState
    let actions: SettingsActions

    var body: some View {
        SettingsPageScroll(title: "Machines") { editing in
            if let values = state.values {
                SettingsSection(
                    footer: "Each thread runs on a machine of its own. More threads than this wait for a free machine."
                ) {
                    threadsRow(values)
                }
                SettingsSection(
                    title: "When idle",
                    footer:
                        "A machine idle for the first time pauses; paused for the second, it is shut down and kept in storage. Both wake when you send a message."
                ) {
                    DurationRow(
                        label: "Pause after", field: .idleToWarm, secs: values.idleToWarmSecs,
                        units: [.minutes, .hours], limit: values.maxActiveThreadsLimit, state: state,
                        isEditing: editing.editing(.idleToWarm)
                    ) { actions.change(.idleToWarm(secs: $0)) }
                    DurationRow(
                        label: "Shut down after", field: .warmToCold, secs: values.warmToColdSecs,
                        units: [.hours, .days], limit: values.maxActiveThreadsLimit, state: state,
                        isEditing: editing.editing(.warmToCold)
                    ) { actions.change(.warmToCold(secs: $0)) }
                }
                SettingsSection(footer: "A turn that runs longer than this is stopped.") {
                    DurationRow(
                        label: "Longest turn", field: .maxTurn, secs: values.maxTurnSecs,
                        units: [.minutes, .hours], limit: values.maxActiveThreadsLimit, state: state,
                        isEditing: editing.editing(.maxTurn)
                    ) { actions.change(.maxTurn(secs: $0)) }
                }
            } else {
                SettingsLoading()
            }
        }
    }

    private func threadsRow(_ values: SettingsValues) -> some View {
        VStack(spacing: 0) {
            Stepper(
                value: Binding(
                    get: { values.maxActiveThreads },
                    set: { actions.change(.maxActiveThreads($0)) }
                ), in: 1...max(1, values.maxActiveThreadsLimit)
            ) {
                HStack(spacing: Spacing.s) {
                    RowLabel("Running at once")
                    Spacer(minLength: Spacing.xs)
                    if state.saving.contains(.maxActiveThreads) { Spinner(.mini) }
                    Text("\(values.maxActiveThreads)")
                        .type(.mono)
                        .foregroundStyle(Palette.textSecondary)
                        .contentTransition(.numericText())
                }
            }
            .listRow()
            SettingsMessage(
                text: state.errors[.maxActiveThreads]
                    ?? SettingRanges.text(.maxActiveThreads, limit: values.maxActiveThreadsLimit),
                isError: state.errors[.maxActiveThreads] != nil)
        }
    }
}
