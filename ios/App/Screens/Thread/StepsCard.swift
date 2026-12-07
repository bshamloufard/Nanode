import SwiftUI

/// A run of tool calls in the prototype's "Plan" card language. There is no
/// plan behind it: each row is a step the agent took. Tap a row for its
/// command and the tail of its output.
struct StepsCard: View {
    let state: StepsState
    /// A step that ran in a terminal offers it ("Open in terminal").
    var openTerminal: (String) -> Void = { _ in }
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
                    if expanded.contains(step.id), let terminalID = step.terminalID {
                        Button {
                            openTerminal(terminalID)
                        } label: {
                            ChipLabel(text: "Open in terminal", systemImage: "terminal")
                        }
                        .buttonStyle(.press())
                        .padding(.leading, StepRow.textInset)
                        .padding(.bottom, Spacing.xs)
                        .transition(.rise)
                    }
                }
                .transition(.rise)
            }
        }
        .card(padding: CardHeader<EmptyView>.rowsInset)
        .animation(Motion.rise(reduced: reduceMotion), value: state.steps.map(\.id))
    }
}

private struct StepRow: View {
    let step: StepState
    let expanded: Bool
    let toggle: () -> Void

    private var expandable: Bool { step.detail != nil || step.output != nil }

    /// Where a row's text starts: past the dot.
    static let textInset = Layout.rowPadding + StepDot.size + Spacing.m

    var body: some View {
        Button(action: toggle) {
            HStack(alignment: .top, spacing: Spacing.m) {
                StepDot(status: step.status)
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

/// A step's mark, and the only colour in its row: the agent's colour
/// pulsing while it runs, a grey check when done, the failed colour when it
/// failed, a dim dash when interrupted.
private struct StepDot: View {
    static let size: CGFloat = 18
    let status: StepStatus

    var body: some View {
        ZStack {
            switch status {
            case .running:
                Circle().strokeBorder(Tone.agent.color, lineWidth: 1.5)
                StatusDot(color: Tone.agent.color, size: 6, pulsing: true)
            case .ok:
                Circle().fill(Palette.fill)
                Image(systemName: "checkmark")
                    .icon(.micro, weight: .bold)
                    .foregroundStyle(Palette.textStrong)
            case .error:
                Circle().fill(Tone.failed.color)
                Image(systemName: "xmark")
                    .icon(.micro, weight: .bold)
                    .foregroundStyle(Palette.onPrimary)
            case .interrupted:
                Circle().strokeBorder(Palette.textFaint, lineWidth: 1.5)
                Capsule().fill(Palette.textFaint).frame(width: 6, height: 1.5)
            }
        }
        .frame(width: Self.size, height: Self.size)
        .transition(.opacity)
        .accessibilityHidden(true)
    }
}
