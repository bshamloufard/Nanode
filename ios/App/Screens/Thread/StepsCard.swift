import SwiftUI

private extension WorkCategory {
    var symbol: String {
        switch self {
        case .files: "doc.on.doc"
        case .browser: "globe"
        case .terminal: "terminal"
        case .computer: "desktopcomputer"
        case .other: "wrench.and.screwdriver"
        }
    }
}

struct StepsCard: View {
    let sequence: WorkSequence
    let openTerminal: (String) -> Void
    let openTask: (String) -> Void

    init(sequence: WorkSequence, openTerminal: @escaping (String) -> Void, openTask: @escaping (String) -> Void) {
        self.sequence = sequence
        self.openTerminal = openTerminal
        self.openTask = openTask
    }

    init(state: StepsState, openTerminal: @escaping (String) -> Void, openTask: @escaping (String) -> Void) {
        self.init(sequence: WorkSequence(id: state.id, entries: [.steps(state)]),
                  openTerminal: openTerminal, openTask: openTask)
    }

    // Keep the reader's place across folds and incoming calls.
    @State private var open = false
    @State private var categories: Set<WorkCategory> = []
    @State private var showNotes = false
    @State private var fullHistory: Set<WorkCategory> = []
    @State private var expanded: Set<String> = []
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var motion: Animation? { reduceMotion ? nil : Motion.disclose }

    var body: some View {
        let count = sequence.calls.count
        VStack(alignment: .leading, spacing: 0) {
            WorkHeading(symbol: "clock.arrow.circlepath", title: count == 1 ? "1 step" : "\(count) steps",
                        statuses: sequence.calls.map(\.step.status), detail: sequence.detail, expanded: open) {
                withAnimation(motion) { open.toggle() }
            }
            if open {
                contents
                    .padding(.horizontal, Spacing.m)
                    .padding(.vertical, Spacing.xs)
                    .background(Palette.card, in: .rounded(Radius.inset))
                    .padding(.bottom, Spacing.s)
                    .transition(.opacity)
            }
        }
    }

    @ViewBuilder private var contents: some View {
        let groups = sequence.categories
        VStack(alignment: .leading, spacing: 0) {
            if groups.count == 1 && sequence.notes.isEmpty {
                calls(sequence.calls)
            } else {
                ForEach(WorkCategory.allCases) { category in
                    if let group = groups[category] {
                        let visible = categories.contains(category)
                        WorkHeading(symbol: category.symbol, title: category.rawValue,
                                    statuses: group.map(\.step.status), detail: String(group.count), expanded: visible) {
                            withAnimation(motion) {
                                if visible { categories.remove(category) } else { categories.insert(category) }
                            }
                        }
                        if visible { calls(group).transition(.opacity) }
                    }
                }
                if !sequence.notes.isEmpty {
                    WorkHeading(symbol: "text.alignleft", title: "Progress", detail: String(sequence.notes.count),
                                expanded: showNotes) {
                        withAnimation(motion) { showNotes.toggle() }
                    }
                    if showNotes { notes.transition(.opacity) }
                }
            }
        }
    }

    private var notes: some View {
        VStack(alignment: .leading, spacing: Spacing.m) {
            ForEach(sequence.notes) { note in
                switch note {
                case .thought(let thought):
                    ReasoningRow(state: thought)
                case .update(let text, let number):
                    HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
                        StepNumber(number: number)
                            .accessibilityLabel(number == 0 ? "Before starting" : "After step \(number)")
                        MarkdownText(source: text.text, secondary: true)
                    }
                }
            }
        }
        .padding(.bottom, Spacing.m)
    }

    private func calls(_ group: [WorkSequence.Call]) -> some View {
        let category = group.first?.step.category ?? .other
        let full = fullHistory.contains(category)
        let preview = WorkSequence.Call.preview(group, keeping: expanded)
        return VStack(alignment: .leading, spacing: 0) {
            ForEach(full ? group : preview) { call in
                let isOpen = expanded.contains(call.id)
                StepRow(step: call.step, number: call.number, expanded: isOpen,
                        openTerminal: openTerminal, openTask: openTask) {
                    withAnimation(motion) {
                        if isOpen { expanded.remove(call.id) } else { expanded.insert(call.id) }
                    }
                }
            }
            if preview.count < group.count {
                Button {
                    withAnimation(motion) {
                        if full { fullHistory.remove(category) } else { fullHistory.insert(category) }
                    }
                } label: {
                    Text(full ? "Show fewer steps" : "Show all \(group.count) steps")
                        .type(.label).foregroundStyle(Palette.textSecondary)
                        .padding(.leading, WorkLayout.inset)
                        .frame(maxWidth: .infinity, minHeight: Layout.tapTarget, alignment: .leading)
                }
                .buttonStyle(.press(.row))
            }
        }
    }
}

private struct StepNumber: View {
    let number: Int

    var body: some View {
        Text(number == 0 ? "–" : String(number))
            .type(.caption).monospacedDigit()
            .foregroundStyle(Palette.textTertiary)
            .frame(minWidth: WorkLayout.gutter)
    }
}

private struct StepRow: View {
    let step: StepState
    let number: Int
    let expanded: Bool
    let openTerminal: (String) -> Void
    let openTask: (String) -> Void
    let toggle: () -> Void

    private var expandable: Bool {
        step.detail != nil || step.output?.isEmpty == false || step.taskID != nil || step.terminalID != nil
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Button(action: toggle) {
                HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
                    StepNumber(number: number)
                    Text(step.shortTitle)
                        .type(.callout, weight: step.status == .running ? .medium : .regular)
                        .foregroundStyle(titleColor)
                        .multilineTextAlignment(.leading)
                        .lineLimit(expanded || !expandable ? nil : 2)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    statusText
                        .type(.caption)
                        .monospacedDigit()
                        .layoutPriority(1)
                    if expandable { WorkChevron(expanded: expanded) }
                }
                .frame(minHeight: Layout.tapTarget)
                .contentShape(Rectangle())
            }
            .buttonStyle(.press(.row, dimsWhenDisabled: false))
            .disabled(!expandable)
            .accessibilityLabel("\(step.shortTitle), \(statusWord), step \(number)")
            .accessibilityValue(expandable ? (expanded ? "Expanded" : "Collapsed") : "")
            if expanded {
                VStack(alignment: .leading, spacing: Spacing.s) {
                    expandedDetail
                    if let taskID = step.taskID {
                        chip("Open output", systemImage: "text.alignleft") { openTask(taskID) }
                    } else if let terminalID = step.terminalID {
                        chip("Open in terminal", systemImage: "terminal") { openTerminal(terminalID) }
                    }
                }
                .padding(.leading, WorkLayout.inset)
                .padding(.bottom, Spacing.s)
                .transition(.opacity)
            }
        }
    }

    /// Where an expanded step leads: its terminal, or its task's output.
    private func chip(_ title: String, systemImage: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            ChipLabel(text: title, systemImage: systemImage)
        }
        .buttonStyle(.press())
        .transition(.opacity)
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
            if let d = step.durationText { Text(d).foregroundStyle(Palette.textTertiary) }
        case .error:
            Text(step.exitCode.map { "Exit \($0)" } ?? "Failed").foregroundStyle(Tone.failed.color)
        case .interrupted:
            Text("Interrupted").foregroundStyle(Palette.textTertiary)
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

    @ViewBuilder private var expandedDetail: some View {
        if step.detail != nil || step.output?.isEmpty == false {
            VStack(alignment: .leading, spacing: Spacing.s) {
                if let input = step.detail {
                    field("Input", input)
                }
                if let output = step.output, !output.isEmpty {
                    if step.detail != nil { Rectangle().fill(Palette.hairline).frame(height: 1) }
                    field(step.outputTruncated ? "Output · earlier lines trimmed" : "Output", output)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .panel(padding: Spacing.m)
        }
    }

    private func field(_ label: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: Spacing.xs) {
            Text(label).type(.caption).foregroundStyle(Palette.textTertiary)
            Text(value).type(.monoSmall).foregroundStyle(Palette.textStrong)
                .textSelection(.enabled)
        }
    }
}
