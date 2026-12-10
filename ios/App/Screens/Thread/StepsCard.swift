import SwiftUI

/// A run of tool calls in the prototype's "Plan" card language. There is no
/// plan behind it: each row is a step the agent took. Tap a row for its
/// command and the tail of its output.
struct StepsCard: View {
    let state: StepsState
    /// A step that ran in a terminal offers it ("Open in terminal").
    var openTerminal: (String) -> Void = { _ in }
    /// A step that started a background task offers its output.
    var openTask: (String) -> Void = { _ in }
    @State private var expanded: Set<String> = []
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var failures: Int { state.steps.filter { $0.status == .error }.count }
    private var running: Bool { state.steps.contains { $0.status == .running } }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            CardHeader("Steps") {
                if failures > 0 {
                    // The failed rows carry the mark; the count is words.
                    Text(failures == 1 ? "1 failed" : "\(failures) failed").foregroundStyle(Palette.textSecondary)
                } else if !running {
                    Text(state.steps.count == 1 ? "1 step" : "\(state.steps.count) steps")
                }
            }

            ForEach(state.steps) { step in
                VStack(alignment: .leading, spacing: 0) {
                    StepRow(step: step, expanded: expanded.contains(step.id)) {
                        withAnimation(Motion.rise(reduced: reduceMotion)) {
                            if expanded.contains(step.id) { expanded.remove(step.id) } else { expanded.insert(step.id) }
                        }
                    }
                    if expanded.contains(step.id), let taskID = step.taskID {
                        chip("Open output", systemImage: "text.alignleft") { openTask(taskID) }
                    } else if expanded.contains(step.id), let terminalID = step.terminalID {
                        chip("Open in terminal", systemImage: "terminal") { openTerminal(terminalID) }
                    }
                }
                .transition(.rise)
            }
        }
        .card(padding: CardHeader<EmptyView>.rowsInset)
        .animation(Motion.rise(reduced: reduceMotion), value: state.steps.map(\.id))
    }

    /// Where an expanded step leads: its terminal, or its task's output.
    private func chip(_ title: String, systemImage: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            ChipLabel(text: title, systemImage: systemImage)
        }
        .buttonStyle(.press())
        .padding(.leading, StepRow.textInset)
        .padding(.bottom, Spacing.xs)
        .transition(.rise)
    }
}

private struct StepRow: View {
    let step: StepState
    let expanded: Bool
    let toggle: () -> Void

    private var expandable: Bool { step.detail != nil || step.output != nil || step.taskID != nil }

    /// Where a row's text starts: past the dot.
    static let textInset = Layout.rowPadding + StepMark.size + Spacing.m

    var body: some View {
        Button(action: toggle) {
            HStack(alignment: .top, spacing: Spacing.m) {
                StepMark(status: step.status)
                    .padding(.top, 1)
                VStack(alignment: .leading, spacing: Spacing.xs) {
                    HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
                        Text(step.title)
                            .type(.rowTitle)
                            .foregroundStyle(titleColor)
                            .multilineTextAlignment(.leading)
                            .lineLimit(expanded ? nil : 2)
                        Spacer(minLength: 0)
                        statusText
                            .type(.caption, weight: .medium)
                    }
                    if expanded {
                        expandedDetail
                            .transition(.rise)
                    }
                }
            }
            .padding(.horizontal, Layout.rowPadding)
            .padding(.vertical, Spacing.m)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .buttonStyle(.row())
        .disabled(!expandable)
        .animation(Motion.tone, value: step.status)
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(step.title), \(statusWord)")
        .accessibilityHint(expandable ? (expanded ? "Hides the command" : "Shows the command and its output") : "")
    }

    private var titleColor: Color {
        switch step.status {
        case .running: Palette.text
        case .ok: Palette.textStrong
        case .error: Palette.text
        case .interrupted: Palette.textSecondary
        }
    }

    @ViewBuilder
    private var statusText: some View {
        switch step.status {
        case .running:
            Text("Running").foregroundStyle(Palette.textSecondary)
        case .ok:
            if let d = step.durationText { Text(d).foregroundStyle(Palette.textFaint) }
        case .error:
            Text(step.exitCode.map { "Exit \($0)" } ?? "Failed").foregroundStyle(Palette.textSecondary)
        case .interrupted:
            Text("Interrupted").foregroundStyle(Palette.textFaint)
        }
    }

    private var statusWord: String {
        switch step.status {
        case .running: "running"
        case .ok: "done" + (step.durationText.map { " in \($0)" } ?? "")
        case .error: "failed" + (step.exitCode.map { " with exit code \($0)" } ?? "")
        case .interrupted: "interrupted"
        }
    }

    private var expandedDetail: some View {
        VStack(alignment: .leading, spacing: Spacing.xs) {
            if let detail = step.detail {
                Text(detail)
                    .type(.monoSmall)
                    .foregroundStyle(Palette.textStrong)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .well()
            }
            if let output = step.output, !output.isEmpty {
                VStack(alignment: .leading, spacing: Spacing.xs) {
                    if step.outputTruncated {
                        Text("… earlier output trimmed")
                            .type(.monoTiny)
                            .foregroundStyle(Palette.textFaint)
                    }
                    Text(output)
                        .type(.monoSmall)
                        .foregroundStyle(Palette.textSecondary)
                        .textSelection(.enabled)
                        .lineLimit(40)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .well()
            }
        }
        .padding(.top, Spacing.xs)
    }
}
