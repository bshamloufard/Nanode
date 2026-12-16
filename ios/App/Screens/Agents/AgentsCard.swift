import SwiftUI

/// A group of assignments in launch order. Keep the latest news here,
/// and the individual calls and full result in the agent's sheet.
struct AgentsCard: View {
    let state: AgentsState
    let open: (_ agentID: String) -> Void
    @State private var expanded = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let count = state.agents.count
        let title = count == 1 ? "1 agent" : "\(count) agents"
        VStack(alignment: .leading, spacing: 0) {
            WorkHeading(symbol: "person.2", title: title, statuses: state.agents.map(\.status), expanded: expanded) {
                withAnimation(reduceMotion ? nil : Motion.disclose) { expanded.toggle() }
            }
            if expanded { assignments.transition(.opacity) }
        }
        .animation(reduceMotion ? nil : Motion.disclose, value: state.agents.map(\.id))
    }

    private var assignments: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(state.agents) { agent in
                WorkRow(status: agent.status, first: agent.id == state.agents.first?.id,
                        last: agent.id == state.agents.last?.id, action: { open(agent.id) }) {
                    AgentPreview(agent: agent)
                        .accessibilityElement(children: .combine)
                        .accessibilityHint("Shows this agent’s steps and result")
                } detail: {
                    EmptyView()
                }
                .markOwner(agent.id)
                .transition(.opacity)
            }
        }
    }
}

private struct AgentPreview: View {
    let agent: AgentState

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.xs) {
            HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
                Text(agent.title)
                    .type(.rowTitle)
                    .foregroundStyle(agent.status == .interrupted ? Palette.textSecondary : Palette.text)
                    .lineLimit(3)
                    .frame(maxWidth: .infinity, alignment: .leading)
                WorkChevron()
            }
            latest
            HStack(spacing: Spacing.xs) {
                Text(metadata)
                if agent.status == .running, let start = agent.startedAt {
                    TimelineView(.periodic(from: start, by: 1)) { context in
                        Text("· \(Formats.clock(context.date.timeIntervalSince(start)))")
                    }
                }
            }
            .type(.caption)
            .monospacedDigit()
            .foregroundStyle(Palette.textTertiary)
        }
        .multilineTextAlignment(.leading)
    }

    private var metadata: String {
        let count = agent.steps.count
        var parts = [String]()
        switch agent.status {
        case .running: parts.append("Working")
        case .ok: parts.append("Done")
        case .error: parts.append("Failed")
        case .interrupted: parts.append("Interrupted")
        }
        if count > 0 { parts.append(count == 1 ? "1 step" : "\(count) steps") }
        if agent.forked { parts.append("Forked") }
        if agent.status != .running, let duration = agent.durationText { parts.append(duration) }
        return parts.joined(separator: " · ")
    }

    @ViewBuilder
    private var latest: some View {
        if agent.status == .running {
            let line = agent.steps.last?.shortTitle ?? "Starting…"
            RollingLine(key: line) {
                Text(DisplayText.line(line, limit: 200))
                    .type(.subtitle)
                    .foregroundStyle(Palette.textSecondary)
                    .lineLimit(1)
            }
        } else if let result = agent.result?.trimmingCharacters(in: .whitespacesAndNewlines), !result.isEmpty {
            Text(DisplayText.visible(MarkdownBlocks.words(String(result.prefix(280)))))
                .type(.subtitle)
                .foregroundStyle(Palette.textSecondary)
                .lineLimit(2)
                .transition(.opacity)
        }
    }
}
