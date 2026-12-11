import SwiftUI

/// The subagents one message of the agent started, as one card: a row
/// each, in the order they were called, never reordered. Their tool calls
/// do not enter the timeline; a row shows the latest one and a tally of
/// all of them, so several agents at once can be followed at a glance. A
/// tap opens the agent's own steps and its result.
struct AgentsCard: View {
    let state: AgentsState
    let open: (_ agentID: String) -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            CardHeader(state.agents.count == 1 ? "Agent" : "Agents") {
                Text(summary).monospacedDigit()
            }
            ForEach(state.agents) { agent in
                AgentRow(agent: agent) { open(agent.id) }
                    .transition(.rise)
            }
        }
        .card(padding: CardHeader<EmptyView>.rowsInset)
        .animation(Motion.rise(reduced: reduceMotion), value: state.agents.map(\.id))
    }

    /// "2 of 3 working" while any is; then how it came out, in words (the
    /// failed rows carry the mark).
    private var summary: String {
        let count = state.agents.count
        if state.working > 0 {
            return count == 1 ? "Working" : "\(state.working) of \(count) working"
        }
        let failed = state.agents.count { $0.status == .error }
        if failed > 0 { return count == 1 ? "Failed" : "\(failed) of \(count) failed" }
        return count == 1 ? "Done" : "\(count) done"
    }
}

private struct AgentRow: View {
    let agent: AgentState
    let open: () -> Void

    var body: some View {
        Button(action: open) {
            HStack(alignment: .top, spacing: Spacing.m) {
                StepMark(status: agent.status)
                    .padding(.top, 1)
                    .markOwner(agent.id)
                VStack(alignment: .leading, spacing: Spacing.s - Spacing.xxs) {
                    HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
                        title
                        Spacer(minLength: 0)
                        clock
                            .type(.caption, weight: .medium)
                            .monospacedDigit()
                    }
                    latest
                    if !agent.steps.isEmpty {
                        CallTrail(calls: agent.steps.map(\.status))
                    }
                }
            }
            .padding(.horizontal, Layout.rowPadding)
            .padding(.vertical, Spacing.m)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .buttonStyle(.row())
        .animation(Motion.tone, value: agent.status)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(spoken)
        .accessibilityHint("Shows this agent's steps and its result")
        .accessibilityAddTraits(.isButton)
    }

    /// The title, and how it started when that was from this thread's
    /// context: a fork knows what the thread knows; the others start blank.
    private var title: some View {
        HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
            Text(agent.title)
                .type(.rowTitle)
                .foregroundStyle(agent.status == .interrupted ? Palette.textSecondary : Palette.text)
                .multilineTextAlignment(.leading)
                .lineLimit(2)
            if agent.forked { Tag("Fork") }
        }
    }

    @ViewBuilder
    private var clock: some View {
        switch agent.status {
        case .running:
            if let start = agent.startedAt {
                TimelineView(.periodic(from: start, by: 1)) { context in
                    Text(Formats.clock(context.date.timeIntervalSince(start)))
                }
                .foregroundStyle(Palette.textSecondary)
            }
        case .ok:
            if let d = agent.durationText { Text(d).foregroundStyle(Palette.textFaint) }
        case .error:
            Text("Failed").foregroundStyle(Palette.textSecondary)
        case .interrupted:
            Text("Interrupted").foregroundStyle(Palette.textFaint)
        }
    }

    /// While it works, what it is doing now; once it has ended, the start
    /// of what it said.
    @ViewBuilder
    private var latest: some View {
        if agent.status == .running {
            let line = agent.steps.last?.title ?? "Starting…"
            RollingLine(key: line) {
                Text(DisplayText.line(line, limit: 200))
                    .type(.monoSmall)
                    .foregroundStyle(Palette.textSecondary)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
        } else if let result = agent.result?.trimmingCharacters(in: .whitespacesAndNewlines), !result.isEmpty {
            Text(DisplayText.visible(MarkdownBlocks.words(Self.opening(of: result))))
                .type(.subtitle)
                .foregroundStyle(Palette.textSecondary)
                .multilineTextAlignment(.leading)
                .lineLimit(2)
                .transition(.opacity)
        }
    }

    /// The first two lines' worth of a result: enough for a row, and not
    /// the whole of a long answer laid out to be cut.
    private static func opening(of text: String) -> String {
        String(text.prefix(280))
    }

    private var spoken: String {
        var parts = ["Agent: \(agent.title)"]
        if agent.forked { parts.append("started from this thread's context") }
        switch agent.status {
        case .running:
            parts.append("working")
            if let step = agent.steps.last { parts.append("now: \(step.title)") }
        case .ok: parts.append("done" + (agent.durationText.map { " in \($0)" } ?? ""))
        case .error: parts.append("failed")
        case .interrupted: parts.append("interrupted")
        }
        let count = agent.steps.count
        if count > 0 { parts.append(count == 1 ? "1 step" : "\(count) steps") }
        return parts.joined(separator: ", ")
    }
}
