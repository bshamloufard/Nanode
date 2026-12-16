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
    /// The beats unfolded, and the step whose page is open.
    @State private var opened: Set<String> = []
    @State private var presentedPartID: String?
    @State private var reader = WorkReader()
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: Spacing.xl) {
                    heading
                    if let prompt = agent.prompt, !prompt.isEmpty { task(prompt) }
                    steps
                    result
                    Text("A helper's steps and its last message are kept. What it said to itself along the way is not.")
                        .cardCaption()
                }
                .pageContent()
            }
            .background(Palette.background)
            .navigationDestination(isPresented: Binding(
                get: { presentedPartID != nil }, set: { if !$0 { presentedPartID = nil } })
            ) {
                StepPage(
                    work: work, partID: Binding(get: { presentedPartID ?? "" }, set: { presentedPartID = $0 }),
                    openTerminal: openTerminal, openTask: openTask)
            }
            .navigationTitle("Helper")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button(role: .close) { dismiss() }
                }
            }
        }
        // The helper's own work, steps and all.
        .markOwner(agent.id)
        .confirmsLinks()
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
            ? "Started with everything this thread knew at that point."
            : "Started fresh, with only the task below."
    }

    private func task(_ prompt: String) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            DisclosureButton("Task", expanded: taskOpen) {
                withAnimation(Motion.disclose) { taskOpen.toggle() }
            }
            .accessibilityHint(taskOpen ? "Hides what it was asked" : "Shows what it was asked")
            .padding(.horizontal, Layout.cardPadding)
            Blind {
                if taskOpen {
                    Text(DisplayText.text(prompt))
                        .type(.callout, weight: .regular)
                        .lineSpacing(3)
                        .foregroundStyle(Palette.textStrong)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .panel()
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
                Text("No steps yet").cardCaption()
            }
        } else {
            Blind {
                WorkRail(
                    beats: reader.story(of: work).beats, opened: opened,
                    toggle: { id in
                        withAnimation(Motion.disclose) { if opened.remove(id) == nil { opened.insert(id) } }
                    },
                    open: { presentedPartID = $0.parts.last?.id })
            }
            .padding(.horizontal, Layout.cardPadding)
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
                .card(padding: Layout.cardPadding)
            }
            .transition(.opacity)
        }
    }
}
