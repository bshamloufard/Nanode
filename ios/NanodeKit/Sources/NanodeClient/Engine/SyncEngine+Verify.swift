import Foundation
import NanodeProto
import NanodeSync

extension SyncEngine {
    /// Compare the stored events of a thread with every page of
    /// `GET …/events` and report the first difference (debug; the exit
    /// test uses it).
    public func verify(_ tid: UUIDString) async throws -> VerifyReport {
        var server: [Event] = []
        var after: Int64 = 0
        var lastSeq: Int64 = 0
        while true {
            let page = try await api.events(tid, .after(after, limit: options.resyncPageSize))
            lastSeq = page.lastSeq
            server += page.events
            guard let last = page.events.last, last.seq < page.lastSeq else { break }
            after = last.seq
        }
        let stored: [Event]
        let position: StoredThread?
        do {
            stored = try store.allEvents(tid)
            position = try store.thread(tid)
        } catch {
            throw APIError.store(error)
        }
        var report = VerifyReport(
            threadID: tid, serverLastSeq: lastSeq, serverCount: server.count,
            storedRange: position.flatMap { p in p.lowSeq.flatMap { low in p.lastApplied.map { low...$0 } } },
            storedCount: stored.count, firstDifference: nil)
        var bySeq: [Int64: Event] = [:]
        for event in server {
            if bySeq[event.seq] != nil {
                report.firstDifference = .twice(seq: event.seq)
                return report
            }
            bySeq[event.seq] = event
        }
        let storedBySeq = Dictionary(stored.map { ($0.seq, $0) }, uniquingKeysWith: { a, _ in a })
        let top = Swift.max(lastSeq, stored.last?.seq ?? 0, server.last?.seq ?? 0)
        guard top > 0 else { return report }
        for seq in 1...top {
            switch (storedBySeq[seq], bySeq[seq]) {
            case (nil, nil):
                continue
            case (nil, .some):
                report.firstDifference = .missing(seq: seq)
            case (.some, nil):
                report.firstDifference = .extra(seq: seq)
            case (.some(let mine), .some(let theirs)):
                if mine.type != theirs.type {
                    report.firstDifference = .typeDiffers(seq: seq, stored: mine.type, server: theirs.type)
                } else if mine.turnID != theirs.turnID {
                    report.firstDifference = .turnIDDiffers(seq: seq)
                } else if mine.data != theirs.data {
                    report.firstDifference = .dataDiffers(seq: seq)
                } else if mine.threadID != theirs.threadID {
                    report.firstDifference = .threadIDDiffers(seq: seq)
                }
            }
            if report.firstDifference != nil { return report }
        }
        return report
    }
}
