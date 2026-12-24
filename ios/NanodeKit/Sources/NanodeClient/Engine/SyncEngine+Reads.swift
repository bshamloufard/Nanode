import Foundation
import NanodeProto
import NanodeSync

// Marking threads read.

extension SyncEngine {
    /// Mark the thread read up to `seq` (`PUT …/read`), coalesced: the
    /// highest `seq` asked within ``EngineOptions/readDelay`` wins and one
    /// request is out per thread. Closing the thread and going to the
    /// background send at once what still waits; what ``stop()`` finds
    /// waiting goes with the next connection.
    public func markRead(threadID tid: UUIDString, seq: Int64) {
        let thread = threads[tid]
        let known = thread?.lastReadSeq ?? 0
        let before = max(known, reads[tid]?.highest ?? 0)
        reads[tid, default: ReadMark()].ask(seq, known: known)
        scheduleRead(tid)
        // The list's unread mark goes now, not when the server answers.
        if let last = thread?.lastSeq, before < last, seq >= last { emitThreads() }
    }

    /// Send what waits after the delay. A `seq` left from a failure goes too.
    private func scheduleRead(_ tid: UUIDString) {
        guard let mark = reads[tid], mark.waiting != nil, !mark.isSending, mark.timer == nil else { return }
        guard options.readDelay > .zero else {
            sendRead(tid)
            return
        }
        let clock = clock
        let delay = options.readDelay
        reads[tid]?.timer = Task {
            do { try await clock.sleep(for: delay) } catch { return }
            self.sendRead(tid)
        }
    }

    /// Send what waits now. While a request is out, its end sees to it.
    func sendRead(_ tid: UUIDString) {
        guard reads[tid]?.isSending == false, let seq = reads[tid]?.take() else { return }
        reads[tid]?.isSending = true
        Task { await self.sendRead(tid, seq) }
    }

    /// The thread, or the app, is left: what waits is sent now.
    func leaveRead(_ tid: UUIDString) {
        reads[tid]?.isLeft = true
        sendRead(tid)
    }

    /// A `seq` counts as sent only once the server took it. A failure puts it
    /// back and tries again (three times, with backoff), then waits for the
    /// next ``markRead(threadID:seq:)`` or connection.
    func sendRead(_ tid: UUIDString, _ first: Int64) async {
        var failed = 0
        var next: Int64? = first
        while let seq = next {
            do {
                try await api.markRead(tid, seq: seq)
                reads[tid]?.accepted()
                failed = 0
                guard reads[tid]?.isLeft == true else { break }
            } catch {
                let apiError = error as? APIError ?? .network(error)
                emit(.failure(context: "threads.read", apiError))
                reads[tid]?.refused(mayPass: !apiError.isPermanent)
                if !apiError.isPermanent {
                    failed += 1
                    guard failed < 3 else { break }
                    do { try await clock.sleep(for: backoff(failed - 1)) } catch { break }
                }
            }
            next = reads[tid]?.take()
        }
        reads[tid]?.isSending = false
        if failed == 0 { scheduleRead(tid) }
    }
}
