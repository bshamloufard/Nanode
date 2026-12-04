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
            HStack {
                Text("Steps")
                Spacer()
                if failures > 0 {
                    Text(failures == 1 ? "1 failed" : "\(failures) failed").foregroundStyle(Palette.red)
                } else if !running {
                    Text(state.steps.count == 1 ? "1 step" : "\(state.steps.count) steps")
                }
            }
            .type(.label)
            .foregroundStyle(Palette.text(0.45))
            .padding(.horizontal, 12)
            .padding(.top, 12)
            .padding(.bottom, 6)
            .accessibilityElement(children: .combine)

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
                            Label("Open in terminal", systemImage: "terminal")
                                .type(.label)
                                .foregroundStyle(Palette.text(0.85))
                                .padding(.horizontal, 12)
                                .frame(height: 32)
                                .background(Palette.quietFill, in: .capsule)
                                .frame(minHeight: 44)
                        }
                        .buttonStyle(.press(0.94))
                        .padding(.leading, 40)
                        .padding(.bottom, 4)
                        .transition(.rise)
                    }
                }
                .transition(.rise)
            }
        }
        .padding(6)
        .background(Palette.card, in: .rect(cornerRadius: 22, style: .continuous))
        .animation(Motion.rise(reduced: reduceMotion), value: state.steps.map(\.id))
    }
}

private struct StepRow: View {
    let step: StepState
    let expanded: Bool
    let toggle: () -> Void

    private var expandable: Bool { step.detail != nil || step.output != nil }

    var body: some View {
        Button(action: toggle) {
            HStack(alignment: .top, spacing: 12) {
                StepDot(status: step.status)
                    .padding(.top, 1)
                VStack(alignment: .leading, spacing: 4) {
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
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
            .padding(.horizontal, 12)
            .padding(.vertical, 11)
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(.rect)
        }
        .buttonStyle(StepButtonStyle())
        .disabled(!expandable)
        .animation(.easeInOut(duration: 0.4), value: step.status)
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(step.title), \(statusWord)")
        .accessibilityHint(expandable ? (expanded ? "Hides the command" : "Shows the command and its output") : "")
    }

    private var titleColor: Color {
        switch step.status {
        case .running: Palette.text
        case .ok: Palette.text(0.75)
        case .error: Palette.text
        case .interrupted: Palette.text(0.5)
        }
    }

    @ViewBuilder
    private var statusText: some View {
        switch step.status {
        case .running:
            Text("Running").foregroundStyle(Palette.blue)
        case .ok:
            if let d = step.durationText { Text(d).foregroundStyle(Palette.text(0.35)) }
        case .error:
            Text(step.exitCode.map { "Exit \($0)" } ?? "Failed").foregroundStyle(Palette.red)
        case .interrupted:
            Text("Interrupted").foregroundStyle(Palette.text(0.35))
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
        VStack(alignment: .leading, spacing: 6) {
            if let detail = step.detail {
                Text(detail)
                    .type(.monoSmall)
                    .foregroundStyle(Palette.text(0.75))
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 8)
                    .background(Palette.background, in: .rect(cornerRadius: 10, style: .continuous))
            }
            if let output = step.output, !output.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    if step.outputTruncated {
                        Text("… earlier output trimmed")
                            .type(.monoTiny)
                            .foregroundStyle(Palette.text(0.35))
                    }
                    Text(output)
                        .type(.monoSmall)
                        .foregroundStyle(Palette.text(0.6))
                        .textSelection(.enabled)
                        .lineLimit(40)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 10)
                .padding(.vertical, 8)
                .background(Palette.background, in: .rect(cornerRadius: 10, style: .continuous))
            }
        }
        .padding(.top, 4)
    }
}

/// Blue pulsing while running, a check when done, red when it failed, a
/// dim dash when interrupted.
private struct StepDot: View {
    let status: StepStatus

    var body: some View {
        ZStack {
            switch status {
            case .running:
                Circle().strokeBorder(Palette.blue, lineWidth: 1.5)
                StatusDot(color: Palette.blue, size: 6, pulsing: true, period: 1.2)
            case .ok:
                Circle().fill(Color.white.opacity(0.1))
                Image(systemName: "checkmark")
                    .font(.system(size: 9, weight: .bold))
                    .foregroundStyle(Palette.text(0.7))
            case .error:
                Circle().fill(Palette.red.opacity(0.2))
                Image(systemName: "xmark")
                    .font(.system(size: 8, weight: .bold))
                    .foregroundStyle(Palette.red)
            case .interrupted:
                Circle().strokeBorder(Palette.text(0.2), lineWidth: 1.5)
                Capsule().fill(Palette.text(0.35)).frame(width: 6, height: 1.5)
            }
        }
        .frame(width: 18, height: 18)
        .transition(.opacity)
        .accessibilityHidden(true)
    }
}

private struct StepButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .background(
                configuration.isPressed ? Color.white.opacity(0.05) : .clear,
                in: .rect(cornerRadius: 16, style: .continuous)
            )
            .scaleEffect(configuration.isPressed ? 0.98 : 1)
            .animation(configuration.isPressed ? Motion.pressDown : Motion.pressRelease, value: configuration.isPressed)
    }
}
