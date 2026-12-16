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
    /// The code of a refusal that will not change, when there is one.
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
    /// A pending approval the user has already answered here; its card
    /// stops offering buttons until the log says how it ended.
    var answeredApprovals: Set<String> = []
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
        let asleep = thread.map { isAsleep($0.state) } ?? false
        let listed = threadsByID(input.threads)

        var seenClientMsgIDs = Set<String>()
        var lastToolLine: String?

        // A run of tool calls is read in order into cards. A main call joins
        // the open Steps card; a `run_subagent` call joins the open Agents
        // card; either one starting a new card closes the other kind, so
        // cards keep the order of their first calls (Steps, Agents, Steps
        // for calls, a fan-out, then calls again). A subagent's own calls go
        // into its row wherever its card is; they neither open nor close a
        // card. Cards are kept apart from the entries while they grow, so a
        // call is appended in place.
        enum Piece { case entry(TimelineEntry), steps(Int), agents(Int) }
        var pieces: [Piece] = []
        var stepCards: [(id: String, steps: [StepState])] = []
        var agentCards: [(id: String, agents: [AgentState])] = []
        var openSteps: Int?
        var openAgents: Int?
        /// Each subagent's card and row.
        var agentRows: [String: (card: Int, row: Int)] = [:]
        /// Calls of a subagent whose own item comes later: a page that
        /// starts mid-fan-out holds only completed items, and a subagent's
        /// calls complete before it does.
        var earlyCalls: [String: [StepState]] = [:]
        let owners = Set(timeline.entries.compactMap { entry -> String? in
            guard case .item(let item) = entry.kind, case .toolCall(let call) = item.item.detail,
                  call.channel == .agent else { return nil }
            return item.item.id
        })
        /// The `start_thread` calls that worked. The thread's card says
        /// so; a step beside it would say it twice. A call that failed has
        /// no card and keeps its step.
        let startedThreads = Set(timeline.entries.compactMap { entry -> String? in
            guard case .threadSpawned(let spawned) = entry.kind else { return nil }
            return spawned.itemID
        })
        /// Task lines met inside a run: they go after it, so a task ending
        /// while the agent works does not cut its card in two.
        var heldLines: [TimelineEntry] = []
        let taskOfItem = Dictionary(
            input.tasks.compactMap { task in task.itemID.map { ($0, task.id) } }, uniquingKeysWith: { first, _ in first })

        func add(_ entry: TimelineEntry) {
            pieces.append(.entry(entry))
        }
        /// The run of tool calls is over: the task lines met in it follow it.
        func flushSteps() {
            openSteps = nil
            openAgents = nil
            pieces.append(contentsOf: heldLines.map(Piece.entry))
            heldLines = []
        }
        func addStep(_ step: StepState, entryID: String) {
            if let open = openSteps {
                stepCards[open].steps.append(step)
            } else {
                openSteps = stepCards.count
                openAgents = nil
                stepCards.append((entryID, [step]))
                pieces.append(.steps(stepCards.count - 1))
            }
        }
        func addLine(_ entry: TimelineEntry) {
            if openSteps != nil || openAgents != nil { heldLines.append(entry) } else { add(entry) }
        }

        for entry in timeline.entries {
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
                // A card, like an artifact: it ends the run of steps.
                flushSteps()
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
                    if let open = openAgents {
                        agentRows[item.item.id] = (open, agentCards[open].agents.count)
                        agentCards[open].agents.append(agent)
                    } else {
                        openAgents = agentCards.count
                        openSteps = nil
                        agentRows[item.item.id] = (agentCards.count, 0)
                        agentCards.append((item.item.id, [agent]))
                        pieces.append(.agents(agentCards.count - 1))
                    }
                case .toolCall where startedThreads.contains(item.item.id):
                    continue
                case .toolCall(let call):
                    let step = self.step(
                        item, call: call, held: input.streaming[item.item.id]?[.toolOutput],
                        taskID: taskOfItem[item.item.id])
                    if let owner = call.agentID {
                        // Never the main agent's own: in its subagent's row,
                        // or nowhere when that subagent is not loaded.
                        if let slot = agentRows[owner] {
                            agentCards[slot.card].agents[slot.row].steps.append(step)
                        } else if owners.contains(owner) {
                            earlyCalls[owner, default: []].append(step)
                        } else {
                            continue
                        }
                        lastToolLine = step.detail ?? step.title
                        continue
                    }
                    lastToolLine = step.detail ?? step.title
                    addStep(step, entryID: entry.id)
                case .unknown:
                    addStep(StepState(
                        id: item.item.id, title: item.item.title.isEmpty ? "Step" : item.item.title,
                        status: stepStatus(item.state, tool: nil), detail: nil, output: nil,
                        outputTruncated: false, durationText: nil, exitCode: nil, terminalID: nil),
                        entryID: entry.id)
                case .agentMessage(let text):
                    flushSteps()
                    let shown = item.state == .completed ? text : (input.streaming[item.item.id]?[.text] ?? text)
                    if shown.isEmpty && item.state != .open { continue }
                    add(.agentText(AgentTextState(
                        id: item.item.id, text: shown, streaming: item.state == .open)))
                case .reasoning(let text):
                    flushSteps()
                    let shown = item.state == .completed ? text : (input.streaming[item.item.id]?[.reasoning] ?? text)
                    add(.reasoning(ReasoningState(
                        id: item.item.id, text: shown, streaming: item.state == .open,
                        durationText: duration(from: item.startedAt, to: item.completedAt))))
                }

            case .userMessage(let message, let fate):
                flushSteps()
                seenClientMsgIDs.insert(message.clientMsgID)
                add(.userMessage(UserMessageState(
                    id: String(entry.seq), text: message.text, isSteer: message.mode == .steer,
                    fate: self.fate(fate, asleep: asleep))))

            case .trigger(let trigger, let fate):
                flushSteps()
                add(.trigger(TriggerState(
                    id: String(entry.seq), source: sourceName(trigger.source), summary: trigger.summary,
                    prompt: triggerPrompt(trigger),
                    runURL: entry.runURL.flatMap(webURL), fate: self.fate(fate, asleep: asleep))))

            case .approval(let request, let resolution):
                flushSteps()
                var state = approval(request, resolution: resolution)
                if state.resolution == .pending, input.answeredApprovals.contains(state.id) {
                    state.resolution = .cancelled(by: "sending")
                }
                add(.approval(state))

            case .artifact(let artifact):
                flushSteps()
                var card = self.artifact(artifact, now: now)
                if input.expiredArtifacts.contains(card.id) { card.expired = true }
                if !card.expired { card.thumbnail = input.thumbnails[card.id] }
                add(.artifact(card))

            case .notice(let notice):
                flushSteps()
                add(.notice(NoticeState(
                    id: String(entry.seq), level: level(notice.level), text: noticeText(notice))))

            case .gitPushed(let push):
                flushSteps()
                add(.quiet(QuietState(id: String(entry.seq), text: pushedText(push), mono: true)))

            case .threadState(let change):
                if let text = stateLine(change) {
                    flushSteps()
                    add(.quiet(QuietState(id: String(entry.seq), text: text, mono: false,
                                          isMachineRest: change.state == .warm || change.state == .cold)))
                }

            case .restored:
                flushSteps()
                add(.quiet(QuietState(
                    id: String(entry.seq), text: "Restored on a new machine", mono: false)))

            case .turnEnded(let end):
                flushSteps()
                add(.turnEnd(turnEnd(end, id: String(entry.seq))))
            }
        }
        flushSteps()

        var entries: [TimelineEntry] = pieces.map { piece in
            switch piece {
            case .entry(let entry): entry
            case .steps(let i): .steps(StepsState(id: stepCards[i].id, steps: stepCards[i].steps))
            case .agents(let i): .agents(AgentsState(id: agentCards[i].id, agents: agentCards[i].agents))
            }
        }

        // What the user sent that the log does not hold yet.
        for send in input.pending where !seenClientMsgIDs.contains(send.clientMsgID) {
            let fate: InputFate = send.failure.map { .cancelled(reason: "Not sent (\($0))") }
                ?? (asleep ? .waitingForWake : .waiting)
            entries.append(.userMessage(UserMessageState(
                id: "pending-" + send.clientMsgID, text: send.text, isSteer: send.isSteer, fate: fate)))
        }

        let pendingApproval = self.pendingApproval(input)
        let working = timeline.openTurn != nil || !timeline.openItems.isEmpty
        let power = power(
            thread: thread, repo: repo(thread: thread, header: timeline.header), working: working,
            needsDecision: pendingApproval != nil, shutsDownAfterSecs: input.shutsDownAfterSecs)
        var status = self.status(
            power: power, timeline: timeline, needsDecision: pendingApproval != nil,
            working: working, hasQueued: !input.pending.isEmpty)
        if pendingApproval == nil, let wait = turnWait(input), now >= wait.from {
            status = waitingStatus(wait, input: input, since: timeline.openTurn?.startedAt.date, now: now)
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
            .flatMap { input.answeredApprovals.contains($0.id) ? nil : $0 }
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
        case .paused, .shuttingDown, .shutDown, .failed: running = false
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
        thread: NanodeThread?, repo: String?, working: Bool, needsDecision: Bool, shutsDownAfterSecs: Int64?
    ) -> MachinePowerState {
        let phase = phase(of: thread, working: working, needsDecision: needsDecision)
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
        case .failed: status = .failed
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
                since: timeline.openTurn?.startedAt.date)
        }
        switch power.phase {
        case .failed:
            return ThreadStatusState(tone: .failed, mark: .fail, text: "Failed · send a message to retry", since: nil)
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
    /// latest open item decides: reasoning is thinking, a call on the files
    /// channel is writing (reading or editing a file), anything else is
    /// working, in words for what it works with. Subagents still running
    /// are its helpers, at most three of them drawn; with nothing of its own
    /// open, the agent is running them.
    static func activity(_ timeline: ThreadTimeline) -> (mark: StatusMarkState, helpers: Int, text: String) {
        var mark = StatusMarkState.work, text: String?, helpers = 0
        for open in timeline.openItems {
            guard case .item(let item)? = timeline.itemEntry(id: open.itemID)?.kind else { continue }
            switch item.item.detail {
            case .toolCall(let call) where call.channel == .agent: helpers += 1
            case .toolCall(let call) where call.agentID != nil: continue
            case .toolCall(let call): (mark, text) = (call.channel == .files ? .write : .work, words(for: call.channel))
            case .reasoning: (mark, text) = (.think, "Thinking")
            case .agentMessage: (mark, text) = (.work, "Writing")
            case .unknown: (mark, text) = (.work, nil)
            }
        }
        let running = helpers == 1 ? "Running a helper" : "Running \(helpers) helpers"
        return (mark, min(3, helpers), text ?? (helpers > 0 ? running : "Working"))
    }

    /// What a call works with, in words.
    private static func words(for channel: ToolChannel) -> String {
        switch channel {
        case .shell: "Running a command"
        case .files: "Working in files"
        case .browser: "Using the browser"
        case .pixels, .accessibility: "Using the computer"
        default: "Working"
        }
    }

    private static func step(_ item: TimelineItem, call: ToolCall, held: String?, taskID: String?) -> StepState {
        let output: String?
        if item.state == .completed {
            output = call.output?.text
        } else {
            output = held ?? call.output?.text
        }
        // A step that starts a task is named for the task; its command is
        // the detail line, as for any shell step. The call says so itself:
        // the task list forgets old tasks, and a sleeping thread's is not
        // known at all.
        let task = call.tool != "task_start" ? nil : call.input["title"]?.stringValue.flatMap { $0.isEmpty ? nil : $0 }
        let title = task.map { "Start \($0)" } ?? (item.item.title.isEmpty ? call.tool : item.item.title)
        let category: WorkCategory = switch call.channel {
        case .shell: .terminal
        case .files: .files
        case .browser: .browser
        case .pixels, .accessibility: .computer
        default: .other
        }
        return StepState(
            id: item.item.id, title: title,
            status: stepStatus(item.state, tool: call.status),
            detail: inputLine(call.input),
            output: (output?.isEmpty ?? true) ? nil : output,
            outputTruncated: call.output?.truncated ?? false,
            durationText: call.durationMs.map(durationText),
            exitCode: call.exitCode, terminalID: call.terminalID, taskID: taskID,
            tool: call.tool.lowercased(), category: category)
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

    /// The command of a shell call, or the call's input as compact JSON.
    private static func inputLine(_ input: JSONValue) -> String? {
        if case .object(let fields) = input {
            for key in ["command", "cmd", "path", "file_path", "notebook_path", "url"] {
                if case .string(let value)? = fields[key], !value.isEmpty { return value }
            }
            if fields.isEmpty { return nil }
        }
        if case .null = input { return nil }
        guard let data = try? JSONEncoder().encode(input), let text = String(data: data, encoding: .utf8) else {
            return nil
        }
        return text.count > 600 ? String(text.prefix(600)) + "…" : text
    }

    private static func fate(_ fate: NanodeSync.InputFate, asleep: Bool) -> InputFate {
        switch fate {
        case .queued: return asleep ? .waitingForWake : .waiting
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
            default: state = .cancelled(by: resolvedBy(resolved.by))
            }
        } else {
            state = .pending
        }
        return ApprovalState(
            id: request.approvalID.rawValue, kind: kind, summary: request.summary,
            details: details, resolution: state, enforced: kind == .pushDefaultBranch && request.pushDetails != nil)
    }

    private static func resolvedBy(_ by: ResolvedBy) -> String {
        switch by {
        case .user: return "you"
        case .timeout: return "a timeout"
        case .policy: return "policy"
        case .daemon: return "the machine"
        case .turnClosed: return "the turn ending"
        default: return by.rawValue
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
        if let usage = end.usage, usage.modelCostUSDMicros > 0 { bits.append(money(usage.modelCostUSDMicros)) }
        if end.durationMs > 0 { bits.append(durationText(end.durationMs)) }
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
    /// header.
    private static func stateLine(_ change: ThreadStateChanged) -> String? {
        if change.state == .warm { return "Machine paused" }
        if change.state == .cold { return "Machine shut down · work saved" }
        if change.state == .failed {
            return change.detail.map { "Failed: \($0)" } ?? "Failed"
        }
        if change.state == .waking, change.reason == .capacity { return "Waiting for a machine" }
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

    private static func pushedText(_ push: GitPushed) -> String {
        let zeros = String(repeating: "0", count: 40)
        let branch = branchName(push.ref)
        if push.newSHA == zeros { return "deleted \(branch) in \(push.repo)" }
        if push.oldSHA == zeros { return "pushed new \(branch) in \(push.repo) at \(String(push.newSHA.prefix(7)))" }
        return "pushed \(branch) in \(push.repo) \(String(push.oldSHA.prefix(7)))→\(String(push.newSHA.prefix(7)))"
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

    private static func duration(from start: Timestamp?, to end: Timestamp?) -> String? {
        guard let start, let end else { return nil }
        let ms = end.millisecondsSince1970 - start.millisecondsSince1970
        return ms >= 1000 ? durationText(ms) : nil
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
