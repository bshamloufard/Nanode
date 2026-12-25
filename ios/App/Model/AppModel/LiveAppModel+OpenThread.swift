import Foundation
import NanodeClient
import NanodeProto
import NanodeSync

// What the user does in the open thread.

extension LiveAppModel {
    func send(_ text: String, mode: SendMode) {
        guard let current = open, let engine = signedIn?.engine else { return }
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        let turnOpen = thread?.turnOpen ?? false
        let wire: MessageMode? = turnOpen ? (mode == .steer ? .steer : .queue) : nil
        push.requestPermissionIfNeeded()
        activity.began(current.id, title: thread?.title ?? "")
        Task { _ = await engine.send(threadID: current.id, text: trimmed, mode: wire) }
    }

    func abort() {
        guard let current = open, let engine = signedIn?.engine else { return }
        Task {
            do { try await engine.abort(current.id) } catch { self.show(Self.message(error)) }
        }
    }

    /// `POST …/pause`; the patches that follow move the sheet to Pausing,
    /// then Paused. A refusal (409 `turn_open`) is said in a toast.
    func pause() async -> Bool {
        guard let current = open, let engine = signedIn?.engine else { return false }
        do {
            try await engine.pause(current.id)
            return true
        } catch {
            show(Self.message(error))
            return false
        }
    }

    /// `POST …/wake`, only from the user's tap on the asleep screen or
    /// terminal: both say the machine is starting at once, and the thread's
    /// states follow. A refusal is said in a toast.
    func wakeMachine() {
        guard let current = open, let engine = signedIn?.engine else { return }
        machine.setWakeAsked(true)
        terminals.setWakeAsked(true)
        Task {
            do {
                try await engine.wake(current.id)
            } catch {
                guard self.open?.id == current.id else { return }
                self.machine.setWakeAsked(false)
                self.terminals.setWakeAsked(false)
                self.show(Self.message(error))
            }
        }
    }

    /// Only ever called from a tap on the approval's own card or sheet.
    func decide(_ approvalID: String, approve: Bool) {
        guard let current = open, let approval = UUIDString(approvalID), let engine = signedIn?.engine else { return }
        open?.answered[approvalID] = approve
        redrawThread()
        Task {
            do {
                try await engine.decide(
                    threadID: current.id, approvalID: approval, decision: approve ? .approved : .denied)
            } catch {
                if self.open?.id == current.id {
                    self.open?.answered[approvalID] = nil
                    self.redrawThread()
                }
                self.show(Self.message(error))
            }
        }
    }

    /// `PATCH …` with the model and effort. The pick shows at once, until
    /// the thread holds the answer; a refusal is said in a toast and the
    /// thread's own value shows again.
    func changeModel(_ modelID: String, effort: String?) {
        guard let current = open, let engine = signedIn?.engine else { return }
        modelRequests += 1
        let request = modelRequests
        open?.modelChange = ModelChange(model: modelID, effort: effort)
        open?.modelRequest = request
        redrawThread()
        let previous = modelTask
        modelTask = Task {
            await previous?.value
            let answered: NanodeThread?
            do {
                answered = try await engine.changeModel(current.id, model: modelID, effort: effort)
            } catch {
                answered = nil
                self.show(Self.message(error))
            }
            // A later pick is still on its way: it shows until its own answer.
            guard self.open?.id == current.id, self.open?.modelRequest == request else { return }
            if let answered {
                self.open?.modelChange?.answeredRev = answered.rev
            } else {
                self.open?.modelChange = nil
            }
            self.redrawThread()
        }
    }

    func loadOlder() {
        guard let engine = signedIn?.engine, let id = open?.id, open?.startLoadingOlder() == true else { return }
        redrawThread()
        Task { await engine.loadOlder(id) }
    }

    func markRead() {
        guard foreground, let current = open, let seq = current.timeline.highSeq,
            let engine = signedIn?.engine
        else { return }
        Task { await engine.markRead(threadID: current.id, seq: seq) }
    }

    func openArtifact(_ id: String) {
        guard let current = open, let api = nano?.api else { return }
        // Linked artifacts open outside the app from their card; only stored
        // bytes come here.
        guard let artifact = current.timeline.artifacts.first(where: { $0.artifactID.rawValue == id }), artifact.stored
        else { return }
        artifacts.open(api: api, threadID: current.id, artifact: artifact)
    }

    // MARK: Files and changes

    func listWorkspace(_ threadID: String, path: String) async -> Result<WorkspaceListing, WorkspaceProblem> {
        guard let api = nano?.api, let id = UUIDString(threadID) else { return .failure(.unavailable) }
        do {
            let answer = try await api.files(id, path: path.isEmpty ? nil : path)
            switch answer {
            case .directory(let listing):
                let entries = listing.entries.map { entry in
                    WorkspaceEntry(
                        name: entry.name, kind: Self.entryKind(entry.kind),
                        size: entry.kind == .directory ? nil : entry.bytes.map(Formats.bytes))
                }
                return .success(.directory(entries: entries, truncated: listing.truncated))
            case .file(let file):
                return .success(
                    .file(
                        path: file.path, size: Formats.bytes(file.bytes), text: file.text,
                        truncated: file.truncated))
            }
        } catch {
            return .failure(workspaceProblem(error))
        }
    }

    func readDiff(_ threadID: String) async -> Result<[RepoDiffState], WorkspaceProblem> {
        guard let api = nano?.api, let id = UUIDString(threadID) else { return .failure(.unavailable) }
        do {
            let answer = try await api.diff(id)
            let repos = await Task.detached(priority: .userInitiated) { answer.repos.map(DiffParser.repo) }.value
            return .success(repos)
        } catch {
            return .failure(workspaceProblem(error))
        }
    }

    /// The "Changes" card after `turnEndID` came on screen: read the diff
    /// once for that turn end, only while the thread is awake. A failure
    /// or an empty diff shows nothing.
    func loadChanges(after turnEndID: String) {
        guard let current = open, current.changes[turnEndID] == nil,
            listed(current.id)?.state == .active
        else { return }
        open?.changes[turnEndID] = []
        let threadID = current.id
        Task {
            let result = await self.readDiff(threadID.rawValue)
            guard self.open?.id == threadID else { return }
            if case .success(let repos) = result { self.open?.changes[turnEndID] = repos }
            self.redrawThread()
        }
    }

    private static func entryKind(_ kind: FileKind) -> WorkspaceEntryKind {
        switch kind {
        case .file: .file
        case .directory: .directory
        case .symlink: .symlink
        default: .other
        }
    }

    private func workspaceProblem(_ error: any Error) -> WorkspaceProblem {
        guard let api = error as? APIError else { return .other("Something went wrong. Try again.") }
        if api.isNetwork { return .offline }
        switch api.code {
        case .threadNotActive: return .asleep
        case .pathNotFound: return .notFound
        case .unavailable: return .unavailable
        case .accountDeleting:
            sessionEnded(.accountDeleting)
            return .other("This account is being deleted.")
        default: return .other(api.code.words(api.message))
        }
    }

    // MARK: Background tasks

    /// A slice of a task's output for the output page. Read into the page
    /// and kept nowhere else.
    func readTask(
        _ threadID: String, taskID: String, offset: Int64?, limit: Int
    ) async -> Result<TaskOutputPage, TaskProblem> {
        let engine: SyncEngine, id: UUIDString
        switch reachTasks(threadID) {
        case .success(let reached): (engine, id) = reached
        case .failure(let problem): return .failure(problem)
        }
        do {
            let output = try await engine.taskOutput(threadID: id, taskID: taskID, offset: offset, limit: Int64(limit))
            let stoppedBy = open?.id == id ? open?.tasks.first { $0.id == taskID }?.stoppedBy : nil
            return .success(TaskOutputPage(output, stoppedBy: stoppedBy))
        } catch {
            return .failure(taskProblem(error))
        }
    }

    /// Stop a task; the engine puts the answer in the thread's list, and the
    /// `task.ended` that follows says who stopped it.
    func stopTask(_ threadID: String, taskID: String) async -> TaskProblem? {
        let engine: SyncEngine, id: UUIDString
        switch reachTasks(threadID) {
        case .success(let reached): (engine, id) = reached
        case .failure(let problem): return problem
        }
        do {
            try await engine.stopTask(threadID: id, taskID: taskID)
            return nil
        } catch {
            return taskProblem(error)
        }
    }

    /// The engine and the thread, when a task route may be called: only for
    /// an active thread (the routes must not be used to poke a sleeping
    /// machine; they would refuse anyway) and while the server is reachable.
    private func reachTasks(_ threadID: String) -> Result<(SyncEngine, UUIDString), TaskProblem> {
        guard let engine = signedIn?.engine, let id = UUIDString(threadID) else { return .failure(.unavailable) }
        guard listed(id)?.state == .active else { return .failure(.asleep) }
        guard connection != .offline else { return .failure(.offline) }
        return .success((engine, id))
    }

    private func taskProblem(_ error: any Error) -> TaskProblem {
        if let api = error as? APIError, api.code == .accountDeleting {
            sessionEnded(.accountDeleting)
        }
        return TaskProblem(error)
    }
}
