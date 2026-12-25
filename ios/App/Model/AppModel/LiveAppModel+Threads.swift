import Foundation
import NanodeClient
import NanodeProto

// Going from thread to thread, and what the list does with one.

extension LiveAppModel {
    func select(_ id: String) {
        guard let threadID = UUIDString(id), let engine = signedIn?.engine else { return }
        restoreThread = nil
        if open?.id == threadID { return }
        let previous = open?.id
        open = ThreadOnScreen(id: threadID)
        sidebar.selectedID = id
        defaults.set(id, forKey: Keys.lastThread)
        redrawThread()
        Task {
            if let previous { await engine.close(previous) }
            await engine.open(threadID)
            await engine.setVisibleThread(threadID)
        }
    }

    func showNewThread() {
        restoreThread = nil
        let previous = open?.id
        open = nil
        sidebar.selectedID = nil
        putAwayThread()
        defaults.removeObject(forKey: Keys.lastThread)
        guard let engine = signedIn?.engine else { return }
        Task {
            if let previous { await engine.close(previous) }
            await engine.setVisibleThread(nil)
        }
        if account.repos == nil { Task { await self.account.refresh() } }
    }

    func createThread(repo: RepoChoice?, branch: String?, modelID: String?, effort: String?, text: String) {
        guard let engine = signedIn?.engine else { return }
        let id = UUIDString.random()
        let ref = repo.map { choice in
            let base = branch?.trimmingCharacters(in: .whitespaces)
            return RepoRef(
                owner: choice.owner, name: choice.name,
                baseBranch: (base?.isEmpty ?? true) || base == choice.defaultBranch ? nil : base)
        }
        restoreThread = nil
        push.requestPermissionIfNeeded()
        activity.began(id, title: text)
        let previous = open?.id
        open = ThreadOnScreen(id: id)
        sidebar.selectedID = id.rawValue
        defaults.set(id.rawValue, forKey: Keys.lastThread)
        redrawThread()
        Task {
            if let previous { await engine.close(previous) }
            _ = await engine.createThread(id: id, repo: ref, model: modelID, effort: effort, title: nil, message: text)
            await engine.open(id)
            await engine.setVisibleThread(id)
        }
    }

    func restoreLastThread() {
        guard let last = restoreThread, open == nil else {
            if open != nil { restoreThread = nil }
            return
        }
        guard threads.contains(where: { $0.id.rawValue == last }) else { return }
        restoreThread = nil
        select(last)
    }

    func setPinned(_ id: String, _ pinned: Bool) {
        guard let pinsKey, sidebar.pinnedIDs.contains(id) != pinned else { return }
        sidebar.setPinned(id, pinned)
        defaults.set(sidebar.pinnedIDs, forKey: pinsKey)
    }

    func archive(_ id: String) {
        guard let threadID = UUIDString(id), let engine = signedIn?.engine else { return }
        if open?.id == threadID { showNewThread() }
        Task {
            do {
                try await engine.archive(threadID)
                if signedIn?.engine === engine { setPinned(id, false) }
            } catch { self.show(Self.message(error)) }
        }
    }

    func delete(_ id: String) {
        guard let threadID = UUIDString(id), let engine = signedIn?.engine else { return }
        if open?.id == threadID { showNewThread() }
        Task {
            do {
                try await engine.delete(threadID)
                if signedIn?.engine === engine { setPinned(id, false) }
            } catch { self.show(Self.message(error)) }
        }
    }

    // MARK: Links

    /// A tap on a push or on the Live Activity: open its thread (once the
    /// list shows it is still the user's). The thread subscribes from the
    /// device's own position.
    func open(_ link: LiveLink) {
        guard signedIn != nil else {
            askedFor = link
            return
        }
        if threads.contains(where: { $0.id.rawValue == link.threadID }) {
            arrive(link)
        } else {
            // Not in the list yet: wait for the next refresh (a few seconds)
            // before saying it is gone.
            awaited = link
            Task {
                try? await Task.sleep(for: .seconds(8))
                guard self.awaited == link else { return }
                self.awaited = nil
                self.show("That thread is no longer here")
            }
        }
    }

    func openAwaited() {
        guard let link = awaited, threads.contains(where: { $0.id.rawValue == link.threadID }) else { return }
        awaited = nil
        arrive(link)
    }

    private func arrive(_ link: LiveLink) {
        select(link.threadID)
        guard link.place != .thread else { return }
        open?.arrival = link.place
        redrawThread()
    }
}
