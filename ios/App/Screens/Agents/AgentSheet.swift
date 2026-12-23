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
    /// The steps unfolded, and the one whose page is open.
    @State private var folding = Folding()
    @State private var presentedPartID: String?
    /// Where its page was left for a step.
    @State private var place = ScrollPosition()
    @State private var reader = WorkReader()

    var body: some View {
        NavigationStack {
            // Both are words on the same page, so one gives way to the
            // other. A push would draw them through each other.
            ZStack {
                if let presentedPartID {
                    StepPage(
                        work: work, partID: Binding(get: { presentedPartID }, set: { self.presentedPartID = $0 }),
                        openTerminal: openTerminal, openTask: openTask)
                    .toolbar {
                        ToolbarItem(placement: .topBarLeading) {
                            Button("Back to the helper", systemImage: "chevron.left") { self.presentedPartID = nil }
                        }
                    }
                    .transition(.words)
                } else {
                    page.transition(.words)
                }
            }
            .animation(Motion.swapIn, value: presentedPartID == nil)
            .leaves()
        }
        .confirmsLinks()
    }

    private var page: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Spacing.xl) {
                heading
                if let prompt = agent.prompt, !prompt.isEmpty { task(prompt) }
                steps
                result
                Text("A helper's steps and its last message are kept. What it said to itself along the way is not.")
                    .type(.subtitle)
                    .foregroundStyle(Palette.textTertiary)
            }
            .padding(.horizontal, Layout.edge)
            .padding(.bottom, Spacing.xxl)
        }
        .scrollPosition($place)
        .navigationTitle("Helper")
        .navigationBarTitleDisplayMode(.inline)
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
        .animation(Motion.tone, value: agent.status)
    }

    /// One label for every state, so its mark is one mark: when the helper
    /// ends, the line goes on into the end.
    private var status: some View {
        let (words, tone, mark): (String, Tone, StatusMarkState) = switch agent.status {
        case .running: ("Working", .agent, .work)
        case .ok: ("Done", .done, .done)
        case .error: ("Failed", .failed, .fail)
        case .interrupted: ("Interrupted", .idle, .stop)
        }
        let running = agent.status == .running
        return StatusLabel(words, tone: tone, mark: mark,
                           detail: running ? nil : agent.durationText,
                           since: running ? agent.startedAt : nil)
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
                withAnimation(Motion.disclose) { taskOpen.toggle() }
            }
            .accessibilityHint(taskOpen ? "Hides what it was asked" : "Shows what it was asked")
            Blind {
                if taskOpen {
                    Text(DisplayText.text(prompt))
                        .type(.callout, weight: .regular)
                        .lineSpacing(3)
                        .foregroundStyle(Palette.textStrong)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .transition(.opacity)
                }
            }
        }
    }

    private var work: WorkState {
        WorkState(id: agent.id, parts: agent.steps.map(WorkPart.step))
    }

    /// Its steps down the same line the thread tells its own with.
    @ViewBuilder
    private var steps: some View {
        if agent.steps.isEmpty {
            if agent.status == .running {
                Text("No steps yet")
                    .type(.subtitle)
                    .foregroundStyle(Palette.textTertiary)
            }
        } else {
            WorkRail(
                beats: reader.story(of: work).beats, folding: folding,
                open: { presentedPartID = $0.parts.last?.id })
        }
    }

    @ViewBuilder
    private var result: some View {
        if let text = agent.result?.trimmingCharacters(in: .whitespacesAndNewlines), !text.isEmpty {
            VStack(alignment: .leading, spacing: Spacing.s) {
                SectionLabel(agent.status == .error ? "Why it failed" : "Result")
                Group {
                    if agent.status == .error {
                        Text(DisplayText.text(text))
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
