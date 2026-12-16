import Foundation
import NanodeProto
import NanodeSync
import NanodeClient

/// A message the device has accepted from the user and the server has not
/// acknowledged yet (an outbox row).
nonisolated struct PendingSend: Sendable, Hashable {
    var clientMsgID: String
    var text: String
    var isSteer: Bool
    /// Why it was refused, when it was and that will not change.
    var failure: String?
}

/// A model and effort the user picked here, shown over the thread's own
/// until the thread holds the server's answer to it.
nonisolated struct ModelChange: Sendable, Hashable {
    var model: String
    /// Nil runs the model at its default.
    var effort: String?
    /// The answer's `rev`, once it came.
    var answeredRev: Int64?
}

/// Everything the thread screen is drawn from, gathered by the live model.
nonisolated struct ThreadInputs: Sendable {
    var threadID: String
    var thread: NanodeThread?
    var timeline: ThreadTimeline
    /// The engine's held text for open items: item id, then delta kind.
    var streaming: [String: [DeltaKind: String]]
    var pending: [PendingSend]
    var desktop: DesktopState?
    var connection: ConnectionState
    var isLoadingOlder: Bool
    var hasOlder: Bool
    /// Pending approvals the user has already answered here, and whether
    /// they approved: the card stops offering buttons until the log says
    /// how it ended.
    var answeredApprovals: [String: Bool] = [:]
    /// Stored artifacts the server answered 404 `artifact_not_found` for.
    var expiredArtifacts: Set<String> = []
    /// Thumbnails made on this phone, by artifact id.
    var thumbnails: [String: URL] = [:]
    /// The user's "Shut down when paused for", when the account is known.
    var shutsDownAfterSecs: Int64?
    /// What `GET /v1/models` lists, in the picker's order.
    var models: [ModelChoice] = []
    var modelChange: ModelChange?
    /// The thread's background tasks, as the engine holds them.
    var tasks: [BackgroundTask] = []
    /// What the task watcher has seen of each running task, by task id.
    var taskSamples: [String: TaskSample] = [:]
    /// The thread list, for the threads this one started and the one that
    /// started it: their rows are drawn as the sidebar draws them.
    var threads: [NanodeThread] = []
    /// Threads known to have an approval waiting, as the sidebar has them.
    var needsDecision: Set<String> = []
}

/// Pure functions from what the backend sent to what the screens show.
/// Nothing here decides anything: text from the agent, tools and CI is
/// carried as text (handoff, section 8, item 8).
nonisolated enum ThreadMapper {

    // MARK: The thread screen

    static func screen(_ input: ThreadInputs, now: Date = Date()) -> ThreadScreenState {
        let thread = input.thread
        let timeline = input.timeline
        /// What a message the agent has not heard is waiting for.
        let queued: InputFate = thread.map { isAsleep($0.state) } ?? false
            ? .waitingForWake : timeline.openTurn == nil ? .sent : .waiting
        let listed = threadsByID(input.threads)

        var seenClientMsgIDs = Set<String>()
        var lastToolLine: String?

        // What the agent thinks and does between two things it says is one
        // run of work, in order. A `run_subagent` call joins the open
        // fan-out instead; a run and a fan-out close each other, so they
        // keep the order of their first calls (work, agents, work for calls,
        // a fan-out, then calls again). A subagent's own calls go to it
        // wherever its fan-out is; they neither open nor close anything.
        // Runs and fan-outs are kept apart from the entries while they grow,
        // so a call is appended in place.
        enum Piece { case entry(TimelineEntry), work(Int), agents(Int) }
        var pieces: [Piece] = []
        var runs: [(id: String, parts: [WorkPart])] = []
        var fanOuts: [(id: String, agents: [AgentState])] = []
        var openRun: Int?
        var openFanOut: Int?
        /// The main agent's latest thing that is not over.
        var doing: ThreadDoing?
        /// When the last thing before an entry happened.
        var lastTime: Date?
        /// Where each subagent is.
        var agentPlaces: [String: (fanOut: Int, agent: Int)] = [:]
        /// Calls of a subagent whose own item comes later: a page that
        /// starts mid-fan-out holds only completed items, and a subagent's
        /// calls complete before it does.
        var earlyCalls: [String: [StepState]] = [:]
        let owners = Set(timeline.entries.compactMap { entry -> String? in
            guard case .item(let item) = entry.kind, case .toolCall(let call) = item.item.detail,
                  call.channel == .agent else { return nil }
            return item.item.id
        })
        let told = callsTold(timeline.entries)
        /// Those calls, by the row that tells each.
        var toldSteps: [Int64: StepState] = [:]
        /// Task lines met inside a run: they go after it, so a task ending
        /// while the agent works does not cut it in two.
        var heldLines: [TimelineEntry] = []
        /// What was sent while a turn was open is told where the agent heard
        /// it: until then the work goes on as if it had not been said.
        var unheard: [(at: Int64, entry: TimelineEntry)] = []
        /// Not heard yet: these come last.
        var waiting: [TimelineEntry] = []
        let taskOfItem = Dictionary(
            input.tasks.compactMap { task in task.itemID.map { ($0, task.id) } }, uniquingKeysWith: { first, _ in first })
        let taskTitles = Dictionary(
            input.tasks.map { ($0.id, $0.info.title) }, uniquingKeysWith: { first, _ in first })

        /// Anything but work or a fan-out ends both: the task lines met in
        /// them follow.
        func endRun() {
            openRun = nil
            openFanOut = nil
            pieces.append(contentsOf: heldLines.map(Piece.entry))
            heldLines = []
        }
        func add(_ entry: TimelineEntry) {
            endRun()
            pieces.append(.entry(entry))
        }
        /// What is over joins the run; what is not is the status's to tell.
        func addWork(_ part: WorkPart, entryID: String) {
            if openRun == nil {
                openRun = runs.count
                openFanOut = nil
                runs.append((entryID, []))
                pieces.append(.work(runs.count - 1))
            }
            if part.isOpen { doing = .part(part) } else if let openRun { runs[openRun].parts.append(part) }
        }
        func addLine(_ entry: TimelineEntry) {
            if openRun != nil || openFanOut != nil { heldLines.append(entry) } else { pieces.append(.entry(entry)) }
        }
        func addTime(_ entry: NanodeSync.TimelineEntry) {
            let date = entry.ts.date
            guard let lastTime, Self.isWorthTelling(date, after: lastTime) else { return }
            add(.landmark(LandmarkState(id: "time:\(entry.seq)", kind: .time(Formats.moment(date, now: now)))))
        }
        func addInput(_ entry: NanodeSync.TimelineEntry, as row: TimelineEntry) {
            if let heard = entry.heardSeq {
                unheard.append((heard, row))
            } else if entry.fate == .queued, timeline.openTurn != nil {
                waiting.append(row)
            } else {
                addTime(entry)
                add(row)
            }
        }
        /// What the agent heard before this point.
        func addHeard(before seq: Int64) {
            while let next = unheard.indices.filter({ unheard[$0].at < seq }).min(by: { unheard[$0].at < unheard[$1].at }) {
                add(unheard.remove(at: next).entry)
            }
        }

        for entry in timeline.entries {
            addHeard(before: entry.seq)
            defer { lastTime = Self.endTime(entry) }
            switch entry.kind {
            case .taskStarted(let started):
                // A task a step started is that step's to show.
                guard started.itemID == nil else { continue }
                addLine(.taskMoment(TaskMomentState(
                    id: entry.id, taskID: started.taskID, title: started.title, kind: .started, durationText: nil)))

            case .taskEnded(let ended, let started):
                let known = input.tasks.first { $0.id == ended.taskID }
                let status = taskStatus(ended.status.taskState, exitCode: ended.exitCode, stoppedBy: ended.stoppedBy)
                addLine(.taskMoment(TaskMomentState(
                    id: entry.id, taskID: ended.taskID, title: started?.title ?? known?.info.title ?? "A task",
                    kind: .ended(status), durationText: taskDurationText(ended.durationMs, status: status))))

            case .threadSpawned(let spawned):
                add(.startedThread(StartedThreadState(
                    id: entry.id, threadID: spawned.threadID.rawValue, title: spawned.title,
                    row: listed[spawned.threadID].flatMap {
                        listedRow($0, listed: listed, needsDecision: input.needsDecision, now: now)
                    },
                    archived: listed[spawned.threadID]?.archived ?? false)))

            case .item(let item):
                switch item.item.detail {
                case .toolCall(let call) where call.channel == .agent:
                    var agent = self.agent(item, call: call)
                    agent.steps = earlyCalls.removeValue(forKey: item.item.id) ?? []
                    if let open = openFanOut {
                        agentPlaces[item.item.id] = (open, fanOuts[open].agents.count)
                        fanOuts[open].agents.append(agent)
                    } else {
                        openFanOut = fanOuts.count
                        openRun = nil
                        agentPlaces[item.item.id] = (fanOuts.count, 0)
                        fanOuts.append((item.item.id, [agent]))
                        pieces.append(.agents(fanOuts.count - 1))
                    }
                case .toolCall(let call):
                    let step = self.step(
                        item, call: call, held: input.streaming[item.item.id]?[.toolOutput],
                        taskID: taskOfItem[item.item.id], taskTitles: taskTitles)
                    if let row = told[item.item.id] {
                        toldSteps[row] = step
                        continue
                    }
                    let line = step.action.raw ?? (item.item.title.isEmpty ? call.tool : item.item.title)
                    if let owner = call.agentID {
                        // Never the main agent's own: in its subagent's row,
                        // or nowhere when that subagent is not loaded.
                        if let place = agentPlaces[owner] {
                            fanOuts[place.fanOut].agents[place.agent].steps.append(step)
                        } else if owners.contains(owner) {
                            earlyCalls[owner, default: []].append(step)
                        } else {
                            continue
                        }
                        lastToolLine = line
                        continue
                    }
                    lastToolLine = line
                    addWork(.step(step), entryID: entry.id)
                case .unknown:
                    addWork(.step(StepState(
                        id: item.item.id,
                        action: .other(title: item.item.title.isEmpty ? "a tool" : item.item.title, input: nil),
                        status: stepStatus(item.state, tool: nil))), entryID: entry.id)
                case .agentMessage(let text):
                    if item.state == .open { doing = .speaking }
                    let shown = item.state == .completed ? text : (input.streaming[item.item.id]?[.text] ?? text)
                    // Until its first words there is nothing to show, and
                    // the work before it is not over.
                    if shown.isEmpty { continue }
                    add(.agentText(AgentTextState(
                        id: item.item.id, text: shown, streaming: item.state == .open)))
                case .reasoning(let text):
                    let shown = item.state == .completed ? text : (input.streaming[item.item.id]?[.reasoning] ?? text)
                    addWork(.thought(ThoughtState(
                        id: item.item.id, text: shown, streaming: item.state == .open,
                        durationMs: milliseconds(from: item.startedAt, to: item.completedAt))), entryID: entry.id)
                }

            case .userMessage(let message, let fate):
                seenClientMsgIDs.insert(message.clientMsgID)
                addInput(entry, as: .userMessage(UserMessageState(
                    id: message.clientMsgID, text: message.text, isSteer: message.mode == .steer,
                    fate: self.fate(fate, queued: queued))))

            case .trigger(let trigger, let fate):
                addInput(entry, as: .trigger(TriggerState(
                    id: String(entry.seq), source: sourceName(trigger.source), summary: trigger.summary,
                    prompt: triggerPrompt(trigger),
                    runURL: entry.runURL.flatMap(webURL), fate: self.fate(fate, queued: queued))))

            case .approval(let request, let resolution):
                var state = approval(request, resolution: resolution)
                if state.resolution == .pending, let approved = input.answeredApprovals[state.id] {
                    state.resolution = .sending(approved: approved)
                }
                add(.approval(state))

            case .artifact(let artifact):
                var card = self.artifact(artifact, now: now)
                if input.expiredArtifacts.contains(card.id) { card.expired = true }
                if !card.expired { card.thumbnail = input.thumbnails[card.id] }
                add(.artifact(card))

            case .notice(let notice):
                // Waiting for a machine is the header's to say.
                if notice.code == .providerBusy { break }
                add(.notice(NoticeState(
                    id: String(entry.seq), level: level(notice.level), text: noticeText(notice))))

            case .gitPushed(let push):
                add(.landmark(LandmarkState(
                    id: String(entry.seq), kind: pushed(push), step: toldSteps[entry.seq])))

            case .compacted(let compaction):
                add(.landmark(LandmarkState(
                    id: String(entry.seq),
                    kind: .compacted(before: compaction.tokensBefore, after: compaction.tokensAfter))))

            case .threadState(let change):
                guard let text = stateLine(change) else { continue }
                add(.landmark(LandmarkState(id: String(entry.seq), kind: .machine(text))))

            case .restored:
                add(.landmark(LandmarkState(id: String(entry.seq), kind: .machine("Restored on a new machine"))))

            case .turnEnded(let end):
                add(.turnEnd(turnEnd(end, id: String(entry.seq))))
            }
        }
        addHeard(before: .max)
        let lastRun = openRun
        endRun()
        pieces.append(contentsOf: waiting.map(Piece.entry))

        let pendingApproval = self.pendingApproval(input)
        let working = timeline.openTurn != nil || !timeline.openItems.isEmpty
        var entries: [TimelineEntry] = pieces.compactMap { piece in
            switch piece {
            case .entry(let entry): return entry
            case .work(let i):
                // Only just begun: the status tells it.
                if runs[i].parts.isEmpty { return nil }
                let isLive = working && pendingApproval == nil && i == lastRun
                return .work(WorkState(id: runs[i].id, parts: runs[i].parts, isLive: isLive))
            case .agents(let i): return .agents(AgentsState(id: fanOuts[i].id, agents: fanOuts[i].agents))
            }
        }

        // What the user sent that the log does not hold yet.
        for send in input.pending where !seenClientMsgIDs.contains(send.clientMsgID) {
            let fate: InputFate = send.failure.map { .cancelled(reason: "Not sent: \($0)") } ?? queued
            entries.append(.userMessage(UserMessageState(
                id: send.clientMsgID, text: send.text, isSteer: send.isSteer, fate: fate)))
        }

        // A new thread's first message is its creation.
        let refused = thread == nil && input.pending.first?.failure != nil
        let power = power(
            thread: thread, refused: refused, repo: repo(thread: thread, header: timeline.header), working: working,
            needsDecision: pendingApproval != nil, shutsDownAfterSecs: input.shutsDownAfterSecs)
        var status = self.status(
            power: power, timeline: timeline, needsDecision: pendingApproval != nil,
            working: working, hasQueued: input.pending.contains { $0.failure == nil })
        if working, pendingApproval == nil { status?.doing = doing }
        if pendingApproval == nil, let wait = turnWait(input), now >= wait.from {
            status = waitingStatus(wait, input: input, since: timeline.openTurn?.startedAt?.date, now: now)
        }

        let tone: Tone = pendingApproval != nil ? .user : (status?.tone ?? .idle)
        let desktop = input.desktop ?? timeline.desktop

        return ThreadScreenState(
            id: input.threadID,
            title: title(thread: thread, header: timeline.header),
            tone: tone,
            machine: machine(thread: thread, phase: power.phase, desktop: desktop, detail: lastToolLine),
            power: power,
            entries: entries,
            status: status,
            pendingApproval: pendingApproval,
            turnOpen: working,
            connection: input.connection,
            isLoadingOlder: input.isLoadingOlder,
            hasOlder: input.hasOlder,
            model: model(thread: thread, models: input.models, change: input.modelChange),
            tasks: tasks(input),
            origin: origin(of: thread, listed: listed, needsDecision: input.needsDecision, now: now))
    }

    /// The calls whose outcome has a row of its own, each with the seq of
    /// that row: the thread a call started, the approval it asked for, the
    /// pull request or recording it made, the branch it pushed. A step
    /// beside the row would say it twice. A call that nothing came of has
    /// no such row, and keeps its step.
    private static func callsTold(_ entries: [NanodeSync.TimelineEntry]) -> [String: Int64] {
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
                      stepStatus(item.state, tool: call.status) != .error else { continue }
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
    private static func pendingApproval(_ input: ThreadInputs) -> ApprovalState? {
        input.timeline.pendingApprovals.first
            .map { approval($0, resolution: nil) }
            .flatMap { input.answeredApprovals[$0.id] == nil ? $0 : nil }
    }

    // MARK: Background work

    /// How long a message from the agent must have been complete before the
    /// turn reads as waiting: text and the tool call after it come in one
    /// answer, a moment apart, and the status must not flicker between them.
    static let settleTime: TimeInterval = 1
    /// How long a task the turn waits for must print nothing before the
    /// thread says so.
    static let quietAfter: TimeInterval = 60

    /// A turn waiting for background tasks.
    struct TurnWait: Equatable {
        /// The running tasks with `notify`, oldest first.
        var tasks: [BackgroundTask]
        /// From when the thread says so (see ``settleTime``).
        var from: Date
    }

    /// Whether the open turn only waits for tasks (handoff, section 2.1): a
    /// turn is open, no item is open, a running task has `notify`, and the
    /// newest thing in the turn is a completed message from the agent.
    /// After anything else (a tool's result, an input taken into the turn,
    /// a task the agent is told about ending) the model is about to run
    /// again, which is "Working". A pending approval is the caller's: it
    /// comes first.
    static func turnWait(_ input: ThreadInputs) -> TurnWait? {
        let timeline = input.timeline
        guard let turn = timeline.openTurn, timeline.openItems.isEmpty else { return nil }
        let awaited = input.tasks.filter { $0.isRunning && $0.info.notify }.sorted(by: startedFirst)
        guard !awaited.isEmpty else { return nil }
        for entry in timeline.entries.reversed() {
            guard entry.seq > turn.seq else { return nil }
            switch entry.kind {
            case .item(let item):
                guard case .agentMessage = item.item.detail, item.state == .completed,
                      let completed = item.completedAt else { return nil }
                return TurnWait(tasks: awaited, from: completed.date.addingTimeInterval(settleTime))
            case .userMessage(_, let fate), .trigger(_, let fate):
                // Waiting for the agent, or dropped: the model has not run on it.
                switch fate {
                case .queued, .cancelled: continue
                case .startedTurn, .consumed: return nil
                }
            case .taskEnded(let ended, let started):
                // A task the agent is not told about does not wake it.
                let notifies = started?.notify ?? input.tasks.first { $0.id == ended.taskID }?.info.notify ?? true
                if notifies { return nil }
            default:
                continue
            }
        }
        return nil
    }

    private static func startedFirst(_ a: BackgroundTask, _ b: BackgroundTask) -> Bool {
        a.info.startedAt == b.info.startedAt ? a.id < b.id : a.info.startedAt < b.info.startedAt
    }

    private static func waitingStatus(_ wait: TurnWait, input: ThreadInputs, since: Date?, now: Date) -> ThreadStatusState {
        let first = wait.tasks[0]
        let text: String
        if wait.tasks.count > 1 {
            text = "Waiting for \(wait.tasks.count) tasks"
        } else {
            text = first.info.title.isEmpty ? "Waiting for a task" : "Waiting for \(first.info.title.cut(28))"
        }
        return ThreadStatusState(
            tone: .agent, mark: .wait, text: text, since: since,
            line: waitingLine(first, sample: input.taskSamples[first.id], now: now), taskID: first.id)
    }

    /// The status's second line: what the task last printed, else that it
    /// has printed nothing, else, past a minute, how long it has been quiet.
    private static func waitingLine(_ task: BackgroundTask, sample: TaskSample?, now: Date) -> StatusLine? {
        if let line = sample?.lastLine { return .output(line) }
        if task.info.outputBytes == 0 { return .note("No output yet") }
        guard let quiet = sample?.quietSince else { return nil }
        let seconds = now.timeIntervalSince(quiet)
        guard seconds >= quietAfter else { return nil }
        let minutes = Int(seconds / 60)
        return .note("Quiet for " + (minutes < 60 ? "\(minutes)m" : "\(minutes / 60)h"))
    }

    /// When the thread screen changes with nothing new arriving: the moment
    /// a turn starts to read as waiting, or the next step of a "Quiet for"
    /// line. Nil when nothing on it waits on the clock. Clocks counted from
    /// a `since` are the views' own.
    static func nextChange(_ input: ThreadInputs, now: Date) -> Date? {
        guard pendingApproval(input) == nil, let wait = turnWait(input) else { return nil }
        if now < wait.from { return wait.from }
        let first = wait.tasks[0]
        guard let sample = input.taskSamples[first.id], sample.lastLine == nil, first.info.outputBytes > 0,
              let quiet = sample.quietSince else { return nil }
        let elapsed = now.timeIntervalSince(quiet)
        let step: TimeInterval = elapsed < 3600 ? 60 : 3600
        return quiet.addingTimeInterval(max(quietAfter, ((elapsed / step).rounded(.down) + 1) * step))
    }

    /// The thread's tasks: running oldest first, ended newest first.
    static func tasks(_ input: ThreadInputs) -> TasksState {
        // The routes answer only an active thread and never wake one: the
        // tasks of a thread that is not active are frozen with its machine.
        let reach: TaskReach = input.thread?.state != .active
            ? .asleep : (input.connection == .offline ? .offline : .live)
        // A paused machine keeps its tasks frozen. One that was shut down
        // took them with it: they are reported lost when the thread next
        // wakes, and until then nothing of it is shown as running.
        let machineGone = input.thread?.state.summary == .cold
        let running = machineGone ? [] : input.tasks.filter(\.isRunning).sorted(by: startedFirst)
        let ended = input.tasks.filter { !$0.isRunning }.sorted { a, b in
            let (endA, endB) = (a.info.endedAt ?? a.info.startedAt, b.info.endedAt ?? b.info.startedAt)
            return endA == endB ? a.id > b.id : endA > endB
        }
        return TasksState(
            running: running.map { taskRow($0, sample: input.taskSamples[$0.id]) },
            ended: ended.map { taskRow($0, sample: nil) },
            reach: reach)
    }

    private static func taskRow(_ task: BackgroundTask, sample: TaskSample?) -> TaskRowState {
        let status = taskStatus(task.info.state, exitCode: task.info.exitCode, stoppedBy: task.stoppedBy)
        var row = TaskRowState(
            id: task.id, title: task.info.title, command: task.info.command, status: status,
            notifies: task.info.notify, startedAt: task.info.startedAt.date,
            durationText: task.durationMs.flatMap { taskDurationText($0, status: status) },
            outputBytes: task.info.outputBytes)
        if task.isRunning, let sample {
            row.activity = sample.activity
            row.lastLine = sample.lastLine
            row.lastOutputAt = sample.lastOutputAt
        }
        return row
    }

    /// How a task stands, from its state (a report, an output read) or its
    /// end (`task.ended`). Who stopped it is said only by `task.ended`.
    static func taskStatus(_ state: TaskState, exitCode: Int?, stoppedBy: TaskStoppedBy?) -> TaskStatus {
        switch state {
        case .running: return .running
        case .exited: return exitCode == 0 ? .finished : .failed(exitCode: exitCode)
        case .stopped:
            switch stoppedBy {
            case .some(.user): return .stopped(by: .user)
            case .some(.agent): return .stopped(by: .agent)
            default: return .stopped(by: nil)
            }
        case .timedOut: return .timedOut
        case .lost: return .lost
        // A state this build does not know: over, and how is not known.
        default: return .stopped(by: nil)
        }
    }

    /// How long an ended task ran. Nil while it runs, and for a task lost
    /// with its machine, whose clock went with it.
    static func taskDurationText(_ ms: Int64, status: TaskStatus) -> String? {
        if status == .running || status == .lost { return nil }
        return taskDuration(ms)
    }

    /// "5.0s", "42s", "3m 43s", "1h 2m": the mapper's durations, with a
    /// tenth under ten seconds (a test run's time matters to the tenth) and
    /// hours for a long build or a server.
    static func taskDuration(_ ms: Int64) -> String {
        let ms = max(0, ms)
        if ms < 10_000 {
            let tenths = ms / 100
            return "\(tenths / 10).\(tenths % 10)s"
        }
        let seconds = ms / 1000
        if seconds < 3600 { return durationText(ms) }
        let minutes = seconds % 3600 / 60
        return minutes == 0 ? "\(seconds / 3600)h" : "\(seconds / 3600)h \(minutes)m"
    }

    // MARK: Rows of the thread list

    /// The thread list: newest activity first, a thread another thread's
    /// agent started marked with that thread's title while it is listed.
    static func rows(_ threads: [NanodeThread], needsDecision: Set<String>, now: Date = Date()) -> [ThreadRowState] {
        let listed = threadsByID(threads)
        return threads
            .sorted { $0.lastActivityAt.millisecondsSince1970 > $1.lastActivityAt.millisecondsSince1970 }
            .compactMap { listedRow($0, listed: listed, needsDecision: needsDecision, now: now) }
    }

    private static func threadsByID(_ threads: [NanodeThread]) -> [UUIDString: NanodeThread] {
        Dictionary(threads.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
    }

    /// A row as the thread list shows it, with its origin.
    private static func listedRow(
        _ thread: NanodeThread, listed: [UUIDString: NanodeThread], needsDecision: Set<String>, now: Date
    ) -> ThreadRowState? {
        guard var row = row(thread, needsDecision: needsDecision.contains(thread.id.rawValue), now: now) else {
            return nil
        }
        row.origin = parentRow(of: thread, listed: listed, needsDecision: needsDecision, now: now)?.title
        return row
    }

    /// The row of the thread that started this one, while the list shows
    /// it. A deleted parent leaves the list (and a patch takes
    /// `parent_thread_id` away); an archived one has no row either.
    private static func parentRow(
        of thread: NanodeThread, listed: [UUIDString: NanodeThread], needsDecision: Set<String>, now: Date
    ) -> ThreadRowState? {
        guard let id = thread.parentThreadID, let parent = listed[id] else { return nil }
        return row(parent, needsDecision: needsDecision.contains(id.rawValue), now: now)
    }

    private static func origin(
        of thread: NanodeThread?, listed: [UUIDString: NanodeThread], needsDecision: Set<String>, now: Date
    ) -> ThreadOriginState? {
        guard let thread, let parent = parentRow(of: thread, listed: listed, needsDecision: needsDecision, now: now)
        else { return nil }
        return ThreadOriginState(threadID: parent.id, title: parent.title, mark: parent.mark)
    }

    /// One row of the thread list, or nil for a thread that is not shown.
    static func row(_ thread: NanodeThread, needsDecision: Bool, now: Date = Date()) -> ThreadRowState? {
        if thread.state == .deleting || thread.archived { return nil }
        let ago = relative(thread.lastActivityAt.date, now: now)
        let phase = phase(of: thread, working: false, needsDecision: needsDecision)
        let group: ThreadGroup
        let mark: StatusMarkState
        let subtitle: String
        let running: Bool
        switch phase {
        case .starting, .waitingForMachine, .working, .running, .pausing: running = true
        case .paused, .shuttingDown, .shutDown, .failed, .refused: running = false
        }
        if phase == .failed {
            group = .needsYou; mark = .fail
            subtitle = "Failed · send a message to retry"
        } else if needsDecision {
            group = .needsYou; mark = .ask
            subtitle = "Needs your decision · \(ago)"
        } else if phase == .starting {
            group = .running; mark = .boot
            subtitle = "Starting…"
        } else if running {
            group = .running
            let what: String
            switch phase {
            case .waitingForMachine: what = "Waiting for a machine"; mark = .boot
            case .pausing: what = "Pausing"; mark = .rest
            default: what = "Running"; mark = .work
            }
            subtitle = "\(what) · \(ago)"
        } else {
            group = .earlier; mark = .rest
            let cost = money(thread.usage.modelCostUSDMicros + thread.usage.sandboxCostUSDMicros)
            let repo = thread.repo.map { "\($0.owner)/\($0.name)" }
            subtitle = [repo, cost, ago].compactMap { $0 }.joined(separator: " · ")
        }
        return ThreadRowState(
            id: thread.id.rawValue, title: thread.title.isEmpty ? "New thread" : thread.title,
            subtitle: subtitle, mark: mark,
            unread: thread.lastSeq > thread.lastReadSeq, group: group)
    }

    // MARK: Pieces

    static func isAsleep(_ state: ThreadState) -> Bool {
        state == .warm || state == .cold || state == .archiving
    }

    private static func title(thread: NanodeThread?, header: ThreadCreated?) -> String {
        let title = thread?.title ?? header?.title ?? ""
        return title.isEmpty ? "New thread" : title
    }

    /// "acme/web@main", or nil for a thread without a repository.
    private static func repo(thread: NanodeThread?, header: ThreadCreated?) -> String? {
        guard let repo = thread?.repo ?? header?.repo else { return nil }
        let base = repo.baseBranch.map { "@" + $0 } ?? ""
        return "\(repo.owner)/\(repo.name)\(base)"
    }

    /// Where the thread's machine is in its life: the one reading of the
    /// thread's state that the header, the status line, the machine panel and the
    /// thread list all word. A thread not acknowledged yet, and one the
    /// screen has no row for, is starting.
    static func phase(of thread: NanodeThread?, working: Bool, needsDecision: Bool) -> MachinePhase {
        guard let thread else { return .starting }
        if thread.state == .failed { return .failed }
        if thread.waitingForSlot { return .waitingForMachine }
        if thread.state == .pendingCreate || thread.state == .waking { return .starting }
        if thread.state == .active { return working && !needsDecision ? .working : .running }
        if thread.state == .pausing { return .pausing }
        if thread.state == .warm { return .paused }
        if thread.state == .archiving { return .shuttingDown }
        return .shutDown
    }

    /// Whether the machine is on and what it has cost. Waiting on a
    /// decision is not work, but the open turn still keeps the machine on.
    private static func power(
        thread: NanodeThread?, refused: Bool, repo: String?, working: Bool, needsDecision: Bool,
        shutsDownAfterSecs: Int64?
    ) -> MachinePowerState {
        let phase = refused ? .refused : phase(of: thread, working: working, needsDecision: needsDecision)
        guard let thread else { return MachinePowerState(phase: phase, turnOpen: working, repo: repo) }
        return MachinePowerState(
            phase: phase, turnOpen: working,
            pausesAt: thread.state == .active && !working ? thread.pausesAt?.date : nil,
            shutsDownAt: thread.state == .warm ? thread.shutsDownAt?.date : nil,
            shutsDownAfterSecs: shutsDownAfterSecs,
            cost: money(thread.usage.sandboxCostUSDMicros),
            repo: repo)
    }

    private static func machine(
        thread: NanodeThread?, phase: MachinePhase, desktop: DesktopState?, detail: String?
    ) -> MachineState {
        let status: MachineStatus
        switch phase {
        case .failed, .refused: status = .failed
        case .waitingForMachine: status = .waitingForMachine
        case .starting: status = .starting
        case .working, .running, .pausing:
            status = (desktop?.running == true && desktop?.control == .user) ? .userInControl : .agentDriving
        case .paused: status = .paused
        case .shuttingDown, .shutDown: status = .shutDown
        }
        let name = thread?.repo.map { $0.name } ?? "Machine"
        return MachineState(
            title: name, subtitle: thread?.model ?? "", status: status,
            detail: status == .agentDriving ? detail : nil)
    }

    private static func status(
        power: MachinePowerState, timeline: ThreadTimeline, needsDecision: Bool, working: Bool, hasQueued: Bool
    ) -> ThreadStatusState? {
        if needsDecision {
            return ThreadStatusState(tone: .user, mark: .ask, text: "Needs your decision", since: nil)
        }
        if working {
            let doing = activity(timeline)
            return ThreadStatusState(
                tone: .agent, mark: doing.mark, helpers: doing.helpers, text: doing.text,
                since: timeline.openTurn?.startedAt?.date)
        }
        switch power.phase {
        case .failed:
            return ThreadStatusState(tone: .failed, mark: .fail, text: "Failed · send a message to retry", since: nil)
        case .refused:
            return ThreadStatusState(tone: .failed, mark: .fail, text: power.word, since: nil)
        case .starting, .waitingForMachine:
            return ThreadStatusState(tone: .agent, mark: .boot, text: power.word, since: nil)
        case .paused, .shuttingDown, .shutDown:
            // A message sent to a sleeping thread is on its way: say that,
            // until the thread starts for it.
            if hasQueued { break }
            return ThreadStatusState(tone: .idle, mark: .rest, text: power.word, since: nil)
        case .working, .running, .pausing:
            break
        }
        if hasQueued {
            return ThreadStatusState(tone: .agent, mark: .boot, text: "Sending…", since: nil)
        }
        guard let end = timeline.lastTurnEnd else { return nil }
        switch end.outcome {
        case .done:
            let cost = end.completed.usage.map { " · " + money($0.modelCostUSDMicros) } ?? ""
            return ThreadStatusState(tone: .done, mark: .done, text: "Done\(cost)", since: nil)
        case .stopped:
            return ThreadStatusState(tone: .idle, mark: .stop, text: "Stopped", since: nil)
        case .failed:
            return ThreadStatusState(tone: .failed, mark: .fail, text: "Failed", since: nil)
        case .other:
            return nil
        }
    }

    /// What an open turn is doing, as its open items say. The main agent's
    /// latest open item decides the mark: reasoning is thinking, a call on
    /// the files channel is writing (reading or editing a file), anything
    /// else is working. Subagents still running are its helpers, at most
    /// three of them drawn.
    ///
    /// The words stay: steps come and go several times a second, and which
    /// one it is at is told where the steps are, in the timeline's live row.
    static func activity(_ timeline: ThreadTimeline) -> (mark: StatusMarkState, helpers: Int, text: String) {
        var mark = StatusMarkState.work, helpers = 0
        for open in timeline.openItems {
            guard case .item(let item)? = timeline.itemEntry(id: open.itemID)?.kind else { continue }
            switch item.item.detail {
            case .toolCall(let call) where call.channel == .agent: helpers += 1
            case .toolCall(let call) where call.agentID != nil: continue
            case .toolCall(let call): mark = call.channel == .files ? .write : .work
            case .reasoning: mark = .think
            case .agentMessage, .unknown: mark = .work
            }
        }
        let text = helpers == 0 ? "Working" : helpers == 1 ? "Running a helper" : "Running \(helpers) helpers"
        return (mark, min(3, helpers), text)
    }

    private static func step(
        _ item: TimelineItem, call: ToolCall, held: String?, taskID: String?, taskTitles: [String: String]
    ) -> StepState {
        let output = item.state == .completed ? call.output?.text : (held ?? call.output?.text)
        var action = StepAction(call, title: item.item.title)
        // The call names a task by its id; the task list knows its title,
        // unless the task is too old for the list.
        let task = call.input["task_id"]?.stringValue.flatMap { taskTitles[$0] }
        switch action {
        case .readTask: action = .readTask(title: task)
        case .stopTask: action = .stopTask(title: task)
        default: break
        }
        return StepState(
            id: item.item.id, action: action,
            status: stepStatus(item.state, tool: call.status),
            output: (output?.isEmpty ?? true) ? nil : output,
            outputTruncated: call.output?.truncated ?? false,
            durationMs: call.durationMs,
            exitCode: call.exitCode, terminalID: call.terminalID, taskID: taskID)
    }

    // MARK: Time

    /// A message after an hour of nothing, or on another day, says when it
    /// was sent. Within a sitting the order is enough.
    static func isWorthTelling(_ date: Date, after last: Date) -> Bool {
        date.timeIntervalSince(last) >= 3_600 || !Calendar.current.isDate(date, inSameDayAs: last)
    }

    /// When an entry was over.
    private static func endTime(_ entry: NanodeSync.TimelineEntry) -> Date {
        switch entry.kind {
        case .item(let item): (item.completedAt ?? item.startedAt ?? entry.ts).date
        case .approval(_, let resolution): (resolution?.ts ?? entry.ts).date
        default: entry.ts.date
        }
    }

    /// A `run_subagent` call (channel `agent`): its input is `{title,
    /// prompt, context?}`, its output the subagent's last message, or why
    /// it failed (handoff, section 2.2). Its own calls are added by the
    /// caller.
    private static func agent(_ item: TimelineItem, call: ToolCall) -> AgentState {
        func field(_ key: String) -> String? {
            call.input[key]?.stringValue.flatMap { $0.isEmpty ? nil : $0 }
        }
        let output = call.output?.text
        return AgentState(
            id: item.item.id,
            title: field("title") ?? (item.item.title.isEmpty ? "Agent" : item.item.title),
            forked: field("context") == "fork",
            status: stepStatus(item.state, tool: call.status),
            prompt: field("prompt"),
            steps: [],
            result: item.state == .completed && !(output?.isEmpty ?? true) ? output : nil,
            startedAt: item.startedAt?.date,
            durationText: item.state == .open
                ? nil : (call.durationMs.map(durationText) ?? duration(from: item.startedAt, to: item.completedAt)))
    }

    private static func stepStatus(_ state: ItemState, tool: ToolStatus?) -> StepStatus {
        switch state {
        case .open: return .running
        case .interrupted: return .interrupted
        case .completed:
            guard let tool else { return .ok }
            if tool == .error { return .error }
            if tool == .running { return .interrupted }
            return .ok
        }
    }

    private static func fate(_ fate: NanodeSync.InputFate, queued: InputFate) -> InputFate {
        switch fate {
        case .queued: return queued
        case .startedTurn, .consumed: return .taken
        case .cancelled(let reason): return .cancelled(reason: cancelText(reason))
        }
    }

    private static func cancelText(_ reason: CancelReason) -> String {
        switch reason {
        case .user: return "Not delivered: you stopped the turn"
        case .maxTurn: return "Not delivered: the turn reached its longest time"
        case .noEvents: return "Not delivered: the machine did not take it"
        case .offline: return "Not delivered: the machine was lost"
        case .turnClosed: return "Not delivered: the turn ended first"
        case .refused: return "The agent refused this message"
        default: return "Not delivered"
        }
    }

    static func approval(_ request: ApprovalRequested, resolution: NanodeSync.ApprovalResolution?) -> ApprovalState {
        let kind: ApprovalKind
        switch request.kind {
        case .pushDefaultBranch: kind = .pushDefaultBranch
        case .deploy: kind = .deploy
        case .spend: kind = .spend
        default: kind = .other
        }
        var details: [ApprovalDetail] = []
        if kind == .pushDefaultBranch, let push = request.pushDetails {
            details = [
                ApprovalDetail(label: "Repository", value: push.repo, mono: true),
                ApprovalDetail(label: "Branch", value: branchName(push.ref), mono: true),
                ApprovalDetail(label: "Commits", value: "\(shortSHA(push.oldSHA, created: true)) → \(shortSHA(push.newSHA, created: false))", mono: true),
            ]
        } else {
            details = request.details.keys.sorted().map { key in
                ApprovalDetail(label: key, value: plain(request.details[key] ?? .null), mono: true)
            }
        }
        let state: ApprovalResolution
        if let resolved = resolution?.resolved {
            switch resolved.decision {
            case .approved: state = .approved
            case .denied: state = .denied
            default: state = .cancelled(how: cancelled(resolved.by))
            }
        } else {
            state = .pending
        }
        return ApprovalState(
            id: request.approvalID.rawValue, kind: kind, summary: request.summary,
            details: details, resolution: state, enforced: kind == .pushDefaultBranch && request.pushDetails != nil)
    }

    private static func cancelled(_ by: ResolvedBy) -> String {
        switch by {
        case .user: return "by you"
        case .timeout: return "when its time ran out"
        case .policy: return "by a policy"
        case .daemon: return "by the machine"
        case .turnClosed: return "when the turn ended"
        default: return "by \(by.rawValue)"
        }
    }

    private static func artifact(_ artifact: ArtifactCreated, now: Date) -> ArtifactState {
        let kind: ArtifactKind
        switch artifact.kind {
        case .video: kind = .video
        case .screenshot: kind = .screenshot
        case .file: kind = .file
        case .diff: kind = .diff
        case .pullRequest: kind = .pullRequest
        case .preview: kind = .preview
        default: kind = .other
        }
        let link = artifact.stored ? nil : artifact.url.flatMap(webURL)
        var parts: [String] = []
        let length = artifact.durationMs.map { clock($0 / 1000) }
        if let length { parts.append(length) }
        if let bytes = artifact.bytes { parts.append(size(bytes)) }
        if let host = link?.host { parts.append(host) }
        let expired = artifact.stored && (artifact.expiresAt.map { $0.date < now } ?? false)
        return ArtifactState(
            id: artifact.artifactID.rawValue, kind: kind, title: artifact.title,
            detail: parts.isEmpty ? nil : parts.joined(separator: " · "), expired: expired, link: link,
            length: length)
    }

    private static func turnEnd(_ end: TurnCompleted, id: String) -> TurnEndState {
        var bits: [String] = []
        if end.durationMs > 0 { bits.append(durationText(end.durationMs)) }
        if let usage = end.usage, usage.modelCostUSDMicros > 0 { bits.append(money(usage.modelCostUSDMicros)) }
        let detail = bits.isEmpty ? nil : bits.joined(separator: " · ")
        if end.status == .completed {
            return TurnEndState(id: id, outcome: .completed, detail: detail)
        }
        if end.status == .aborted {
            let reason: String
            switch end.abortedBy {
            case .some(.user): reason = "Stopped by you"
            case .some(.maxTurn): reason = "Stopped: the turn reached its longest time"
            case .some(.noEvents): reason = "Stopped: the machine went quiet"
            case .some(.offline): reason = "Stopped: the machine was lost"
            default: reason = "Stopped"
            }
            return TurnEndState(id: id, outcome: .stopped(reason: reason), detail: detail)
        }
        let message = end.error.map { $0.message.isEmpty ? $0.code.rawValue : $0.message } ?? "The turn failed"
        return TurnEndState(id: id, outcome: .failed(message: message), detail: detail)
    }

    /// The states worth a line in the conversation; the rest only move the
    /// header. Waiting for the provider is a state, not an event: the
    /// header and the live row say it while it lasts, so its attempts
    /// (`waking`, then back to `cold` or `warm` for `capacity`, a machine
    /// never made or never resumed) leave no line.
    private static func stateLine(_ change: ThreadStateChanged) -> String? {
        if change.reason == .capacity, change.state != .failed { return nil }
        if change.state == .warm { return "Machine paused" }
        if change.state == .cold, change.reason == .makeRoom {
            return "Machine shut down for another thread · work saved"
        }
        if change.state == .cold { return "Machine shut down · work saved" }
        if change.state == .failed {
            return change.detail.map { "Failed: \($0)" } ?? "Failed"
        }
        if change.state == .waking, change.reason == .trigger { return "Woken by a trigger" }
        return nil
    }

    private static func noticeText(_ notice: Notice) -> String {
        notice.message.isEmpty ? notice.code.rawValue : notice.message
    }

    private static func level(_ level: NanodeProto.NoticeLevel) -> NoticeLevel {
        if level == .error { return .error }
        if level == .warning { return .warning }
        return .info
    }

    /// The prompt under a trigger. A thread another thread's agent started
    /// gets a fixed opening from Nanode, a blank line, then the prompt that
    /// agent wrote (handoff, section 2.3): only the prompt is shown.
    private static func triggerPrompt(_ trigger: TriggerReceived) -> String? {
        var text = trigger.text
        if trigger.source == .thread, let blank = text.range(of: "\n[ \t]*\n", options: .regularExpression) {
            text = String(text[blank.upperBound...].drop { $0.isNewline })
        }
        return text.isEmpty ? nil : text
    }

    private static func sourceName(_ source: TriggerSource) -> String {
        switch source.rawValue {
        case "github_ci": return "CI"
        case "schedule": return "Schedule"
        case "webhook": return "Webhook"
        case "recovery": return "Recovery"
        case "thread": return "Thread"
        default: return source.rawValue
        }
    }

    private static func pushed(_ push: GitPushed) -> LandmarkKind {
        let zeros = String(repeating: "0", count: 40)
        let new = String(push.newSHA.prefix(7))
        let commits = push.newSHA == zeros ? "deleted"
            : push.oldSHA == zeros ? "new at \(new)" : "\(push.oldSHA.prefix(7)) → \(new)"
        return .pushed(repo: push.repo, branch: branchName(push.ref), commits: commits)
    }

    private static func branchName(_ ref: String) -> String {
        ref.hasPrefix("refs/heads/") ? String(ref.dropFirst("refs/heads/".count)) : ref
    }

    private static func shortSHA(_ sha: String, created: Bool) -> String {
        if sha == String(repeating: "0", count: 40) { return created ? "new branch" : "deleted" }
        return String(sha.prefix(7))
    }

    private static func plain(_ value: JSONValue) -> String {
        switch value {
        case .string(let s): return s
        case .null: return ""
        default:
            guard let data = try? JSONEncoder().encode(value), let text = String(data: data, encoding: .utf8) else { return "" }
            return text
        }
    }

    /// Only `http` and `https` links are offered, and only for a tap.
    private static func webURL(_ string: String) -> URL? {
        guard let url = URL(string: string), let scheme = url.scheme?.lowercased(),
              scheme == "https" || scheme == "http", url.host != nil else { return nil }
        return url
    }

    // MARK: Formatting

    static func money(_ micros: Int64) -> String {
        if micros <= 0 { return "$0.00" }
        if micros < 10_000 { return "<$0.01" }
        let cents = (micros + 5_000) / 10_000
        return "$\(cents / 100).\(String(format: "%02d", Int(cents % 100)))"
    }

    static func relative(_ date: Date, now: Date) -> String {
        let seconds = max(0, Int(now.timeIntervalSince(date)))
        if seconds < 60 { return "now" }
        if seconds < 3600 { return "\(seconds / 60)m" }
        if seconds < 86_400 { return "\(seconds / 3600)h" }
        return "\(seconds / 86_400)d"
    }

    static func clock(_ seconds: Int64) -> String {
        "\(seconds / 60):\(String(format: "%02d", Int(seconds % 60)))"
    }

    static func durationText(_ ms: Int64) -> String {
        if ms < 1000 { return "\(ms)ms" }
        let seconds = ms / 1000
        if seconds < 60 { return "\(seconds)s" }
        return "\(seconds / 60)m \(seconds % 60)s"
    }

    private static func milliseconds(from start: Timestamp?, to end: Timestamp?) -> Int64? {
        guard let start, let end else { return nil }
        return max(0, end.millisecondsSince1970 - start.millisecondsSince1970)
    }

    private static func duration(from start: Timestamp?, to end: Timestamp?) -> String? {
        milliseconds(from: start, to: end).flatMap { $0 >= 1000 ? durationText($0) : nil }
    }

    static func size(_ bytes: Int64) -> String {
        if bytes < 1024 { return "\(bytes) B" }
        let kb = Double(bytes) / 1024
        if kb < 1024 { return String(format: "%.0f KB", kb) }
        let mb = kb / 1024
        if mb < 1024 { return String(format: "%.1f MB", mb) }
        return String(format: "%.1f GB", mb / 1024)
    }
}
