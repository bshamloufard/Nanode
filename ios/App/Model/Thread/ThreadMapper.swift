import Foundation
import NanodeProto
import NanodeSync

/// Pure functions from what the backend sent to what the screens show.
/// Nothing here decides anything: text from the agent, tools and CI is
/// carried as text (handoff, section 8, item 8).
nonisolated enum ThreadMapper {
    static func screen(_ input: ThreadInputs, now: Date = Date()) -> ThreadScreenState {
        let thread = input.thread
        let timeline = input.timeline
        let listed = threadsByID(input.threads)
        let pendingApproval = self.pendingApproval(input)
        let working = timeline.openTurn != nil || !timeline.openItems.isEmpty
        let story = ThreadStory(input, listed: listed, now: now)

        // A new thread's first message is its creation.
        let refused = thread == nil && input.pending.first?.failure != nil
        let power = power(
            thread: thread, refused: refused, repo: repo(thread: thread, header: timeline.header), working: working,
            needsDecision: pendingApproval != nil, shutsDownAfterSecs: input.shutsDownAfterSecs)
        var status = self.status(
            power: power, timeline: timeline, needsDecision: pendingApproval != nil,
            working: working, hasQueued: input.pending.contains { $0.failure == nil })
        if working, pendingApproval == nil { status?.doing = story.doing }
        if pendingApproval == nil, let wait = turnWait(input), now >= wait.from {
            status = waitingStatus(wait, input: input, since: timeline.openTurn?.startedAt?.date, now: now)
        }

        let tone: Tone = pendingApproval != nil ? .user : (status?.tone ?? .idle)

        return ThreadScreenState(
            id: input.threadID,
            title: title(thread: thread, header: timeline.header),
            tone: tone,
            power: power,
            entries: story.entries(isLive: working && pendingApproval == nil),
            status: status,
            pendingApproval: pendingApproval,
            turnOpen: working,
            connection: input.connection,
            isLoadingOlder: input.isLoadingOlder,
            hasOlder: input.hasOlder,
            olderFailed: input.olderFailed,
            model: model(thread: thread, models: input.models, change: input.modelChange),
            tasks: tasks(input),
            origin: origin(of: thread, listed: listed, needsDecision: input.needsDecision, now: now))
    }

    /// What has changed goes before a turn's end, which stays the turn's
    /// last word. `read` has the diff of every turn end it was asked for,
    /// empty when none came. The last turn's may still be asked for, if
    /// `mayAsk`: a marker stands in for it. A card stays when later turns
    /// end, and a turn that left the files as that card has them adds none.
    static func withChanges(_ entries: [TimelineEntry], read: [String: [RepoDiffState]], mayAsk: Bool) -> [TimelineEntry] {
        guard mayAsk || !read.isEmpty,
              let last = entries.lastIndex(where: { if case .turnEnd = $0 { true } else { false } }) else { return entries }
        var result: [TimelineEntry] = []
        result.reserveCapacity(entries.count + 1)
        var shown: [RepoDiffState] = []
        for (index, entry) in entries.enumerated() {
            if case .turnEnd(let end) = entry {
                if let repos = read[end.id] {
                    if repos != shown, !repos.files.isEmpty {
                        result.append(.changes(ChangesState(id: end.id, repos: repos)))
                    }
                    shown = repos
                } else if mayAsk, index == last {
                    result.append(.unreadChanges(turnEndID: end.id))
                }
            }
            result.append(entry)
        }
        return result
    }

    /// What the next turn runs on: a change picked here until the thread
    /// holds its answer, else the thread's. A model the list lacks shows
    /// its id. A thread offers only the models of its own harness: Claude
    /// Code runs Anthropic's, Pi the rest (decision 0032).
    static func model(thread: NanodeThread?, models: [ModelChoice], change: ModelChange?) -> ThreadModelState? {
        var change = change
        let models = thread.map { t in models.filter { ($0.provider == .anthropic) == (t.runsOn == .claudeCode) } } ?? models
        if let answered = change?.answeredRev, let thread, thread.rev >= answered { change = nil }
        guard !models.isEmpty, let id = change?.model ?? thread?.model else { return nil }
        let current = models.first { $0.id == id } ?? ModelChoice(id: id, name: id)
        let effort = if let change { change.effort } else { thread?.effort }
        return ThreadModelState(models: models, current: current, effort: effort)
    }

    /// The approval the decision sheet shows: the oldest pending one not
    /// already answered here.
    static func pendingApproval(_ input: ThreadInputs) -> ApprovalState? {
        input.timeline.pendingApprovals.first
            .map { approval($0, resolution: nil) }
            .flatMap { input.answeredApprovals[$0.id] == nil ? $0 : nil }
    }

    // MARK: The header

    static func isAsleep(_ state: ThreadState) -> Bool {
        state == .warm || state == .cold || state == .archiving
    }

    static func title(thread: NanodeThread?, header: ThreadCreated?) -> String {
        let title = thread?.title ?? header?.title ?? ""
        return title.isEmpty ? "New thread" : title
    }

    /// "acme/web@main", or nil for a thread without a repository.
    static func repo(thread: NanodeThread?, header: ThreadCreated?) -> String? {
        guard let repo = thread?.repo ?? header?.repo else { return nil }
        let base = repo.baseBranch.map { "@" + $0 } ?? ""
        return "\(repo.owner)/\(repo.name)\(base)"
    }
}
