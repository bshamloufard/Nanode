import Foundation
import NanodeProto
import NanodeSync

/// A thread's log told as the entries of its timeline, in one pass.
///
/// What the agent thinks and does between two things it says is one run of
/// work, in order. A `run_subagent` call joins the open fan-out instead; a
/// run and a fan-out close each other, so they keep the order of their first
/// calls (work, agents, work for calls, a fan-out, then calls again). A
/// subagent's own calls go to it wherever its fan-out is; they neither open
/// nor close anything.
nonisolated struct ThreadStory {
    private typealias Map = ThreadMapper
    private typealias LogEntry = NanodeSync.TimelineEntry

    /// The main agent's latest thing that is not over.
    private(set) var doing: ThreadDoing?
    /// The messages the log holds, by the id their sender gave them.
    private var clientMsgIDs = Set<String>()

    private let input: ThreadInputs
    private let now: Date
    private let turnIsOpen: Bool
    /// What a message the agent has not heard is waiting for.
    private let queued: MessageFate
    private let listed: [UUIDString: NanodeThread]

    // Runs and fan-outs are kept apart from the entries while they grow, so
    // a call is appended in place.
    private enum Piece { case entry(ThreadEntry), work(Int), agents(Int) }
    private var pieces: [Piece] = []
    private var runs: [(id: String, parts: [WorkPart])] = []
    private var fanOuts: [(id: String, agents: [AgentState])] = []
    private var openRun: Int?
    private var openFanOut: Int?
    /// The run the log ends in.
    private var lastRun: Int?

    /// When the last thing before an entry happened.
    private var lastTime: Date?
    /// Task lines met inside a run: they go after it, so a task ending while
    /// the agent works does not cut it in two.
    private var heldLines: [ThreadEntry] = []
    /// What was sent while a turn was open is told where the agent heard it:
    /// until then the work goes on as if it had not been said.
    private var unheard: [(at: Int64, entry: ThreadEntry)] = []
    /// Not heard yet: these come last.
    private var waiting: [ThreadEntry] = []

    /// The subagents' calls, and where each subagent is.
    private let owners: Set<String>
    private var agentPlaces: [String: (fanOut: Int, agent: Int)] = [:]
    /// Calls of a subagent whose own item comes later: a page that starts
    /// mid-fan-out holds only completed items, and a subagent's calls
    /// complete before it does.
    private var earlyCalls: [String: [StepState]] = [:]
    /// The calls told by the row of their outcome, each with that row's seq,
    /// and their steps by that seq.
    private let told: [String: Int64]
    private var toldSteps: [Int64: StepState] = [:]
    private let taskOfItem: [String: String]
    private let taskTitles: [String: String]

    init(_ input: ThreadInputs, listed: [UUIDString: NanodeThread], now: Date) {
        self.input = input
        self.listed = listed
        self.now = now
        let timeline = input.timeline
        turnIsOpen = timeline.openTurn != nil
        queued = input.thread.map { $0.state.isAsleep } ?? false ? .waitingForWake : turnIsOpen ? .waiting : .sent
        owners = Set(
            timeline.entries.compactMap { entry -> String? in
                guard case .item(let item) = entry.kind, case .toolCall(let call) = item.item.detail,
                    call.channel == .agent
                else { return nil }
                return item.item.id
            })
        told = Self.callsTold(timeline.entries)
        taskOfItem = Dictionary(
            input.tasks.compactMap { task in task.itemID.map { ($0, task.id) } },
            uniquingKeysWith: { first, _ in first })
        taskTitles = Dictionary(input.tasks.map { ($0.id, $0.info.title) }, uniquingKeysWith: { first, _ in first })

        for entry in timeline.entries {
            addHeard(before: entry.seq)
            read(entry)
            lastTime = Self.endTime(entry)
        }
        addHeard(before: .max)
        lastRun = openRun
        endRun()
        pieces.append(contentsOf: waiting.map(Piece.entry))
    }

    /// The entries, oldest first. `isLive`: the agent is at the last run now.
    func entries(isLive: Bool) -> [ThreadEntry] {
        var entries: [ThreadEntry] = pieces.compactMap { piece in
            switch piece {
            case .entry(let entry): return entry
            case .work(let i):
                // Only just begun: the status tells it.
                if runs[i].parts.isEmpty { return nil }
                return .work(WorkState(id: runs[i].id, parts: runs[i].parts, isLive: isLive && i == lastRun))
            case .agents(let i): return .agents(AgentsState(id: fanOuts[i].id, agents: fanOuts[i].agents))
            }
        }
        // What the user sent that the log does not hold yet.
        for send in input.pending where !clientMsgIDs.contains(send.clientMsgID) {
            let fate: MessageFate = send.failure.map { .cancelled(reason: "Not sent: \($0)") } ?? queued
            let message = UserMessageState(id: send.clientMsgID, text: send.text, isSteer: send.isSteer, fate: fate)
            entries.append(.userMessage(message))
        }
        return entries
    }

    // MARK: Where a thing goes

    /// Anything but work or a fan-out ends both: the task lines met in them
    /// follow.
    private mutating func endRun() {
        openRun = nil
        openFanOut = nil
        pieces.append(contentsOf: heldLines.map(Piece.entry))
        heldLines = []
    }

    private mutating func add(_ entry: ThreadEntry) {
        endRun()
        pieces.append(.entry(entry))
    }

    /// What is over joins the run; what is not is the status's to tell.
    private mutating func addWork(_ part: WorkPart, entryID: String) {
        let run = openRun ?? runs.count
        if openRun == nil {
            openRun = run
            openFanOut = nil
            runs.append((entryID, []))
            pieces.append(.work(run))
        }
        if part.isOpen { doing = .part(part) } else { runs[run].parts.append(part) }
    }

    private mutating func addAgent(_ agent: AgentState) {
        if let open = openFanOut {
            agentPlaces[agent.id] = (open, fanOuts[open].agents.count)
            fanOuts[open].agents.append(agent)
        } else {
            openFanOut = fanOuts.count
            openRun = nil
            agentPlaces[agent.id] = (fanOuts.count, 0)
            fanOuts.append((agent.id, [agent]))
            pieces.append(.agents(fanOuts.count - 1))
        }
    }

    private mutating func addLine(_ entry: ThreadEntry) {
        if openRun != nil || openFanOut != nil { heldLines.append(entry) } else { pieces.append(.entry(entry)) }
    }

    private mutating func addLandmark(_ kind: LandmarkKind, at entry: LogEntry, step: StepState? = nil) {
        add(.landmark(LandmarkState(id: String(entry.seq), kind: kind, step: step)))
    }

    private mutating func addInput(_ entry: LogEntry, as row: ThreadEntry) {
        if let heard = entry.heardSeq {
            unheard.append((heard, row))
        } else if entry.fate == .queued, turnIsOpen {
            waiting.append(row)
        } else {
            addTime(of: entry)
            add(row)
        }
    }

    private mutating func addTime(of entry: LogEntry) {
        let date = entry.ts.date
        guard let lastTime, Map.isWorthTelling(date, after: lastTime) else { return }
        add(.landmark(LandmarkState(id: "time:\(entry.seq)", kind: .time(Formats.moment(date, now: now)))))
    }

    /// What the agent heard before this point.
    private mutating func addHeard(before seq: Int64) {
        while let next = unheard.indices.filter({ unheard[$0].at < seq }).min(by: { unheard[$0].at < unheard[$1].at }) {
            add(unheard.remove(at: next).entry)
        }
    }

    // MARK: One entry of the log

    private mutating func read(_ entry: LogEntry) {
        switch entry.kind {
        case .item(let item): read(item, of: entry)

        case .taskStarted(let started):
            // A task a step started is that step's to show.
            guard started.itemID == nil else { return }
            let moment = TaskMomentState(
                id: entry.id, taskID: started.taskID, title: started.title, kind: .started, durationText: nil)
            addLine(.taskMoment(moment))

        case .taskEnded(let ended, let started):
            let known = input.tasks.first { $0.id == ended.taskID }
            let status = Map.taskStatus(ended.status.taskState, exitCode: ended.exitCode, stoppedBy: ended.stoppedBy)
            let moment = TaskMomentState(
                id: entry.id, taskID: ended.taskID, title: started?.title ?? known?.info.title ?? "A task",
                kind: .ended(status), durationText: Map.taskDurationText(ended.durationMs, status: status))
            addLine(.taskMoment(moment))

        case .threadSpawned(let spawned):
            let thread = listed[spawned.threadID]
            let row = thread.flatMap {
                Map.listedRow($0, listed: listed, needsDecision: input.needsDecision, now: now)
            }
            let card = StartedThreadState(
                id: entry.id, threadID: spawned.threadID.rawValue, title: spawned.title, row: row,
                archived: thread?.archived ?? false)
            add(.startedThread(card))

        case .userMessage(let message, let fate):
            clientMsgIDs.insert(message.clientMsgID)
            addInput(
                entry,
                as: .userMessage(
                    UserMessageState(
                        id: message.clientMsgID, text: message.text, isSteer: message.mode == .steer,
                        fate: Map.fate(fate, queued: queued))))

        case .trigger(let trigger, let fate):
            addInput(
                entry,
                as: .trigger(
                    TriggerState(
                        id: String(entry.seq), source: Map.sourceName(trigger.source), summary: trigger.summary,
                        prompt: Map.triggerPrompt(trigger),
                        runURL: entry.runURL.flatMap(Map.webURL), fate: Map.fate(fate, queued: queued))))

        case .approval(let request, let resolution):
            var state = Map.approval(request, resolution: resolution)
            if state.resolution == .pending, let approved = input.answeredApprovals[state.id] {
                state.resolution = .sending(approved: approved)
            }
            add(.approval(state))

        case .artifact(let artifact):
            var card = Map.artifact(artifact, now: now)
            if input.expiredArtifacts.contains(card.id) { card.expired = true }
            if !card.expired { card.thumbnail = input.thumbnails[card.id] }
            add(.artifact(card))

        case .notice(let notice):
            // Waiting for a machine is the header's to say.
            if notice.code == .providerBusy { return }
            add(
                .notice(
                    NoticeState(id: String(entry.seq), level: Map.level(notice.level), text: Map.noticeText(notice))))

        case .gitPushed(let push): addLandmark(Map.pushed(push), at: entry, step: toldSteps[entry.seq])
        case .compacted(let compaction):
            addLandmark(.compacted(before: compaction.tokensBefore, after: compaction.tokensAfter), at: entry)
        case .threadState(let change):
            if let text = Map.stateLine(change) { addLandmark(.machine(text), at: entry) }
        case .restored: addLandmark(.machine("Restored on a new machine"), at: entry)
        case .turnEnded(let end): add(.turnEnd(Map.turnEnd(end, id: String(entry.seq))))
        }
    }

    /// Something the agent did or said. While it is not over its text is the
    /// one that streams.
    private mutating func read(_ item: TimelineItem, of entry: LogEntry) {
        let id = item.item.id
        func held(_ kind: DeltaKind) -> String? { item.state == .completed ? nil : input.streaming[id]?[kind] }

        switch item.item.detail {
        case .toolCall(let call) where call.channel == .agent:
            var agent = Map.agent(item, call: call)
            agent.steps = earlyCalls.removeValue(forKey: id) ?? []
            addAgent(agent)

        case .toolCall(let call):
            let step = Map.step(
                item, call: call, held: held(.toolOutput), taskID: taskOfItem[id], taskTitles: taskTitles)
            if let row = told[id] {
                toldSteps[row] = step
            } else if let owner = call.agentID {
                // Never the main agent's own: in its subagent's row, or
                // nowhere when that subagent is not loaded.
                if let place = agentPlaces[owner] {
                    fanOuts[place.fanOut].agents[place.agent].steps.append(step)
                } else if owners.contains(owner) {
                    earlyCalls[owner, default: []].append(step)
                }
            } else {
                addWork(.step(step), entryID: entry.id)
            }

        case .unknown:
            let step = StepState(
                id: id, action: .other(title: item.item.title.isEmpty ? "a tool" : item.item.title, input: nil),
                status: Map.stepStatus(item.state, tool: nil))
            addWork(.step(step), entryID: entry.id)

        case .agentMessage(let text):
            if item.state == .open { doing = .speaking }
            let shown = held(.text) ?? text
            // Until its first words there is nothing to show, and the work
            // before it is not over.
            if shown.isEmpty { return }
            add(.agentText(AgentTextState(id: id, text: shown, streaming: item.state == .open)))

        case .reasoning(let text):
            let thought = ThoughtState(
                id: id, text: held(.reasoning) ?? text, streaming: item.state == .open,
                durationMs: Map.milliseconds(from: item.startedAt, to: item.completedAt))
            addWork(.thought(thought), entryID: entry.id)
        }
    }

    /// When an entry was over.
    private static func endTime(_ entry: LogEntry) -> Date {
        switch entry.kind {
        case .item(let item): (item.completedAt ?? item.startedAt ?? entry.ts).date
        case .approval(_, let resolution): (resolution?.ts ?? entry.ts).date
        default: entry.ts.date
        }
    }

    // MARK: Calls told by what came of them

    /// The calls whose outcome has a row of its own, each with the seq of
    /// that row: the thread a call started, the approval it asked for, the
    /// pull request or recording it made, the branch it pushed. A step
    /// beside the row would say it twice. A call that nothing came of has
    /// no such row, and keeps its step.
    private static func callsTold(_ entries: [LogEntry]) -> [String: Int64] {
        var told: [String: Int64] = [:]
        /// The latest call, for an outcome that does not name its own.
        var latest: (item: TimelineItem, call: ToolCall)?
        for entry in entries {
            switch entry.kind {
            case .item(let item):
                if case .toolCall(let call) = item.item.detail { latest = (item, call) }
            case .threadSpawned(let spawned):
                if let call = spawned.itemID { told[call] = entry.seq }
            case .approval(let request, _):
                if let call = request.itemID { told[call] = entry.seq }
            case .artifact, .gitPushed:
                guard let (item, call) = latest, call.agentID == nil, told[item.item.id] == nil,
                    made(entry.kind, by: StepAction(call, title: item.item.title)),
                    Map.stepStatus(item.state, tool: call.status) != .error
                else { continue }
                told[item.item.id] = entry.seq
            default: continue
            }
        }
        return told
    }

    /// This is all the call was for.
    private static func made(_ outcome: TimelineEntryKind, by action: StepAction) -> Bool {
        switch (outcome, action) {
        case (.artifact(let artifact), .pullRequest): artifact.kind == .pullRequest
        case (.artifact(let artifact), .record(starts: false, _)): artifact.kind == .video
        case (.gitPushed, .shell): StepWords(action).isPush
        default: false
        }
    }
}
