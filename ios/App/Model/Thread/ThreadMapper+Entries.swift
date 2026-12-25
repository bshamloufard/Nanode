import Foundation
import NanodeProto
import NanodeSync

// The timeline's entries, one from each thing in the log.

nonisolated extension ThreadMapper {
    static func step(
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

    /// A `run_subagent` call (channel `agent`): its input is `{title,
    /// prompt, context?}`, its output the subagent's last message, or why
    /// it failed (handoff, section 2.2). Its own calls are added by the
    /// caller.
    static func agent(_ item: TimelineItem, call: ToolCall) -> AgentState {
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
                ? nil
                : (call.durationMs.map(Formats.shortDuration) ?? duration(from: item.startedAt, to: item.completedAt)))
    }

    static func stepStatus(_ state: ItemState, tool: ToolStatus?) -> StepStatus {
        switch state {
        case .open: return .running
        case .interrupted: return .interrupted
        case .completed: return StepStatus(ended: tool)
        }
    }

    static func fate(_ fate: NanodeSync.InputFate, queued: MessageFate) -> MessageFate {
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
                ApprovalDetail(label: "Branch", value: push.ref.branchName, mono: true),
                ApprovalDetail(
                    label: "Commits",
                    value: "\(shortSHA(push.oldSHA, created: true)) → \(shortSHA(push.newSHA, created: false))",
                    mono: true),
            ]
        } else {
            details = request.details.keys.sorted().map { key in
                ApprovalDetail(label: key, value: plain(request.details[key] ?? .null), mono: true)
            }
        }
        let state: ApprovalAnswer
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

    static func cancelled(_ by: ResolvedBy) -> String {
        switch by {
        case .user: return "by you"
        case .timeout: return "when its time ran out"
        case .policy: return "by a policy"
        case .daemon: return "by the machine"
        case .turnClosed: return "when the turn ended"
        default: return "by \(by.rawValue)"
        }
    }

    static func artifact(_ artifact: ArtifactCreated, now: Date) -> ArtifactState {
        let kind: ArtifactCardKind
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
        let length = artifact.durationMs.map { Formats.recordingLength($0 / 1000) }
        if let length { parts.append(length) }
        if let bytes = artifact.bytes { parts.append(Formats.fileSize(bytes)) }
        if let host = link?.host { parts.append(host) }
        let expired = artifact.stored && (artifact.expiresAt.map { $0.date < now } ?? false)
        return ArtifactState(
            id: artifact.artifactID.rawValue, kind: kind, title: artifact.title,
            detail: parts.isEmpty ? nil : parts.joined(separator: " · "), expired: expired, link: link,
            length: length)
    }

    static func turnEnd(_ end: TurnCompleted, id: String) -> TurnEndState {
        var bits: [String] = []
        if end.durationMs > 0 { bits.append(Formats.shortDuration(end.durationMs)) }
        let cost = end.usage.flatMap { $0.modelCostUSDMicros > 0 ? Formats.money($0.modelCostUSDMicros) : nil }
        if let cost { bits.append(cost) }
        let detail = bits.isEmpty ? nil : bits.joined(separator: " · ")
        if end.status == .completed {
            return TurnEndState(id: id, outcome: .completed, detail: detail, cost: cost)
        }
        if end.status == .aborted {
            return TurnEndState(id: id, outcome: .stopped(reason: end.stopReason), detail: detail, cost: cost)
        }
        return TurnEndState(id: id, outcome: .failed(message: end.failure), detail: detail, cost: cost)
    }

    /// The states worth a line in the conversation; the rest only move the
    /// header. Waiting for the provider is a state, not an event: the
    /// header and the live row say it while it lasts, so its attempts
    /// (`waking`, then back to `cold` or `warm` for `capacity`, a machine
    /// never made or never resumed) leave no line.
    static func stateLine(_ change: ThreadStateChanged) -> String? {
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

    static func noticeText(_ notice: Notice) -> String {
        notice.code.words(notice.message)
    }

    static func level(_ level: NanodeProto.NoticeLevel) -> NoticeSeverity {
        if level == .error { return .error }
        if level == .warning { return .warning }
        return .info
    }

    /// The prompt under a trigger. A thread another thread's agent started
    /// gets a fixed opening from Nanode, a blank line, then the prompt that
    /// agent wrote (handoff, section 2.3): only the prompt is shown.
    static func triggerPrompt(_ trigger: TriggerReceived) -> String? {
        var text = trigger.text
        if trigger.source == .thread, let blank = text.range(of: "\n[ \t]*\n", options: .regularExpression) {
            text = String(text[blank.upperBound...].drop { $0.isNewline })
        }
        return text.isEmpty ? nil : text
    }

    static func sourceName(_ source: TriggerSource) -> String {
        switch source.rawValue {
        case "github_ci": return "CI"
        case "schedule": return "Schedule"
        case "webhook": return "Webhook"
        case "recovery": return "Recovery"
        case "thread": return "Thread"
        default: return source.rawValue
        }
    }

    static func pushed(_ push: GitPushed) -> LandmarkKind {
        let zeros = String(repeating: "0", count: 40)
        let new = String(push.newSHA.prefix(7))
        let commits =
            push.newSHA == zeros
            ? "deleted"
            : push.oldSHA == zeros ? "new at \(new)" : "\(push.oldSHA.prefix(7)) → \(new)"
        return .pushed(repo: push.repo, branch: push.ref.branchName, commits: commits)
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
            guard let data = try? JSONEncoder().encode(value), let text = String(data: data, encoding: .utf8) else {
                return ""
            }
            return text
        }
    }

    /// Only `http` and `https` links are offered, and only for a tap.
    static func webURL(_ string: String) -> URL? {
        guard let url = URL(string: string), let scheme = url.scheme?.lowercased(),
            scheme == "https" || scheme == "http", url.host != nil
        else { return nil }
        return url
    }

    static func milliseconds(from start: Timestamp?, to end: Timestamp?) -> Int64? {
        guard let start, let end else { return nil }
        return max(0, end.millisecondsSince1970 - start.millisecondsSince1970)
    }

    private static func duration(from start: Timestamp?, to end: Timestamp?) -> String? {
        milliseconds(from: start, to: end).flatMap { $0 >= 1000 ? Formats.shortDuration($0) : nil }
    }
}
