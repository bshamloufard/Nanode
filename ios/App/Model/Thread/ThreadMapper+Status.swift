import Foundation
import NanodeClient
import NanodeProto
import NanodeSync

// Whether the thread's machine is on, and what the thread is doing.

nonisolated extension ThreadMapper {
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
    static func power(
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
            cost: Formats.money(thread.usage.sandboxCostUSDMicros),
            repo: repo)
    }

    static func status(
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
            return ThreadStatusState(tone: .failed, mark: .fail, text: "Failed · reply to retry", since: nil)
        case .refused:
            return ThreadStatusState(tone: .failed, mark: .fail, text: power.word, since: nil)
        case .starting, .waitingForMachine:
            return ThreadStatusState(tone: .agent, mark: .boot, text: power.word, since: nil)
        case .paused, .shuttingDown, .shutDown:
            // A message sent to a sleeping thread is on its way: say that,
            // until the thread starts for it.
            if hasQueued { break }
            return ThreadStatusState(tone: .idle, mark: .sleep, text: power.word, since: nil)
        case .working, .running, .pausing:
            break
        }
        if hasQueued {
            return ThreadStatusState(tone: .agent, mark: .boot, text: "Sending…", since: nil)
        }
        guard let end = timeline.lastTurnEnd else { return nil }
        switch end.outcome {
        case .done:
            let time = end.completed.durationMs > 0 ? " in " + Formats.shortDuration(end.completed.durationMs) : ""
            return ThreadStatusState(tone: .done, mark: .done, text: "Done\(time)", since: nil)
        case .stopped:
            return ThreadStatusState(tone: .idle, mark: .stop, text: "Stopped", since: nil)
        case .failed:
            return ThreadStatusState(tone: .failed, mark: .fail, text: "Failed", since: nil)
        case .other:
            return nil
        }
    }

    /// What an open turn is doing, as its open items say. The main agent's
    /// latest open item decides the mark, and with none open the model is
    /// about to go on: it thinks. Subagents still running are its helpers.
    ///
    /// The words stay: steps come and go several times a second, and which
    /// one it is at is told where the steps are, in the timeline's live row.
    static func activity(_ timeline: ThreadTimeline) -> (mark: StatusMarkState, helpers: Int, text: String) {
        var mark = StatusMarkState.think, helpers = 0
        for open in timeline.openItems {
            guard case .item(let item)? = timeline.itemEntry(id: open.itemID)?.kind else { continue }
            switch item.item.detail {
            case .toolCall(let call) where call.channel == .agent: helpers += 1
            case .toolCall(let call) where call.agentID != nil: continue
            case .toolCall, .reasoning, .agentMessage, .unknown: mark = item.item.mark
            }
        }
        guard helpers > 0 else { return (mark, 0, "Working") }
        return (.help, helpers, helpers == 1 ? "Running a helper" : "Running \(helpers) helpers")
    }
}
