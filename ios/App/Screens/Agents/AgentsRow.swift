import SwiftUI

/// The subagents one message of the agent started. While any of them works
/// each is a row of its own, in the order they were called: what it is
/// for, what it is doing now, and a tick for every call it has made, so
/// several at once can be followed at a glance. Once they are all done
/// they are one line of the story, and unfold again on a tap.
///
/// Their calls never enter the timeline; a row opens the agent's own steps
/// and its result.
struct AgentsRow: View {
    let state: AgentsState
    let opened: Set<String>
    let toggle: (_ id: String) -> Void
    let open: (_ agentID: String) -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var isOpen: Bool { opened.contains(state.id) }

    var body: some View {
        Blind {
            if state.working == 0 {
                MomentRow(text: summary, isOpen: isOpen) { toggle(state.id) } mark: {
                    StepMark(status: state.agents.allSatisfy { $0.status == .error } ? .error : .ok)
                        .besideWords()
                }
                .accessibilityHint(isOpen ? "Hides them" : "Shows each of them")
                .transition(.opacity)
            }
            if state.working > 0 || isOpen {
                ForEach(state.agents) { agent in
                    AgentRow(agent: agent) { open(agent.id) }
                        .transition(.opacity)
                }
            }
        }
        .animation(Motion.rise(reduced: reduceMotion), value: state.agents.map(\.id))
        .animation(Motion.rise(reduced: reduceMotion), value: state.working == 0)
    }

    /// "3 helpers finished, 1 failed".
    private var summary: String {
        if state.agents.count == 1, let only = state.agents.first {
            let end = switch only.status {
            case .error: "failed"
            case .interrupted: "interrupted"
            case .ok, .running: only.durationText
            }
            return [only.title, end].compactMap { $0 }.joined(separator: " · ")
        }
        let ends: [(StepStatus, String)] = [(.ok, "finished"), (.error, "failed"), (.interrupted, "interrupted")]
        return ends.compactMap { status, word -> (Int, String)? in
            let count = state.agents.count { $0.status == status }
            return count == 0 ? nil : (count, word)
        }
        .enumerated()
        .map { i, end in i == 0 ? "\(end.0) helper\(end.0 == 1 ? "" : "s") \(end.1)" : "\(end.0) \(end.1)" }
        .joined(separator: ", ")
    }
}

private struct AgentRow: View {
    let agent: AgentState
    let open: () -> Void

    var body: some View {
        Button(action: open) {
            HStack(alignment: .firstTextBaseline, spacing: Spacing.m) {
                StepMark(status: agent.status)
                    .besideWords()
                    .markOwner(agent.id)
                VStack(alignment: .leading, spacing: Spacing.xs) {
                    HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
                        Text(agent.title)
                            .type(.callout)
                            .foregroundStyle(agent.status == .interrupted ? Palette.textSecondary : Palette.textStrong)
                            .multilineTextAlignment(.leading)
                            .lineLimit(2)
                        Spacer(minLength: 0)
                        clock
                            .type(.caption)
                            .monospacedDigit()
                            .foregroundStyle(Palette.textTertiary)
                    }
                    latest
                    if agent.status == .running, !agent.steps.isEmpty {
                        CallTrail(calls: agent.steps.map(\.status))
                            .padding(.top, Spacing.xxs)
                    }
                }
            }
            .padding(.vertical, TimelineLayout.hold)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .buttonStyle(.press(.row))
        .animation(Motion.tone, value: agent.status)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(spoken)
        .accessibilityHint("Shows its steps and its result")
        .accessibilityAddTraits(.isButton)
    }

    @ViewBuilder
    private var clock: some View {
        switch agent.status {
        case .running:
            if let start = agent.startedAt {
                TimelineView(.periodic(from: start, by: 1)) { context in
                    Text(Formats.clock(context.date.timeIntervalSince(start)))
                }
            }
        case .ok:
            if let time = agent.durationText { Text(time) }
        case .error:
            Text("Failed")
        case .interrupted:
            Text("Interrupted")
        }
    }

    /// While it works, what it is doing now; once it has ended, the start
    /// of what it said.
    @ViewBuilder
    private var latest: some View {
        if agent.status == .running {
            Paced(value: doing, pace: { _, _ in Pace(stay: .milliseconds(500)) }) { words in
                RollingLine(key: words) {
                    Text(words)
                        .type(.subtitle)
                        .foregroundStyle(Palette.textTertiary)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
            }
        } else if let result = agent.result?.trimmingCharacters(in: .whitespacesAndNewlines), !result.isEmpty {
            // Enough for a row, and not the whole of a long answer laid
            // out to be cut.
            Text(DisplayText.text(MarkdownBlocks.words(String(result.prefix(280)))))
                .type(.subtitle)
                .lineSpacing(2)
                .foregroundStyle(Palette.textTertiary)
                .multilineTextAlignment(.leading)
                .lineLimit(2)
                .transition(.opacity)
        }
    }

    private var doing: String {
        agent.steps.last.map { StepWords($0.action).now } ?? "Starting"
    }

    private var spoken: String {
        var parts = ["Helper: \(agent.title)"]
        switch agent.status {
        case .running: parts.append("working, now: \(doing)")
        case .ok: parts.append("done" + (agent.durationText.map { " in \($0)" } ?? ""))
        case .error: parts.append("failed")
        case .interrupted: parts.append("interrupted")
        }
        if !agent.steps.isEmpty { parts.append(Formats.plural(Int64(agent.steps.count), "step")) }
        return parts.joined(separator: ", ")
    }
}
