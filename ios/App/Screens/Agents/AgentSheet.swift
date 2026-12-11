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

    @State private var taskOpen = false
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: Spacing.xl) {
                    heading
                    if let prompt = agent.prompt, !prompt.isEmpty { task(prompt) }
                    steps
                    result
                    Text("An agent's steps and its last message are kept. What it said to itself along the way is not.")
                        .cardCaption()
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
            status
            Text(agent.title)
                .type(.sheetTitle)
                .foregroundStyle(Palette.text)
                .fixedSize(horizontal: false, vertical: true)
            Text(origin)
                .type(.subtitle)
                .foregroundStyle(Palette.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.horizontal, Layout.cardPadding)
        .animation(Motion.tone, value: agent.status)
    }

    @ViewBuilder
    private var status: some View {
        switch agent.status {
        case .running:
            if let start = agent.startedAt {
                TimelineView(.periodic(from: start, by: 1)) { context in
                    StatusLabel("Working", tone: .agent, mark: .status(.work),
                                detail: Formats.clock(context.date.timeIntervalSince(start)))
                        .monospacedDigit()
                }
            } else {
                StatusLabel("Working", tone: .agent, mark: .status(.work))
            }
        case .ok:
            StatusLabel("Done", tone: .done, mark: .status(.done), detail: agent.durationText)
        case .error:
            StatusLabel("Failed", tone: .failed, mark: .status(.fail), detail: agent.durationText)
        case .interrupted:
            StatusLabel("Interrupted", tone: .idle, mark: .status(.stop), detail: agent.durationText)
        }
    }

    /// What it knew when it started, which is the difference between a
    /// fork and the others.
    private var origin: String {
        agent.forked
            ? "Started with everything this thread knew at that point."
            : "Started fresh, with only the task below."
    }

    private func task(_ prompt: String) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            DisclosureButton("Task", expanded: taskOpen) {
                withAnimation(Motion.rise()) { taskOpen.toggle() }
            }
            .accessibilityHint(taskOpen ? "Hides what it was asked" : "Shows what it was asked")
            .padding(.horizontal, Layout.cardPadding)
            if taskOpen {
                Text(DisplayText.visible(prompt))
                    .type(.callout, weight: .regular)
                    .lineSpacing(3)
                    .foregroundStyle(Palette.textStrong)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .panel()
                    .transition(.rise)
            }
        }
    }

    @ViewBuilder
    private var steps: some View {
        if agent.steps.isEmpty {
            if agent.status == .running {
                Text("No steps yet").cardCaption()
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
                    .padding(.horizontal, Layout.cardPadding)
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
                .card(padding: Layout.cardPadding)
            }
            .transition(.opacity)
        }
    }
}
