import SwiftUI

/// One subagent, opened from its row: how it stands, what it was asked,
/// the steps it took and what it said at the end. Its own words along the
/// way are not kept by the server, so there is no transcript to show; the
/// page says so rather than looking as if something were missing.
struct AgentSheet: View {
    /// The agent as the timeline has it now: the sheet follows it.
    let agent: AgentState
    var openTerminal: (String) -> Void = { _ in }
    var openTask: (String) -> Void = { _ in }

    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: Spacing.m) {
                    heading
                    if let prompt = agent.prompt, !prompt.isEmpty { task(prompt) }
                    steps
                    result
                    Text("Nanode saves the steps and final response. It doesn’t save intermediate messages.")
                        .type(.caption)
                        .foregroundStyle(Palette.textTertiary)
                }
                .pageContent()
            }
            .background(Palette.background)
            .navigationTitle(agent.forked ? "Forked agent" : "Agent")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button(role: .close) { dismiss() }
                }
            }
        }
        // The helper's own work, steps and all.
        .markOwner(agent.id)
        .appSheet()
    }

    private var heading: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            ViewThatFits(in: .horizontal) {
                HStack(spacing: Spacing.m) {
                    status.fixedSize()
                    Spacer(minLength: 0)
                    CallTrail(calls: agent.steps.map(\.status)).fixedSize()
                }
                status
            }
            Text(agent.title)
                .type(.sheetTitle)
                .foregroundStyle(Palette.text)
                .fixedSize(horizontal: false, vertical: true)
            Text(origin)
                .type(.subtitle)
                .foregroundStyle(Palette.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .animation(Motion.tone, value: agent.status)
    }

    /// One label for every state, so its mark is one mark: when the helper
    /// ends, the working blocks turn into the end's sign.
    private var status: some View {
        let (words, tone, mark): (String, Tone, StatusMarkState) = switch agent.status {
        case .running: ("Working", .agent, .work)
        case .ok: ("Done", .done, .done)
        case .error: ("Failed", .failed, .fail)
        case .interrupted: ("Interrupted", .idle, .stop)
        }
        let running = agent.status == .running
        return StatusLabel(words, tone: tone, mark: .status(mark),
                           detail: running ? nil : agent.durationText,
                           since: running ? agent.startedAt : nil)
    }

    /// What it knew when it started, which is the difference between a
    /// fork and the others.
    private var origin: String {
        agent.forked
            ? "Started with a copy of this thread."
            : "Started without this thread’s history."
    }

    private func task(_ prompt: String) -> some View {
        WorkGroup(symbol: "text.alignleft", title: "Assignment", expanded: false) {
            Text(DisplayText.visible(prompt))
                .type(.callout, weight: .regular)
                .lineSpacing(3)
                .foregroundStyle(Palette.textStrong)
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.leading, WorkLayout.inset)
        }
    }

    @ViewBuilder
    private var steps: some View {
        if agent.steps.isEmpty {
            if agent.status == .running {
                Text("No steps yet").type(.caption).foregroundStyle(Palette.textTertiary)
            }
        } else {
            StepsCard(state: StepsState(id: agent.id, steps: agent.steps),
                      openTerminal: openTerminal, openTask: openTask)
        }
    }

    @ViewBuilder
    private var result: some View {
        if let text = agent.result?.trimmingCharacters(in: .whitespacesAndNewlines), !text.isEmpty {
            VStack(alignment: .leading, spacing: Spacing.s) {
                SectionLabel(agent.status == .error ? "Why it failed" : "Result")
                Group {
                    if agent.status == .error {
                        Text(DisplayText.visible(text))
                            .type(.subtitle)
                            .foregroundStyle(Palette.textStrong)
                            .textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                    } else {
                        MarkdownText(source: text)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .transition(.opacity)
        }
    }
}
