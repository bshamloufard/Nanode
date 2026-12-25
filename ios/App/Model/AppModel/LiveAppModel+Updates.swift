import Foundation
import NanodeClient
import NanodeProto
import NanodeSync

// What the engine tells, and drawing the screens from it.

extension LiveAppModel {
    func apply(_ update: EngineUpdate) {
        switch update {
        case .connection(let state):
            switch state {
            case .connected: connection = .live
            case .connecting: connection = .connecting
            case .waiting(let attempt, _): connection = attempt >= 3 ? .offline : .connecting
            case .idle, .replaced, .refused, .signedOut: connection = .offline
            }
            sidebar.connection = connection
            newThread.connection = connection
            terminals.setConnected(connection == .live)
            _ = take(update)
            if thread != nil { redrawThread() }

        case .threads(let list):
            threads = list
            openAwaited()
            restoreLastThread()
            rebuildLists()
            if let current = open {
                if nearby(current) == drawnFrom { tellMachine(of: current) } else { redrawThread() }
            }

        case .threadOpened(let snapshot):
            guard take(update) else { return }
            terminals.update(
                threadID: snapshot.threadID, terminals: snapshot.terminals, thread: listed(snapshot.threadID))
            noteDecisions()
            redrawThread()
            markRead()

        case .eventsAppended:
            guard take(update) else { return }
            noteDecisions()
            redrawThread()
            markRead()

        case .eventsPrepended:
            guard take(update) else { return }
            noteDecisions()
            redrawThread()

        case .olderEventsFailed, .outbox:
            if take(update) { redrawThread() }

        case .streaming, .streamingTexts:
            switch open?.apply(update) {
            case .screen: redrawThread()
            case .words: liveWords?.show(open?.words ?? [:])
            case .nothing, nil: break
            }

        case .live(let threadID, let list, _, _):
            guard take(update) else { return }
            terminals.update(threadID: threadID, terminals: list, thread: listed(threadID))
            redrawThread()

        case .threadRemoved(let threadID):
            needsDecision.remove(threadID.rawValue)
            ArtifactOpener.removeCache(thread: threadID.rawValue)
            if open?.id == threadID { showNewThread() }

        case .sessionEnded(let reason):
            sessionEnded(reason)

        case .failure(_, let error):
            // A lost network is the connection pill's to say, not a toast's.
            if !error.isNetwork { show(error.code.words(error.message)) }
        }
    }

    /// Hands an update to the open thread, and says whether it was for it.
    func take(_ update: EngineUpdate) -> Bool {
        guard let change = open?.apply(update) else { return false }
        return change != .nothing
    }

    /// A thread as the list has it.
    func listed(_ id: UUIDString) -> NanodeThread? { threads.first { $0.id == id } }

    // MARK: The open thread

    /// Draws the open thread from all there is of it. Words that grow do not
    /// come here (`liveWords`), and neither does a thread list that says
    /// nothing new of it.
    func redrawThread() {
        // The screen is drawn with all the words there are.
        liveWords?.show([:])
        drawnFrom = open.map(nearby)
        guard let current = open else {
            thread = nil
            machine.update(threadID: nil, thread: nil, desktop: nil, connection: connection)
            terminals.update(threadID: nil, terminals: nil, thread: nil)
            taskWatcher.update(threadID: nil, active: false, running: false, awaited: nil)
            scheduleRedraw(at: nil)
            return
        }
        let listed = self.listed(current.id)
        if let api = nano?.api {
            thumbnails.want(api: api, threadID: current.id, artifacts: current.timeline.artifacts)
        }
        let inputs = ThreadInputs(
            threadID: current.id.rawValue,
            thread: listed,
            timeline: current.timeline,
            streaming: current.streaming,
            pending: current.pending,
            connection: connection,
            isLoadingOlder: current.older == .loading,
            hasOlder: current.older != .none,
            olderFailed: current.older == .failed,
            answeredApprovals: current.answered,
            expiredArtifacts: current.expiredArtifacts,
            thumbnails: thumbnails.files,
            shutsDownAfterSecs: settings.values?.warmToColdSecs,
            models: models,
            modelChange: current.modelChange,
            tasks: current.tasks,
            taskSamples: taskWatcher.samples(for: current.id),
            threads: threads,
            needsDecision: needsDecision)
        let now = Date()
        var next = ThreadMapper.screen(inputs, now: now)
        let awake = listed?.state == .active
        next.entries = ThreadMapper.withChanges(next.entries, read: current.changes, mayAsk: awake && !next.turnOpen)
        next.arrival = arrival(in: next)
        if thread != next { thread = next }
        tellMachine(of: current)
        scheduleRedraw(at: ThreadMapper.nextChange(inputs, now: now))
        // Last: stopping the watcher redraws again, without its samples.
        taskWatcher.update(
            threadID: current.id, active: awake, running: !next.tasks.running.isEmpty,
            awaited: next.status?.taskID)
    }

    /// Nothing of a thread stays when none is shown: not its screen, nor the
    /// words that came since it was drawn.
    func putAwayThread() {
        thread = nil
        liveWords?.show([:])
        drawnFrom = nil
    }

    /// The panels of the open thread's machine, as the list has the thread.
    private func tellMachine(of current: ThreadOnScreen) {
        let listed = self.listed(current.id)
        terminals.update(threadID: current.id, terminals: nil, thread: listed)
        machine.update(threadID: current.id, thread: listed, desktop: current.desktop, connection: connection)
    }

    private func nearby(_ current: ThreadOnScreen) -> ThreadsNearby {
        ThreadsNearby(
            current.id, timeline: current.timeline, in: threads, answersPick: current.modelChange != nil, now: Date())
    }

    /// What the screen is to do for the link that opened it. An artifact is
    /// opened as a tap on its card would, once the thread holds it.
    func arrival(in screen: ThreadScreenState) -> ThreadArrival? {
        switch open?.arrival {
        case .reply: return .writing
        case .artifact(let id):
            for case .artifact(let artifact) in screen.entries where artifact.id == id {
                if let link = artifact.link { return .link(link) }
                open?.arrival = nil
                openArtifact(id)
            }
            return nil
        case .thread, nil: return nil
        }
    }

    /// Redraw the thread at `date`, when its screen changes by the clock
    /// alone. One timer: a new date replaces the old one.
    func scheduleRedraw(at date: Date?) {
        if timedRedraw?.at == date { return }
        timedRedraw?.task.cancel()
        timedRedraw = nil
        guard let date else { return }
        let task = Task { [weak self] in
            // A little past the moment, so the redraw sees it as passed.
            try? await Task.sleep(for: .seconds(max(0, date.timeIntervalSinceNow) + 0.05))
            guard !Task.isCancelled, let self else { return }
            self.timedRedraw = nil
            self.redrawThread()
        }
        timedRedraw = (date, task)
    }

    private func noteDecisions() {
        guard let current = open, current.isLoaded else { return }
        let id = current.id.rawValue
        let waiting = !current.timeline.pendingApprovals.isEmpty
        if waiting != needsDecision.contains(id) {
            if waiting { needsDecision.insert(id) } else { needsDecision.remove(id) }
            rebuildLists()
        }
    }

    // MARK: The lists

    func rebuildLists() {
        let rows = ThreadMapper.rows(threads, needsDecision: needsDecision, now: Date())
        let next = SidebarState(
            rows: rows, selectedID: open?.id.rawValue, accountName: email,
            spendText: account.monthSpendMicros.map { "\(Formats.money($0)) this month" } ?? "",
            budgetFraction: budgetFraction, connection: connection, pinnedIDs: sidebar.pinnedIDs)
        if sidebar != next { sidebar = next }

        let repos = account.repos
        let choices = (repos?.installations ?? []).flatMap { $0.repos }.map {
            RepoChoice(owner: $0.owner, name: $0.name, defaultBranch: $0.defaultBranch)
        }
        let models = account.models.map(ModelChoice.init)
        if models != self.models {
            self.models = models
            // The open thread's composer offers them too.
            if open != nil { redrawThread() }
        }
        let form = NewThreadState(
            repos: choices, models: models,
            defaultModelID: account.me?.settings.defaultModel, recent: Array(rows.prefix(5)),
            connection: connection, githubLinked: repos?.githubLogin != nil, isLoadingRepos: account.loadingRepos)
        if newThread != form { newThread = form }
    }

    var budgetFraction: Double? {
        guard let budget = account.me?.settings.monthlyBudgetUSDMicros, budget > 0,
            let spent = account.monthSpendMicros
        else {
            return nil
        }
        return min(1, Double(spent) / Double(budget))
    }
}
