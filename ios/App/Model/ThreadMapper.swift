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
    /// The user's "Shut down when paused for", when the account is known.
    var shutsDownAfterSecs: Int64?
    /// What `GET /v1/models` lists, in the picker's order.
    var models: [ModelChoice] = []
    var modelChange: ModelChange?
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

        var entries: [TimelineEntry] = []
        var steps: [StepState] = []
        var stepsID = ""
        var seenClientMsgIDs = Set<String>()
        var lastToolLine: String?

        func flushSteps() {
            guard !steps.isEmpty else { return }
            entries.append(.steps(StepsState(id: stepsID, steps: steps)))
            steps = []
        }

        for entry in timeline.entries {
            switch entry.kind {
            case .taskStarted, .taskEnded, .threadSpawned:
                // Background work: mapped in the next change.
                continue
            case .item(let item):
                switch item.item.detail {
                case .toolCall(let call):
                    if steps.isEmpty { stepsID = entry.id }
                    let step = self.step(item, call: call, held: input.streaming[item.item.id]?[.toolOutput])
                    lastToolLine = step.detail ?? step.title
                    steps.append(step)
                case .unknown:
                    if steps.isEmpty { stepsID = entry.id }
                    steps.append(StepState(
                        id: item.item.id, title: item.item.title.isEmpty ? "Step" : item.item.title,
                        status: stepStatus(item.state, tool: nil), detail: nil, output: nil,
                        outputTruncated: false, durationText: nil, exitCode: nil, terminalID: nil))
                case .agentMessage(let text):
                    flushSteps()
                    let shown = item.state == .completed ? text : (input.streaming[item.item.id]?[.text] ?? text)
                    if shown.isEmpty && item.state != .open { continue }
                    entries.append(.agentText(AgentTextState(
                        id: item.item.id, text: shown, streaming: item.state == .open)))
                case .reasoning(let text):
                    flushSteps()
                    let shown = item.state == .completed ? text : (input.streaming[item.item.id]?[.reasoning] ?? text)
                    entries.append(.reasoning(ReasoningState(
                        id: item.item.id, text: shown, streaming: item.state == .open,
                        durationText: duration(from: item.startedAt, to: item.completedAt))))
                }

            case .userMessage(let message, let fate):
                flushSteps()
                seenClientMsgIDs.insert(message.clientMsgID)
                entries.append(.userMessage(UserMessageState(
                    id: String(entry.seq), text: message.text, isSteer: message.mode == .steer,
                    fate: self.fate(fate, asleep: asleep))))

            case .trigger(let trigger, let fate):
                flushSteps()
                entries.append(.trigger(TriggerState(
                    id: String(entry.seq), source: sourceName(trigger.source), summary: trigger.summary,
                    prompt: trigger.text.isEmpty ? nil : trigger.text,
                    runURL: entry.runURL.flatMap(webURL), fate: self.fate(fate, asleep: asleep))))

            case .approval(let request, let resolution):
                flushSteps()
                var state = approval(request, resolution: resolution)
                if state.resolution == .pending, input.answeredApprovals.contains(state.id) {
                    state.resolution = .cancelled(by: "sending")
                }
                entries.append(.approval(state))

            case .artifact(let artifact):
                flushSteps()
                var card = self.artifact(artifact, now: now)
                if input.expiredArtifacts.contains(card.id) { card.expired = true }
                entries.append(.artifact(card))

            case .notice(let notice):
                flushSteps()
                entries.append(.notice(NoticeState(
                    id: String(entry.seq), level: level(notice.level), text: noticeText(notice))))

            case .gitPushed(let push):
                flushSteps()
                entries.append(.quiet(QuietState(id: String(entry.seq), text: pushedText(push), mono: true)))

            case .threadState(let change):
                if let text = stateLine(change) {
                    flushSteps()
                    entries.append(.quiet(QuietState(id: String(entry.seq), text: text, mono: false)))
                }

            case .restored:
                flushSteps()
                entries.append(.quiet(QuietState(
                    id: String(entry.seq), text: "Restored on a new machine", mono: false)))

            case .turnEnded(let end):
                flushSteps()
                entries.append(.turnEnd(turnEnd(end, id: String(entry.seq))))
            }
        }
        flushSteps()

        // What the user sent that the log does not hold yet.
        for send in input.pending where !seenClientMsgIDs.contains(send.clientMsgID) {
            let fate: InputFate = send.failure.map { .cancelled(reason: "Not sent (\($0))") }
                ?? (asleep ? .waitingForWake : .waiting)
            entries.append(.userMessage(UserMessageState(
                id: "pending-" + send.clientMsgID, text: send.text, isSteer: send.isSteer, fate: fate)))
        }

        let pendingApproval = timeline.pendingApprovals.first
            .map { approval($0, resolution: nil) }
            .flatMap { input.answeredApprovals.contains($0.id) ? nil : $0 }
        let working = timeline.openTurn != nil || !timeline.openItems.isEmpty
        let status = statusPill(
            thread: thread, timeline: timeline, needsDecision: pendingApproval != nil,
            working: working, hasQueued: !input.pending.isEmpty)

        let tone: Tone = pendingApproval != nil ? .user : (status?.tone ?? .idle)
        let desktop = input.desktop ?? timeline.desktop

        return ThreadScreenState(
            id: input.threadID,
            title: title(thread: thread, header: timeline.header),
            tone: tone,
            machine: machine(thread: thread, desktop: desktop, detail: lastToolLine),
            power: power(
                thread: thread, repo: repo(thread: thread, header: timeline.header), working: working,
                needsDecision: pendingApproval != nil, shutsDownAfterSecs: input.shutsDownAfterSecs),
            entries: entries,
            status: status,
            pendingApproval: pendingApproval,
            turnOpen: working,
            connection: input.connection,
            isLoadingOlder: input.isLoadingOlder,
            hasOlder: input.hasOlder,
            model: model(thread: thread, models: input.models, change: input.modelChange))
    }

    /// What the next turn runs on: a change picked here until the thread
    /// holds its answer, else the thread's. A model the list lacks shows
    /// its id.
    static func model(thread: NanodeThread?, models: [ModelChoice], change: ModelChange?) -> ThreadModelState? {
        var change = change
        if let answered = change?.answeredRev, let thread, thread.rev >= answered { change = nil }
        guard !models.isEmpty, let id = change?.model ?? thread?.model else { return nil }
        let current = models.first { $0.id == id } ?? ModelChoice(id: id, name: id)
        let effort = if let change { change.effort } else { thread?.effort }
        return ThreadModelState(models: models, current: current, effort: effort)
    }

    // MARK: Rows of the thread list

    /// One row of the thread list, or nil for a thread that is not shown.
    static func row(_ thread: NanodeThread, needsDecision: Bool, now: Date = Date()) -> ThreadRowState? {
        if thread.state == .deleting || thread.archived { return nil }
        let ago = relative(thread.lastActivityAt.date, now: now)
        let running = isAwake(thread.state) || thread.waitingForSlot
        let group: ThreadGroup
        let tone: Tone
        let subtitle: String
        if thread.state == .pendingCreate {
            return ThreadRowState(
                id: thread.id.rawValue, title: thread.title.isEmpty ? "New thread" : thread.title,
                subtitle: "Starting…", tone: .agent, pulsing: true, unread: false, group: .running)
        }
        if thread.state == .failed {
            group = .needsYou; tone = .failed
            subtitle = "Failed · send a message to retry"
        } else if needsDecision {
            group = .needsYou; tone = .user
            subtitle = "Needs your decision · \(ago)"
        } else if running {
            group = .running; tone = .agent
            let what: String
            if thread.waitingForSlot { what = "Waiting for a machine" }
            else if thread.state == .waking { what = "Waking" }
            else if thread.state == .pausing { what = "Pausing" }
            else { what = "Running" }
            subtitle = "\(what) · \(ago)"
        } else {
            group = .earlier; tone = .idle
            let cost = money(thread.usage.modelCostUSDMicros + thread.usage.sandboxCostUSDMicros)
            let repo = thread.repo.map { "\($0.owner)/\($0.name)" }
            subtitle = [repo, cost, ago].compactMap { $0 }.joined(separator: " · ")
        }
        return ThreadRowState(
            id: thread.id.rawValue, title: thread.title.isEmpty ? "New thread" : thread.title,
            subtitle: subtitle, tone: tone, pulsing: running && thread.state != .failed,
            unread: thread.lastSeq > thread.lastReadSeq, group: group)
    }

    // MARK: Pieces

    static func isAwake(_ state: ThreadState) -> Bool {
        state == .waking || state == .active || state == .pausing
    }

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

    /// Whether the machine is on and what it has cost. Waiting on a
    /// decision is not work, but the open turn still keeps the machine on.
    private static func power(
        thread: NanodeThread?, repo: String?, working: Bool, needsDecision: Bool, shutsDownAfterSecs: Int64?
    ) -> MachinePowerState {
        guard let thread else { return MachinePowerState(phase: .starting, turnOpen: working, repo: repo) }
        let phase: MachinePhase
        if thread.state == .failed { phase = .failed }
        else if thread.waitingForSlot { phase = .waitingForMachine }
        else if thread.state == .pendingCreate { phase = .starting }
        else if thread.state == .waking { phase = .waking }
        else if thread.state == .active { phase = working && !needsDecision ? .working : .running }
        else if thread.state == .pausing { phase = .pausing }
        else if thread.state == .warm { phase = .paused }
        else if thread.state == .archiving { phase = .shuttingDown }
        else { phase = .shutDown }
        return MachinePowerState(
            phase: phase, turnOpen: working,
            pausesAt: thread.state == .active && !working ? thread.pausesAt?.date : nil,
            shutsDownAt: thread.state == .warm ? thread.shutsDownAt?.date : nil,
            shutsDownAfterSecs: shutsDownAfterSecs,
            cost: money(thread.usage.sandboxCostUSDMicros),
            repo: repo)
    }

    private static func machine(thread: NanodeThread?, desktop: DesktopState?, detail: String?) -> MachineState {
        let status: MachineStatus
        if let thread {
            if thread.state == .failed { status = .failed }
            else if thread.waitingForSlot { status = .waitingForMachine }
            else if thread.state == .waking { status = .waking }
            else if thread.state == .active || thread.state == .pausing {
                status = (desktop?.running == true && desktop?.control == .user) ? .userInControl : .agentDriving
            } else { status = thread.state == .warm ? .paused : .shutDown }
        } else {
            status = .waking
        }
        let name = thread?.repo.map { $0.name } ?? "Machine"
        return MachineState(
            title: name, subtitle: thread?.model ?? "", status: status,
            detail: status == .agentDriving ? detail : nil)
    }

    private static func statusPill(
        thread: NanodeThread?, timeline: ThreadTimeline, needsDecision: Bool, working: Bool, hasQueued: Bool
    ) -> StatusPillState? {
        if needsDecision {
            return StatusPillState(tone: .user, pulsing: true, text: "Needs your decision", since: nil, action: .review)
        }
        if working {
            return StatusPillState(
                tone: .agent, pulsing: true, text: "Working",
                since: timeline.openTurn?.startedAt.date, action: .stop)
        }
        guard let thread else {
            return StatusPillState(tone: .agent, pulsing: true, text: "Starting…", since: nil, action: nil)
        }
        if thread.state == .pendingCreate {
            return StatusPillState(tone: .agent, pulsing: true, text: "Starting…", since: nil, action: nil)
        }
        if thread.state == .failed {
            return StatusPillState(tone: .failed, pulsing: false, text: "Failed · send a message to retry", since: nil, action: nil)
        }
        if thread.waitingForSlot {
            return StatusPillState(tone: .agent, pulsing: true, text: "Waiting for a machine", since: nil, action: nil)
        }
        if thread.state == .waking {
            return StatusPillState(tone: .agent, pulsing: true, text: "Waking…", since: nil, action: nil)
        }
        if hasQueued {
            return StatusPillState(tone: .agent, pulsing: true, text: "Sending…", since: nil, action: nil)
        }
        if isAsleep(thread.state) {
            let text = thread.state == .warm ? "Paused" : (thread.state == .archiving ? "Shutting down…" : "Shut down")
            return StatusPillState(tone: .idle, pulsing: false, text: text, since: nil, action: nil)
        }
        guard let end = timeline.lastTurnEnd else { return nil }
        switch end.outcome {
        case .done:
            let cost = end.completed.usage.map { " · " + money($0.modelCostUSDMicros) } ?? ""
            return StatusPillState(tone: .done, pulsing: false, text: "Done\(cost)", since: nil, action: nil)
        case .stopped:
            return StatusPillState(tone: .idle, pulsing: false, text: "Stopped", since: nil, action: nil)
        case .failed:
            return StatusPillState(tone: .failed, pulsing: false, text: "Failed", since: nil, action: nil)
        case .other:
            return nil
        }
    }

    private static func step(_ item: TimelineItem, call: ToolCall, held: String?) -> StepState {
        let output: String?
        if item.state == .completed {
            output = call.output?.text
        } else {
            output = held ?? call.output?.text
        }
        let title = item.item.title.isEmpty ? call.tool : item.item.title
        return StepState(
            id: item.item.id, title: title,
            status: stepStatus(item.state, tool: call.status),
            detail: inputLine(call.input),
            output: (output?.isEmpty ?? true) ? nil : output,
            outputTruncated: call.output?.truncated ?? false,
            durationText: call.durationMs.map(durationText),
            exitCode: call.exitCode, terminalID: call.terminalID)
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
            for key in ["command", "cmd", "path", "url"] {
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
        if let ms = artifact.durationMs { parts.append(clock(ms / 1000)) }
        if let bytes = artifact.bytes { parts.append(size(bytes)) }
        if let host = link?.host { parts.append(host) }
        let expired = artifact.stored && (artifact.expiresAt.map { $0.date < now } ?? false)
        return ArtifactState(
            id: artifact.artifactID.rawValue, kind: kind, title: artifact.title,
            detail: parts.isEmpty ? nil : parts.joined(separator: " · "), expired: expired, link: link)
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
    /// header and the pill.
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

    private static func sourceName(_ source: TriggerSource) -> String {
        switch source.rawValue {
        case "github_ci": return "CI"
        case "schedule": return "Schedule"
        case "webhook": return "Webhook"
        case "recovery": return "Recovery"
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
